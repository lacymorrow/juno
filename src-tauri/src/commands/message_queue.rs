//! The queued-message cards' buttons. The rules live in `crate::message_queue`.

use tauri::{AppHandle, State, WebviewWindow};

use crate::message_queue::{publish, Composer, Draft, Snapshot};
use crate::state::AppState;

#[tauri::command]
pub async fn get_message_queue(state: State<'_, AppState>) -> Result<Snapshot, String> {
    Ok(state.message_queue.snapshot())
}

#[tauri::command]
pub async fn remove_queued_message(
    app_handle: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
    if state.message_queue.remove(&id) {
        publish(&app_handle);
    }
    Ok(())
}

/// Take a card back into the text box of the window that asked.
#[tauri::command]
pub async fn edit_queued_message(
    app_handle: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
    if state
        .message_queue
        .edit(&id, Composer::for_window(window.label()))
    {
        publish(&app_handle);
    }
    Ok(())
}

#[tauri::command]
pub async fn move_queued_message_up(
    app_handle: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
    if state.message_queue.move_up(&id) {
        publish(&app_handle);
    }
    Ok(())
}

/// Stop what Juno is doing and run this card instead. The rest stay queued.
#[tauri::command]
pub async fn send_queued_message_now(
    app_handle: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
    if let Some((turn, message)) = state.message_queue.send_now(&id) {
        publish(&app_handle);
        crate::anthropic::spawn_queued_turns(app_handle, turn, message);
    }
    Ok(())
}

/// Text a stop or an edit handed back to this window's text box, if any.
#[tauri::command]
pub async fn take_returned_draft(
    app_handle: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Option<Draft>, String> {
    let draft = state
        .message_queue
        .take_returned(Composer::for_window(window.label()));
    if draft.is_some() {
        publish(&app_handle);
    }
    Ok(draft)
}
