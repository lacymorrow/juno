use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::persistent_memory::{PersistentMemoryEntry, PersistentMemoryStore};

/// Response shape returned to the frontend
#[derive(Debug, Serialize)]
pub struct MemoryEntryDto {
    pub id: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub category: String,
    pub content: String,
    pub relevance_score: f32,
    pub access_count: u32,
}

impl From<PersistentMemoryEntry> for MemoryEntryDto {
    fn from(e: PersistentMemoryEntry) -> Self {
        Self {
            id: e.id,
            created_at: e.created_at,
            updated_at: e.updated_at,
            category: e.category.as_str().to_string(),
            content: e.content,
            relevance_score: e.relevance_score,
            access_count: e.access_count,
        }
    }
}

/// List all persistent memory entries
#[tauri::command]
pub async fn get_persistent_memory(app_handle: AppHandle) -> Result<Vec<MemoryEntryDto>, String> {
    let store = PersistentMemoryStore::new(app_handle);
    let entries = store.load_entries()?;
    Ok(entries.into_iter().map(MemoryEntryDto::from).collect())
}

/// Delete a specific memory entry by ID
#[tauri::command]
pub async fn delete_persistent_memory(app_handle: AppHandle, id: String) -> Result<(), String> {
    let store = PersistentMemoryStore::new(app_handle);
    store.delete_entry(&id)
}

/// Clear all persistent memory entries
#[tauri::command]
pub async fn clear_persistent_memory(app_handle: AppHandle) -> Result<(), String> {
    let store = PersistentMemoryStore::new(app_handle);
    store.clear_all()
}

/// Preview what memory block will be injected into the next system prompt
#[tauri::command]
pub async fn preview_memory_injection(app_handle: AppHandle) -> Result<Option<String>, String> {
    let store = PersistentMemoryStore::new(app_handle);
    Ok(Some(store.injection_block()?))
}

/// The extra line the Memory pane shows under the list: Claude Code keeps notes
/// of its own, which Juno cannot list. Decided here so the page only renders it.
pub const CLAUDE_CLI_NOTE: &str = "Claude Code also keeps its own notes. They aren't listed here.";

/// Provider-specific note for the Memory pane, if any.
#[tauri::command]
pub async fn get_memory_pane_note(app_handle: AppHandle) -> Result<Option<String>, String> {
    let Some(manager) = app_handle.try_state::<crate::settings::manager::SettingsManager>() else {
        return Ok(None);
    };
    let active = manager.get_provider_settings().await?.active_provider;
    Ok(note_for_provider(&active).map(str::to_string))
}

fn note_for_provider(active_provider: &str) -> Option<&'static str> {
    crate::agent::providers::types::Provider::from_str(active_provider)
        .filter(|p| matches!(p, crate::agent::providers::types::Provider::ClaudeCli))
        .map(|_| CLAUDE_CLI_NOTE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_claude_cli_gets_the_extra_line() {
        assert_eq!(note_for_provider("claude_cli"), Some(CLAUDE_CLI_NOTE));
        assert_eq!(note_for_provider("anthropic"), None);
        assert_eq!(note_for_provider("nonsense"), None);
    }
}
