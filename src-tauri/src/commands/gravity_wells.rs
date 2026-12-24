//! # Gravity wells switch (hidden, no UI)
//!
//! Whether the floating bar glides into a gravity well, one of the snap
//! targets around every display, when it is dropped. On by default, which is
//! the behaviour every install has had. Off leaves the bar exactly where the
//! person let go of it, and it reopens there next launch.
//!
//! Same shape as the other hidden switches (`cost_logging_enabled`,
//! `smart_routing_enabled`): a top-level key in `app_settings.json`, a
//! get/set command pair, no row in Settings, and listed in the reset's
//! standalone flags so "Reset all settings" puts it back on.
//!
//! A raw store key, unlike `display_follow.rs`, which goes through
//! `SettingsManager`: this is a standalone flag beside the settings sections,
//! that one is a field inside the floating bar section. Keep them apart.
//!
//! The well maths lives in the bar's page (`src/hooks/useBarSnapWells.ts`),
//! so the setter announces the change and the bar applies it on its next
//! drop. Nothing needs a restart.

use serde_json::Value;
use tauri::Emitter;
use tauri_plugin_store::StoreExt;

use crate::constants::events::bar::GRAVITY_WELLS_CHANGED;
use crate::constants::settings::{defaults, store_keys, SETTINGS_STORE_FILE};

/// What a stored value means. Pure: a missing or non-bool value is the
/// default (on), so a hand-edited typo cannot turn the wells off.
fn enabled_from(stored: Option<&Value>) -> bool {
    stored
        .and_then(Value::as_bool)
        .unwrap_or(defaults::GRAVITY_WELLS_ENABLED)
}

/// What a reset announces: the key was deleted, so the bar is told the
/// default. Read by `settings::reset::refresh_running_app`.
pub(crate) fn reset_announcement() -> (&'static str, bool) {
    (GRAVITY_WELLS_CHANGED, defaults::GRAVITY_WELLS_ENABLED)
}

/// What the store says about gravity wells.
fn is_enabled(app: &tauri::AppHandle) -> bool {
    let store = app.store(SETTINGS_STORE_FILE).ok();
    let stored = store
        .as_ref()
        .and_then(|s| s.get(store_keys::GRAVITY_WELLS_ENABLED));
    enabled_from(stored.as_ref())
}

/// Whether a dropped bar snaps into a gravity well.
#[tauri::command]
pub async fn get_gravity_wells_enabled(app_handle: tauri::AppHandle) -> Result<bool, String> {
    Ok(is_enabled(&app_handle))
}

/// Turn gravity wells on or off. The bar applies it on its next drop.
#[tauri::command]
pub async fn set_gravity_wells_enabled(
    app_handle: tauri::AppHandle,
    enabled: bool,
) -> Result<(), String> {
    let store = app_handle
        .store(SETTINGS_STORE_FILE)
        .map_err(|e| format!("Failed to access settings store: {e}"))?;
    store.set(store_keys::GRAVITY_WELLS_ENABLED, Value::Bool(enabled));
    // Announce before saving: `set` has already changed the in-memory store,
    // so `get_gravity_wells_enabled` answers `enabled` from here on whether or
    // not the save below lands. Telling the bar first keeps the two agreeing
    // when it fails; the error still reaches the caller.
    if let Err(e) = app_handle.emit(GRAVITY_WELLS_CHANGED, enabled) {
        tracing::warn!("[Bar] Could not announce the gravity wells switch: {e}");
    }
    tracing::info!("[Bar] gravity wells {}", if enabled { "on" } else { "off" });
    store.save().map_err(|e| {
        // Logged as well as returned: someone flipping this from the console
        // may not read the error, and it means the change is lost at relaunch.
        tracing::warn!("[Bar] gravity wells switch not saved, lost at relaunch: {e}");
        format!("Failed to save settings store: {e}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_key_keeps_todays_behaviour() {
        assert!(enabled_from(None));
        const { assert!(defaults::GRAVITY_WELLS_ENABLED) };
    }

    #[test]
    fn a_reset_tells_the_bar_the_wells_are_back_on() {
        assert_eq!(reset_announcement(), ("bar-gravity-wells-changed", true));
    }

    #[test]
    fn explicit_bools_are_respected() {
        assert!(enabled_from(Some(&Value::Bool(true))));
        assert!(!enabled_from(Some(&Value::Bool(false))));
    }

    #[test]
    fn a_non_bool_value_reads_as_the_default() {
        assert!(enabled_from(Some(&Value::String("false".into()))));
        assert!(enabled_from(Some(&Value::Null)));
        assert!(enabled_from(Some(&serde_json::json!(0))));
    }
}
