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
//! The setter writes only this one field (`update_floating_bar_settings`
//! reads inside the writer's turn), then arms or disarms the follower, so it
//! takes effect at once.

use crate::settings::manager::SettingsManager;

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

/// Turn display follow on or off. Applies immediately.
#[tauri::command]
pub async fn set_follow_cursor_display_enabled(
    app_handle: tauri::AppHandle,
    enabled: bool,
) -> Result<(), String> {
    let manager = SettingsManager::new(app_handle)?;
    manager
        .update_floating_bar_settings(|bar| bar.follow_cursor_display = enabled)
        .await?;
    #[cfg(target_os = "macos")]
    crate::platform::cursor_follow::set_enabled(enabled);
    tracing::info!(
        "[Bar] display follow {}",
        if enabled { "on" } else { "off" }
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::constants::settings::defaults;
    use crate::settings::FloatingBarSettings;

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
