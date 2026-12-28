//! # Half-typed messages
//!
//! What is in a message box and not sent yet, kept per conversation so closing
//! the chat, switching conversations, a restart or an update never loses it.
//! The page reports every change (`save_draft`) and draws what it is told
//! (`get_draft`, and the `draft-changed` event).
//!
//! A restart always starts a new empty chat with a new id, so a conversation
//! that has nothing in history yet cannot be keyed by its id. All such chats
//! share one slot, [`NEW_SLOT`]. When the chat in that slot is first written to
//! history its draft moves to the conversation's own id.
//!
//! Draft text is never logged.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State, WebviewWindow};
use tauri_plugin_store::StoreExt;

use crate::constants::events;
use crate::conversation_history;
use crate::state::AppState;

const DRAFTS_FILE: &str = "drafts.json";
/// Pictures have their own file: the text file is rewritten on every keystroke
/// and must stay small.
const IMAGES_FILE: &str = "draft-images.json";
const KEY: &str = "drafts";
/// The slot shared by every conversation that is not in history yet.
const NEW_SLOT: &str = "new";
/// Conversations with a draft. The least recently typed one goes first.
const MAX_DRAFTS: usize = 50;
/// Drafts that keep their pictures, most recently typed first. Bounds what the
/// pictures file can grow to.
const MAX_PICTURE_DRAFTS: usize = 5;
/// Pictures kept for one draft, as data URL bytes. A picture that would pass
/// this is left out; the text and the other pictures are still saved.
const MAX_IMAGE_BYTES: usize = 25 * 1024 * 1024;

/// Every change is a read, edit and write of the two files.
static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Entry {
    /// The conversation the box was showing. Only [`NEW_SLOT`] needs it.
    owner: String,
    text: String,
    /// Orders eviction: larger is more recent.
    seq: u64,
    has_images: bool,
}

/// Which files were written by [`write_unsynced`] and not flushed since:
/// drafts, then pictures.
static UNFLUSHED: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];

/// A save slower than this is logged with where the time went.
const SLOW_SAVE: std::time::Duration = std::time::Duration::from_millis(10);

type Entries = BTreeMap<String, Entry>;
type Images = BTreeMap<String, Vec<String>>;

/// What a message box should show.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    conversation_id: String,
    text: String,
    /// `None` means "leave the pictures in the box as they are".
    images: Option<Vec<String>>,
    /// The window whose typing this is, so it can ignore its own echo. `None`
    /// when the conversation on screen changed.
    source: Option<String>,
}

fn slot_for(id: &str, saved: bool) -> String {
    if saved {
        id.to_string()
    } else {
        NEW_SLOT.to_string()
    }
}

/// Write one box's content into a slot, or drop the slot when the box is empty.
/// Returns the slots whose pictures are no longer wanted.
fn put(
    entries: &mut Entries,
    slot: &str,
    owner: &str,
    text: &str,
    images: Option<bool>,
) -> Vec<String> {
    let has_images =
        images.unwrap_or_else(|| entries.get(slot).is_some_and(|entry| entry.has_images));
    if text.is_empty() && !has_images {
        entries.remove(slot);
        return vec![slot.to_string()];
    }
    let seq = entries.values().map(|entry| entry.seq).max().unwrap_or(0) + 1;
    entries.insert(
        slot.to_string(),
        Entry {
            owner: owner.to_string(),
            text: text.to_string(),
            seq,
            has_images,
        },
    );
    let mut dropped = Vec::new();
    if !has_images {
        dropped.push(slot.to_string());
    }
    let mut pictured: Vec<(u64, String)> = entries
        .iter()
        .filter(|(_, entry)| entry.has_images)
        .map(|(slot, entry)| (entry.seq, slot.clone()))
        .collect();
    pictured.sort_by_key(|(seq, _)| std::cmp::Reverse(*seq));
    for (_, old) in pictured.into_iter().skip(MAX_PICTURE_DRAFTS) {
        if let Some(entry) = entries.get_mut(&old) {
            entry.has_images = false;
            if entry.text.is_empty() {
                entries.remove(&old);
            }
        }
        dropped.push(old);
    }
    while entries.len() > MAX_DRAFTS {
        let oldest = entries
            .iter()
            .min_by_key(|(_, entry)| entry.seq)
            .map(|(slot, _)| slot.clone());
        let Some(oldest) = oldest else { break };
        entries.remove(&oldest);
        dropped.push(oldest);
    }
    dropped
}

/// The pictures that fit under the cap, in order.
fn fitting(images: &[String]) -> Vec<String> {
    kept_indexes(images)
        .into_iter()
        .map(|index| images[index].clone())
        .collect()
}

/// Positions of the pictures that fit under the cap.
fn kept_indexes(images: &[String]) -> Vec<usize> {
    let mut bytes = 0;
    let mut kept = Vec::new();
    for (index, url) in images.iter().enumerate() {
        if bytes + url.len() <= MAX_IMAGE_BYTES {
            bytes += url.len();
            kept.push(index);
        }
    }
    kept
}

/// Positions of the pictures [`fitting`] leaves out.
fn left_out_indexes(images: &[String]) -> Vec<usize> {
    let kept = kept_indexes(images);
    (0..images.len()).filter(|i| !kept.contains(i)).collect()
}

/// The new chat's draft was typed in this conversation.
fn owns_new_draft(entries: &Entries, id: &str) -> bool {
    entries.get(NEW_SLOT).is_some_and(|entry| entry.owner == id)
}

/// Move the new chat's draft to the id it now has in history. Only the chat the
/// draft was typed in takes it. A draft already under the id was saved after
/// the chat reached history, so it is newer and wins.
fn adopt(entries: &mut Entries, images: &mut Images, id: &str) -> bool {
    if !owns_new_draft(entries, id) {
        return false;
    }
    let Some(entry) = entries.remove(NEW_SLOT) else {
        return false;
    };
    let pictures = images.remove(NEW_SLOT);
    if !entries.contains_key(id) {
        entries.insert(id.to_string(), entry);
        if let Some(pictures) = pictures {
            images.insert(id.to_string(), pictures);
        }
    }
    true
}

/// Where drafts live. The slot logic below only talks to this, so tests can
/// run it against memory instead of an `AppHandle`.
trait Backing {
    fn entries(&self) -> Entries;
    fn images(&self) -> Images;
    fn save_entries(&self, entries: &Entries) -> Result<(), String>;
    fn save_images(&self, images: &Images) -> Result<(), String>;
    /// The per-key saves: [`save_entries`] and [`save_images`] without waiting
    /// for the disk (LAC-9651). Backings with nothing to wait for keep these.
    fn save_entries_unsynced(&self, entries: &Entries) -> Result<(), String> {
        self.save_entries(entries)
    }
    fn save_images_unsynced(&self, images: &Images) -> Result<(), String> {
        self.save_images(images)
    }
    fn is_saved(&self, id: &str) -> bool;
}

/// The two store files, and the conversation history.
struct Disk<'a>(&'a AppHandle);

fn read<T: Default + for<'de> Deserialize<'de>>(app: &AppHandle, file: &str) -> T {
    app.store(file)
        .ok()
        .and_then(|store| store.get(KEY))
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default()
}

/// Written to disk before returning, so a quit right after still keeps it.
fn write<T: Serialize>(app: &AppHandle, file: &str, value: &T) -> Result<(), String> {
    let store = app.store(file).map_err(|e| e.to_string())?;
    store.set(KEY, serde_json::to_value(value).map_err(|e| e.to_string())?);
    store.save().map_err(|e| e.to_string())
}

/// [`write`] for the save that follows every key. The bytes are with the OS
/// when this returns, so a quit, a kill or a crash right after keeps them, but
/// it does not wait for the disk: that wait was ~40 ms on every key, on the main
/// thread (LAC-9651). A power cut can lose what was typed since the last
/// [`flush`], and the file may then read as empty, which starts the drafts over.
fn write_unsynced<T: Serialize>(app: &AppHandle, file: &str, value: &T) -> Result<(), String> {
    let store = app.store(file).map_err(|e| e.to_string())?;
    store.set(KEY, serde_json::to_value(value).map_err(|e| e.to_string())?);
    store.save_unsynced().map_err(|e| e.to_string())?;
    let slot = usize::from(file == IMAGES_FILE);
    UNFLUSHED[slot].store(true, Ordering::Release);
    Ok(())
}

/// Wait for the disk: what the per-key saves left with the OS is now safe from
/// a power cut too. Runs when Juno quits and when another chat comes on screen.
pub(crate) fn flush(app: &AppHandle) {
    let _guard = lock();
    for (slot, file) in [DRAFTS_FILE, IMAGES_FILE].into_iter().enumerate() {
        if !UNFLUSHED[slot].swap(false, Ordering::AcqRel) {
            continue;
        }
        if let Err(e) = app
            .store(file)
            .map_err(|e| e.to_string())
            .and_then(|store| store.save().map_err(|e| e.to_string()))
        {
            UNFLUSHED[slot].store(true, Ordering::Release);
            log::warn!("[Drafts] could not flush {file}: {e}");
        }
    }
}

impl Backing for Disk<'_> {
    fn entries(&self) -> Entries {
        read(self.0, DRAFTS_FILE)
    }
    fn images(&self) -> Images {
        read(self.0, IMAGES_FILE)
    }
    fn save_entries(&self, entries: &Entries) -> Result<(), String> {
        write(self.0, DRAFTS_FILE, entries)
    }
    fn save_images(&self, images: &Images) -> Result<(), String> {
        write(self.0, IMAGES_FILE, images)
    }
    fn save_entries_unsynced(&self, entries: &Entries) -> Result<(), String> {
        write_unsynced(self.0, DRAFTS_FILE, entries)
    }
    fn save_images_unsynced(&self, images: &Images) -> Result<(), String> {
        write_unsynced(self.0, IMAGES_FILE, images)
    }
    fn is_saved(&self, id: &str) -> bool {
        conversation_history::list(self.0)
            .iter()
            .any(|meta| meta.id == id)
    }
}

/// [`adopt`], on disk, if it is still owed. Everything that touches a saved
/// conversation's draft does this first: between the history write and
/// [`conversation_saved`], clearing the box would otherwise leave the new
/// chat's older draft behind to come back.
fn move_new_draft(back: &dyn Backing, entries: &mut Entries, id: &str) -> Result<(), String> {
    if !owns_new_draft(entries, id) {
        return Ok(());
    }
    let mut images = back.images();
    adopt(entries, &mut images, id);
    back.save_images(&images)?;
    back.save_entries(entries)
}

/// The draft belonging to a conversation. Showing the new chat's draft makes
/// this conversation its owner, so the draft follows it into history.
fn load_from(back: &dyn Backing, id: &str) -> Draft {
    let saved = back.is_saved(id);
    let slot = slot_for(id, saved);
    let mut entries = back.entries();
    if saved {
        if let Err(e) = move_new_draft(back, &mut entries, id) {
            log::warn!("[Drafts] could not move a draft to its conversation: {e}");
        }
    }
    let mut text = String::new();
    let mut has_images = false;
    let mut claimed = false;
    if let Some(entry) = entries.get_mut(&slot) {
        text = entry.text.clone();
        has_images = entry.has_images;
        claimed = entry.owner != id;
        entry.owner = id.to_string();
    }
    if claimed {
        if let Err(e) = back.save_entries(&entries) {
            log::warn!("[Drafts] could not update the draft's conversation: {e}");
        }
    }
    let images = if has_images {
        back.images().remove(&slot).unwrap_or_default()
    } else {
        Vec::new()
    };
    Draft {
        conversation_id: id.to_string(),
        text,
        images: Some(images),
        source: None,
    }
}

fn load(app: &AppHandle, id: &str) -> Draft {
    let _guard = lock();
    load_from(&Disk(app), id)
}

/// Saves one box. Returns the positions of pictures left out for being too large.
fn store_in(
    back: &dyn Backing,
    id: &str,
    text: &str,
    images: Option<&[String]>,
) -> Result<Vec<usize>, String> {
    let saved = back.is_saved(id);
    let slot = slot_for(id, saved);
    let mut entries = back.entries();
    if saved {
        move_new_draft(back, &mut entries, id)?;
    }
    let fitted = images.map(fitting);
    let left_out = images.map(left_out_indexes).unwrap_or_default();
    if !left_out.is_empty() {
        log::warn!(
            "[Drafts] {} picture(s) too large to keep; the rest is saved",
            left_out.len()
        );
    }
    let kept = fitted.as_ref().map(|list| !list.is_empty());
    let had_images: Vec<String> = entries
        .iter()
        .filter(|(_, entry)| entry.has_images)
        .map(|(slot, _)| slot.clone())
        .collect();
    let mut dropped = put(&mut entries, &slot, id, text, kept);
    dropped.retain(|slot| had_images.contains(slot));
    let new_images = fitted.filter(|list| !list.is_empty());
    // The pictures file is only opened when pictures are involved.
    if new_images.is_some() || !dropped.is_empty() {
        let mut pictures = back.images();
        for slot in &dropped {
            pictures.remove(slot);
        }
        if let Some(list) = new_images {
            pictures.insert(slot, list);
        }
        back.save_images_unsynced(&pictures)?;
    }
    back.save_entries_unsynced(&entries)?;
    Ok(left_out)
}

fn store_draft(
    app: &AppHandle,
    id: &str,
    text: &str,
    images: Option<&[String]>,
) -> Result<Vec<usize>, String> {
    let _guard = lock();
    store_in(&Disk(app), id, text, images)
}

/// A conversation was written to history for the first time.
pub(crate) fn conversation_saved(app: &AppHandle, id: &str) {
    let _guard = lock();
    let back = Disk(app);
    let mut entries = back.entries();
    if let Err(e) = move_new_draft(&back, &mut entries, id) {
        log::warn!("[Drafts] could not move a draft to its conversation: {e}");
    }
}

/// A conversation was deleted, and its draft goes with it.
pub(crate) fn forget(app: &AppHandle, id: &str) {
    let _guard = lock();
    forget_in(&Disk(app), id);
}

fn forget_in(back: &dyn Backing, id: &str) {
    let mut entries = back.entries();
    if entries.remove(id).is_none() {
        return;
    }
    let mut images = back.images();
    images.remove(id);
    if let Err(e) = back
        .save_images(&images)
        .and_then(|()| back.save_entries(&entries))
    {
        log::warn!("[Drafts] could not remove a deleted conversation's draft: {e}");
    }
}

/// A different conversation is on screen: every message box shows its draft.
pub(crate) fn show(app: &AppHandle, id: &str) {
    flush(app);
    if let Err(e) = app.emit(events::messages::DRAFT_CHANGED, load(app, id)) {
        log::warn!("[Drafts] could not announce the draft: {e}");
    }
}

/// Queued text carried into a chat goes ahead of what its box already held, as
/// the box itself joins text handed back to it (`joinDrafts`).
fn join_carried(carried: &str, existing: &str) -> String {
    match (carried.is_empty(), existing.is_empty()) {
        (_, true) => carried.to_string(),
        (true, false) => existing.to_string(),
        (false, false) => format!("{carried}\n{existing}"),
    }
}

/// [`show`], with the text taken off the queue when the person moved to this
/// chat. Leaving a chat with messages still queued is moving on with them, so
/// they become this chat's draft rather than the old one's (LAC-10151). A
/// half-typed draft already saved stays with the chat it was typed in.
pub(crate) fn show_carrying(
    app: &AppHandle,
    id: &str,
    carried: Option<crate::message_queue::Draft>,
) {
    let carried = carried.filter(|d| !d.text.is_empty() || !d.images.is_empty());
    let mut unsaved = None;
    if let Some(carried) = carried {
        let current = load(app, id);
        let text = join_carried(&carried.text, &current.text);
        let mut images = carried.images.clone();
        images.extend(current.images.unwrap_or_default());
        if let Err(e) = store_draft(app, id, &text, Some(images.as_slice())) {
            log::warn!("[Drafts] could not carry queued messages into the chat: {e}");
            unsaved = Some(carried);
        }
    }
    show(app, id);
    // The queue is already empty, so a failed write must not be the end of
    // the text: hand it to the box the way a stop does. After `show`, so the
    // box is already on this chat when it takes the text and saves it.
    if let Some(carried) = unsaved {
        crate::message_queue::return_message(
            app,
            crate::message_queue::Message::new(carried.text, Some(carried.images)),
        );
    }
}

/// The draft for the conversation on screen.
#[tauri::command]
pub async fn get_draft(app: AppHandle, state: State<'_, AppState>) -> Result<Draft, String> {
    let id = state.current_conversation_id.lock().await.clone();
    Ok(load(&app, &id))
}

/// A message box changed. Empty text and no pictures removes the draft.
/// Answers the positions of pictures too big to keep, so the box can say so.
///
/// Synchronous on purpose: these run one at a time on the main thread in the
/// order they were sent, so an older keystroke can never overwrite a newer one
/// and the write is on disk before a quit that follows it is handled.
#[tauri::command]
pub fn save_draft(
    app: AppHandle,
    window: WebviewWindow,
    conversation_id: String,
    text: String,
    images: Option<Vec<String>>,
) -> Result<Vec<usize>, String> {
    let started = std::time::Instant::now();
    let left_out = store_draft(&app, &conversation_id, &text, images.as_deref())?;
    let stored = started.elapsed();
    // Other windows may be showing the same conversation's box.
    let announced = app
        .emit(
            events::messages::DRAFT_CHANGED,
            Draft {
                conversation_id,
                text,
                images,
                source: Some(window.label().to_string()),
            },
        )
        .map_err(|e| e.to_string());
    // This runs on the main thread once per key, so a slow one is worth a line:
    // it says which half (the write or the announcement) took the time.
    let total = started.elapsed();
    if total > SLOW_SAVE {
        log::info!(
            "[Drafts] save_draft took {total:?} (write {stored:?}, announce {:?})",
            total.saturating_sub(stored)
        );
    }
    announced.map(|()| left_out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(entries: &mut Entries, slot: &str, owner: &str, text: &str) {
        put(entries, slot, owner, text, None);
    }

    #[test]
    fn carried_queue_text_goes_ahead_of_the_chats_own_draft() {
        assert_eq!(join_carried("Lima\nMike", ""), "Lima\nMike");
        assert_eq!(join_carried("", "half typed"), "half typed");
        assert_eq!(join_carried("Lima", "half typed"), "Lima\nhalf typed");
    }

    #[test]
    fn an_unsaved_conversation_uses_the_shared_slot() {
        assert_eq!(slot_for("abc", false), NEW_SLOT);
        assert_eq!(slot_for("abc", true), "abc");
    }

    #[test]
    fn clearing_the_box_removes_the_draft() {
        let mut entries = Entries::new();
        typed(&mut entries, "a", "a", "half a thought");
        assert_eq!(put(&mut entries, "a", "a", "", None), vec!["a".to_string()]);
        assert!(entries.is_empty());
    }

    #[test]
    fn pictures_alone_are_a_draft_and_survive_typing() {
        let mut entries = Entries::new();
        put(&mut entries, "a", "a", "", Some(true));
        typed(&mut entries, "a", "a", "what is this");
        assert!(entries["a"].has_images);
        typed(&mut entries, "a", "a", "");
        assert!(entries.contains_key("a"));
    }

    #[test]
    fn the_new_chats_draft_follows_it_into_history() {
        let mut entries = Entries::new();
        let mut images = Images::new();
        typed(&mut entries, NEW_SLOT, "abc", "next question");
        images.insert(
            NEW_SLOT.to_string(),
            vec!["data:image/png;base64,AA==".into()],
        );
        assert!(adopt(&mut entries, &mut images, "abc"));
        assert_eq!(entries["abc"].text, "next question");
        assert!(images.contains_key("abc"));
        assert!(!entries.contains_key(NEW_SLOT));
    }

    #[test]
    fn another_conversation_does_not_take_the_new_chats_draft() {
        let mut entries = Entries::new();
        typed(&mut entries, NEW_SLOT, "abc", "mine");
        assert!(!adopt(&mut entries, &mut Images::new(), "other"));
        assert_eq!(entries[NEW_SLOT].text, "mine");
    }

    #[test]
    fn a_draft_already_under_the_id_wins() {
        let mut entries = Entries::new();
        typed(&mut entries, NEW_SLOT, "abc", "older");
        typed(&mut entries, "abc", "abc", "newer");
        assert!(adopt(&mut entries, &mut Images::new(), "abc"));
        assert_eq!(entries["abc"].text, "newer");
        assert!(!entries.contains_key(NEW_SLOT));
    }

    #[test]
    fn a_picture_over_the_cap_does_not_cost_the_others() {
        let small = "a".to_string();
        let huge = "b".repeat(MAX_IMAGE_BYTES);
        assert_eq!(
            fitting(&[small.clone(), huge.clone(), small.clone()]),
            vec![small.clone(), small]
        );
        assert_eq!(fitting(std::slice::from_ref(&huge)), vec![huge.clone()]);
        assert!(fitting(&[format!("{huge}b")]).is_empty());
    }

    #[test]
    fn clearing_the_box_after_the_move_leaves_no_older_draft() {
        let mut entries = Entries::new();
        let mut images = Images::new();
        typed(&mut entries, NEW_SLOT, "abc", "older");
        assert!(adopt(&mut entries, &mut images, "abc"));
        put(&mut entries, "abc", "abc", "", None);
        assert!(!adopt(&mut entries, &mut images, "abc"));
        assert!(entries.is_empty());
    }

    #[test]
    fn only_the_newest_drafts_keep_their_pictures() {
        let mut entries = Entries::new();
        put(&mut entries, "bare", "c", "", Some(true));
        put(&mut entries, "worded", "c", "text", Some(true));
        let mut dropped = Vec::new();
        for n in 0..MAX_PICTURE_DRAFTS {
            dropped.extend(put(&mut entries, &format!("c{n}"), "c", "", Some(true)));
        }
        assert_eq!(dropped, vec!["bare".to_string(), "worded".to_string()]);
        assert!(!entries.contains_key("bare"));
        assert!(!entries["worded"].has_images);
        assert_eq!(entries["worded"].text, "text");
    }

    #[test]
    fn the_least_recently_typed_draft_is_dropped_first() {
        let mut entries = Entries::new();
        for n in 0..MAX_DRAFTS {
            typed(&mut entries, &format!("c{n}"), "c", "text");
        }
        typed(&mut entries, "c0", "c", "typed again");
        let dropped = put(&mut entries, "one-more", "c", "text", Some(true));
        assert_eq!(entries.len(), MAX_DRAFTS);
        assert_eq!(dropped, vec!["c1".to_string()]);
        assert!(entries.contains_key("c0"));
    }

    /// The store, in memory.
    #[derive(Default)]
    struct Mem {
        entries: std::cell::RefCell<Entries>,
        images: std::cell::RefCell<Images>,
        history: Vec<String>,
    }

    impl Backing for Mem {
        fn entries(&self) -> Entries {
            self.entries.borrow().clone()
        }
        fn images(&self) -> Images {
            self.images.borrow().clone()
        }
        fn save_entries(&self, entries: &Entries) -> Result<(), String> {
            *self.entries.borrow_mut() = entries.clone();
            Ok(())
        }
        fn save_images(&self, images: &Images) -> Result<(), String> {
            *self.images.borrow_mut() = images.clone();
            Ok(())
        }
        fn is_saved(&self, id: &str) -> bool {
            self.history.iter().any(|saved| saved == id)
        }
    }

    fn pic(n: u8) -> String {
        format!("data:image/png;base64,{n}")
    }

    #[test]
    fn a_saved_draft_loads_back_with_its_pictures() {
        let mem = Mem {
            history: vec!["a".into()],
            ..Mem::default()
        };
        assert_eq!(store_in(&mem, "a", "hello", Some(&[pic(1)])), Ok(vec![]));
        let draft = load_from(&mem, "a");
        assert_eq!(draft.text, "hello");
        assert_eq!(draft.images, Some(vec![pic(1)]));
    }

    #[test]
    fn a_conversation_with_no_draft_loads_empty() {
        let draft = load_from(&Mem::default(), "nothing");
        assert_eq!(draft.text, "");
        assert_eq!(draft.images, Some(Vec::new()));
    }

    #[test]
    fn an_unsaved_chat_writes_to_the_shared_slot() {
        let mem = Mem::default();
        store_in(&mem, "fresh", "typing", None).unwrap();
        assert_eq!(mem.entries()[NEW_SLOT].text, "typing");
        assert_eq!(mem.entries()[NEW_SLOT].owner, "fresh");
    }

    #[test]
    fn loading_the_new_chats_draft_after_it_is_saved_moves_it() {
        let mut mem = Mem::default();
        store_in(&mem, "abc", "kept", Some(&[pic(1)])).unwrap();
        mem.history.push("abc".into());
        let draft = load_from(&mem, "abc");
        assert_eq!(draft.text, "kept");
        assert_eq!(draft.images, Some(vec![pic(1)]));
        assert!(!mem.entries().contains_key(NEW_SLOT));
        assert!(mem.images().contains_key("abc"));
    }

    #[test]
    fn emptying_the_box_deletes_the_draft_and_its_pictures() {
        let mem = Mem {
            history: vec!["a".into()],
            ..Mem::default()
        };
        store_in(&mem, "a", "hello", Some(&[pic(1)])).unwrap();
        store_in(&mem, "a", "", Some(&[])).unwrap();
        assert!(mem.entries().is_empty());
        assert!(mem.images().is_empty());
    }

    #[test]
    fn deleting_a_conversation_deletes_its_draft() {
        let mem = Mem {
            history: vec!["a".into(), "b".into()],
            ..Mem::default()
        };
        store_in(&mem, "a", "one", Some(&[pic(1)])).unwrap();
        store_in(&mem, "b", "two", None).unwrap();
        forget_in(&mem, "a");
        assert!(!mem.entries().contains_key("a"));
        assert!(!mem.images().contains_key("a"));
        assert_eq!(mem.entries()["b"].text, "two");
        forget_in(&mem, "missing");
        assert_eq!(mem.entries().len(), 1);
    }

    #[test]
    fn the_pictures_left_out_are_named_by_position() {
        let small = "a".to_string();
        let huge = "b".repeat(MAX_IMAGE_BYTES);
        assert_eq!(
            left_out_indexes(&[small.clone(), huge.clone(), small.clone(), huge]),
            vec![1, 3]
        );
        assert!(left_out_indexes(&[small]).is_empty());
    }

    #[test]
    fn a_lone_oversize_picture_is_counted_so_the_page_can_say_so() {
        let mem = Mem {
            history: vec!["a".into()],
            ..Mem::default()
        };
        let huge = "b".repeat(MAX_IMAGE_BYTES + 1);
        assert_eq!(
            store_in(&mem, "a", "", Some(std::slice::from_ref(&huge))),
            Ok(vec![0])
        );
        assert!(mem.entries().is_empty());
        assert_eq!(store_in(&mem, "a", "t", Some(&[pic(1), huge])), Ok(vec![1]));
        assert_eq!(mem.images()["a"], vec![pic(1)]);
    }
}
