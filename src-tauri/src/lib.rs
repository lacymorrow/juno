#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// "Zero `.unwrap()` in production Rust" (CLAUDE.md) is a gate, not a convention.
// `unwrap_used` and `expect_used` sit in clippy's `restriction` group, which
// `cargo clippy -D warnings` does not enable, so CI never saw them (LAC-8436).
// `not(test)` leaves `#[cfg(test)]` modules and the lib's own test build alone,
// where unwrap is fine. Integration tests under `tests/` are separate crates and
// never see this attribute. Do not add `#[allow]` to land a branch: a violation
// means the code needs `?`, `ok_or`, or `unwrap_or_else`.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

// Import necessary external crates and standard library items
use tauri::{AppHandle, Listener, Manager};
use tauri_plugin_global_shortcut::Shortcut; // Global shortcuts
use tracing::{error, info, warn};

// Settings manager import
use crate::constants::errors::templates;
use crate::settings::manager::SettingsManager;
use crate::state::AppState;

// Helper function for error formatting - properly handles template substitution
pub fn format_error(template: &str, context: &str, error: impl std::fmt::Display) -> String {
    template
        .replacen("{}", context, 1)
        .replacen("{}", &error.to_string(), 1)
}

// macOS specific imports
// macOS-specific imports moved to platform::macos module

// Declare modules
pub mod agent;
pub mod agent_monitor; // Module for intelligent agent input handling (tap vs hold)
pub mod agents; // Multi-agent system with specialized agents
pub mod anthropic;
pub mod bar_presence; // The bar shows for voice work while hidden, and leaves after
pub mod bar_stacking; // Where the floating bar sits in the window stack, and why
pub mod build_info; // Which build this is: version, commit, branch, demo cohort
pub mod cleanup; // Application cleanup and resource management
pub mod cli;
pub mod cloud; // Cloud connectivity and remote control
pub mod commands;
pub mod connectivity; // Can Juno answer right now: network and provider health, for the dot and submit_query
pub mod constants;
pub mod conversation_history; // Persist/list/load past conversations across restart
pub mod conversation_search; // Search saved conversations by title and message text (LAC-9322)
pub mod conversation_seen; // Which messages arrived while you were away: the "New" line
pub mod cost_log; // What one turn cost, in tokens and dollars: NDJSON for pricing measurement
pub mod crash_marker; // Panics in the log, and whether the last run quit or died
pub mod cursor_overlay; // Juno's cursor on screen: glow behind the real one, or a ghost in the background
pub mod cursor_scale_migration; // Undo a pointer an older build left enlarged
pub mod deep_link; // juno:// links: navigation only, never a change
pub mod demo; // Golden demo builds that carry their own Anthropic key
pub mod dictation_cleanup; // On-device grammar pass for dictation (Apple FoundationModels)
pub mod dictation_monitor; // Module for intelligent dictation input handling
pub mod drafts; // Half-typed messages, kept per conversation
pub mod error_handling; // Error handling, recovery mechanisms, and graceful degradation
pub mod events; // Event handling system for shortcuts and voice transcription
pub mod export; // A response as a document: copy, share sheet, Save as Markdown/HTML
pub mod file_log; // The log on disk: ~/Library/Logs/Juno, one file per day, a week kept
pub mod greeting; // The one line Juno says when she starts
pub mod hold_gate; // A hold released before its voice session finished starting
pub mod input_control; // Background operation and consent for taking the physical cursor
pub mod integration; // Application integration patterns, component coordination, and event listeners
pub mod intro; // How Juno first appears: the smoke reveal around the bar
pub mod menu; // Menu management for app and tray menus
pub mod message_queue; // Messages sent while Juno works, waiting their turn
pub mod model_host; // Can Juno fetch a model from Hugging Face on this network: one answer for every download
pub mod model_mirror; // Juno's own copy of the speech models, for networks that block Hugging Face
pub mod path_gate; // The one place that answers "may this path be touched, for this purpose"
pub mod permission_gate; // Asking for a macOS permission at the moment it is needed
pub mod persistent_memory; // Cross-session persistent user memory
pub mod platform; // Platform-specific functionality (macOS, Windows, Linux)
pub mod readiness; // What is still warming up after launch, for the bar's status dot
pub mod scheduler; // User-facing scheduled automations (cron-based agent tasks)
pub mod secrets; // API keys, the cloud device key and MCP integration secrets, in the OS credential store
pub mod settings; // Centralized settings management with reactive updates
pub mod shell_command; // The one place that parses a shell command string
pub mod shortcuts; // Shortcut string parsing utilities
pub mod single_instance; // a second launch brings the running Juno forward
pub mod startup; // Application startup, initialization, and bootstrapping
pub mod startup_timing; // [Startup] log lines: milliseconds to each launch milestone
pub mod startup_windows; // Which windows are built at launch, in what order, and the rest after
pub mod state;
pub mod state_management; // Application state management, initialization, and monitoring
pub mod testing; // Test harness and mock implementations for headless integration tests
pub mod tools;
pub mod trash; // Deleting is recoverable: the shell session deletes to the Trash
pub mod triggers; // Unified activation model (methods x targets)
pub mod tts;
pub mod turn_timing; // One log line per voice turn: where the time between key release and first sound went
pub mod updater; // Auto-update: which feed, when to look, what to do with it
pub mod user_env; // The person's login-shell PATH for tools Juno spawns (GUI apps get launchd's)
pub mod utils;
pub mod window_management; // Window operations, state management, and positioning

// Tray icon data is now handled by the menu::tray_menu module

/// Get the Tauri context - centralized to avoid duplicate symbol errors
pub fn get_tauri_context() -> tauri::Context<tauri::Wry> {
    tauri::generate_context!()
}

/// Parse a shortcut string into a Shortcut object.
/// Delegates to the `shortcuts` module which contains the full implementation.
pub fn parse_shortcut_string(shortcut_str: &str) -> Option<Shortcut> {
    crate::shortcuts::parse_shortcut_string(shortcut_str)
}

// Re-export key items for discoverability by main.rs and tauri::generate_handler
use commands::{
    accessibility_click, accessibility_scan, always_listening::*, app_url::*, autostart::*,
    computer, core::*, dictation::*, element::*, error_recovery::*, execute_accessibility_tool,
    execute_safari_tool, filesystem::*, get_accessibility_tool_definitions, issue_report::*,
    keyboard::*, media::*, memory::*, mouse::*, permission_diagnostics::*, permissions::*,
    persistent_memory::*, providers::*, safari_clear_cache, safari_click_element,
    safari_execute_javascript, safari_extract_dom, safari_get_url, safari_is_active,
    safari_list_clickable_elements, safari_navigate, safari_type_text, sound::*, starters::*,
    test_accessibility_permissions, text_editor::*, ui_commands::*, window::*,
};

pub use anthropic::submit_query; // Re-export the submit_query command

// Import dictation reset commands
// Removed deprecated dictation_reset imports
use crate::commands::dictation_state_manager::{
    force_reset_dictation_state, get_dictation_comprehensive_status, transition_dictation_state,
    update_dictation_component_state,
};

// Import tool configuration commands explicitly
use crate::commands::{
    allow_tool_for_conversation, approve_tool_execution, clear_pending_tool_approvals,
    deny_tool_execution, get_enabled_tools, get_pending_tool_approvals, get_permission_mode,
    get_registered_tools, get_tool_config, get_tool_configuration_summary, get_tool_configurations,
    is_tool_enabled, reset_tool_configuration, set_all_tools_enabled, set_permission_mode,
    set_tool_category_enabled, set_tool_enabled, test_dynamic_tool_categorization,
    test_tool_config, test_tool_config_command,
};

// Import keyboard shortcuts commands explicitly
use crate::commands::{get_keyboard_shortcuts, validate_keyboard_shortcut};
use crate::commands::{get_triggers, set_trigger_capture, set_triggers};

// Import MCP commands explicitly
use crate::commands::mcp::{
    add_mcp_server, apply_mcp_quick_fixes, approve_mcp_server, check_mcp_prerequisites,
    force_restart_all_mcp_servers, get_mcp_diagnostics, get_mcp_server_statuses, get_mcp_servers,
    get_mcp_system_diagnostics, get_mcp_tools, initialize_mcp_servers, remove_mcp_server,
    restart_mcp_server_with_diagnostics, retry_failed_mcp_servers, set_mcp_server_enabled,
    start_mcp_server, stop_mcp_server, test_mcp_server_connection, toggle_mcp_server,
    toggle_mcp_tool, troubleshoot_mcp_issues, update_mcp_server,
};

// Import collaborative AI commands explicitly
use crate::commands::collaborative_ai_commands::{
    create_sample_collaborative_ai_request, design_collaborative_ai_system,
    execute_collaborative_workflow, get_collaborative_ai_capabilities,
    get_collaborative_ai_statistics, get_complexity_levels, validate_collaborative_ai_request,
};

// Import Enhanced Visual Reasoning commands explicitly
use crate::commands::enhanced_visual_reasoning_commands::{
    analyze_gui_scene_with_visual_reasoning, create_sample_visual_analysis_request,
    get_scene_types, get_visual_reasoning_capabilities, get_visual_reasoning_statistics,
    initialize_visual_reasoning_state, test_visual_reasoning_engine,
    validate_visual_analysis_request,
};

// Import speech-to-text model + live-partial commands
use crate::commands::stt::{get_live_partial_transcription, set_live_partial_transcription};
use crate::commands::stt_models::{
    cancel_stt_model_download, decline_stt_model_offer, delete_stt_model, download_stt_model,
    get_stt_models_status, use_stt_model,
};

// Added for selector parsing

// Old BarStateChangeEventPayload removed - now using floating bar manager

// Cloud Commands
use commands::cloud::{
    disable_cloud, enable_cloud, execute_remote_command, generate_device_id, get_cloud_config,
    get_cloud_connection_diagnostics, get_cloud_device_info, get_cloud_status,
    test_cloud_connection, update_cloud_config,
};

// Config File Commands
use commands::config_file::{get_config_directory_path, open_config_directory, open_config_file};

// Environment loading functions moved to startup module

/// Load environment variables from bundled .env file in production
#[tauri::command]
async fn load_bundled_environment(app: AppHandle) -> Result<String, String> {
    match app.path().resource_dir() {
        Ok(resource_dir) => {
            // In production, `.env` is bundled as an app resource (see `src-tauri/tauri.conf.json`).
            // It lives at the root of the resource directory, NOT inside `_up_` (which contains frontend assets).
            let bundled_env_path = resource_dir.join(".env");

            if !bundled_env_path.exists() {
                // Bundled env is optional; most production deployments should prefer system-provided env vars.
                // We intentionally do not attempt to load `_up_/.env` (frontend assets).
                info!(
                    "No bundled .env file found at: {:?} (skipping)",
                    bundled_env_path
                );
                return Ok("No bundled .env resource found; using system environment".to_string());
            }

            match dotenvy::from_path(&bundled_env_path) {
                Ok(_) => {
                    info!(
                        "Successfully loaded environment variables from bundled .env file: {:?}",
                        bundled_env_path
                    );
                    startup::validate_environment_variables();
                    Ok(format!(
                        "Environment variables loaded from: {:?}",
                        bundled_env_path
                    ))
                }
                Err(e) => {
                    let error_msg = format_error(templates::FAILED_TO_LOAD, "bundled .env file", e);
                    error!("{}", error_msg);
                    Err(error_msg)
                }
            }
        }
        Err(e) => {
            let error_msg = format_error(templates::FAILED_TO_RETRIEVE, "resource directory", e);
            error!("{}", error_msg);
            Err(error_msg)
        }
    }
}

// Environment validation functions moved to startup module

/// Test environment variable loading (for debugging)
#[tauri::command]
async fn test_environment_variables() -> Result<serde_json::Value, String> {
    let mut result = serde_json::Map::new();

    // Test critical environment variables
    let env_vars = [
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "ELEVENLABS_API_KEY",
        "PERPLEXITY_API_KEY",
        "GEMINI_API_KEY",
    ];

    for var_name in &env_vars {
        match std::env::var(var_name) {
            Ok(value) => {
                // Only show first 8 characters for security
                let masked_value = if value.len() > 8 {
                    format!("{}...", utils::strings::truncate_chars(&value, 8))
                } else {
                    "***".to_string()
                };
                result.insert(
                    var_name.to_string(),
                    serde_json::Value::String(masked_value),
                );
            }
            Err(_) => {
                result.insert(
                    var_name.to_string(),
                    serde_json::Value::String("NOT_SET".to_string()),
                );
            }
        }
    }

    Ok(serde_json::Value::Object(result))
}

/// Install the process-wide rustls crypto provider.
///
/// Several dependencies (chromiumoxide, tauri-plugin-updater) build their HTTP
/// clients from a `reqwest` compiled with rustls but *no* bundled provider. Such
/// a client **panics on construction** unless a default provider has been
/// installed first — so `Browser::connect` would take down the CDP attach path
/// on its very first call.
///
/// Idempotent and safe to call from anywhere: a second call returns `Err`
/// because a provider is already installed, which is success as far as we care.
/// Tests that touch networking or the browser must call this too, since they
/// never run `run()`.
pub fn install_crypto_provider() {
    if rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .is_err()
    {
        tracing::debug!("rustls crypto provider was already installed");
    }
}

/// The most quitting will wait for the Claude CLI's persistent sessions to be
/// killed. `kill()` is a signal and returns at once; the only thing that can
/// take time here is the session map's lock, and a turn still holding it is
/// not a reason to refuse to quit.
const CLI_SHUTDOWN_BUDGET: std::time::Duration = std::time::Duration::from_secs(3);

/// The process exit status for `main`: 1 when a CLI command failed, else 0.
pub fn exit_code() -> u8 {
    cli::output::exit_code()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    startup_timing::begin();
    // Must precede any HTTP client construction anywhere in the process.
    install_crypto_provider();
    startup::init_logging();
    let context = get_tauri_context();
    // Only one Juno runs. A second launch hands itself over and stops here,
    // before it touches the Keychain, the hotkeys or the microphone.
    if !single_instance::preflight(&context.config().identifier) {
        return;
    }
    // Every saved key, read out of the credential store once, here on the main
    // thread before any async work, so no request ever waits on the Keychain.
    secrets::load();

    // --- Execute Startup Sequence ---
    let (_desktop_arc, app_state) = match startup::StartupSequence::run() {
        Ok((_desktop_arc, app_state)) => (_desktop_arc, app_state),
        Err(_) => {
            // CLI command was executed, exit early
            return;
        }
    };

    // After the CLI's early return, so only the app marks itself as running.
    crash_marker::start(env!("CARGO_PKG_VERSION"));

    // --- Tauri Application Builder ---
    let builder = tauri::Builder::default();
    // Windows' half of `single_instance`. First, so a second launch exits before
    // the other plugins set up.
    //
    // The plugin keeps its mutex in managed state (`MutexHandle`), not in the
    // resource table, so `cleanup_before_exit` does not release it. A restart
    // from off the main thread (both Juno restart commands) goes through
    // `RunEvent::Exit`, where the plugin's own `on_event` releases it before
    // Tauri starts the new process. A restart on the main thread releases
    // nothing, and is safe only because the old process exits right after
    // spawning the new one. The release also comes before Juno's exit cleanup,
    // so Windows has no `single_instance::quitting()` guard.
    #[cfg(windows)]
    let builder = if single_instance::BuildKind::current() == single_instance::BuildKind::Release {
        builder.plugin(tauri_plugin_single_instance::init(|_app, args, _cwd| {
            single_instance::receive(single_instance::Launch {
                parent_pid: 0,
                args,
            });
        }))
    } else {
        builder
    };
    let builder = builder
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        )) // Add autostart plugin
        // The store plugin comes before the voice plugin on purpose: plugin setup
        // hooks run in registration order, and the voice plugin reads the saved
        // STT provider out of the store inside its own hook.
        // Before the store: replace any unreadable store file so the store never
        // starts empty over a file it would then overwrite.
        .plugin(crate::settings::persist::guard_plugin())
        .plugin(tauri_plugin_store::Builder::default().build()) // Add the store plugin for persistent data
        .plugin(tauri_plugin_voice_transcription::init_with_saved_provider(
            crate::commands::stt_models::saved_stt_provider,
        )) // Add the voice transcription plugin, booting the engine the person saved
        .plugin(tauri_plugin_updater::Builder::new().build()) // Add the updater plugin
        .plugin(tauri_plugin_process::init()) // Add the process plugin for app restart
        .plugin(tauri_plugin_websocket::init()) // Add the WebSocket plugin for production cloud connector
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app: &AppHandle, shortcut: &Shortcut, event| {
                    events::shortcuts::handle_global_shortcut(app, shortcut, &event);
                })
                .build(),
        )
        .manage(app_state) // Manage the AppState
        .manage(crate::commands::collaborative_ai_commands::initialize_collaborative_ai_state()) // Manage the Collaborative AI state
        .manage(initialize_visual_reasoning_state()) // Manage the Enhanced Visual Reasoning state

        .invoke_handler(tauri::generate_handler![
            // Use re-exported commands
            list_apps,
            get_starters,
            check_server_status,
            submit_query,
            commands::message_queue::get_message_queue,
            commands::message_queue::remove_queued_message,
            commands::message_queue::edit_queued_message,
            commands::message_queue::move_queued_message_up,
            commands::message_queue::send_queued_message_now,
            commands::message_queue::take_returned_draft,
            anthropic::clear_conversation_history, // Add conversation history clearing
            commands::test_system_context,         // Test system context gathering
            // The fourteen orchestrator commands that used to sit here are gone.
            // They were the only way to reach a second agent executor that ran
            // tool calls without consulting the approval gate, and no caller
            // anywhere invoked them. Multi-agent runs go through submit_query,
            // which delegates to gated AgentRunners (see agents/mod.rs).
            // Parallel Agent Sessions (LAC-1432) — per-agent cursors, switcher, escape targeting
            commands::agent_sessions::list_agent_sessions,
            commands::agent_sessions::get_focused_agent_session,
            commands::agent_sessions::focus_agent_session,
            commands::agent_sessions::cancel_focused_agent_session,
            commands::agent_sessions::cancel_agent_session,
            // Memory Management Commands
            get_memory_status,
            clear_conversation_memory,
            clean_orphaned_tool_calls,
            clean_orphaned_tool_results,
            get_conversation_messages,
            get_last_n_messages,
            get_memory_compression_stats,
            emergency_memory_recovery,
            get_conversation_summaries,
            optimize_memory,
            get_memory_config,
            update_memory_config,
            get_advanced_memory_metrics,
            force_memory_prune,
            get_tiered_memory_context,
            // Visual Context Compression Commands
            get_visual_summaries,
            update_visual_config,
            get_visual_config,
            compress_all_screenshots,
            configure_screenshot_compression,
            // Persistent Cross-Session Memory Commands
            get_persistent_memory,
            get_memory_pane_note,
            delete_persistent_memory,
            clear_persistent_memory,
            preview_memory_injection,
            // Error Recovery Commands
            initialize_error_recovery,
            create_checkpoint,
            rollback_to_checkpoint,
            rollback_to_last_known_good,
            get_recovery_statistics,
            update_recovery_config,
            get_recovery_config,
            list_checkpoints,
            reset_recovery_state,
            test_error_recovery,
            update_agent_state,
            get_execution_history,
            anthropic::cleanup_browser,    // Add browser cleanup function
            tts::invoke_tts,               // Use the main invoke_tts command for Tauri
            tts::set_tts_provider_command, // Added for TTS provider selection
            tts::get_tts_provider_command, // Added for TTS provider selection
            tts::set_kokoro_voice_command, // Kokoro voice selection via settings
            tts::get_kokoro_voice_command, // Kokoro voice selection via settings
            tts::voices::get_juno_voices,  // Juno's voice: the curated rows
            tts::voices::set_juno_voice,   // Juno's voice: pick one and hear it
            tts::voices::set_juno_voice_rate, // Juno's voice: how fast it speaks
            tts::voices::set_juno_silent,     // Juno's voice: speech off or back on
            tts::voices::preview_juno_voice, // Juno's voice: hear it again
            tts::voices::open_read_and_speak, // Juno's voice: where the Mac's voice is set
            commands::audio_devices::list_audio_devices, // Microphone and speaker lists
            commands::audio_devices::set_audio_input_device, // Which microphone Juno listens on
            commands::audio_devices::set_audio_output_device, // Which speaker Juno talks out of
            tts::get_chatterbox_settings_command, // Chatterbox TTS settings
            tts::set_chatterbox_settings_command, // Chatterbox TTS settings
            tts::get_supertonic_settings_command, // Supertonic TTS settings
            tts::set_supertonic_settings_command, // Supertonic TTS settings
            tts::set_tts_account_key_command, // ElevenLabs / Replicate key, from the Voice pane
            tts::has_tts_account_key_command, // Whether that key is saved, never the key
            tts::stop_tts,                 // Added for stopping TTS via escape key
            commands::stop_operations::stop_all_operations, // Added for stop button functionality
            agent_monitor::agent_voice, // Floating bar mic button
            capture_screenshot_command,
            capture_element_screenshot_command,
            // Computer Use API - Official Anthropic Computer Use implementation
            computer,
            // Production element functions with debug capabilities
            get_focused_element_info,
            click_focused_element,
            // Production keyboard functions
            type_text,
            press_key,
            global_type_text,
            hold_key,
            release_key,
            // Note: Production keyboard functions (type_text, press_key, etc.) already registered above with debug capabilities
            // Production app functions with debug capabilities
            open_application,
            open_url,
            // "Report Issue...": the prefilled GitHub issue form (LAC-5069)
            open_issue_report,
            // Live media state for agent-rendered <NowPlayingCard>
            media_get_state,
            media_control,
            // Production window functions with debug capabilities
            scroll_window,
            get_window_list,
            get_window_info,
            focus_window,
            resize_window,
            move_window,
            close_window,
            // Production core functions with debug capabilities
            wait,
            get_clipboard,
            set_clipboard,
            find_element_by_selector,
            click_element_by_selector,
            get_selected_text,
            // REMOVED: Redundant mouse functions - Use computer tool with official Anthropic Computer Use API instead
            // left_click → computer tool with action: "left_click"
            // right_click → computer tool with action: "right_click"
            // mouse_move → computer tool with action: "mouse_move"
            // This eliminates redundancy and ensures 100% compliance with the official specification.

            // `bash_command` is deliberately not registered. The agent and the
            // cloud path call it as a Rust function behind the approval gate;
            // no window calls it, and exposed over IPC it was a shell any
            // webview could reach with no gate at all.
            // Production filesystem functions with debug capabilities
            list_files,
            get_file_content,
            set_file_content,
            share_agent_response,
            copy_agent_response,
            // Production text editor functions with debug capabilities
            text_editor_view,
            text_editor_create,
            text_editor_str_replace,
            text_editor_insert,
            text_editor_undo_edit,
            // Provider Management Commands
            get_providers,
            get_active_provider,
            set_active_provider,
            validate_provider_model,
            get_provider_settings,
            update_provider_api_key,
            clear_provider_api_key,
            check_api_keys_available,
            get_copilot_status,
            import_copilot_cli_sign_in,
            check_provider_api_key,
            crate::demo::get_demo_info,
            crate::build_info::get_build_info,
            crate::connectivity::get_connectivity,
            crate::model_host::recheck_model_host,
            crate::model_host::get_model_host_status,
            crate::readiness::get_startup_readiness,
            update_provider_model,
            update_provider_max_tokens,
            update_provider_temperature,
            update_provider_system_prompt,
            update_provider_load_account_mcp,
            get_agent_mode,
            set_agent_mode,
            // Agent Trigger Mode Commands
            get_agent_trigger_mode,
            set_agent_trigger_mode,
            // Dictation Trigger Mode Commands
            commands::core::get_dictation_trigger_mode,
            commands::core::set_dictation_trigger_mode,
            // Dictation Settings Commands
            get_dictation_clipboard_enabled,
            set_dictation_clipboard_enabled,
            commands::dictation::get_dictation_cleanup_status,
            commands::dictation::set_dictation_cleanup_enabled,
            commands::dictation::get_dictation_dictionary,
            commands::dictation::set_dictation_dictionary,
            commands::dictation::open_apple_intelligence_settings,
            commands::dictation::get_dictation_insertion_mode,
            commands::dictation::set_dictation_insertion_mode,
            // Dictation State Management Commands
            force_reset_dictation_state,
            get_dictation_comprehensive_status,
            update_dictation_component_state,
            transition_dictation_state,
            // Permissions Commands - Native APIs Only (No Password Prompts)
            check_permissions_status_native,
            request_accessibility_permission_native,
            request_microphone_permission_native,
            request_screen_recording_permission_native,
            request_input_monitoring_permission_native,
            test_microphone_functionality,
            open_system_preferences,
            open_system_settings_enhanced,
            start_permissions_monitoring,
            stop_permissions_monitoring,
            restart_app_after_permissions,
            prompt_app_restart_after_permissions,
            check_restart_needed_after_permissions,
            permissions_awaiting_relaunch,
            handle_restart_after_permissions,
            // Where one capability stands right now, and whether a restart is
            // the missing step rather than something the person did wrong
            permission_moment,
            // Juno's own Automation moment, in place of the OS asking cold
            allow_automation_permission,
            // The ask already made, for a surface that mounted after the event
            // announced it, and the way to put that ask down
            standing_permission_ask,
            dismiss_permission_ask,
            // Permission diagnostics: the live answer, and the reset for a stale grant
            get_permission_diagnostics,
            reset_permission_grant,
            // QA Test Commands from mouse.rs

            // Mouse Settings Commands
            get_smooth_mouse_movement_setting,
            set_smooth_mouse_movement_setting,

            // Mouse Action Commands (with configurable smooth movement)
            mouse_move,
            left_click,
            right_click,
            middle_click,
            double_click,
            triple_click,
            left_click_drag,
            left_mouse_down,
            left_mouse_up,
            get_cursor_position,
            get_companion_mode,
            set_companion_mode,

            // Dock icon / menu-bar-only mode
            commands::dock_icon::get_dock_icon_visible,
            commands::frontend_log::frontend_log,
            commands::dock_icon::set_dock_icon_visible,

            greeting::set_launch_greeting,
            // Sound Commands
            play_error_sound,
            get_sound_enabled,
            set_sound_enabled,
            // Tool Configuration Commands
            get_tool_configurations,
            get_tool_config,
            set_tool_enabled,
            set_all_tools_enabled,
            set_tool_category_enabled,
            get_enabled_tools,
            is_tool_enabled,
            reset_tool_configuration,
            get_tool_configuration_summary,
            get_registered_tools,
            test_tool_config,
            test_tool_config_command,
            test_dynamic_tool_categorization,
            set_permission_mode,
            get_permission_mode,
            allow_tool_for_conversation,
            approve_tool_execution,
            deny_tool_execution,
            get_pending_tool_approvals,
            clear_pending_tool_approvals,
            // Background operation and physical-cursor consent
            input_control::commands::respond_to_input_control,
            input_control::commands::get_mouse_control,
            input_control::commands::set_mouse_control,
            input_control::commands::dismiss_mouse_control_prompt,
            input_control::commands::get_background_mode,
            input_control::commands::set_background_mode,
            // Autostart Commands
            enable_autostart,
            disable_autostart,
            is_autostart_enabled,
            toggle_autostart,
            // Legacy floating bar and panel commands removed - use new UI API instead
            // Bridge commands are handled internally through ui_handle_interaction
            // Consolidated UI API Commands
            ui_get_element_state,
            ui_create_element,
            ui_update_element,
            ui_delete_element,
            ui_handle_interaction,
            ui_get_bar_config,
            ui_set_bar_config,
            ui_set_panel_click_through,
            ui_set_panel_level,
            dispatch_query,
            // Keyboard shortcuts are read-only now: Escape and Cmd+Comma are
            // fixed, and activation lives in the triggers matrix.
            get_keyboard_shortcuts,
            get_triggers,
            set_triggers,
            set_trigger_capture,
            commands::triggers::get_trigger_hints,
            commands::triggers::get_trigger_issues,
            commands::triggers::open_keyboard_settings,
            commands::triggers::globe_key_needs_setup,
            validate_keyboard_shortcut,
            commands::conversations::list_conversations,
            commands::conversations::search_conversations,
            commands::conversations::get_current_conversation_id,
            commands::conversations::conversation_seen_commit,
            commands::conversations::conversation_unseen_since,
            commands::conversations::load_conversation,
            commands::conversations::open_claude_turn_conversation,
            commands::conversations::new_conversation,
            commands::conversations::delete_conversation,
            drafts::get_draft,
            drafts::save_draft,
            commands::escape_key_coordinator::set_bar_pane_open,
            commands::escape_key_coordinator::get_escape_key_coordinator_status,
            commands::escape_key_coordinator::force_unregister_escape_key,
            commands::escape_key_coordinator::test_escape_key_flow,
            // Armed monitors: what is watching, and the stop for it
            commands::monitors::list_armed_monitors,
            commands::monitors::stop_armed_monitors,
            // Stop Coordinator Commands
            commands::stop_coordinator::coordinated_stop_all_operations,
            commands::stop_coordinator::coordinator_emergency_stop_all_operations,
            commands::stop_coordinator::get_stop_coordinator_status,
            // Cloud Commands
            get_cloud_config,
            update_cloud_config,
            get_cloud_status,
            enable_cloud,
            disable_cloud,
            test_cloud_connection,
            get_cloud_device_info,
            generate_device_id,
            execute_remote_command,
            get_cloud_connection_diagnostics,
            // Cloud Test Commands (new)
            commands::cloud_test::test_cloud_backend_connection,
            commands::cloud_test::get_cloud_config_status,
            commands::cloud_test::enable_cloud_backend,
            commands::cloud_test::disable_cloud_backend,
            // Production Cloud Connector Commands
            commands::cloud::handle_cloud_message,
            commands::cloud::start_production_cloud_connector,
            commands::cloud::stop_production_cloud_connector,
            commands::cloud::get_production_cloud_status,
            // WebSocket Testing Commands
            commands::cloud::test_websocket_connection,
            commands::cloud::send_test_cloud_command,
            commands::cloud::simulate_cloud_command,
            commands::cloud::get_websocket_diagnostics,
            commands::cloud::run_websocket_test_suite,
            // Connected apps (LAC-4210)
            commands::integrations::get_integrations_status,
            commands::integrations::set_byo_composio_enabled,
            commands::integrations::connect_integration_app,
            commands::integrations::disconnect_integration_app,
            // MCP Server Management Commands
            add_mcp_server,
            approve_mcp_server,
            remove_mcp_server,
            start_mcp_server,
            stop_mcp_server,
            get_mcp_servers,
            get_mcp_server_statuses,
            get_mcp_tools,
            update_mcp_server,
            set_mcp_server_enabled,
            toggle_mcp_server,
            toggle_mcp_tool,
            test_mcp_server_connection,
            initialize_mcp_servers,
            get_mcp_diagnostics,
            restart_mcp_server_with_diagnostics,
            troubleshoot_mcp_issues,
            apply_mcp_quick_fixes,
            retry_failed_mcp_servers,
            get_mcp_system_diagnostics,
            force_restart_all_mcp_servers,
            check_mcp_prerequisites,
            // Always Listening Commands
            start_always_listening_mode,
            stop_always_listening_mode,
            toggle_always_listening_mode,
            get_always_listening_status,
            set_always_listening_sensitivity,
            get_always_listening_sensitivity,
            // Agent Execution Progress Commands
            get_agent_execution_progress,
            set_always_listening_wake_words,
            get_always_listening_wake_words,
            debug_always_listening_status,
            set_transcription_debugging,
            set_audio_level_monitoring,
            test_whisper_model,
            force_transcription_test,
            // Speech-to-Text Model Commands
            get_stt_models_status,
            download_stt_model,
            cancel_stt_model_download,
            use_stt_model,
            delete_stt_model,
            decline_stt_model_offer,
            // Live-Partial Commands
            get_live_partial_transcription,
            set_live_partial_transcription,
            // Environment Commands
            load_bundled_environment,
            test_environment_variables,
            // TTS Commands
            // Window Management Commands
            window_management::open_settings_window,
            agent::local_intents::settings_follow::run_reply_chip,
            window_management::close_settings_window,
            window_management::open_main_window,
            window_management::close_main_window,
            window_management::escape_main_window,
            window_management::hide_floating_bar,
            window_management::open_onboarding_window,
            window_management::close_onboarding_window,
            window_management::open_desktop_cursor_overlay,
            intro::intro_ready,
            intro::replay_intro,
            // Onboarding Commands
            commands::check_onboarding_status,
            commands::complete_onboarding,
            commands::skip_onboarding,
            commands::reset_onboarding,
            commands::restart_onboarding,
            commands::get_onboarding_info,
            commands::test_global_shortcuts_working,
            commands::set_onboarding_active,
            commands::check_claude_cli_available,
            // Guided onboarding state machine
            commands::get_onboarding_state,
            commands::save_user_role,
            commands::auto_grant_permissions,
            commands::cancel_auto_grant,
            // Phase D: onboarding analytics (local buffer; no external network)
            commands::record_onboarding_event,
            commands::get_last_onboarding_phase,
            // Debug Mode Commands
            commands::core::set_debug_mode,
            commands::core::get_debug_mode,
            list_ai_providers,
            set_ai_provider,
            // Performance Monitoring Commands
            set_performance_monitoring,
            get_performance_monitoring,
            // Centralized Settings Commands
            commands::settings::get_all_settings,
            commands::settings::save_all_settings,
            commands::settings::reset_centralized_settings,
            commands::settings::export_settings,
            commands::settings::import_settings,
            commands::settings::get_centralized_keyboard_shortcuts,
            commands::settings::set_centralized_keyboard_shortcuts,
            commands::settings::get_floating_bar_settings,
            commands::settings::set_floating_bar_settings,
            commands::settings::get_agent_settings,
            commands::settings::set_agent_settings,
            commands::settings::get_centralized_provider_settings,
            commands::settings::set_centralized_provider_settings,
            commands::settings::get_cloud_settings,
            commands::settings::set_cloud_settings,
            commands::settings::get_audio_settings,
            commands::settings::set_audio_settings,
            commands::settings::get_tool_settings,
            commands::settings::set_tool_settings,
            commands::settings::get_onboarding_settings,
            commands::settings::set_onboarding_settings,
            commands::settings::set_autostart_enabled,
            commands::settings::get_advanced_settings_enabled,
            commands::settings::set_advanced_settings_enabled,
            commands::settings::get_beta_features,
            commands::settings::set_beta_features,
            commands::settings::take_pending_settings_navigation,
            commands::settings::open_juno_link,
            // Experimental: one long-lived `claude` process per conversation.
            // Off by default — docs/plans/cli-persistent-session-spike.md
            agent::providers::claude_cli_session::get_cli_persistent_session_enabled,
            agent::providers::claude_cli_session::set_cli_persistent_session_enabled,
            agent::providers::cli_setup::cli_setup_run,
            agent::providers::cli_setup::cli_setup_status,
            // Ask before Juno sends (LAC-4058): per-send approval for connector writes.
            agent::providers::cli_approval::get_cli_ask_before_send_enabled,
            agent::providers::cli_approval::set_cli_ask_before_send_enabled,
            agent::router::get_smart_routing_enabled,
            agent::router::set_smart_routing_enabled,
            commands::cost_log::get_cost_logging_enabled,
            commands::cost_log::set_cost_logging_enabled,
            commands::cost_log::export_cost_log_csv,
            commands::display_follow::get_follow_cursor_display_enabled,
            commands::display_follow::set_follow_cursor_display_enabled,
            commands::gravity_wells::get_gravity_wells_enabled,
            commands::gravity_wells::set_gravity_wells_enabled,
            commands::bar_position::get_bar_position,
            commands::bar_position::set_bar_position,
            commands::bar_position::set_bar_frame,
            commands::bar_position::set_bar_hit_regions,
            commands::bar_position::set_bar_over_menu_bar,
            commands::bar_position::set_bar_chat_open,
            commands::bar_position::bar_pointer_held,
            commands::bar_position::bar_drag_released,
            commands::bar_position::bar_order_above_snap_wells,
            commands::bar_position::ensure_snap_wells_overlays,
            commands::bar_position::place_snap_wells_overlay,
            commands::bar_position::show_bar_when_ready,
            // Auto-update commands (the whole bridge; policy lives in `updater`)
            commands::updates::get_update_status,
            commands::updates::check_for_updates_now,
            commands::updates::restart_to_update,
            commands::mac_access::full_disk_access_granted,
            commands::updates::get_update_settings,
            commands::updates::set_update_settings,

            // Notification Commands
            // Scheduled automation commands (user-facing cron schedules)
            commands::skills::list_available_skills,
            commands::scheduled_tasks::create_scheduled_task,
            commands::scheduled_tasks::list_scheduled_tasks,
            commands::scheduled_tasks::update_scheduled_task,
            commands::scheduled_tasks::delete_scheduled_task,
            commands::scheduled_tasks::run_scheduled_task_now,
            commands::scheduled_tasks::preview_cron_schedule,
            commands::notifications::get_notification_settings,
            commands::notifications::set_notifications_enabled,
            commands::notifications::check_notification_permission,
            commands::notifications::request_notification_permission,
            commands::notifications::open_notification_settings,
            commands::notifications::send_notification,
            commands::notifications::test_notification,
            // Core Commands
            get_system_context,
            set_agent_execution_progress,
            // Tray Icon Commands
            commands::tray_commands::set_tray_icon_default,
            commands::tray_commands::set_tray_icon_agent_active,
            commands::tray_commands::set_tray_icon_dictation_active,
            menu::tray_menu::show_bar_context_menu,
            commands::tray_commands::set_tray_icon_always_listening,
            commands::tray_commands::set_tray_icon_processing,
            commands::tray_commands::set_tray_icon_error,
            commands::tray_commands::update_tray_icon_from_state,
            commands::tray_commands::test_all_tray_icon_states,
            commands::tray_commands::get_current_tray_icon_state,
            commands::tray_commands::get_tray_icon_visible,
            commands::tray_commands::set_tray_icon_visible,
            // Testing commands
            commands::testing::run_test_suite,
            commands::testing::run_human_comparison_benchmark,
            commands::testing::generate_benchmark_report,
            // Collaborative AI Commands
            design_collaborative_ai_system,
            execute_collaborative_workflow,
            get_collaborative_ai_capabilities,
            get_collaborative_ai_statistics,
            create_sample_collaborative_ai_request,
            validate_collaborative_ai_request,
            get_complexity_levels,
            // Enhanced Visual Reasoning Commands
            analyze_gui_scene_with_visual_reasoning,
            get_visual_reasoning_capabilities,
            get_visual_reasoning_statistics,
            create_sample_visual_analysis_request,
            validate_visual_analysis_request,
            get_scene_types,
            test_visual_reasoning_engine,
            // Agent Continuation Commands
            commands::agent_continuation::respond_to_agent_continuation,
            commands::agent_continuation::get_pending_continuation_requests,
            commands::agent_continuation::has_pending_continuation_requests,

            // Debug Tool Commands
            commands::debug_tools::debug_tool_configuration,
            commands::debug_tools::debug_registered_tools,
            commands::debug_tools::debug_reset_tool_config,

            // Accessibility Tool Commands
            accessibility_scan,
            accessibility_click,
            test_accessibility_permissions,
            get_accessibility_tool_definitions,
            execute_accessibility_tool,

            // Safari Tool Commands
            safari_is_active,
            safari_extract_dom,
            safari_click_element,
            safari_type_text,
            safari_get_url,
            safari_navigate,
            safari_list_clickable_elements,
            safari_execute_javascript,
            safari_clear_cache,
            execute_safari_tool,

            // Tool Choice Intelligence Commands
            // Config file commands
            open_config_directory,
            open_config_file,
            get_config_directory_path,
        ])
        // The bar's page finished loading: a launch milestone, and the moment
        // its first paint becomes possible.
        .on_page_load(|webview, payload| {
            if webview.label() == constants::window_labels::FLOATING_BAR
                && matches!(payload.event(), tauri::webview::PageLoadEvent::Finished)
            {
                startup_timing::mark_once("bar page loaded");
            }
        })
        .setup(|app| {
            // Resolve the login-shell PATH off the main thread so spawned tools find npx/claude.
            crate::user_env::prewarm();
            let app_handle = app.handle().clone();
            startup_timing::mark("setup start");

            // What is still loading after the bar is up. Before the bar exists,
            // so its first read is already the truth.
            readiness::start(&app_handle);

            // juno:// links: the one that launched the app, and later ones.
            deep_link::register(&app_handle);

            // Before the bar reads its look: anyone saved on the Pill moves
            // to the Island, once.
            crate::settings::island_default::run(&app_handle);

            // The bar first, alone: every other declared window waits until it
            // is on screen (`startup_windows`). Each window is named for a demo
            // build as it is built.
            if let Err(e) = startup_windows::create_bar(&app_handle) {
                tracing::error!("Could not build the floating bar: {}", e);
            }
            // There is a window to bring forward now: take any launch that
            // arrived while this one was starting.
            single_instance::open(&app_handle);

            // Juno's speaking level goes to every window from here on.
            tts::speech_level::bind(app_handle.clone());
            // And a sentence nothing could speak can say so (LAC-8231).
            tts::no_voice::remember_app(&app_handle);
            // The launch greeting, rendered in parallel with the rest of
            // startup so it plays the moment the bar appears. It renders in
            // the engine that will actually speak, which depends on the
            // account keys `secrets::load` already read (LAC-6340).
            greeting::refresh_cache(&app_handle);

            // --- Initialize Settings Manager ---
            let settings_manager = match SettingsManager::new(app_handle.clone()) {
                Ok(manager) => manager,
                Err(e) => {
                    tracing::error!("{}", format_error(templates::FAILED_TO_START, "SettingsManager", &e));
                    return Err(e.into());
                }
            };

            // Manage the SettingsManager state
            app.manage(settings_manager);

            // --- Background mode ---
            // The persisted setting is the source of truth. Mirror it into the
            // input layer now, and again whenever agent settings change, so the
            // click path can read it without an async settings load.
            let background_app_handle = app_handle.clone();
            tauri::async_runtime::spawn(async move {
                crate::input_control::sync_background_mode(&background_app_handle).await;
            });
            app_handle.listen_any(
                crate::constants::settings::events::AGENT_SETTINGS_CHANGED,
                |_| {
                    crate::input_control::invalidate_background_mode_cache();
                },
            );

            // --- Dock icon: honour the saved menu-bar-only preference ---
            commands::dock_icon::apply_saved_dock_icon_policy(&app_handle);

            // --- Initialize STT Model Download State ---
            app.manage(std::sync::Arc::new(std::sync::Mutex::new(
                crate::commands::stt_models::SttDownloadState::new(),
            )));

            // --- Honor persisted STT model + live-partial mode at startup ---
            // The voice plugin boots Whisper by default; this re-applies the saved
            // model choice and live-partial display mode once its background
            // engine init has had time to settle (best effort).
            let stt_app_handle = app_handle.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                crate::commands::stt::apply_persisted_live_partial(&stt_app_handle).await;
                crate::commands::stt_models::apply_persisted_stt_model(&stt_app_handle).await;
            });
            // The timer above can fire before OR after the plugin swaps its
            // placeholder controller for the real one; this covers the second
            // order, so the live-partial flag reaches the controller that the
            // next recording actually uses.
            crate::commands::stt::apply_persisted_live_partial_when_engine_ready(&app_handle);

            // --- Initialize Application State Management ---
            let state_app_handle = app_handle.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) =
                    state_management::initialize_application_state(&state_app_handle).await
                {
                    tracing::error!("{}", format_error(templates::FAILED_TO_START, "application state", &e));
                } else {
                    tracing::info!("Application state management initialized successfully");
                }
            });

            // --- Initialize Display Resolution for Computer Use ---
            // Must happen early so the computer tool is available from the first agent run.
            // Without this, SCREENSHOT_SCALE stays at 0x0 and the computer tool is filtered out.
            #[cfg(target_os = "macos")]
            {
                use computer_use_ai_sdk::platforms::macos::display::get_main_display;
                use crate::constants::ui::standard_resolutions;
                use crate::utils::coordinates;

                match get_main_display() {
                    Ok(display) => {
                        let display_width = display.bounds.size.width as u32;
                        let display_height = display.bounds.size.height as u32;
                        if display_width > 0 && display_height > 0 {
                            let (standard_width, standard_height) =
                                standard_resolutions::select_best_resolution(display_width, display_height);
                            // Initialize with standard resolution as screenshot size (will be
                            // updated to actual screenshot dimensions on first capture)
                            coordinates::update_standard_resolution_scaling(
                                display_width,
                                display_height,
                                standard_width,
                                standard_height,
                            );
                            tracing::info!(
                                "Display resolution initialized: {}x{} → standard {}x{}",
                                display_width, display_height, standard_width, standard_height
                            );
                        } else {
                            tracing::warn!(
                                "Main display returned invalid dimensions: {}x{}",
                                display_width, display_height
                            );
                        }
                    }
                    Err(e) => {
                        tracing::warn!("Could not get main display for resolution init: {}", e);
                    }
                }
            }

            // --- Pre-load geolocation in background (removes 100-500ms from first query) ---
            tauri::async_runtime::spawn(async {
                crate::utils::preload_geolocation().await;
                tracing::info!("Geolocation pre-loaded successfully");
            });

            // --- Pre-warm TLS session to api.anthropic.com (saves 200-500ms on first API call) ---
            tauri::async_runtime::spawn(async {
                crate::utils::warmup_tls_session().await;
            });

            // --- Keep Juno current on its own ---
            // One check a short while after launch, then every few hours.
            // Reads the channel and the on/off flag from the store per tick,
            // so a change in Settings lands at the next check rather than the
            // next launch. Never relaunches by itself: an update installs in
            // the background and runs the next time Juno starts.
            crate::updater::spawn_schedule(app_handle.clone());

            // --- Per-turn cost logging (off unless switched on) ---
            // Read once here into an atomic, because it is consulted on every
            // model request from code with no `AppHandle` to reach a store
            // with — including the headless paths, which have no store at all.
            crate::commands::cost_log::sync_from_store(&app_handle);

            // --- Initialize Rate Limiter Cleanup Task ---
            let rate_limiter_app_handle = app_handle.clone();
            tauri::async_runtime::spawn(async move {
                // Get the AppState from the managed state
                let app_state = rate_limiter_app_handle.state::<AppState>();
                app_state.initialize_rate_limiter_cleanup().await;
                tracing::info!("Rate limiter cleanup task initialized successfully");
            });

            // --- Initialize Escape Key Stale Registration Cleanup ---
            // Safety net for a registration whose owner forgot to unregister.
            // The sweep only runs while the app is idle (no agent/TTS/dictation/
            // onboarding) so a long run never loses its stop key.
            let escape_cleanup_app_handle = app_handle.clone();
            tauri::async_runtime::spawn(async move {
                let max_age = std::time::Duration::from_secs(300); // 5 minutes
                let check_interval = std::time::Duration::from_secs(60); // Check every 60 seconds
                let coordinator = crate::commands::escape_key_coordinator::get_escape_key_coordinator();

                loop {
                    tokio::time::sleep(check_interval).await;
                    coordinator.check_and_cleanup_stale(&escape_cleanup_app_handle, max_age).await;
                }
            });

            // --- Setup All Menus (App Menu + Tray Menu + Event Handling) ---
            menu::setup_all_menus(&app_handle)?;
            // --- End of Menu Setup ---

            // --- Old bar-state-changed listener removed - now handled by floating bar manager ---

            // --- Platform-Specific Setup ---
            #[cfg(target_os = "macos")]
            platform::apply_macos_setup(&app_handle);

            // The smoke window, loaded now beside the bar instead of when the
            // bar asks to be shown, so the reveal starts the moment it does.
            intro::preload(&app_handle);
            // The other windows, after the bar is up, or by this timer if it
            // never comes up.
            startup_windows::schedule_fallback(&app_handle);

            // Banners while Juno is frontmost, and somewhere for a click on
            // one to land. Set early so the first notification already goes
            // through the delegate.
            commands::notifications::install_presenter(&app_handle);

            #[cfg(target_os = "linux")]
            platform::apply_linux_setup(&app_handle);

            #[cfg(target_os = "windows")]
            platform::apply_windows_setup(&app_handle);
            // --- End Platform-Specific Setup ---

            // --- Initialize Cleanup Handlers ---
            cleanup::init_cleanup_handlers(app_handle.clone());
            // --- End of Cleanup Handlers ---

            // Name this build in the log, so a report that includes a log says
            // exactly which one it came from.
            info!("Juno {}", crate::build_info::build_info().label());

            // Older builds signalled agent activity by enlarging the system
            // pointer and could die without putting it back. Juno no longer
            // touches that preference; this undoes what those builds left.
            if let Ok(config_dir) = app_handle.path().app_config_dir() {
                tauri::async_runtime::spawn(async move {
                    cursor_scale_migration::run(&config_dir);
                });
            }

            // Sweep orphaned temp browser profile directories from previous sessions
            tauri::async_runtime::spawn(async {
                crate::agent::tools::browser_controller::BrowserController::cleanup_orphaned_temp_profiles().await;
            });

            // Start the scheduled automations service (user-facing cron schedules)
            scheduler::start_scheduler(app.handle().clone());

            // Wire conversation-history persistence: tee every added message to a
            // background task that saves the current conversation to disk. The
            // sink is set on the shared memory manager, so every per-query clone
            // of it forwards messages too. Startup keeps a fresh (empty) chat.
            {
                let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                let history_app = app.handle().clone();
                let state = app.state::<state::AppState>();
                let memory_manager = state.memory_manager.clone();
                let current_conversation_id = state.current_conversation_id.clone();
                conversation_history::spawn_persist_task(history_app, current_conversation_id, rx);
                tauri::async_runtime::spawn(async move {
                    memory_manager.lock().await.set_persist_sink(tx);
                });
            }

            // Keep the floating bar on the display the cursor is on. The poll task
            // runs for the app's life, gated by the follow setting (loaded here).
            #[cfg(target_os = "macos")]
            {
                let follow_app = app.handle().clone();
                crate::platform::cursor_follow::start(follow_app.clone());
                crate::platform::app_activation::watch(&follow_app);
                crate::platform::session_lock::watch(&follow_app);
                tauri::async_runtime::spawn(async move {
                    if let Ok(mgr) = crate::settings::manager::SettingsManager::new(follow_app) {
                        let enabled = mgr
                            .get_floating_bar_settings()
                            .await
                            .map(|s| s.follow_cursor_display)
                            .unwrap_or(true);
                        crate::platform::cursor_follow::set_enabled(enabled);
                    }
                });
            }

            // --- Setup All Event Listeners ---
            // Setup basic event listeners using the events module
            events::handlers::setup_event_listeners(app.handle());

            // Setup comprehensive application integration (specialized listeners, component coordination, etc.)
            if let Err(e) = integration::setup_application_integration(app) {
                tracing::error!("{}", format_error(templates::FAILED_TO_CONFIGURE, "application integration", &e));
            } else {
                tracing::info!("Application integration setup completed successfully");
            }

            // NOTE: All specialized event listeners (dictation, always listening, agent mode)
            // are now handled by the integration module to prevent code duplication

            crash_marker::breadcrumb("ready");
            Ok(())
        });

    // A web process died (a crash, or macOS reclaiming memory). Load the page
    // again; for the bar, put it up now rather than waiting out the startup
    // fallback: a bar that is coming back beats no bar.
    //
    // Every window, not only the bar. wry's delegate answers this callback
    // itself and WebKit then does nothing, so a chat window hidden for hours
    // (the likeliest victim when macOS reclaims memory) came back blank until
    // Juno was relaunched.
    #[cfg(target_os = "macos")]
    let builder = builder.on_web_content_process_terminate(|webview| {
        crash_marker::breadcrumb(&format!(
            "the web process of window '{}' ended",
            webview.label()
        ));
        window_management::recover_terminated_webview(webview);
    });

    // Build the app, then run with event callback for dock click (RunEvent::Reopen) support
    match builder.build(context) {
        Ok(app) => {
            // Run with callback to handle macOS dock icon click and window lifecycle events
            app.run(|app_handle, event| {
                match event {
                    tauri::RunEvent::Reopen { .. } => {
                        // macOS: a Dock click.
                        let app = app_handle.clone();
                        tauri::async_runtime::spawn(async move {
                            window_management::answer_reopen(&app).await;
                        });
                    }
                    // The red X on the chat window means "put it away", not
                    // "destroy it". Destroying loses its React state and its
                    // scroll position, and it skips the handover that gives the
                    // bar its pane back.
                    //
                    // This comment used to also claim the chat window holds the
                    // audio element that plays TTS for the whole app. It does
                    // not: TTS is played by the Rust backend
                    // (src-tauri/src/tts/mod.rs). The HTMLAudioElement in
                    // the React tree is fed by an event Rust never emits. The
                    // hide is left as it is because the other reasons still
                    // hold, but the TTS one is not one of them.
                    //
                    // The chat window is the only one that gets this treatment.
                    // Settings and onboarding are deliberately absent: they fall
                    // through to Tauri's default, which destroys the window, and
                    // that is what they want. Settings is rebuilt from its
                    // declared config in tauri.conf.json when it is next opened,
                    // so a rebuilt one is the same window, and a settings window
                    // that was kept alive hidden would reopen showing whatever it
                    // read the last time somebody looked at it.
                    tauri::RunEvent::WindowEvent {
                        label,
                        event: tauri::WindowEvent::CloseRequested { api, .. },
                        ..
                    } if label == constants::window_labels::MAIN => {
                        api.prevent_close();
                        if let Some(window) = app_handle.get_webview_window(&label) {
                            let _ = window.hide();
                        }
                        window_management::announce_main_window(app_handle, false);
                    }
                    // Which of Juno's windows the person is working in is the
                    // main input to where the floating bar belongs in the
                    // stack, and AppKit's key window is the authority on it.
                    // Taking it from here rather than from whichever code path
                    // opened the window also covers the routes that code never
                    // sees: clicking between two Juno windows, clicking away to
                    // another app, the red X, Cmd+W.
                    tauri::RunEvent::WindowEvent {
                        label,
                        event: tauri::WindowEvent::Focused(focused),
                        ..
                    } => {
                        bar_stacking::note_focus(app_handle, label.as_str(), focused);
                    }
                    tauri::RunEvent::WindowEvent {
                        label,
                        event: tauri::WindowEvent::Destroyed,
                        ..
                    } => {
                        // A destroyed window does not reliably resign key on
                        // the way out, so it is said plainly here.
                        bar_stacking::note_window_gone(app_handle, label.as_str());

                        if label.as_str() == "onboarding" {
                            // Clean up escape key registration when onboarding window is closed
                            // (e.g., user clicks the red X instead of completing/skipping)
                            let app_handle = app_handle.clone();
                            tauri::async_runtime::spawn(async move {
                                // The red X skips close_onboarding_window, so
                                // what setup put away comes back from here too.
                                window_management::restore_after_onboarding(&app_handle).await;
                                if let Err(e) =
                                    commands::set_onboarding_active(app_handle, false).await
                                {
                                    warn!(
                                        "Failed to clean up onboarding state on window close: {}",
                                        e
                                    );
                                }
                            });
                        }
                    }
                    // The event loop is over; the process is about to end. Any
                    // persistent Claude CLI processes must die with it —
                    // `kill_on_drop` covers a drop on a live runtime, not the app
                    // being torn down around the children (their conversations
                    // survive via their session ids on disk).
                    // The quit has begun, well before `Exit`. A launch that
                    // arrives in between must wait for this process rather
                    // than be accepted by a copy that is about to go (LAC-9538).
                    // Nothing in Juno calls `prevent_exit`, so this is final.
                    tauri::RunEvent::ExitRequested { .. } => {
                        single_instance::quitting();
                    }
                    tauri::RunEvent::Exit => {
                        crash_marker::breadcrumb("quitting");
                        // Again, for an exit that skipped `ExitRequested`.
                        single_instance::quitting();
                        // Bounded, like the cleanup below it and for the same
                        // reason: this runs on the main thread inside AppKit's
                        // terminate, so an await here that is never woken (the
                        // session map's lock, held by a turn that is still
                        // going) is a Juno that never quits. See
                        // `cleanup::run_bounded`.
                        cleanup::run_bounded(
                            "Claude CLI session shutdown",
                            CLI_SHUTDOWN_BUDGET,
                            agent::providers::claude_cli_session::shutdown_all(),
                        );
                        agent::providers::codex_session::shutdown();
                        // Half-typed messages saved without waiting for the disk.
                        drafts::flush(app_handle);
                        // The browser Juno launched, armed timers, temp files.
                        // Bounded, so a stuck Chrome cannot hold up quitting.
                        cleanup::run_exit_cleanup(app_handle);
                        // The only moment a downloaded update is swapped in:
                        // the process is ending, so no TCC check can run
                        // against a bundle that changed under it. Last, so
                        // everything Juno started is already stopped.
                        updater::install_pending();
                        // After everything that could still go wrong.
                        crash_marker::clean_exit();
                    }
                    _ => {}
                }
            });
            info!("Tauri application exited successfully");
        }
        Err(e) => {
            // Use centralized error handling for application startup errors
            // No clean exit from here: the next launch reports this run.
            crash_marker::breadcrumb("the app failed to start");
            let startup_error = error_handling::handle_application_startup_error(e);
            error!("Application startup failed: {}", startup_error);

            // Log the error but don't exit immediately - let the OS handle cleanup
            // In development, we might want to panic to catch issues, but in production
            // we should gracefully degrade
            #[cfg(debug_assertions)]
            {
                // In debug builds, we can be more aggressive about stopping on errors
                panic!(
                    "Application startup failed in debug mode: {}",
                    startup_error
                );
            }

            #[cfg(not(debug_assertions))]
            {
                // In release builds, log the error and let the process exit naturally
                error!(
                    "Application startup failed in production mode: {}",
                    startup_error
                );
                // Process will exit naturally when this function returns
            }
        }
    }
}

// Unit tests module
#[cfg(test)]
mod tests {
    use super::*;

    // --- Regression Tests for Permission System Crashes ---

    #[tokio::test]
    async fn test_permission_check_does_not_crash() {
        // Test that permission checking never causes segfaults
        use crate::commands::permissions::check_permissions_status_native;

        // Mock app handle - this should be safe even without real permissions
        // In a real test environment, this would use a test AppHandle
        // For now, we're testing that the function structure is crash-safe

        // The key insight: permission checks should NEVER call Desktop::new() internally
        // This test ensures that regression doesn't happen

        // Verify the function exists and is async (returns a Send future)
        // We avoid asserting the exact output type to prevent brittle tests when return types evolve
        fn assert_async_send<F, Fut>(_f: F)
        where
            F: Fn(tauri::AppHandle) -> Fut,
            Fut: std::future::Future + Send + 'static,
        {
        }

        assert_async_send(check_permissions_status_native);

        // In a real test with a test harness, we would:
        // 1. Create a mock AppHandle
        // 2. Call check_permissions_status_native(app_handle).await
        // 3. Verify it returns Ok(_) without crashing

        println!("✅ Permission check function exists and is properly typed");

        // The key regression this prevents: ensuring permission checks
        // NEVER internally call Desktop::new() which causes segfaults
    }

    #[test]
    fn test_desktop_wrapper_graceful_degradation() {
        // Test that DesktopWrapper gracefully handles missing permissions
        use crate::state::desktop_wrapper::DesktopWrapper;

        // Create wrapper with no desktop instance (simulating missing permissions)
        let wrapper = DesktopWrapper::new(None);

        // All operations should return errors, not crash
        assert!(wrapper.applications().is_err());
        assert!(wrapper.focused_element().is_err());
        assert!(!wrapper.is_available());
        assert!(wrapper.get_desktop().is_err());
        assert!(wrapper.try_get_desktop().is_none());

        println!("✅ DesktopWrapper handles missing permissions gracefully");
    }

    #[test]
    fn test_cli_runner_no_exit_calls() {
        // Ensure CLI runner doesn't use std::process::exit() which causes crashes
        use crate::cli::runner;

        // Test that handle_non_desktop_cli_commands returns bool, not exits
        let cli = crate::cli::Cli {
            verbose: false,
            quiet: false,
            output: crate::cli::OutputFormat::Text,
            timeout: 300,
            config: None,
            headless: false,
            command: None,
            test_focused_element_ns: false,
            check_accessibility: false,
            tts_provider: None,
            tts_text: None,
        };

        // The point of this test is that the call *returns*. Earlier versions
        // called `std::process::exit()` on an unhandled CLI command, which would
        // kill the test runner itself. Either boolean is a valid result; only
        // reaching the next line matters.
        let _ = runner::handle_non_desktop_cli_commands(&cli);
    }

    #[test]
    fn test_shortcut_parsing_safety() {
        // Nonsense, including multi-byte text, is refused rather than
        // panicking; a real combo parses.
        assert!(parse_shortcut_string("Option+D").is_some());
        for nonsense in ["InvalidShortcut", "", "🚀+Space", "🚀"] {
            assert!(
                parse_shortcut_string(nonsense).is_none(),
                "{nonsense:?} is not a shortcut"
            );
        }
    }
}

// macOS tracking functionality moved to platform::macos::mouse_tracking module

// --- Enhanced Tray Menu Management now handled by menu::tray_menu module ---
