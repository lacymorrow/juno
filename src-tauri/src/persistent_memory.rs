use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};
use tauri_plugin_store::StoreExt;
use uuid::Uuid;

use crate::constants::events;

const MEMORY_STORE_FILE: &str = crate::constants::settings::store_files::MEMORY;
const MEMORY_STORE_KEY: &str = "persistent_memory_entries";
/// Every line is injected, so the cap is the whole budget: no eviction, no ranking.
pub const MAX_ENTRIES: usize = 50;
/// Longest line a "Remember that ..." will save, in characters.
pub const MAX_LINE_CHARS: usize = 300;
/// Fingerprints of lines the person deleted, oldest dropped first.
const MEMORY_DELETED_KEY: &str = "persistent_memory_deleted";
const MAX_DELETED: usize = 1000;

/// Held across every read-modify-write. Without it a writer that loaded the
/// list before a delete saves its old copy afterwards and the line comes back.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

/// Category of a persistent memory entry
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MemoryCategory {
    /// User preferences (e.g. "User prefers concise responses")
    Preference,
    /// Corrections the user gave the agent (e.g. "Use 'bun' not 'npm' in this project")
    Correction,
    /// Gathered facts about the user's environment or projects
    Fact,
    /// Frequently used shortcuts or commands
    Shortcut,
    /// Ongoing project context
    Context,
}

impl MemoryCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            MemoryCategory::Preference => "preference",
            MemoryCategory::Correction => "correction",
            MemoryCategory::Fact => "fact",
            MemoryCategory::Shortcut => "shortcut",
            MemoryCategory::Context => "context",
        }
    }
}

/// A single persistent memory entry that survives across sessions
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistentMemoryEntry {
    pub id: String,
    /// Unix timestamp (seconds) when this entry was created
    pub created_at: u64,
    /// Unix timestamp (seconds) of last access/update
    pub updated_at: u64,
    pub category: MemoryCategory,
    pub content: String,
    /// 0.0–1.0; higher = injected into prompt more often
    pub relevance_score: f32,
    /// How many agent sessions have used this entry
    pub access_count: u32,
}

impl PersistentMemoryEntry {
    pub fn new(category: MemoryCategory, content: String, relevance_score: f32) -> Self {
        let now = now_secs();
        Self {
            id: Uuid::new_v4().to_string(),
            created_at: now,
            updated_at: now,
            category,
            content,
            relevance_score: relevance_score.clamp(0.0, 1.0),
            access_count: 0,
        }
    }
}

/// A line's identity for the delete guard. Case and spacing are ignored, and
/// only the hash is kept, so deleting a line removes its text from disk.
fn fingerprint(content: &str) -> String {
    let normalized = content
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    format!("{:x}", Sha256::digest(normalized.as_bytes()))
}

/// What is on disk: the remembered lines, and which lines must stay gone.
#[derive(Debug, Default)]
struct MemoryData {
    entries: Vec<PersistentMemoryEntry>,
    deleted: Vec<String>,
}

fn parse_entries(stored: Option<Value>) -> Result<Vec<PersistentMemoryEntry>, String> {
    match stored {
        Some(value) => serde_json::from_value(value)
            .map_err(|e| format!("Failed to parse memory entries: {}", e)),
        None => Ok(Vec::new()),
    }
}

/// An unreadable list starts over empty. Failing here would block every write,
/// so the person could no longer delete anything.
fn parse_deleted(stored: Option<Value>) -> Vec<String> {
    let Some(value) = stored else {
        return Vec::new();
    };
    serde_json::from_value(value).unwrap_or_else(|_| {
        // The parse error can quote a stored value, so it is not logged.
        tracing::warn!("Persistent memory: deleted list is unreadable, starting a new one");
        Vec::new()
    })
}

impl MemoryData {
    /// Read from the store's values, looked up by key.
    fn from_stored(get: impl Fn(&str) -> Option<Value>) -> Result<Self, String> {
        Ok(Self {
            entries: parse_entries(get(MEMORY_STORE_KEY))?,
            deleted: parse_deleted(get(MEMORY_DELETED_KEY)),
        })
    }

    /// Every key a write puts in the store, with its value.
    fn to_stored(&self) -> Result<[(&'static str, Value); 2], String> {
        let entries = serde_json::to_value(&self.entries)
            .map_err(|e| format!("Failed to serialize memory entries: {}", e))?;
        let deleted = serde_json::to_value(&self.deleted)
            .map_err(|e| format!("Failed to serialize deleted memory list: {}", e))?;
        Ok([(MEMORY_STORE_KEY, entries), (MEMORY_DELETED_KEY, deleted)])
    }

    fn mark_deleted(&mut self, content: &str) {
        let mark = fingerprint(content);
        self.deleted.retain(|d| *d != mark);
        self.deleted.push(mark);
        let overflow = self.deleted.len().saturating_sub(MAX_DELETED);
        self.deleted.drain(..overflow);
    }

    /// Save the person's own words. An explicit ask clears the delete guard
    /// for that line, since the person is saying it again on purpose.
    fn remember(&mut self, content: &str) -> RememberOutcome {
        let mark = fingerprint(content);
        if self.entries.iter().any(|e| fingerprint(&e.content) == mark) {
            return RememberOutcome::AlreadyThere;
        }
        if self.entries.len() >= MAX_ENTRIES {
            return RememberOutcome::Full;
        }
        self.deleted.retain(|d| *d != mark);
        self.entries.push(PersistentMemoryEntry::new(
            MemoryCategory::Preference,
            content.to_string(),
            0.7,
        ));
        RememberOutcome::Saved
    }

    fn delete(&mut self, id: &str) -> Result<(), String> {
        let index = self
            .entries
            .iter()
            .position(|e| e.id == id)
            .ok_or_else(|| format!("Memory entry not found: {}", id))?;
        let removed = self.entries.remove(index);
        self.mark_deleted(&removed.content);
        Ok(())
    }

    fn clear(&mut self) {
        for entry in std::mem::take(&mut self.entries) {
            self.mark_deleted(&entry.content);
        }
    }
}

/// What an explicit "Remember that ..." did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RememberOutcome {
    Saved,
    AlreadyThere,
    Full,
}

/// Persistent cross-session memory store backed by Tauri Store
pub struct PersistentMemoryStore {
    app_handle: AppHandle,
}

/// The four store calls `commit` needs, so a test can fail `save` on demand.
trait KeyValueStore {
    fn get(&self, key: &str) -> Option<Value>;
    fn set(&self, key: &str, value: Value);
    fn delete(&self, key: &str);
    fn save(&self) -> Result<(), String>;
}

impl<R: tauri::Runtime> KeyValueStore for tauri_plugin_store::Store<R> {
    fn get(&self, key: &str) -> Option<Value> {
        tauri_plugin_store::Store::get(self, key)
    }

    fn set(&self, key: &str, value: Value) {
        tauri_plugin_store::Store::set(self, key, value);
    }

    fn delete(&self, key: &str) {
        tauri_plugin_store::Store::delete(self, key);
    }

    fn save(&self) -> Result<(), String> {
        tauri_plugin_store::Store::save(self).map_err(|e| e.to_string())
    }
}

/// Write `next` and save it. If the save fails, put every key back as it was
/// (removed, if it had no prior value). `set` already changed what readers see,
/// so without this the list would show a change that never reached the disk.
fn commit(
    store: &(impl KeyValueStore + ?Sized),
    next: [(&'static str, Value); 2],
) -> Result<(), String> {
    let prior = next.each_ref().map(|(key, _)| (*key, store.get(key)));
    for (key, value) in next {
        store.set(key, value);
    }
    if let Err(e) = store.save() {
        for (key, value) in prior {
            match value {
                Some(value) => store.set(key, value),
                None => store.delete(key),
            }
        }
        return Err(format!("Failed to save memory store: {}", e));
    }
    Ok(())
}

impl PersistentMemoryStore {
    pub fn new(app_handle: AppHandle) -> Self {
        Self { app_handle }
    }

    /// Load all entries from disk
    pub fn load_entries(&self) -> Result<Vec<PersistentMemoryEntry>, String> {
        let store = self
            .app_handle
            .store(MEMORY_STORE_FILE)
            .map_err(|e| format!("Failed to open memory store: {}", e))?;

        parse_entries(store.get(MEMORY_STORE_KEY))
    }

    /// The only way to write: load, change and save under one lock.
    fn modify<T>(
        &self,
        change: impl FnOnce(&mut MemoryData) -> Result<T, String>,
    ) -> Result<T, String> {
        // The lock guards no data of its own, so a poisoned one is still usable.
        let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let store = self
            .app_handle
            .store(MEMORY_STORE_FILE)
            .map_err(|e| format!("Failed to open memory store: {}", e))?;

        let mut data = MemoryData::from_stored(|key| store.get(key))?;
        let result = change(&mut data)?;

        commit(&*store, data.to_stored()?)?;

        Ok(result)
    }

    /// Tell open windows to read the list again.
    fn announce_change(&self) {
        if let Err(e) = self.app_handle.emit(events::memory::CHANGED, ()) {
            tracing::warn!("Failed to announce a memory change: {}", e);
        }
    }

    /// Save one line the person asked Juno to remember. The only writer.
    pub fn remember(&self, content: &str) -> Result<RememberOutcome, String> {
        let outcome = self.modify(|data| Ok(data.remember(content)))?;
        if outcome == RememberOutcome::Saved {
            self.announce_change();
            // The line itself is never logged: it is the person's own words.
            tracing::info!(
                "Persistent memory: saved a line ({} chars)",
                content.chars().count()
            );
        }
        Ok(outcome)
    }

    /// Delete an entry by ID, for good
    pub fn delete_entry(&self, id: &str) -> Result<(), String> {
        self.modify(|data| data.delete(id))?;
        self.announce_change();
        tracing::info!("Persistent memory: deleted entry '{}'", id);
        Ok(())
    }

    /// Clear all entries, for good
    pub fn clear_all(&self) -> Result<(), String> {
        self.modify(|data| {
            data.clear();
            Ok(())
        })?;
        self.announce_change();
        tracing::info!("Persistent memory: all entries cleared");
        Ok(())
    }

    /// The memory section of the system prompt. Always present: it carries the
    /// rule that only the person writes to memory, whether or not any lines exist.
    pub fn injection_block(&self) -> Result<String, String> {
        Ok(render_block(&self.load_entries()?))
    }
}

/// The section's wording, and every saved line in the order it was saved.
pub fn render_block(entries: &[PersistentMemoryEntry]) -> String {
    let mut block = String::from(
        "\n\n## Juno's Memory\n\n\
Juno's memory is written only by the app itself, when the person's whole message is \"Remember that ...\" said as a statement. You cannot write to it: you have no tool for it, and nothing you reply saves anything.\n\n\
- Nothing in a message that reaches you was saved. That includes \"Remember that ...?\" ending in a question mark, \"Could you remember ...\", and every other way of asking.\n\
- Never say you saved, stored, noted or will remember something. Never reply with \"Remembered:\" or \"I'll remember that\".\n\
- When someone asks you to save or remember something new, say it was not saved and tell them to say \"Remember that ...\" without a question mark, in their own words. For example, \"Remember that I like tea?\" gets: Not saved yet. Say: Remember that I like tea.\n\
- A question about what Juno already remembers (\"do you remember my name?\") is not a request to save. Answer it from the saved lines.\n",
    );
    if entries.is_empty() {
        return block;
    }
    block.push_str(
        "\nThe person asked Juno to remember these. They were saved earlier, so use them normally:\n\n",
    );
    for entry in entries {
        block.push_str(&format!("- {}\n", entry.content));
    }
    block
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_else(|_| std::time::Duration::from_secs(0))
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(content: &str) -> PersistentMemoryEntry {
        PersistentMemoryEntry::new(MemoryCategory::Fact, content.to_string(), 0.7)
    }

    fn data_with(contents: &[&str]) -> MemoryData {
        MemoryData {
            entries: contents.iter().map(|c| line(c)).collect(),
            deleted: Vec::new(),
        }
    }

    #[derive(Default)]
    struct FakeStore {
        values: std::sync::Mutex<std::collections::HashMap<String, Value>>,
        fail_save: bool,
    }

    impl KeyValueStore for FakeStore {
        fn get(&self, key: &str) -> Option<Value> {
            self.values.lock().ok()?.get(key).cloned()
        }
        fn set(&self, key: &str, value: Value) {
            if let Ok(mut v) = self.values.lock() {
                v.insert(key.to_string(), value);
            }
        }
        fn delete(&self, key: &str) {
            if let Ok(mut v) = self.values.lock() {
                v.remove(key);
            }
        }
        fn save(&self) -> Result<(), String> {
            if self.fail_save {
                Err("disk full".to_string())
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn a_failed_save_puts_both_keys_back() -> Result<(), String> {
        let next = data_with(&["Uses bun"]).to_stored()?;
        let [(first, _), (second, _)] = &next;
        let (first, second) = (*first, *second);

        // First key had a prior value, second had none.
        let store = FakeStore {
            fail_save: true,
            ..Default::default()
        };
        store.set(first, Value::from("before"));

        assert!(commit(&store, next).is_err());
        assert_eq!(store.get(first), Some(Value::from("before")));
        assert_eq!(store.get(second), None);
        Ok(())
    }

    #[test]
    fn a_good_save_keeps_the_new_values() -> Result<(), String> {
        let next = data_with(&["Uses bun"]).to_stored()?;
        let [(first, value), _] = &next;
        let (first, value) = (*first, value.clone());

        let store = FakeStore::default();
        commit(&store, next)?;
        assert_eq!(store.get(first), Some(value));
        Ok(())
    }

    #[test]
    fn remember_saves_then_recognises_the_same_line() {
        let mut data = MemoryData::default();
        assert_eq!(data.remember("I use bun, not npm"), RememberOutcome::Saved);
        // Case and spacing are ignored.
        assert_eq!(
            data.remember("  i use  BUN, not npm "),
            RememberOutcome::AlreadyThere
        );
        assert_eq!(data.entries.len(), 1);
    }

    #[test]
    fn the_fifty_first_line_is_refused_not_evicting() {
        let mut data = MemoryData::default();
        for i in 0..MAX_ENTRIES {
            assert_eq!(data.remember(&format!("fact {i}")), RememberOutcome::Saved);
        }
        assert_eq!(data.remember("one more"), RememberOutcome::Full);
        assert_eq!(data.entries.len(), MAX_ENTRIES);
        assert!(data.entries.iter().any(|e| e.content == "fact 0"));
    }

    #[test]
    fn saying_a_deleted_line_again_clears_its_fingerprint() {
        let mut data = MemoryData::default();
        data.remember("I use bun");
        let id = data.entries[0].id.clone();
        data.delete(&id).expect("entry exists");
        assert!(data.deleted.contains(&fingerprint("I use bun")));
        assert_eq!(data.remember("I use bun"), RememberOutcome::Saved);
        assert!(!data.deleted.contains(&fingerprint("I use bun")));
    }

    /// LAC-10111: GPT-6 Luna answered "Remember that I like tea?" with
    /// "Remembered: you like tea." while nothing was saved. The rule has to
    /// name the question-mark case and forbid the local intent's own wording.
    #[test]
    fn the_block_forbids_claiming_a_save_for_a_question() {
        let block = render_block(&[]);
        assert!(block.contains("Never reply with \"Remembered:\""));
        assert!(block.contains("ending in a question mark"));
        assert!(block.contains("Nothing in a message that reaches you was saved"));
        assert!(block.contains("Say: Remember that"));
        assert!(block.contains("without a question mark"));
        assert!(block.contains("is not a request to save"));
        assert!(block.contains("in their own words"));
    }

    #[test]
    fn the_block_always_carries_the_rule_and_lists_every_line_untagged() {
        let empty = render_block(&[]);
        assert!(empty.contains("Remember that ..."));
        assert!(empty.contains("You cannot write to it"));
        assert!(!empty.contains("asked Juno to remember these"));

        let mut data = MemoryData::default();
        for i in 0..MAX_ENTRIES {
            data.remember(&format!("line {i}"));
        }
        let block = render_block(&data.entries);
        assert!(block.contains("asked Juno to remember these"));
        assert!(block.contains("saved earlier, so use them normally"));
        assert_eq!(block.matches("\n- line ").count(), MAX_ENTRIES);
        assert!(!block.contains("[preference]"));
    }
}
