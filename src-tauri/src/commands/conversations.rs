//! # Conversation history commands
//!
//! List, load, delete past conversations and start a new one. The store itself
//! lives in `crate::conversation_history`; these commands wire it to the live
//! `AppState` (the active conversation id + the in-memory manager) and the UI.

use tauri::{AppHandle, State};

use crate::agent::providers::claude_cli_own_turn;
use crate::conversation_history::{self, ConversationMeta};
use crate::platform::file_panels;
use crate::state::AppState;

/// Every saved conversation, newest first (metadata only, no message bodies).
#[tauri::command]
pub async fn list_conversations(app_handle: AppHandle) -> Result<Vec<ConversationMeta>, String> {
    Ok(conversation_history::list(&app_handle))
}

/// The active conversation's id, so the history list can highlight it.
#[tauri::command]
pub async fn get_current_conversation_id(state: State<'_, AppState>) -> Result<String, String> {
    Ok(state.current_conversation_id.lock().await.clone())
}

/// Load a past conversation into the live chat: replace the backend messages,
/// make it the active conversation, and emit `conversation-loaded` so the UI
/// repopulates. Replacing the messages does not re-save the file.
#[tauri::command]
pub async fn load_conversation(
    app_handle: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
    load_into_live(&app_handle, &state, id).await
}

async fn load_into_live(
    app_handle: &AppHandle,
    state: &AppState,
    id: String,
) -> Result<(), String> {
    let messages = conversation_history::load_messages(app_handle, &id)?;
    {
        let memory_manager = state.get_memory_manager().await;
        let guard = memory_manager.lock().await;
        guard.replace_messages(messages.clone()).await;
    }
    claude_cli_own_turn::conversation_opened(app_handle, &id);
    *state.current_conversation_id.lock().await = id.clone();
    crate::drafts::show(app_handle, &id);
    conversation_history::emit_loaded(app_handle, &messages)
}

/// Ask for a chat export file and make it the live conversation, under a new
/// id, so the next message is answered with it in context. The conversation
/// that was on screen stays in history. Cancelling the panel changes nothing.
#[tauri::command]
pub async fn import_chat(app_handle: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let choice = file_panels::choose_chat_file(app_handle.clone()).await?;
    if let Some(error) = choice.error {
        return Err(error);
    }
    let Some(data) = choice.data else {
        return Ok(());
    };
    let messages = conversation_history::parse_chat_export(&data)?;
    // A reply still in flight would be recorded in the imported chat.
    if state.is_agent_executing() {
        return Err("Stop the current reply, then import again".to_string());
    }
    let id = conversation_history::create(&app_handle, &messages)?;
    load_into_live(&app_handle, &state, id).await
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
    load_into_live(app_handle, state, id).await?;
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
    let id = conversation_history::new_id();
    *state.current_conversation_id.lock().await = id.clone();
    {
        let memory_manager = state.get_memory_manager().await;
        let guard = memory_manager.lock().await;
        guard.replace_messages(Vec::new()).await;
    }
    crate::drafts::show(&app_handle, &id);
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
        conversation_history::emit_loaded(&app_handle, &[])?;
    }
    Ok(())
}
