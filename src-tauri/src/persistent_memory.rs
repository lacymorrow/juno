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
const MAX_ENTRIES: usize = 100;
const MAX_INJECTION_ENTRIES: usize = 20;
/// Fingerprints of lines the person deleted, oldest dropped first.
const MEMORY_DELETED_KEY: &str = "persistent_memory_deleted";
const MAX_DELETED: usize = 1000;
const DELETED_LINE_ERROR: &str = "This memory was deleted, so it was not saved again";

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

    /// Combined priority score for injection ordering
    fn priority(&self) -> f64 {
        let recency_weight = 0.3;
        let now = now_secs() as f64;
        let age_days = (now - self.updated_at as f64).max(0.0) / 86400.0;
        let recency = 1.0 / (1.0 + age_days * 0.1); // decays slowly over weeks

        let access_weight = 0.2;
        let access_score = (self.access_count as f64 / 10.0).min(1.0);

        let relevance_weight = 0.5;

        (self.relevance_score as f64 * relevance_weight)
            + (recency * recency_weight)
            + (access_score * access_weight)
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

    fn refuse_deleted(&self, content: &str) -> Result<(), String> {
        if self.deleted.contains(&fingerprint(content)) {
            return Err(DELETED_LINE_ERROR.to_string());
        }
        Ok(())
    }

    fn mark_deleted(&mut self, content: &str) {
        let mark = fingerprint(content);
        self.deleted.retain(|d| *d != mark);
        self.deleted.push(mark);
        let overflow = self.deleted.len().saturating_sub(MAX_DELETED);
        self.deleted.drain(..overflow);
    }

    /// Add an entry, pruning low-priority entries when over the limit
    fn add(&mut self, entry: PersistentMemoryEntry) -> Result<(), String> {
        self.refuse_deleted(&entry.content)?;
        self.entries.push(entry);

        if self.entries.len() > MAX_ENTRIES {
            // Sort descending by priority so truncate keeps the most valuable entries
            self.entries.sort_by(|a, b| {
                b.priority()
                    .partial_cmp(&a.priority())
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            self.entries.truncate(MAX_ENTRIES);
        }
        Ok(())
    }

    fn update(
        &mut self,
        id: &str,
        content: Option<String>,
        relevance_score: Option<f32>,
    ) -> Result<PersistentMemoryEntry, String> {
        if let Some(c) = content.as_deref() {
            self.refuse_deleted(c)?;
        }
        let entry = self
            .entries
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or_else(|| format!("Memory entry not found: {}", id))?;

        if let Some(c) = content {
            entry.content = c;
        }
        if let Some(r) = relevance_score {
            entry.relevance_score = r.clamp(0.0, 1.0);
        }
        entry.updated_at = now_secs();
        Ok(entry.clone())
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

    /// Only entries still present are touched, so this cannot restore one.
    fn record_access(&mut self, ids: &[String]) {
        let now = now_secs();
        for entry in self.entries.iter_mut() {
            if ids.contains(&entry.id) {
                entry.access_count += 1;
                entry.updated_at = now;
            }
        }
    }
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

    /// Add a new entry. Refused if the person deleted the same line.
    pub fn add_entry(
        &self,
        category: MemoryCategory,
        content: String,
        relevance_score: f32,
    ) -> Result<PersistentMemoryEntry, String> {
        let entry = PersistentMemoryEntry::new(category, content, relevance_score);
        self.modify(|data| data.add(entry.clone()))?;
        self.announce_change();
        tracing::info!(
            "Persistent memory: added entry '{}' ({})",
            entry.id,
            entry.category.as_str()
        );
        Ok(entry)
    }

    /// Update an existing entry's content, relevance, and timestamp
    pub fn update_entry(
        &self,
        id: &str,
        content: Option<String>,
        relevance_score: Option<f32>,
    ) -> Result<PersistentMemoryEntry, String> {
        let result = self.modify(|data| data.update(id, content, relevance_score))?;
        self.announce_change();
        Ok(result)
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

    /// Increment access count for a set of entry IDs (called after injection)
    pub fn record_access(&self, ids: &[String]) -> Result<(), String> {
        if ids.is_empty() {
            return Ok(());
        }
        self.modify(|data| {
            data.record_access(ids);
            Ok(())
        })
    }

    /// Build the memory block to inject into the system prompt.
    /// Returns the formatted string and the IDs of injected entries.
    pub fn build_injection_block(&self) -> Result<Option<(String, Vec<String>)>, String> {
        let mut entries = self.load_entries()?;
        if entries.is_empty() {
            return Ok(None);
        }

        // Sort descending by priority
        entries.sort_by(|a, b| {
            b.priority()
                .partial_cmp(&a.priority())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        entries.truncate(MAX_INJECTION_ENTRIES);

        let ids: Vec<String> = entries.iter().map(|e| e.id.clone()).collect();

        let mut block = String::from("\n\n## Persistent User Memory\n\nThe following facts about the user and their environment have been learned across previous sessions. Respect these as established context:\n\n");

        for entry in &entries {
            block.push_str(&format!(
                "- [{}] {}\n",
                entry.category.as_str(),
                entry.content
            ));
        }

        Ok(Some((block, ids)))
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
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
    fn a_deleted_line_cannot_be_added_again() {
        let mut data = data_with(&["Uses bun, not npm"]);
        let id = data.entries[0].id.clone();
        assert_eq!(data.delete(&id), Ok(()));

        assert!(data.add(line("Uses bun, not npm")).is_err());
        assert!(data.add(line("  uses BUN,  not npm ")).is_err());
        assert!(data.entries.is_empty());
        assert_eq!(data.add(line("Prefers dark mode")), Ok(()));
    }

    #[test]
    fn another_line_cannot_be_rewritten_into_a_deleted_one() {
        let mut data = data_with(&["Lives in Harmony", "Prefers dark mode"]);
        let gone = data.entries[0].id.clone();
        let kept = data.entries[1].id.clone();
        assert_eq!(data.delete(&gone), Ok(()));

        let rewrite = data.update(&kept, Some("Lives in Harmony".to_string()), None);
        assert!(rewrite.is_err());
        assert_eq!(data.entries[0].content, "Prefers dark mode");
    }

    #[test]
    fn a_stale_conversation_cannot_restore_a_deleted_line() {
        let mut data = data_with(&["Lives in Harmony"]);
        let id = data.entries[0].id.clone();
        assert_eq!(data.delete(&id), Ok(()));

        data.record_access(std::slice::from_ref(&id));
        assert!(data.update(&id, None, Some(1.0)).is_err());
        assert!(data.entries.is_empty());
    }

    #[test]
    fn clear_all_keeps_every_line_gone() {
        let mut data = data_with(&["one", "two"]);
        data.clear();

        assert!(data.entries.is_empty());
        assert!(data.add(line("one")).is_err());
        assert!(data.add(line("two")).is_err());
    }

    #[test]
    fn a_delete_survives_being_saved_and_read_back() -> Result<(), String> {
        let mut data = data_with(&["Lives in Harmony", "Prefers dark mode"]);
        let id = data.entries[0].id.clone();
        data.delete(&id)?;

        let stored = std::collections::HashMap::from(data.to_stored()?);
        let mut read = MemoryData::from_stored(|key| stored.get(key).cloned())?;

        assert_eq!(read.entries.len(), 1);
        assert!(read.add(line("Lives in Harmony")).is_err());
        Ok(())
    }

    #[test]
    fn an_unreadable_deleted_list_starts_empty() {
        let wrong = serde_json::json!({ "not": "a list" });
        assert!(parse_deleted(Some(wrong)).is_empty());
        assert!(parse_deleted(Some(serde_json::json!([1, 2]))).is_empty());
        assert!(parse_deleted(None).is_empty());
    }

    #[test]
    fn marking_a_line_twice_keeps_one_fingerprint() {
        let mut data = MemoryData::default();
        data.mark_deleted("Lives in Harmony");
        data.mark_deleted("lives in  harmony");

        assert_eq!(data.deleted.len(), 1);
    }

    #[test]
    fn the_deleted_list_holds_no_text_and_stays_bounded() {
        let mut data = MemoryData::default();
        for i in 0..=MAX_DELETED {
            data.mark_deleted(&format!("secret {}", i));
        }

        assert_eq!(data.deleted.len(), MAX_DELETED);
        assert!(data.deleted.iter().all(|d| !d.contains("secret")));
        assert_eq!(data.refuse_deleted("secret 0"), Ok(()));
        assert!(data.refuse_deleted("secret 1").is_err());
    }
}
