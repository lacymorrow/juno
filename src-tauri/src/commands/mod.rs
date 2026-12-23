// Main module for all Tauri commands, broken down by category.

use crate::constants::events;
use crate::state::AppState;
use crate::utils::{format_system_context_for_agent, gather_system_context};
use tauri::{Emitter, State};

// Declare the submodules
pub mod accessibility;
pub mod app_url;
pub mod autostart;
pub mod computer;
pub mod core;
pub mod debug_utils;
pub mod dev;
pub mod dictation;
pub mod frontend_log;
pub mod safari_tools;
pub mod starters;
// Removed deprecated dictation_reset module
pub mod agent_continuation;
pub mod agent_sessions; // Parallel agent-session registry commands (LAC-1432)
pub mod always_listening;
pub mod audio_devices; // Microphone and speaker choices for the Audio pane
pub mod auto_grant; // Post-Accessibility auto-grant of remaining permission toggles
pub mod bar_position; // Floating-bar last-well persistence
pub mod cloud;
pub mod cloud_test;
pub mod collaborative_ai_commands;
pub mod config_file;
pub mod conversations; // Conversation history: list/load/delete/new past chats
pub mod cost_log; // Per-turn cost logging switch and CSV export (LAC-4127)
pub mod debug_tools;
pub mod dictation_state_manager;
pub mod display_follow; // Hidden switch: does the bar follow the cursor between displays
pub mod dock_icon; // Dock icon visibility and menu-bar-only mode recovery
pub mod element;
pub mod enhanced_visual_reasoning_commands;
pub mod error_recovery;
pub mod escape_key_coordinator;
pub mod filesystem;
pub mod gravity_wells; // Hidden switch: does a dropped bar snap into a well
pub mod message_queue;
// floating_bar and floating_panel modules removed - functionality migrated to ui_commands
pub mod integrations; // Connected apps: connect card, Connected apps group, BYO Composio toggle
pub mod issue_report; // "Report Issue...": the prefilled GitHub issue form (LAC-5069)
pub mod keyboard;
pub mod mcp;
pub mod media; // Live player state/control for <NowPlayingCard> (no fake state)
pub mod memory;
pub mod model_download; // Resumable, retrying model file fetch (lost Wi-Fi pauses, never corrupts)
pub mod monitors; // What is watching the screen or a file right now, and the stop for it
pub mod mouse;
pub mod native_permissions;
pub mod notifications;
pub mod onboarding;
pub mod onboarding_analytics;
pub mod permission_diagnostics; // What macOS answers right now, and the reset for a stale grant
pub mod permissions;
pub mod persistent_memory;
pub mod providers;
pub mod scheduled_tasks; // User-facing scheduled automations (LAC-1431)
                         // pub mod self_improvement; // TODO: Fix module not found

pub mod mac_access; // Full Disk Access re-check for the Mac app cards
pub mod settings;
pub mod shell;
pub mod shortcuts;
pub mod skills; // Skill discovery for slash-command autocomplete (LAC-3031)
pub mod sound;
pub mod stop_coordinator;
pub mod stop_operations;
pub mod stt;
pub mod stt_models; // Speech-to-text model catalog: status, download, use, delete
pub mod testing;
pub mod text_editor;
pub mod tools;
pub mod tray_commands;
pub mod triggers;
pub mod ui_commands; // Consolidated UI API for all floating elements
pub mod updates; // Auto-update: status, manual check, restart, channel
pub mod window; // Debug commands for tool configuration diagnostics

// Re-export commands for easy access in lib.rs
pub use self::accessibility::{
    accessibility_click, accessibility_scan, execute_accessibility_tool,
    get_accessibility_tool_definitions, test_accessibility_permissions,
};
pub use self::autostart::*;
pub use self::computer::*;
pub use self::core::*;
pub use self::safari_tools::{
    execute_safari_tool, safari_clear_cache, safari_click_element, safari_execute_javascript,
    safari_extract_dom, safari_get_url, safari_is_active, safari_list_clickable_elements,
    safari_navigate, safari_type_text,
};
// Removed unused dev import: pub use self::dev::*;
pub use self::dictation::*;
// Removed deprecated dictation_reset exports
pub use self::agent_sessions::*;
pub use self::always_listening::*;
pub use self::cloud::*;
pub use self::cloud_test::*;
pub use self::collaborative_ai_commands::*;
pub use self::config_file::*;
pub use self::debug_tools::*; // Re-export debug tool commands
pub use self::dictation_state_manager::{
    force_reset_dictation_state, get_dictation_comprehensive_status, transition_dictation_state,
    update_dictation_component_state,
};
pub use self::dock_icon::{get_dock_icon_visible, set_dock_icon_visible};
// Exports from dev2 branch - preserving existing functionality
// Note: Specific exports from element, keyboard, text_editor, window modules
// are not publicly re-exported as they don't have pub visibility
// Exports from main branch - new features
pub use self::enhanced_visual_reasoning_commands::{
    initialize_visual_reasoning_state, SceneTypeInfo, TestResult, VisualAnalysisRequest,
    VisualReasoningState,
};
pub use self::error_recovery::*;
pub use self::filesystem::{
    copy_agent_response, get_file_content, list_files, set_file_content, share_agent_response,
};
// Floating bar functionality fully migrated to ui_commands.rs - no longer needed
pub use self::auto_grant::*;
pub use self::mcp::*;
pub use self::memory::*;
pub use self::mouse::*;
pub use self::onboarding::*;
pub use self::onboarding_analytics::*;
pub use self::permission_diagnostics::*;
pub use self::permissions::*;
pub use self::ui_commands::*; // Re-export consolidated UI API commands
                              // pub use self::self_improvement::*; // TODO: Fix module not found

pub use self::settings::*;
pub use self::shell::*;
pub use self::shortcuts::*;
pub use self::sound::*;
pub use self::stop_operations::*;
pub use self::stt::{get_live_partial_transcription, set_live_partial_transcription};
pub use self::stt_models::{
    cancel_stt_model_download, decline_stt_model_offer, delete_stt_model, download_stt_model,
    get_stt_models_status, use_stt_model,
};
pub use self::triggers::*;

// Explicitly re-export tool functions to ensure they're available
pub use self::tools::{
    // Tool approval commands
    allow_tool_for_conversation,
    approve_tool_execution,
    clear_pending_tool_approvals,
    deny_tool_execution,
    get_enabled_tools,
    get_pending_tool_approvals,
    get_permission_mode,
    get_registered_tools,
    get_tool_config,
    get_tool_configuration_summary,
    get_tool_configurations,
    is_tool_enabled,
    reset_tool_configuration,
    set_all_tools_enabled,
    set_permission_mode,
    set_tool_category_enabled,
    set_tool_enabled,
    test_dynamic_tool_categorization,
    test_tool_config,
    test_tool_config_command,
};

// Shared helper function for sending notifications from dev tools
// Needs to be pub(crate) so submodules can access it via super::
pub(crate) fn send_dev_tool_notification(
    app: &tauri::AppHandle,
    action: &str,
    message: &str,
) -> Result<(), String> {
    let payload = serde_json::json!({
        "action": action,
        "message": message
    });
    app.emit(events::dev::TOOL_NOTIFICATION, payload)
        .map_err(|e| format!("Failed to emit dev tool notification: {}", e))
}

/// Test command to verify system context gathering
#[tauri::command]
pub async fn test_system_context(state: State<'_, AppState>) -> Result<String, String> {
    match gather_system_context(Some(&*state)).await {
        Ok(context) => {
            let formatted = format_system_context_for_agent(&context);
            Ok(formatted)
        }
        Err(e) => Err(format!("Failed to gather system context: {}", e)),
    }
}

/// Load audio settings from centralized settings into AppState
/// Used by: Application startup for audio configuration initialization
pub async fn load_audio_settings_from_centralized_settings(
    app_handle: &tauri::AppHandle,
    state: &crate::state::AppState,
) -> Result<(), String> {
    use crate::settings::manager::SettingsManager;

    let settings_manager = SettingsManager::new(app_handle.clone())
        .map_err(|e| format!("Failed to create settings manager: {}", e))?;

    let mut audio_settings = settings_manager
        .get_audio_settings()
        .await
        .map_err(|e| format!("Failed to get audio settings: {}", e))?;

    // CRITICAL FIX: Only update AppState if centralized settings has non-empty TTS provider
    // This prevents empty/uninitialized centralized settings from overriding correct AppState defaults
    // Note: "off" is a valid user preference for disabling TTS and should be honored
    let should_update_centralized_settings = {
        let current_tts_provider = state
            .get_tts_provider()
            .map_err(|e| format!("Failed to get TTS provider: {}", e))?;
        if !audio_settings.tts_provider.is_empty() {
            tracing::info!(
                "Loading TTS provider from centralized settings: {}",
                audio_settings.tts_provider
            );
            state
                .set_tts_provider(audio_settings.tts_provider.clone())
                .map_err(|e| format!("Failed to set TTS provider: {}", e))?;
            None // No need to update centralized settings
        } else {
            tracing::warn!(
                "Centralized settings TTS provider is empty ('{}'), keeping AppState default: {}",
                audio_settings.tts_provider,
                current_tts_provider
            );

            // Return the current valid AppState value for updating centralized settings
            Some(current_tts_provider)
        }
    };

    // Handle updating centralized settings outside the mutex scope
    if let Some(valid_tts_provider) = should_update_centralized_settings {
        let mut updated_audio_settings = audio_settings.clone();
        updated_audio_settings.tts_provider = valid_tts_provider.clone();

        if let Err(e) = settings_manager
            .set_audio_settings(&updated_audio_settings)
            .await
        {
            tracing::warn!(
                "Failed to update centralized settings with correct TTS provider: {}",
                e
            );
        } else {
            tracing::info!(
                "Updated centralized settings with correct TTS provider: {}",
                valid_tts_provider
            );
        }
    }

    // The voice plugin is a separate crate with no view of the settings store,
    // so the microphone choice is handed to it here. This is the only place it
    // is told, which is why a device picked in Audio settings also calls
    // `set_preferred_input_device` directly.
    crate::commands::audio_devices::convert_legacy_device_names_at_startup(
        app_handle,
        &mut audio_settings,
    )
    .await;
    tauri_plugin_voice_transcription::set_preferred_input_device(
        crate::commands::audio_devices::input_choice(&audio_settings),
    );
    let _ = state.set_output_device(crate::commands::audio_devices::output_choice(
        &audio_settings,
    ));

    // From here on, a microphone or speaker coming or going reaches the
    // windows showing the lists. Unconditional: the plugin's own watch waits
    // for microphone permission because it rebuilds a stream, and a list of
    // devices should not wait for permission it does not need.
    crate::commands::audio_devices::watch_audio_hardware(app_handle);

    // Juno's voice, resolved and in force before anything can speak in it,
    // and the local model warming in the background if Kokoro is the engine.
    // The same function runs after a reset; see `voices::apply_stored_voice`.
    if let Err(e) = crate::tts::voices::apply_stored_voice(app_handle, state).await {
        tracing::warn!("Could not put Juno's voice in force at startup: {}", e);
    }

    let _ = state.set_always_listening_active(audio_settings.always_listening_active);
    let _ = state.set_always_listening_sensitivity(audio_settings.always_listening_sensitivity);
    let _ = state.set_dictation_clipboard_enabled(audio_settings.dictation_copy_to_clipboard());
    let _ = state.set_dictation_insertion_mode(audio_settings.dictation_insertion_mode.clone());
    let _ = state.set_always_listening_wake_words(audio_settings.always_listening_wake_words);

    tracing::info!("Loaded audio settings from centralized settings into AppState");
    Ok(())
}

/// Save current AppState audio settings to centralized settings
/// Used by: Application shutdown and settings synchronization
pub async fn save_audio_settings_to_centralized_settings(
    app_handle: &tauri::AppHandle,
    state: &crate::state::AppState,
) -> Result<(), String> {
    use crate::settings::manager::SettingsManager;

    let settings_manager = SettingsManager::new(app_handle.clone())
        .map_err(|e| format!("Failed to create settings manager: {}", e))?;

    let mut audio_settings = settings_manager
        .get_audio_settings()
        .await
        .map_err(|e| format!("Failed to get audio settings: {}", e))?;

    // The engine and its voice are not copied back from AppState. They have
    // one writer, `tts::voices`, which writes the store and AppState together
    // under one lock; copying a stale AppState over the store here is how a
    // reset or a voice change made elsewhere could quietly revert.

    if let Ok(always_listening_active) = state.get_always_listening_active() {
        audio_settings.always_listening_active = always_listening_active;
    }

    if let Ok(output_choice) = state.get_output_device() {
        audio_settings.output_device = output_choice.as_ref().map(|c| c.name.clone());
        audio_settings.output_device_uid = output_choice.and_then(|c| c.uid);
    }

    if let Ok(always_listening_sensitivity) = state.get_always_listening_sensitivity() {
        audio_settings.always_listening_sensitivity = always_listening_sensitivity;
    }

    if let Ok(always_listening_wake_words) = state.get_always_listening_wake_words() {
        audio_settings.always_listening_wake_words = always_listening_wake_words;
    }

    // All mutex guards are automatically dropped here before the await
    settings_manager
        .set_audio_settings(&audio_settings)
        .await
        .map_err(|e| format!("Failed to save audio settings: {}", e))?;

    tracing::info!("Saved audio settings from AppState to centralized settings");
    Ok(())
}
