//! # Display follow switch (hidden, no UI)
//!
//! Whether the floating bar follows the cursor from display to display
//! (`platform::cursor_follow`). On by default, as it always has been.
//!
//! The setting already existed as `floating_bar.follow_cursor_display` and had
//! a "Follow me across displays" row in Settings > General. The row is gone;
//! the key, its default and the behaviour are unchanged. It is now reached the
//! same way as the other hidden switches (`gravity_wells_enabled`,
//! `cost_logging_enabled`): a get/set command pair and no UI.
//!
//! This goes through `SettingsManager`, unlike `gravity_wells.rs`, which
//! writes a raw store key: this value is a field inside the floating bar
//! section, that one is a standalone flag beside the sections. Do not unify
//! them; each is written the way its storage requires.
//!
//! The setter writes only this one field (`update_floating_bar_settings`
//! reads inside the writer's turn), then arms or disarms the follower, so it
//! takes effect at once.

use crate::settings::manager::SettingsManager;
use crate::settings::FloatingBarSettings;

/// The one change the setter makes. Its own function so a test can hold the
/// "writes only this field" promise to account.
fn apply_follow(bar: &mut FloatingBarSettings, enabled: bool) {
    bar.follow_cursor_display = enabled;
}

/// What the follower should be after a write, which is what the store now
/// holds. `update_floating_bar_settings` saves first and announces after, so
/// an error can mean "saved, announcement failed" as well as "not saved":
/// on any error the value is read back rather than guessed. `None` when even
/// that read fails, and then the follower is left as it was.
fn follower_after_write(
    written: Result<bool, String>,
    read_back: impl FnOnce() -> Option<bool>,
) -> Option<bool> {
    match written {
        Ok(saved) => Some(saved),
        Err(_) => read_back(),
    }
}

/// Whether the bar follows the cursor between displays.
#[tauri::command]
pub async fn get_follow_cursor_display_enabled(
    app_handle: tauri::AppHandle,
) -> Result<bool, String> {
    let manager = SettingsManager::new(app_handle)?;
    Ok(manager
        .get_floating_bar_settings()
        .await?
        .follow_cursor_display)
}

/// Turn display follow on or off; the live follower always ends up matching
/// the store, even when this returns `Err`.
///
/// Applies immediately. On an error the store is read back and the follower
/// takes that (see `follower_after_write`): the save may have landed with
/// only the announcement failing, so `Err` does not mean "nothing changed".
/// Read `get_follow_cursor_display_enabled` to see where it stands.
#[tauri::command]
pub async fn set_follow_cursor_display_enabled(
    app_handle: tauri::AppHandle,
    enabled: bool,
) -> Result<(), String> {
    let manager = SettingsManager::new(app_handle)?;
    let written = manager
        .update_floating_bar_settings(|bar| apply_follow(bar, enabled))
        .await;
    let stored = match &written {
        Ok(_) => None,
        Err(_) => manager
            .get_floating_bar_settings()
            .await
            .ok()
            .map(|bar| bar.follow_cursor_display),
    };
    let follower = follower_after_write(
        written
            .as_ref()
            .map(|bar| bar.follow_cursor_display)
            .map_err(Clone::clone),
        || stored,
    );
    if let Some(on) = follower {
        #[cfg(target_os = "macos")]
        crate::platform::cursor_follow::set_enabled(on);
        tracing::info!("[Bar] display follow {}", if on { "on" } else { "off" });
    }
    written.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::{apply_follow, follower_after_write};
    use crate::constants::settings::defaults;
    use crate::settings::FloatingBarSettings;

    #[test]
    fn the_setter_writes_only_its_own_field() {
        let mut before = serde_json::to_value(FloatingBarSettings::default()).unwrap();
        // Every other field set away from its default, so a write that reset
        // one would show.
        let mut bar: FloatingBarSettings = serde_json::from_value(before.clone()).unwrap();
        bar.agent_cursor_color = "purple".into();
        bar.show_glow_border = !bar.show_glow_border;
        before = serde_json::to_value(&bar).unwrap();

        apply_follow(&mut bar, false);
        let mut after = serde_json::to_value(&bar).unwrap();
        assert_eq!(
            after["follow_cursor_display"],
            serde_json::Value::Bool(false)
        );
        after["follow_cursor_display"] = before["follow_cursor_display"].clone();
        assert_eq!(after, before, "only follow_cursor_display may change");
    }

    #[test]
    fn the_follower_takes_the_saved_value() {
        assert_eq!(
            follower_after_write(Ok(false), || panic!("no read back needed")),
            Some(false)
        );
        assert_eq!(follower_after_write(Ok(true), || None), Some(true));
    }

    #[test]
    fn a_write_error_still_applies_what_the_store_holds() {
        // Saved, then the announcement failed: the store says off, so off.
        assert_eq!(
            follower_after_write(Err("emit failed".into()), || Some(false)),
            Some(false)
        );
        // Not saved: the store still says on, so the follower stays on.
        assert_eq!(
            follower_after_write(Err("save failed".into()), || Some(true)),
            Some(true)
        );
        // Unreadable: leave the follower alone.
        assert_eq!(follower_after_write(Err("x".into()), || None), None);
    }

    /// Hiding the row must not change what anyone gets: on by default, and
    /// an install whose saved section predates the field reads it as on.
    #[test]
    fn default_stays_on() {
        const { assert!(defaults::FOLLOW_CURSOR_DISPLAY) };
        assert!(FloatingBarSettings::default().follow_cursor_display);
    }

    #[test]
    fn a_saved_section_without_the_field_reads_as_on() {
        let mut saved = serde_json::to_value(FloatingBarSettings::default()).unwrap();
        saved
            .as_object_mut()
            .unwrap()
            .remove("follow_cursor_display");
        let back: FloatingBarSettings = serde_json::from_value(saved).unwrap();
        assert!(back.follow_cursor_display);
    }

    #[test]
    fn an_explicit_off_is_kept() {
        let mut saved = serde_json::to_value(FloatingBarSettings::default()).unwrap();
        saved["follow_cursor_display"] = serde_json::Value::Bool(false);
        let back: FloatingBarSettings = serde_json::from_value(saved).unwrap();
        assert!(!back.follow_cursor_display);
    }
}
