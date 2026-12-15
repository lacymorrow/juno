//! # Conversation history commands
//!
//! List, load, delete past conversations and start a new one. The store itself
//! lives in `crate::conversation_history`; these commands wire it to the live
//! `AppState` (the active conversation id + the in-memory manager) and the UI.

use tauri::{AppHandle, State};

use crate::agent::providers::claude_cli_own_turn;
use crate::conversation_history::{self, ConversationMeta};
use crate::conversation_search;
use crate::conversation_seen::{self, Seen};
use crate::platform::file_panels;
use crate::state::AppState;

/// Every saved conversation, newest first (metadata only, no message bodies).
#[tauri::command]
pub async fn list_conversations(app_handle: AppHandle) -> Result<Vec<ConversationMeta>, String> {
    // Fill the search cache while the person looks at the list.
    conversation_search::warm(&app_handle);
    Ok(conversation_history::list(&app_handle))
}

/// Conversations whose title or message text contains `query`, newest first,
/// each with the matching line. An empty query returns nothing: the caller
/// shows the normal list. Reads a cache keyed by `updated_at`, not 500 files.
#[tauri::command]
pub async fn search_conversations(
    app_handle: AppHandle,
    query: String,
) -> Result<Vec<conversation_search::SearchHit>, String> {
    tokio::task::spawn_blocking(move || conversation_search::search(&app_handle, &query))
        .await
        .map_err(|e| e.to_string())
}

/// The active conversation's id, so the history list can highlight it.
#[tauri::command]
pub async fn get_current_conversation_id(state: State<'_, AppState>) -> Result<String, String> {
    Ok(state.current_conversation_id.lock().await.clone())
}

/// The person is leaving the conversation: remember how much of it they saw.
/// Fails silently by design; a lost mark is one missing "New" line.
#[tauri::command]
pub async fn conversation_seen_commit(
    state: State<'_, AppState>,
    count: usize,
    tail_chars: usize,
) -> Result<(), String> {
    let id = state.current_conversation_id.lock().await.clone();
    conversation_seen::commit(&id, Seen { count, tail_chars });
    Ok(())
}

/// The person is back: the index of the first message they have not seen, if
/// any. `count` and `tail_chars` describe the conversation as it is now.
#[tauri::command]
pub async fn conversation_unseen_since(
    state: State<'_, AppState>,
    count: usize,
    tail_chars: usize,
) -> Result<Option<usize>, String> {
    let id = state.current_conversation_id.lock().await.clone();
    Ok(conversation_seen::unseen_since(
        &id,
        Seen { count, tail_chars },
    ))
}

/// Load a past conversation into the live chat: replace the backend messages,
/// make it the active conversation, and emit `conversation-loaded` so the UI
/// repopulates. Replacing the messages does not re-save the file.
#[tauri::command]
pub async fn load_conversation(
    app_handle: AppHandle,
    state: State<'_, AppState>,
    id: String,
    message_index: Option<usize>,
) -> Result<(), String> {
    load_into_live(&app_handle, &state, id, message_index).await
}

/// The error `ensure_live` returns for a conversation that was deleted. The
/// setup card matches it to say so; keep it in step with `agent-actions.tsx`.
pub(crate) const CONVERSATION_GONE: &str = "conversation_gone";

/// Make `id` the conversation on screen, unless it already is. For a message
/// that must land in a particular conversation (LAC-9837): the caller sends
/// only if this returns `Ok`.
pub(crate) async fn ensure_live(
    app_handle: &AppHandle,
    state: &AppState,
    id: String,
) -> Result<(), String> {
    let current = state.current_conversation_id.lock().await.clone();
    ensure_live_with(&current, &id, || async {
        // A deleted conversation reads back as an empty one, which would
        // blank the chat on screen. Refuse it by name instead (LAC-9854).
        if !conversation_history::list(app_handle)
            .iter()
            .any(|m| m.id == id)
        {
            return Err(CONVERSATION_GONE.to_string());
        }
        load_into_live(app_handle, state, id.clone(), None).await
    })
    .await
}

/// The decision inside `ensure_live`, with the load passed in so a test can
/// refuse it: already on screen means no load; otherwise the load's answer is
/// the answer, and a refusal must reach the caller.
async fn ensure_live_with<F, Fut>(current: &str, id: &str, load: F) -> Result<(), String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    if current == id {
        return Ok(());
    }
    load().await
}

/// Whether `id` is the conversation whose turn is running right now.
fn owns_running_turn(executing: bool, owner: Option<&str>, id: &str) -> bool {
    executing && owner.is_none_or(|owner| owner == id)
}

async fn load_into_live(
    app_handle: &AppHandle,
    state: &AppState,
    id: String,
    focus_index: Option<usize>,
) -> Result<(), String> {
    let messages = conversation_history::load_messages(app_handle, &id)?;
    // Queued messages go with the person into the conversation being opened
    // (LAC-10151). Taken before anything else, so no box can save them into
    // the one being left.
    let carried = crate::message_queue::take_all(app_handle);
    {
        let memory_manager = state.get_memory_manager().await;
        let guard = memory_manager.lock().await;
        guard.replace_messages(messages.clone()).await;
    }
    claude_cli_own_turn::conversation_opened(app_handle, &id);
    // Only the conversation that owns the running turn keeps its open steps
    // open. Opening another one while a turn runs elsewhere must still close
    // its own crashed steps, so compare ids, not the global flag (LAC-9658).
    // A run with no recorded owner keeps the old answer: assume it is this one.
    let running_here = owns_running_turn(
        state.is_agent_executing(),
        state.executing_conversation_id().as_deref(),
        &id,
    );
    *state.current_conversation_id.lock().await = id.clone();
    crate::drafts::show_carrying(app_handle, &id, carried);
    conversation_history::emit_loaded_at(app_handle, &messages, running_here, focus_index)
}

/// Ask for a chat export file and make it the live conversation, under a new
/// id, so the next message is answered with it in context. The conversation
/// that was on screen stays in history. Cancelling the panel changes nothing.
/// `false` means nothing was imported. Reached from File > Import Chat.
pub(crate) async fn import_chat(app_handle: &AppHandle, state: &AppState) -> Result<bool, String> {
    let Some(data) = file_panels::choose_chat_file(app_handle.clone()).await? else {
        return Ok(false);
    };
    let messages = conversation_history::parse_chat_export(&data)?;
    // A reply still in flight would be recorded in the imported chat.
    if state.is_agent_executing() {
        return Err("Stop the current reply, then import again".to_string());
    }
    let id = conversation_history::create(app_handle, &messages)?;
    load_into_live(app_handle, state, id, None).await?;
    Ok(true)
}

/// Open the conversation Claude last ran a turn of its own in while another
/// one was on screen (see `claude_cli_own_turn`). The bar calls this on a
/// click while it is offering one. Returns whether a conversation was opened.
#[tauri::command]
pub async fn open_claude_turn_conversation(
    app_handle: AppHandle,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    open_claude_turn_conversation_for(&app_handle, &state).await
}

/// [`open_claude_turn_conversation`] for callers holding only a handle.
pub async fn open_claude_turn_conversation_for(
    app_handle: &AppHandle,
    state: &AppState,
) -> Result<bool, String> {
    let Some(id) = claude_cli_own_turn::take_elsewhere(app_handle) else {
        return Ok(false);
    };
    if *state.current_conversation_id.lock().await == id {
        return Ok(false);
    }
    load_into_live(app_handle, state, id, None).await?;
    Ok(true)
}

/// Start a fresh chat: rotate the active id and clear the live conversation. The
/// previous conversation is already persisted, so it stays in history. This does
/// not emit `conversation-loaded`; the caller (the frontend "New Chat" button)
/// clears its own view, which avoids a redundant clear racing an added message.
#[tauri::command]
pub async fn new_conversation(
    app_handle: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    // Messages still queued are the person moving on with them: they become
    // the new chat's draft (LAC-10151). They are taken before the stop below,
    // which would otherwise hand them to the box while it still shows the old
    // chat, and the box would save them there.
    let carried = crate::message_queue::take_all(&app_handle);
    // A reply still streaming would land in a chat nobody can see any more.
    // Every window's New Chat stops it, so the stop lives here.
    if state.is_agent_executing() {
        if let Err(e) = crate::commands::stop_coordinator::get_stop_coordinator()
            .stop_all_operations(&app_handle, "New chat")
            .await
        {
            log::warn!("[Conversations] stopping for a new chat failed: {e}");
        }
    }
    let id = conversation_history::new_id();
    *state.current_conversation_id.lock().await = id.clone();
    {
        let memory_manager = state.get_memory_manager().await;
        let guard = memory_manager.lock().await;
        guard.replace_messages(Vec::new()).await;
    }
    crate::drafts::show_carrying(&app_handle, &id, carried);
    Ok(())
}

/// Delete a saved conversation. If it is the active one, start a fresh chat and
/// clear the live view (via an empty `conversation-loaded`), since its messages
/// no longer have anywhere to be saved.
#[tauri::command]
pub async fn delete_conversation(
    app_handle: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
    conversation_history::delete(&app_handle, &id)?;
    crate::drafts::forget(&app_handle, &id);
    let is_current = { *state.current_conversation_id.lock().await == id };
    if is_current {
        new_conversation(app_handle.clone(), state).await?;
        conversation_history::emit_loaded(&app_handle, &[], false)?;
    }
    Ok(())
}

#[cfg(test)]
mod owns_running_turn_tests {
    use super::owns_running_turn;

    #[test]
    fn table() {
        assert!(owns_running_turn(true, Some("a"), "a"));
        assert!(!owns_running_turn(true, Some("a"), "b"));
        assert!(owns_running_turn(true, None, "b"));
        assert!(!owns_running_turn(false, Some("a"), "a"));
        assert!(!owns_running_turn(false, None, "a"));
    }
}

#[cfg(test)]
mod ensure_live_tests {
    use super::ensure_live_with;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// LAC-9849: a refused switch must reach the caller, or a message meant
    /// for A is sent into B. A mutant that returns `Ok(())` unconditionally
    /// fails this test.
    #[tokio::test]
    async fn a_refused_switch_is_an_error() {
        let result = ensure_live_with("b", "a", || async { Err("gone".to_string()) }).await;
        assert_eq!(result, Err("gone".to_string()));
    }

    #[tokio::test]
    async fn the_conversation_on_screen_is_not_reloaded() {
        let loads = AtomicUsize::new(0);
        let result = ensure_live_with("a", "a", || async {
            loads.fetch_add(1, Ordering::SeqCst);
            Err("must not run".to_string())
        })
        .await;
        assert_eq!(result, Ok(()));
        assert_eq!(loads.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn another_conversation_is_loaded_once() {
        let loads = AtomicUsize::new(0);
        let result = ensure_live_with("b", "a", || async {
            loads.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .await;
        assert_eq!(result, Ok(()));
        assert_eq!(loads.load(Ordering::SeqCst), 1);
    }
}
