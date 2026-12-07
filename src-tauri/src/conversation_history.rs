//! # Conversation history
//!
//! Past conversations survive an app restart so they can be reopened later. A
//! restart always starts a NEW empty chat (the current id is minted fresh in
//! `AppState::new`); the old conversations simply sit on disk until reloaded.
//!
//! Each conversation is one Tauri Store file (`conversation-<id>.json`) holding
//! the full message list, and a tiny index (`conversations-index.json`) holds
//! the lightweight metadata the history list needs, so listing never loads any
//! message bodies. Writes are captured at the single choke point where messages
//! enter the backend (`AdvancedMemoryManager::add_message`) BEFORE the live
//! 200-message prune, so the saved history is complete even when the model's
//! working context is capped. The capture is teed through an unbounded channel
//! into the background task below, which coalesces bursts into a debounced save.

use crate::agent::core::{Message, Role};
use crate::constants::events;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_store::StoreExt;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::Mutex as TokioMutex;

pub(crate) const INDEX_FILE: &str = "conversations-index.json";
const INDEX_KEY: &str = "conversations";
const CONVERSATION_KEY: &str = "conversation";
const VERSION: u32 = 1;
pub(crate) const TITLE_MAX_CHARS: usize = 60;
const SAVE_DEBOUNCE_MS: u64 = 500;

fn conversation_file(id: &str) -> String {
    format!("conversation-{id}.json")
}

/// A new conversation id (also the startup "new chat" id).
pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Lightweight metadata for the history list. No message bodies.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationMeta {
    pub id: String,
    pub title: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub message_count: usize,
}

/// The full persisted form of one conversation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationFile {
    pub version: u32,
    pub id: String,
    pub title: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub messages: Vec<Message>,
}

/// What the person actually said. A saved user message carries the system
/// context block (time, focused app, running apps, location) the model was
/// given, followed by `User Query: <text>`. History shows and titles only the
/// query. The stored message is left whole (the model still gets the context
/// it was given), so old files need no migration.
pub(crate) fn visible_user_text(content: &str) -> &str {
    const MARKER: &str = "\n\nUser Query: ";
    if content.starts_with("Current time: ") {
        if let Some(at) = content.find(MARKER) {
            return &content[at + MARKER.len()..];
        }
    }
    content
}

/// Title from the first non-empty user message, else a placeholder. Uses
/// `chars().take` so a multi-byte title never panics on a byte boundary.
fn derive_title(messages: &[Message]) -> String {
    for m in messages {
        if m.role == Role::User {
            let t: String = visible_user_text(&m.content)
                .trim()
                .chars()
                .take(TITLE_MAX_CHARS)
                .collect();
            if !t.is_empty() {
                return t;
            }
        }
    }
    "New conversation".to_string()
}

fn read_index(app: &AppHandle) -> Vec<ConversationMeta> {
    let Ok(store) = app.store(INDEX_FILE) else {
        return Vec::new();
    };
    store
        .get(INDEX_KEY)
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

fn write_index(app: &AppHandle, index: &[ConversationMeta]) -> Result<(), String> {
    let store = app.store(INDEX_FILE).map_err(|e| e.to_string())?;
    let value = serde_json::to_value(index).map_err(|e| e.to_string())?;
    store.set(INDEX_KEY, value);
    store.save().map_err(|e| e.to_string())
}

fn upsert_index(app: &AppHandle, meta: ConversationMeta) -> Result<(), String> {
    let mut index = read_index(app);
    if let Some(existing) = index.iter_mut().find(|m| m.id == meta.id) {
        *existing = meta;
    } else {
        index.push(meta);
    }
    write_index(app, &index)
}

/// Every saved conversation, newest first. Index read only, no message bodies.
pub fn list(app: &AppHandle) -> Vec<ConversationMeta> {
    let mut index = read_index(app);
    index.sort_by_key(|m| std::cmp::Reverse(m.updated_at));
    index
}

/// The full message list for one conversation, or empty if it does not exist.
pub fn load_messages(app: &AppHandle, id: &str) -> Result<Vec<Message>, String> {
    let store = app
        .store(conversation_file(id))
        .map_err(|e| e.to_string())?;
    match store.get(CONVERSATION_KEY) {
        Some(v) => {
            let file: ConversationFile = serde_json::from_value(v).map_err(|e| e.to_string())?;
            Ok(file.messages)
        }
        None => Ok(Vec::new()),
    }
}

/// Text streamed to the person so far, per streaming message id. Every
/// provider streams through `emit_streaming_text_chunk`, so this is the one
/// place that knows what was shown or spoken when a turn is cut short.
fn streamed() -> &'static StdMutex<HashMap<String, String>> {
    static STREAMED: OnceLock<StdMutex<HashMap<String, String>>> = OnceLock::new();
    STREAMED.get_or_init(|| StdMutex::new(HashMap::new()))
}

/// Remember a streamed chunk (shown text and/or a spoken block).
pub(crate) fn record_streamed(message_id: &str, shown: &str, spoken: Option<&str>) {
    let Ok(mut map) = streamed().lock() else {
        return;
    };
    // Entries are taken by the runner at the end of every step. A caller that
    // never takes (a local intent) must not grow the map without bound.
    if map.len() > 64 && !map.contains_key(message_id) {
        map.clear();
    }
    let entry = map.entry(message_id.to_string()).or_default();
    for piece in [spoken.unwrap_or(""), shown] {
        if piece.trim().is_empty() {
            continue;
        }
        if !entry.is_empty() && !entry.ends_with(char::is_whitespace) {
            entry.push(' ');
        }
        entry.push_str(piece);
    }
}

/// Take (and forget) what was streamed under this id.
pub(crate) fn take_streamed(message_id: &str) -> String {
    streamed()
        .lock()
        .ok()
        .and_then(|mut map| map.remove(message_id))
        .unwrap_or_default()
}

/// The assistant message to keep for a finished turn, or `None` when there is
/// no text. `<TTS>` markers are dropped but the spoken words stay, in order.
/// A turn that was cut short ends in an ellipsis. Compact by construction:
/// text only, no tool calls, no thinking.
pub(crate) fn reply_message(text: &str, interrupted: bool) -> Option<Message> {
    let cleaned = text.replace("<TTS>", "").replace("</TTS>", " ");
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return None;
    }
    let content = if interrupted {
        format!("{cleaned}\u{2026}")
    } else {
        cleaned.to_string()
    };
    Some(Message {
        role: Role::Assistant,
        content,
        tool_calls: None,
        tool_call_id: None,
        name: None,
        images: None,
        success: None,
        stopped: None,
    })
}

fn build_file(
    id: &str,
    messages: &[Message],
    created_at: u64,
    updated_at: u64,
) -> ConversationFile {
    ConversationFile {
        version: VERSION,
        id: id.to_string(),
        title: derive_title(messages),
        created_at,
        updated_at,
        messages: messages.to_vec(),
    }
}

/// Persist a conversation's full message list and refresh its index entry. An
/// empty conversation is never written, so a bare "new chat" leaves no file.
fn save_conversation(app: &AppHandle, id: &str, messages: &[Message]) -> Result<(), String> {
    if messages.is_empty() {
        return Ok(());
    }
    let saved_at = read_index(app)
        .into_iter()
        .find(|m| m.id == id)
        .map(|m| m.created_at);
    let created_at = saved_at.unwrap_or_else(now_secs);
    let updated_at = now_secs();
    let file = build_file(id, messages, created_at, updated_at);
    let title = file.title.clone();
    let store = app
        .store(conversation_file(id))
        .map_err(|e| e.to_string())?;
    store.set(
        CONVERSATION_KEY,
        serde_json::to_value(&file).map_err(|e| e.to_string())?,
    );
    store.save().map_err(|e| e.to_string())?;
    upsert_index(
        app,
        ConversationMeta {
            id: id.to_string(),
            title,
            created_at,
            updated_at,
            message_count: messages.len(),
        },
    )?;
    if saved_at.is_none() {
        crate::drafts::conversation_saved(app, id);
    }
    Ok(())
}

/// Most characters of earlier conversation handed to a provider that starts
/// from nothing. The newest turns win. Also keeps a one-shot CLI spawn, which
/// carries the query on argv, well under the OS limit.
const EARLIER_TURNS_MAX_CHARS: usize = 60_000;

/// Largest chat export Juno loads. Everything in it is saved and then sent to
/// the model, pictures included.
const IMPORT_MAX_BYTES: usize = 20 * 1024 * 1024;

/// Pictures every vision API accepts. Another type would be refused on this
/// turn and on every later one, since the message stays in the conversation.
fn is_sendable_image(url: &str) -> bool {
    ["png", "jpeg", "gif", "webp"]
        .iter()
        .any(|kind| url.starts_with(&format!("data:image/{kind};base64,")))
}

/// Most pictures an import keeps, newest first. Providers limit how many one
/// request may carry, and every later turn sends them all again.
const IMPORT_MAX_IMAGES: usize = 20;

/// Drop all but the newest [`IMPORT_MAX_IMAGES`] pictures.
fn keep_newest_images(messages: &mut [Message]) {
    let mut room = IMPORT_MAX_IMAGES;
    for message in messages.iter_mut().rev() {
        let Some(images) = message.images.as_mut() else {
            continue;
        };
        let extra = images.len().saturating_sub(room);
        images.drain(..extra);
        room -= images.len();
        if images.is_empty() {
            message.images = None;
        }
    }
}

/// The parts of a chat export Juno reads back.
#[derive(Deserialize)]
struct ChatExport {
    conversation: Vec<ExportedMessage>,
}

#[derive(Deserialize)]
struct ExportedMessage {
    role: ExportedRole,
    /// Required of what the person and the assistant said. The rows that are
    /// not imported are not held to it.
    #[serde(default)]
    content: Option<String>,
    /// Not kept, since a saved message has no time of its own. Declared so
    /// that a value which is not a number marks the file as damaged.
    #[serde(default, rename = "timestamp")]
    _timestamp: Option<f64>,
    #[serde(default)]
    images: Option<Vec<String>>,
    /// Guidance the app wrote about itself, not part of the conversation.
    #[serde(default)]
    notice: bool,
}

/// Every role the chat window can write into an export.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ExportedRole {
    User,
    Assistant,
    System,
    ToolCallRequest,
    ToolCallResult,
    Thinking,
}

/// Turn an exported chat file into messages the model can be given.
///
/// Only what the person and the assistant said comes across. Tool calls are
/// left out on purpose: a file cannot vouch that a tool ran or what it
/// returned, and providers reject a replayed call that lacks its original
/// result and thinking blocks.
pub fn parse_chat_export(json: &str) -> Result<Vec<Message>, String> {
    if json.len() > IMPORT_MAX_BYTES {
        return Err("That chat export is too large to import (limit 20 MB)".to_string());
    }
    if json.trim().is_empty() {
        return Err("That file is empty".to_string());
    }
    // One bad message refuses the whole file: loading the rest would quietly
    // give the model a different conversation from the one that was saved.
    let export: ChatExport = serde_json::from_str(json).map_err(|e| {
        log::warn!("[History] import refused: {e}");
        format!(
            "That file is not a Juno chat export, or it is damaged (line {})",
            e.line()
        )
    })?;
    let damaged = export.conversation.iter().position(|m| {
        matches!(m.role, ExportedRole::User | ExportedRole::Assistant) && m.content.is_none()
    });
    if let Some(index) = damaged {
        return Err(format!(
            "That chat export is damaged: message {} has no text",
            index + 1
        ));
    }
    let said = export
        .conversation
        .into_iter()
        .filter(|m| !m.notice)
        .filter_map(|m| match m.role {
            ExportedRole::User => {
                let mut images = m.images.unwrap_or_default();
                images.retain(|url| is_sendable_image(url));
                let images = (!images.is_empty()).then_some(images);
                let content = m.content.unwrap_or_default();
                if content.trim().is_empty() && images.is_none() {
                    return None;
                }
                let mut message = Message::new(Role::User, content);
                message.images = images;
                Some(message)
            }
            ExportedRole::Assistant => reply_message(&m.content.unwrap_or_default(), false),
            ExportedRole::System
            | ExportedRole::ToolCallRequest
            | ExportedRole::ToolCallResult
            | ExportedRole::Thinking => None,
        });
    // Dropping tool rows leaves one reply in several pieces. Providers expect
    // the two sides to take turns, so the pieces are joined.
    let mut messages: Vec<Message> = Vec::new();
    for next in said {
        match messages.last_mut() {
            Some(last) if last.role == next.role => {
                if !last.content.is_empty() && !next.content.is_empty() {
                    last.content.push_str("\n\n");
                }
                last.content.push_str(&next.content);
                if let Some(images) = next.images {
                    last.images.get_or_insert_with(Vec::new).extend(images);
                }
            }
            _ => messages.push(next),
        }
    }
    keep_newest_images(&mut messages);
    // A message that was only a picture may have just lost it.
    messages.retain(|m| !m.content.trim().is_empty() || m.images.is_some());
    if messages.is_empty() {
        return Err("That chat export has no messages in it".to_string());
    }
    Ok(messages)
}

/// `messages` as a chat export file, the shape [`parse_chat_export`] reads.
/// System messages stay behind: they are Juno's, not the conversation.
pub fn chat_export_json(messages: &[Message]) -> Result<String, String> {
    let mut conversation = Vec::new();
    for message in messages.iter().filter(|m| m.role != Role::System) {
        for mut shown in to_ui_messages(std::slice::from_ref(message)) {
            if let (Role::User, Some(images)) = (&message.role, &message.images) {
                shown["images"] = serde_json::json!(images);
            }
            conversation.push(shown);
        }
    }
    serde_json::to_string_pretty(&serde_json::json!({
        "version": "1.0",
        "exported_at": chrono::Utc::now().to_rfc3339(),
        "metadata": { "total_messages": conversation.len(), "export_type": "filtered" },
        "conversation": conversation,
    }))
    .map_err(|e| e.to_string())
}

/// Save `messages` as a new conversation and return its id.
pub fn create(app: &AppHandle, messages: &[Message]) -> Result<String, String> {
    let id = new_id();
    save_conversation(app, &id, messages)?;
    Ok(id)
}

/// `query`, preceded by what was said before it.
///
/// For the CLI providers, which are sent one message and keep the rest in
/// their own session. A session that is just starting (an imported chat, one
/// reopened after a restart) has nothing, so the earlier turns go with the
/// first message. With no earlier turns the query comes back unchanged.
pub(crate) fn with_earlier_turns(messages: &[Message], query: &str) -> String {
    let Some(latest) = messages.iter().rposition(|m| m.role == Role::User) else {
        return query.to_string();
    };
    let mut room = EARLIER_TURNS_MAX_CHARS;
    let mut turns: Vec<String> = Vec::new();
    for message in messages[..latest].iter().rev() {
        let (speaker, text) = match message.role {
            Role::User => ("User", visible_user_text(&message.content)),
            Role::Assistant => ("Assistant", message.content.as_str()),
            Role::System | Role::Tool => continue,
        };
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        // The turn that no longer fits keeps its beginning.
        let turn: String = format!("{speaker}: {text}").chars().take(room).collect();
        room -= turn.chars().count();
        turns.push(turn);
        if room == 0 {
            break;
        }
    }
    if turns.is_empty() {
        return query.to_string();
    }
    turns.reverse();
    format!(
        "Earlier in this conversation:\n\n{}\n\nEnd of the earlier conversation. \
         Reply to this new message:\n\n{query}",
        turns.join("\n\n")
    )
}

/// Append one message to a conversation that is not the live one, straight
/// to its file. For a turn Claude ran on its own in a conversation the person
/// has since moved away from (`claude_cli_own_turn`). The live conversation
/// goes through the memory manager instead, like every other message.
pub fn append_message(app: &AppHandle, id: &str, message: Message) -> Result<(), String> {
    let mut messages = load_messages(app, id)?;
    messages.push(message);
    save_conversation(app, id, &messages)
}

/// Remove a conversation from the index and delete its store file. Emptying the
/// cached store before removing the file stops the plugin from resurrecting it
/// with stale content on the next auto-save.
pub fn delete(app: &AppHandle, id: &str) -> Result<(), String> {
    let mut index = read_index(app);
    index.retain(|m| m.id != id);
    write_index(app, &index)?;
    if let Ok(store) = app.store(conversation_file(id)) {
        store.clear();
        let _ = store.save();
    }
    if let Ok(dir) = app.path().app_data_dir() {
        let _ = std::fs::remove_file(dir.join(conversation_file(id)));
    }
    Ok(())
}

/// Map the backend conversation to the frontend `ChatMessage[]` shape so a
/// reloaded conversation drops straight into the UI. The backend keeps only
/// role/content/tool-calls, so a reload shows text, tool calls and results, but
/// not thinking blocks or per-tool screenshots (those are frontend-only).
///
/// Steps are left as stored: a request with no result stays open. Use
/// [`to_ui_messages_for`] when the conversation is not running.
pub fn to_ui_messages(messages: &[Message]) -> Vec<serde_json::Value> {
    to_ui_messages_for(messages, false)
}

/// [`to_ui_messages`], optionally closing the steps nobody will ever answer.
///
/// Every request gets exactly one terminal result, and Rust guarantees it
/// (LAC-9644). The one case the live emitters cannot cover is Juno itself
/// quitting or crashing mid-step. So when the conversation is **not running**
/// (`close_open_steps`), a stored request with no matching result loads with a
/// `stopped` result materialized right after it, before the rows reach the
/// page. A running conversation is left alone: its open step is genuinely open.
///
/// **Recomputed on every load, never persisted.** The synthetic `stopped` row
/// is not written to the store, so a real result that reaches the store later
/// replaces it on the next load: the store stays the truth, and there is no
/// window where a "registry says not running" check races a resume that is
/// still starting. "Running" is the backend turn registry, the flag
/// `handle_agent_execution_state_transition` writes together with `agent-active`
/// (`AppState::is_agent_executing`), never a UI flag; it is set when a turn
/// starts, so a resume that is starting already counts as running.
pub fn to_ui_messages_for(messages: &[Message], close_open_steps: bool) -> Vec<serde_json::Value> {
    let answered: std::collections::HashSet<&str> = messages
        .iter()
        .filter(|m| matches!(m.role, Role::Tool))
        .filter_map(|m| m.tool_call_id.as_deref())
        .collect();
    let mut out = Vec::new();
    for m in messages {
        match m.role {
            Role::User => out.push(
                serde_json::json!({ "role": "user", "content": visible_user_text(&m.content) }),
            ),
            Role::System => out.push(serde_json::json!({ "role": "system", "content": m.content })),
            Role::Assistant => {
                if !m.content.trim().is_empty() {
                    out.push(serde_json::json!({ "role": "assistant", "content": m.content }));
                }
                if let Some(tool_calls) = &m.tool_calls {
                    for call in tool_calls {
                        out.push(serde_json::json!({
                            "role": "tool_call_request",
                            "content": "",
                            "tool_name": call.name,
                            "tool_args": call.input,
                            "tool_id": call.id,
                            "tool_use_id": call.id,
                            "title": crate::agent::tool_title::step_title(&call.name, &call.input),
                        }));
                        if close_open_steps && !answered.contains(call.id.as_str()) {
                            out.push(serde_json::json!({
                                "role": "tool_call_result",
                                "content": "",
                                "tool_name": call.name,
                                "tool_output": { "stopped": true },
                                "tool_id": call.id,
                                "tool_use_id": call.id,
                                "success": false,
                                "stopped": true,
                            }));
                        }
                    }
                }
            }
            Role::Tool => {
                let mut row = serde_json::json!({
                    "role": "tool_call_result",
                    "content": m.content,
                    "tool_name": m.name,
                    "tool_output": m.content,
                    "tool_id": m.tool_call_id,
                    "tool_use_id": m.tool_call_id,
                });
                // Carried only when stored. A legacy row has neither field and
                // loads without them, so the page draws it neutral (LAC-9645).
                if let Some(success) = m.success {
                    row["success"] = serde_json::json!(success);
                }
                if let Some(stopped) = m.stopped {
                    row["stopped"] = serde_json::json!(stopped);
                }
                out.push(row);
            }
        }
    }
    out
}

/// Emit the reloaded conversation to the frontend so it repopulates the chat.
///
/// `agent_running`: a turn is in flight, so an unanswered step is still open.
/// Otherwise it is closed as `stopped` on the way out (see [`to_ui_messages_for`]).
pub fn emit_loaded(
    app: &AppHandle,
    messages: &[Message],
    agent_running: bool,
) -> Result<(), String> {
    emit_loaded_at(app, messages, agent_running, None)
}

/// Whether a UI row is something a person said or Juno answered (the rows a
/// search can match), as opposed to a tool step.
pub(crate) fn is_spoken_row(row: &serde_json::Value) -> bool {
    matches!(
        row.get("role").and_then(|r| r.as_str()),
        Some("user") | Some("assistant")
    )
}

/// Row index (in the payload sent to the chat, which indexes its conversation
/// array 1:1 and puts it in `data-message-index`) of the `n`th user or
/// assistant row.
pub(crate) fn focus_row_index(rows: &[serde_json::Value], n: usize) -> Option<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| is_spoken_row(row))
        .nth(n)
        .map(|(i, _)| i)
}

/// Same, and ask the chat to bring one message into view (a search hit's match).
/// `focus_ordinal` counts user and assistant rows only, which does not move when
/// `to_ui_messages_for` adds "stopped" rows; it is resolved to a row of the
/// payload actually sent, so the chat scrolls to the right one either way.
pub fn emit_loaded_at(
    app: &AppHandle,
    messages: &[Message],
    agent_running: bool,
    focus_ordinal: Option<usize>,
) -> Result<(), String> {
    let rows = to_ui_messages_for(messages, !agent_running);
    let focus_index = focus_ordinal.and_then(|n| focus_row_index(&rows, n));
    app.emit(
        events::messages::CONVERSATION_LOADED,
        serde_json::json!({ "messages": rows, "focus_index": focus_index }),
    )
    .map_err(|e| e.to_string())
}

/// Own the message stream and persist it. Each message carries no id, so the
/// task reads the current conversation id when the message arrives (a single
/// conversation is ever active, so there is no interleaving). When the id
/// changes, the previous conversation is flushed and the new one is seeded from
/// its file, so appending after a reload keeps the loaded history intact rather
/// than overwriting it with just the new turn.
pub fn spawn_persist_task(
    app: AppHandle,
    current_id: Arc<TokioMutex<String>>,
    mut rx: UnboundedReceiver<Message>,
) {
    tauri::async_runtime::spawn(async move {
        let mut accum: Option<(String, Vec<Message>)> = None;
        let mut dirty = false;
        loop {
            tokio::select! {
                maybe = rx.recv() => {
                    match maybe {
                        Some(message) => {
                            let id = current_id.lock().await.clone();
                            let switched = accum.as_ref().map(|(aid, _)| aid != &id).unwrap_or(true);
                            if switched {
                                if dirty {
                                    if let Some((aid, msgs)) = &accum {
                                        if let Err(e) = save_conversation(&app, aid, msgs) {
                                            log::warn!("[History] flush on switch failed: {e}");
                                        }
                                    }
                                }
                                let seed = load_messages(&app, &id).unwrap_or_default();
                                accum = Some((id.clone(), seed));
                            }
                            if let Some((_, msgs)) = accum.as_mut() {
                                msgs.push(message);
                            }
                            dirty = true;
                        }
                        None => {
                            if dirty {
                                if let Some((aid, msgs)) = &accum {
                                    let _ = save_conversation(&app, aid, msgs);
                                }
                            }
                            break;
                        }
                    }
                }
                _ = tokio::time::sleep(Duration::from_millis(SAVE_DEBOUNCE_MS)), if dirty => {
                    let saved = match &accum {
                        Some((aid, msgs)) => match save_conversation(&app, aid, msgs) {
                            Ok(()) => true,
                            Err(e) => {
                                log::warn!("[History] debounced save failed: {e}");
                                false
                            }
                        },
                        None => false,
                    };
                    if saved {
                        // The file is now the whole truth, so the next message
                        // reseeds from it. A message appended to the file in
                        // the meantime (`append_message`) is then kept rather
                        // than overwritten by this stale copy.
                        accum = None;
                    }
                    dirty = false;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::core::ToolCall;

    fn msg(role: Role, content: &str) -> Message {
        Message {
            role,
            content: content.to_string(),
            tool_calls: None,
            tool_call_id: None,
            name: None,
            images: None,
            success: None,
            stopped: None,
        }
    }

    #[test]
    fn an_export_comes_back_as_what_was_said() {
        let json = r#"{"version":"1.0","conversation":[
            {"role":"user","content":"my cat is Miso","timestamp":1},
            {"role":"assistant","content":"Welcome to Juno","notice":true},
            {"role":"tool_call_request","content":"","tool_name":"bash"},
            {"role":"tool_call_result","content":"done"},
            {"role":"thinking","content":"hmm"},
            {"role":"assistant","content":"<TTS>Noted.</TTS>"},
            {"role":"user","content":"  "}
        ]}"#;
        let said: Vec<(Role, String)> = parse_chat_export(json)
            .unwrap()
            .into_iter()
            .map(|m| (m.role, m.content))
            .collect();
        assert_eq!(
            said,
            vec![
                (Role::User, "my cat is Miso".to_string()),
                (Role::Assistant, "Noted.".to_string()),
            ]
        );
    }

    #[test]
    fn an_export_can_be_imported_again() {
        let mut asked = msg(
            Role::User,
            "Current time: noon\n\nUser Query: what is this?",
        );
        asked.images = Some(vec!["data:image/png;base64,AA==".to_string()]);
        let messages = [
            msg(Role::System, "be brief"),
            asked,
            msg(Role::Assistant, "A cat."),
            // Written to the file, and must not make import refuse it.
            msg(Role::Tool, "done"),
        ];
        let json = chat_export_json(&messages).unwrap();
        assert!(!json.contains("be brief"));
        assert!(!json.contains("Current time"));
        let back = parse_chat_export(&json).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].content, "what is this?");
        assert_eq!(back[0].images.as_ref().map(Vec::len), Some(1));
        assert_eq!(back[1].content, "A cat.");
    }

    #[test]
    fn an_exported_picture_stays_on_its_message() {
        let json = r#"{"conversation":[
            {"role":"user","content":"","images":["data:image/png;base64,AA=="]}
        ]}"#;
        let messages = parse_chat_export(json).unwrap();
        assert_eq!(messages[0].images.as_ref().map(Vec::len), Some(1));
    }

    #[test]
    fn only_the_newest_pictures_are_kept() {
        let picture = |n: usize| format!("data:image/png;base64,{n}");
        let turns: Vec<String> = (0..IMPORT_MAX_IMAGES + 2)
            .map(|n| {
                format!(
                    r#"{{"role":"user","content":"q{n}","images":["{}"]}},{{"role":"assistant","content":"a"}}"#,
                    picture(n)
                )
            })
            .collect();
        let json = format!(r#"{{"conversation":[{}]}}"#, turns.join(","));
        let kept: Vec<String> = parse_chat_export(&json)
            .unwrap()
            .into_iter()
            .filter_map(|m| m.images)
            .flatten()
            .collect();
        assert_eq!(kept.len(), IMPORT_MAX_IMAGES);
        assert_eq!(kept.first(), Some(&picture(2)));
    }

    #[test]
    fn a_tool_row_without_text_does_not_refuse_the_file() {
        let json = r#"{"conversation":[
            {"role":"user","content":"hi"},
            {"role":"tool_call_result"}
        ]}"#;
        assert_eq!(parse_chat_export(json).unwrap().len(), 1);
    }

    #[test]
    fn a_picture_the_model_would_refuse_is_dropped() {
        let json = r#"{"conversation":[{"role":"user","content":"see","images":[
            "data:image/svg+xml;base64,AA==","https://example.com/a.png"
        ]}]}"#;
        assert_eq!(parse_chat_export(json).unwrap()[0].images, None);
    }

    #[test]
    fn a_reply_split_by_a_tool_call_is_one_message() {
        let json = r#"{"conversation":[
            {"role":"user","content":"look"},
            {"role":"assistant","content":"Looking."},
            {"role":"tool_call_request","content":""},
            {"role":"assistant","content":"Found it."}
        ]}"#;
        let messages = parse_chat_export(json).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].content, "Looking.\n\nFound it.");
    }

    #[test]
    fn an_oversized_file_is_refused() {
        let json = " ".repeat(IMPORT_MAX_BYTES + 1);
        assert!(parse_chat_export(&json).unwrap_err().contains("too large"));
    }

    #[test]
    fn an_empty_file_is_refused_with_a_reason() {
        for json in ["", " \n"] {
            assert_eq!(parse_chat_export(json).unwrap_err(), "That file is empty");
        }
    }

    #[test]
    fn one_bad_message_refuses_the_file() {
        for bad in [
            r#"{"content":"no role"}"#,
            r#"{"role":"wizard","content":"hi"}"#,
            r#"{"role":"user"}"#,
            r#"{"role":"user","content":7}"#,
            r#"{"role":"user","content":"hi","timestamp":"noon"}"#,
        ] {
            let json = format!(r#"{{"conversation":[{{"role":"user","content":"fine"}},{bad}]}}"#);
            assert!(parse_chat_export(&json).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_file_with_nothing_to_load_is_refused() {
        assert!(parse_chat_export("not json").is_err());
        assert!(parse_chat_export(r#"{"messages":[]}"#).is_err());
        assert!(parse_chat_export(r#"{"conversation":[]}"#).is_err());
    }

    #[test]
    fn a_first_message_is_sent_as_is() {
        assert_eq!(with_earlier_turns(&[msg(Role::User, "hi")], "hi"), "hi");
    }

    #[test]
    fn a_fresh_session_is_told_what_was_said() {
        let messages = [
            msg(
                Role::User,
                "Current time: noon\n\nUser Query: my cat is Miso",
            ),
            msg(Role::Assistant, "Noted."),
            msg(Role::User, "what is my cat called?"),
        ];
        let sent = with_earlier_turns(&messages, "what is my cat called?");
        assert!(sent.contains("User: my cat is Miso\n\nAssistant: Noted."));
        assert!(!sent.contains("Current time"));
        assert!(sent.ends_with("what is my cat called?"));
        assert_eq!(sent.matches("what is my cat called?").count(), 1);
    }

    #[test]
    fn a_long_history_keeps_the_newest_turns() {
        let old = "é".repeat(EARLIER_TURNS_MAX_CHARS);
        let messages = [
            msg(Role::User, &old),
            msg(Role::Assistant, "the newest reply"),
            msg(Role::User, "next"),
        ];
        let sent = with_earlier_turns(&messages, "next");
        assert!(sent.contains("the newest reply"));
        assert!(sent.chars().count() < EARLIER_TURNS_MAX_CHARS + 200);
    }

    #[test]
    fn title_uses_first_user_message() {
        let messages = vec![
            msg(Role::System, "boot"),
            msg(Role::User, "Rename my files"),
            msg(Role::Assistant, "sure"),
        ];
        assert_eq!(derive_title(&messages), "Rename my files");
    }

    #[test]
    fn title_placeholder_when_no_user_message() {
        assert_eq!(
            derive_title(&[msg(Role::Assistant, "hi")]),
            "New conversation"
        );
        assert_eq!(derive_title(&[]), "New conversation");
    }

    #[test]
    fn title_truncates_on_char_boundary() {
        let long = "é".repeat(100); // multi-byte; byte-slicing would panic
        let title = derive_title(&[msg(Role::User, &long)]);
        assert_eq!(title.chars().count(), TITLE_MAX_CHARS);
    }

    #[test]
    fn ui_mapping_folds_roles_and_expands_tool_calls() {
        let mut assistant = msg(Role::Assistant, "let me look");
        assistant.tool_calls = Some(vec![ToolCall {
            id: "call_1".to_string(),
            name: "screenshot".to_string(),
            input: serde_json::json!({ "region": "full" }),
        }]);
        let mut tool = msg(Role::Tool, "done");
        tool.tool_call_id = Some("call_1".to_string());
        tool.name = Some("screenshot".to_string());

        let ui = to_ui_messages(&[msg(Role::User, "hi"), assistant, tool]);

        let roles: Vec<&str> = ui.iter().filter_map(|m| m["role"].as_str()).collect();
        assert_eq!(
            roles,
            vec!["user", "assistant", "tool_call_request", "tool_call_result"]
        );
        assert_eq!(ui[2]["tool_name"], "screenshot");
        assert_eq!(ui[2]["tool_id"], "call_1");
        assert_eq!(ui[3]["role"], "tool_call_result");
    }

    #[test]
    fn ui_mapping_skips_empty_assistant_text_but_keeps_tool_call() {
        let mut assistant = msg(Role::Assistant, "   ");
        assistant.tool_calls = Some(vec![ToolCall {
            id: "c".to_string(),
            name: "click".to_string(),
            input: serde_json::json!({}),
        }]);
        let ui = to_ui_messages(&[assistant]);
        let roles: Vec<&str> = ui.iter().filter_map(|m| m["role"].as_str()).collect();
        assert_eq!(roles, vec!["tool_call_request"]);
    }

    #[test]
    fn visible_text_drops_context_block() {
        let raw = "Current time: 9am\nPlatform: macOS\n\nUser Query: open Notes";
        assert_eq!(visible_user_text(raw), "open Notes");
        assert_eq!(visible_user_text("plain question"), "plain question");
        // A query that mentions the marker is not cut when there is no context.
        let odd = "say\n\nUser Query: hi";
        assert_eq!(visible_user_text(odd), odd);
        assert_eq!(derive_title(&[msg(Role::User, raw)]), "open Notes");
        let ui = to_ui_messages(&[msg(Role::User, raw)]);
        assert_eq!(ui[0]["content"], "open Notes");
    }

    #[test]
    fn a_turn_saves_both_sides() {
        let reply = reply_message("<TTS>It is 4pm.</TTS>\n\nSet by your clock.", false).unwrap();
        assert_eq!(reply.role, Role::Assistant);
        assert!(reply.content.starts_with("It is 4pm."));
        assert!(!reply.content.contains("TTS"));
        assert!(reply.tool_calls.is_none());
        let file = build_file("c1", &[msg(Role::User, "what time is it"), reply], 1, 2);
        let back: ConversationFile =
            serde_json::from_value(serde_json::to_value(&file).unwrap()).unwrap();
        assert_eq!(back.messages.len(), 2);
        assert_eq!(back.messages[1].role, Role::Assistant);
        let ui = to_ui_messages(&back.messages);
        assert_eq!(ui[1]["role"], "assistant");
    }

    #[test]
    fn empty_reply_is_not_saved() {
        assert!(reply_message("  <TTS></TTS> ", false).is_none());
    }

    #[test]
    fn a_cancelled_turn_keeps_what_was_streamed() {
        record_streamed("cancel-test", "", Some("Opening Notes."));
        record_streamed("cancel-test", "Looking for", None);
        let partial = take_streamed("cancel-test");
        assert_eq!(partial, "Opening Notes. Looking for");
        assert_eq!(take_streamed("cancel-test"), "");
        let kept = reply_message(&partial, true).unwrap();
        assert!(kept.content.ends_with('\u{2026}'));
        assert!(reply_message("", true).is_none());
    }

    #[test]
    fn old_file_without_replies_still_loads() {
        let old = serde_json::json!({
            "version": 1,
            "id": "old",
            "title": "Current time: 9am",
            "created_at": 1,
            "updated_at": 2,
            "messages": [
                { "role": "User", "content": "Current time: 9am\n\nUser Query: hi" }
            ]
        });
        let file: ConversationFile = serde_json::from_value(old).unwrap();
        assert_eq!(file.messages.len(), 1);
        let ui = to_ui_messages(&file.messages);
        assert_eq!(ui.len(), 1);
        assert_eq!(ui[0]["content"], "hi");
    }

    #[test]
    fn a_stored_request_with_no_result_loads_as_stopped_when_nothing_is_running() {
        let mut assistant = msg(Role::Assistant, "");
        assistant.tool_calls = Some(vec![
            crate::agent::core::ToolCall {
                id: "t1".into(),
                name: "Bash".into(),
                input: serde_json::json!({"command": "git status"}),
            },
            crate::agent::core::ToolCall {
                id: "t2".into(),
                name: "Read".into(),
                input: serde_json::json!({"file_path": "/a/b.rs"}),
            },
        ]);
        let mut answered = msg(Role::Tool, "clean");
        answered.tool_call_id = Some("t1".into());
        answered.name = Some("Bash".into());
        let history = [msg(Role::User, "hi"), assistant, answered];

        // Not running: t2 never got a result, so one is materialized for it.
        let ui = to_ui_messages_for(&history, true);
        let results: Vec<_> = ui
            .iter()
            .filter(|row| row["role"] == "tool_call_result")
            .collect();
        assert_eq!(results.len(), 2, "one result per request: {ui:?}");
        let stopped = results
            .iter()
            .find(|row| row["tool_use_id"] == "t2")
            .expect("t2 closed");
        assert_eq!(stopped["stopped"], true);
        assert_eq!(stopped["success"], false);
        let answered_row = results
            .iter()
            .find(|row| row["tool_use_id"] == "t1")
            .expect("t1 kept");
        assert!(
            answered_row.get("stopped").is_none(),
            "a real result stays real"
        );
        // Requests carry the shared title.
        let request = ui
            .iter()
            .find(|row| row["tool_use_id"] == "t1" && row["role"] == "tool_call_request")
            .expect("request row");
        assert_eq!(request["title"], "Running `git status`");

        // Running: the open step is genuinely open, so it is left alone.
        let live = to_ui_messages_for(&history, false);
        assert_eq!(
            live.iter()
                .filter(|row| row["role"] == "tool_call_result")
                .count(),
            1
        );
    }

    /// The store's own write and read path (`save_conversation` /
    /// `load_messages`), minus the Tauri store handle.
    fn through_the_store(messages: &[Message]) -> Vec<Message> {
        let file = build_file("c", messages, 1, 2);
        let value = serde_json::to_value(&file).expect("serialize");
        let back: ConversationFile = serde_json::from_value(value).expect("deserialize");
        back.messages
    }

    fn tool_row(id: &str, success: Option<bool>, stopped: Option<bool>) -> Message {
        let mut m = msg(Role::Tool, "out");
        m.tool_call_id = Some(id.to_string());
        m.name = Some("bash".to_string());
        m.success = success;
        m.stopped = stopped;
        m
    }

    #[test]
    fn focus_ordinal_lands_on_the_same_row_when_stopped_rows_are_added() {
        // The loader inserts a "stopped" result for the unanswered call, which
        // shifts every later row; the ordinal must still find the right one.
        let mut asst = msg(Role::Assistant, "clicking");
        asst.tool_calls = Some(vec![ToolCall {
            id: "c".to_string(),
            name: "click".to_string(),
            input: serde_json::json!({}),
        }]);
        let messages = [
            msg(Role::User, "first"),
            asst,
            msg(Role::User, "second"),
            msg(Role::Assistant, "done"),
        ];
        let rows = to_ui_messages_for(&messages, true);
        let at = |n: usize| focus_row_index(&rows, n).map(|i| rows[i]["content"].clone());
        assert_eq!(at(0), Some(serde_json::json!("first")));
        assert_eq!(at(1), Some(serde_json::json!("clicking")));
        assert_eq!(at(2), Some(serde_json::json!("second")));
        assert_eq!(at(3), Some(serde_json::json!("done")));
        assert_eq!(focus_row_index(&rows, 4), None);
        // A shift really happened: ordinal 2 is not row 2.
        assert_ne!(focus_row_index(&rows, 2), Some(2));
    }

    #[test]
    fn a_failed_and_a_stopped_step_keep_their_outcome_across_a_reload() {
        let loaded = through_the_store(&[
            tool_row("ok", Some(true), Some(false)),
            tool_row("bad", Some(false), Some(false)),
            tool_row("esc", Some(false), Some(true)),
        ]);
        let ui = to_ui_messages(&loaded);
        let by = |id: &str| {
            ui.iter()
                .find(|r| r["tool_use_id"] == id)
                .cloned()
                .expect("row")
        };
        assert_eq!(by("ok")["success"], true);
        assert_eq!(by("bad")["success"], false);
        assert_eq!(by("bad")["stopped"], false);
        assert_eq!(by("esc")["success"], false);
        assert_eq!(by("esc")["stopped"], true);
    }

    #[test]
    fn a_row_stored_before_the_fields_existed_loads_without_them() {
        // Exactly what an older build wrote: no `success`, no `stopped`.
        let legacy = serde_json::json!({
            "version": 1, "id": "c", "title": "t", "created_at": 1, "updated_at": 2,
            "messages": [{
                "role": "Tool", "content": "out",
                "tool_call_id": "old", "name": "bash"
            }]
        });
        let file: ConversationFile = serde_json::from_value(legacy).expect("legacy row loads");
        assert_eq!(file.messages[0].success, None);
        assert_eq!(file.messages[0].stopped, None);
        let ui = to_ui_messages(&file.messages);
        let row = ui[0].as_object().expect("object");
        assert!(!row.contains_key("success"), "absent, not backfilled true");
        assert!(!row.contains_key("stopped"));
        // And a rewrite does not invent them either.
        let rewritten = through_the_store(&file.messages);
        assert_eq!(rewritten[0].success, None);
        assert_eq!(rewritten[0].stopped, None);
    }
}
