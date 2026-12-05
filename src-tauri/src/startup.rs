//! # Startup Module
//!
//! This module handles all application startup logic, initialization sequences,
//! and bootstrapping operations for the Juno application.

use clap::Parser;
use computer_use_ai_sdk::Desktop;
use std::env;
use std::ffi::OsString;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::AppHandle;
use tracing::level_filters::LevelFilter;
use tracing::{debug, error, info, warn};
use tracing_subscriber::fmt::writer::BoxMakeWriter;
use tracing_subscriber::{fmt, layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};

use crate::single_instance::{self, Request};
use crate::{agent, cli, commands, state};

/// Whether ONNX Runtime's own logging should be turned down.
///
/// ORT narrates every graph-optimization pass, every freed initializer and
/// every arena reservation at INFO, and `ort` forwards all of it into
/// tracing. Loading Parakeet costs several thousand lines per launch, which
/// buries the application's own logs completely.
///
/// The one case where that output is wanted is someone debugging ORT, and
/// they say so by naming the target in `RUST_LOG`. Anything mentioning `ort`
/// hands the decision back to them.
fn should_quiet_onnx_runtime(rust_log: &str) -> bool {
    !rust_log.contains("ort")
}

/// The log filter for a given `RUST_LOG` value.
///
/// `info` is only the fallback for when `RUST_LOG` sets no global level.
/// Adding it unconditionally replaces a bare `debug`, `trace` or `warn`,
/// because two directives without a target count as the same directive.
fn log_filter(rust_log: &str) -> EnvFilter {
    let mut filter = EnvFilter::builder().parse_lossy(rust_log);

    // `with_default_directive` would not do here: it applies only when there
    // are no directives at all, so `juno=debug` would silence everything else.
    let has_global_level = rust_log
        .split(',')
        .any(|part| !part.is_empty() && part.parse::<LevelFilter>().is_ok());
    if !has_global_level {
        filter = filter.add_directive(LevelFilter::INFO.into());
    }

    // More specific than any global level, so this wins for `ort` and leaves
    // every other target alone.
    if should_quiet_onnx_runtime(rust_log) {
        if let Ok(quiet_ort) = "ort=warn".parse() {
            filter = filter.add_directive(quiet_ort);
        }
    }

    filter
}

/// Whether this process was started as a headless CLI command. Quiet on a bad
/// command line: `handle_cli_processing` parses it again and reports that.
fn headless_invocation() -> bool {
    cli::Cli::try_parse().is_ok_and(|cli| cli.is_headless())
}

/// Initialize enhanced tracing with optimized formatting
pub fn init_tracing() {
    let filter = log_filter(&std::env::var("RUST_LOG").unwrap_or_default());

    // A headless command's stdout is its result, and `juno ... -o json | jq`
    // has to parse it, so the log lines go to stderr there. The app and the
    // legacy flags keep them on stdout.
    let log_writer = if headless_invocation() {
        BoxMakeWriter::new(std::io::stderr)
    } else {
        BoxMakeWriter::new(std::io::stdout)
    };

    let stdout_layer = fmt::layer()
        .with_writer(log_writer)
        .with_target(false) // Hide target module names for cleaner output
        .with_thread_ids(false) // Hide thread IDs for cleaner output
        .with_ansi(true) // Enable colors for better readability
        // Otherwise a closed stdout is reported with `eprintln!`, which panics
        // when stderr went down the same pipe. The file layer still reports.
        .log_internal_errors(false)
        .compact(); // Use compact format instead of full

    // The same lines, uncolored, in ~/Library/Logs/Juno. A Dock launch has no stdout.
    let file_layer = crate::file_log::DailyLog::open().map(|log| {
        fmt::layer()
            .with_writer(log)
            .with_target(false)
            .with_thread_ids(false)
            .with_ansi(false)
            .compact()
    });

    tracing_subscriber::registry()
        .with(filter)
        .with(stdout_layer)
        .with(file_layer)
        .init();

    // As soon as there is a log for a panic to go to.
    crate::crash_marker::install_panic_hook();
}

/// Enhanced environment variable loading for both development and production builds
pub fn init_environment() {
    // Try to load from current directory first (development)
    match dotenvy::dotenv() {
        Ok(path) => {
            info!("Loaded environment variables from: {:?}", path);
        }
        Err(_) => {
            // Try to load from common production locations
            let mut potential_paths = vec![
                std::path::PathBuf::from("./.env"),
                std::path::PathBuf::from("../.env"),
                std::path::PathBuf::from("../../.env"),
            ];

            // Add executable directory if available
            if let Ok(exe) = std::env::current_exe() {
                if let Some(parent) = exe.parent() {
                    potential_paths.push(parent.join(".env"));
                }
            }

            let mut loaded = false;
            for path in potential_paths.iter() {
                if path.exists() {
                    match dotenvy::from_path(path) {
                        Ok(_) => {
                            info!("Loaded environment variables from: {:?}", path);
                            loaded = true;
                            break;
                        }
                        Err(e) => {
                            warn!("Failed to load .env from {:?}: {}", path, e);
                        }
                    }
                }
            }

            if !loaded {
                warn!("No .env file found in any expected location");
                info!("Environment variables will be loaded from system environment");
            }
        }
    }

    // Validate critical environment variables
    validate_environment_variables();
}

/// Validate that critical environment variables are available
pub fn validate_environment_variables() {
    let critical_vars = [
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "ELEVENLABS_API_KEY",
        "GEMINI_API_KEY",
    ];

    let mut missing_vars = Vec::new();

    for var in critical_vars.iter() {
        match env::var(var) {
            Ok(val) if !val.is_empty() => {} // Key exists and is non-empty
            _ => missing_vars.push(*var),    // Missing or empty
        }
    }

    if !missing_vars.is_empty() {
        warn!("Missing environment variables: {:?}", missing_vars);
        warn!("Some AI provider features may not work without proper API keys");
        info!("You can set these in a .env file or as system environment variables");
    } else {
        info!("All critical environment variables are available");
    }
}

// Rate limiter and cache for desktop engine initialization
// Stores (last_init_timestamp, cached_desktop_instance)
static DESKTOP_CACHE: LazyLock<Mutex<(u64, Option<Arc<Desktop>>)>> =
    LazyLock::new(|| Mutex::new((0, None)));
const DESKTOP_INIT_COOLDOWN_MS: u64 = 2000; // 2 second cooldown

// Permission check caching to prevent redundant checks
static PERMISSION_CACHE: LazyLock<Mutex<Option<(bool, Instant)>>> =
    LazyLock::new(|| Mutex::new(None));
const PERMISSION_CACHE_DURATION: Duration = Duration::from_secs(10); // 10 second cache

/// Initialize the Desktop Automation Engine with proper error handling and rate limiting
pub fn init_desktop_engine() -> Option<Arc<Desktop>> {
    let mut cache_guard = match DESKTOP_CACHE.lock() {
        Ok(guard) => guard,
        Err(e) => {
            warn!("Failed to acquire desktop engine cache lock: {}", e);
            // For initialization functions, we can return None as fallback
            return None;
        }
    };
    let (last_init, cached_desktop) = &mut *cache_guard;

    // Rate limiting check
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;

    // Fix underflow issue by using saturating_sub to prevent integer underflow
    // if system clock is adjusted backwards or if last_init > now
    if now.saturating_sub(*last_init) < DESKTOP_INIT_COOLDOWN_MS {
        debug!("Desktop engine initialization rate limited, returning cached result");
        return cached_desktop.clone();
    }

    // Check permission cache first to avoid redundant permission checks
    if let Ok(perm_cache) = PERMISSION_CACHE.lock() {
        if let Some((has_permissions, timestamp)) = *perm_cache {
            if timestamp.elapsed() < PERMISSION_CACHE_DURATION && !has_permissions {
                debug!(
                    "Permission cache indicates no permissions, skipping desktop initialization"
                );
                return None;
            }
        }
    }

    // Update timestamp before attempting initialization
    *last_init = now;

    // Silent check: `auto_open_settings = false`, and the SDK never passes
    // `show_prompt = true` from this constructor, so no native Accessibility
    // alert and no Settings window can come from startup. Onboarding owns the
    // prompt; startup only learns whether the engine is usable.
    // Background-friendly engine: `use_background_apps = true` so menu-bar and
    // background-only apps are visible to the agent, `activate_app = false` so
    // reading an app's accessibility tree never pulls it in front of the user.
    let desktop_instance_result = Desktop::new_with_auto_redirect(true, false, false);
    let result = match desktop_instance_result {
        Ok(instance) => {
            info!("Desktop Automation Engine initialized successfully with auto-redirect disabled");

            // Update permission cache with success
            if let Ok(mut perm_cache) = PERMISSION_CACHE.lock() {
                *perm_cache = Some((true, Instant::now()));
            }

            Some(Arc::new(instance))
        }
        Err(e) => {
            warn!("Failed to initialize Desktop Automation Engine: {}", e);
            info!("App will start with limited functionality - desktop automation features will be disabled");
            info!(
                "The app will still open and show the permission flow to guide you through setup"
            );

            // Check if this is specifically a permission error
            let error_str = e.to_string();
            if error_str.contains("permission")
                || error_str.contains("accessibility")
                || error_str.contains("denied")
            {
                info!("Permission-related error detected - the app's permission flow will guide you through setup");

                // Update permission cache with failure
                if let Ok(mut perm_cache) = PERMISSION_CACHE.lock() {
                    *perm_cache = Some((false, Instant::now()));
                }
            } else {
                warn!("Unexpected Desktop initialization error: {}", e);
            }
            None
        }
    };

    // Update cache with the new result (whether success or failure)
    *cached_desktop = result.clone();

    result
}

/// Initialize AI provider settings.
/// This warms up the provider config cache. It always succeeds because
/// load_provider_config falls back to defaults. Actual provider validation
/// happens lazily in create_brain() when a provider is first used.
pub fn init_ai_providers() {
    agent::providers::factory::BrainFactory::init(None);
    info!("Provider settings initialized from configuration");
}

/// Clear permission cache to force re-check (useful after permission changes)
pub fn clear_permission_cache() {
    if let Ok(mut perm_cache) = PERMISSION_CACHE.lock() {
        *perm_cache = None;
        debug!("Cleared permission cache");
    }
}

/// Read the command line. `Ok(None)`: this launch is a `juno://` link, so
/// there is no command to read and the app starts.
///
/// Windows hands links over as arguments, and [`cli::Cli`] takes no positional,
/// so parsing one would end the launch before the link reached anyone. Only a
/// lone link counts, which is what the OS sends and all the deep-link plugin
/// follows. A link among other arguments is part of a command.
fn parse_command_line(args: Vec<OsString>) -> Result<Option<cli::Cli>, clap::Error> {
    let text: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    if text.len() == 2 && matches!(single_instance::request(&text), Request::Follow(_)) {
        return Ok(None);
    }
    cli::Cli::try_parse_from(args).map(Some)
}

/// Handle CLI command processing and determine if app should continue
pub fn handle_cli_processing(
    desktop_arc: &Option<Arc<Desktop>>,
) -> Result<bool, crate::error_handling::JunoError> {
    let cli = match parse_command_line(env::args_os().collect()) {
        Ok(Some(cli)) => cli,
        Ok(None) => {
            info!("Launched with a juno:// link, launching GUI application...");
            return Ok(true);
        }
        // Prints help, the version or the mistake, and exits.
        Err(e) => e.exit(),
    };

    // Check if this is a headless operation
    if cli.is_headless() {
        info!("Headless mode detected, processing CLI command without GUI");
        return handle_headless_cli(&cli, desktop_arc);
    }

    // Handle legacy CLI flags for backward compatibility
    if cli.has_legacy_flags() {
        info!("Legacy CLI flags detected, processing with legacy handler");
        return handle_legacy_cli(&cli, desktop_arc);
    }

    // No CLI commands to process, continue with GUI application
    info!("No CLI commands detected, launching GUI application...");
    Ok(true)
}

/// Handle headless CLI operations
async fn handle_headless_cli_async(
    cli: &cli::Cli,
    _desktop_arc: &Option<Arc<Desktop>>,
) -> Result<bool, crate::error_handling::JunoError> {
    use crate::cli::headless::{HeadlessResult, HeadlessRuntime};

    // Create minimal Tauri app for CLI operations if needed
    let app_handle = create_minimal_tauri_app().await?;

    // Create runtime with app handle and CLI options
    let runtime = HeadlessRuntime::new(app_handle.clone(), cli);

    // The one place a headless result is printed. A failure goes through the
    // same formatter, so `--output json` still yields exactly one document.
    let started = Instant::now();
    let result = match runtime.execute_command(cli).await {
        Ok(result) => result,
        Err(e) => HeadlessResult {
            success: false,
            output: String::new(),
            error: Some(e.to_string()),
            execution_time: started.elapsed(),
            agent_state: None,
            screenshot: None,
        },
    };
    runtime.output_result(&result);
    if !result.success {
        cli::output::mark_failed();
    }
    Ok(false) // Exit after processing
}

/// Synchronous wrapper for headless CLI handling
fn handle_headless_cli(
    cli: &cli::Cli,
    desktop_arc: &Option<Arc<Desktop>>,
) -> Result<bool, crate::error_handling::JunoError> {
    // Reuse existing async runtime managed by Tauri instead of creating a new one
    tauri::async_runtime::block_on(handle_headless_cli_async(cli, desktop_arc))
}

/// Handle legacy CLI flags for backward compatibility
fn handle_legacy_cli(
    cli: &cli::Cli,
    desktop_arc: &Option<Arc<Desktop>>,
) -> Result<bool, crate::error_handling::JunoError> {
    // If handle_cli_commands returns Ok(true), it means a command was executed
    // and the application should exit.
    if let Some(desktop_ref) = desktop_arc.as_ref() {
        match cli::runner::handle_cli_commands(cli, desktop_ref) {
            Ok(should_exit) => {
                if should_exit {
                    return Ok(false); // Exit early if a CLI command was handled
                }
            }
            Err(e) => {
                error!("CLI command execution failed: {}", e);
                return Err(e);
            }
        }
    } else {
        // Handle CLI commands without desktop instance - create minimal instance for CLI only
        // Don't use auto-redirect for CLI to avoid opening settings during CLI operations
        match Desktop::new(false, false) {
            Ok(minimal_desktop) => match cli::runner::handle_cli_commands(cli, &minimal_desktop) {
                Ok(should_exit) => {
                    if should_exit {
                        return Ok(false);
                    }
                }
                Err(e) => {
                    error!("CLI command execution failed with minimal desktop: {}", e);
                    return Err(e);
                }
            },
            Err(_) => {
                // If CLI commands require desktop and can't create minimal instance,
                // only handle non-desktop CLI commands
                if cli::runner::handle_non_desktop_cli_commands(cli) {
                    return Ok(false);
                }
            }
        }
    }

    Ok(true) // Continue with GUI application
}

/// Create a minimal Tauri application for CLI operations
async fn create_minimal_tauri_app() -> Result<AppHandle, crate::error_handling::JunoError> {
    use crate::error_handling::JunoError;

    // Pre-initialize minimal app state so it is available during plugin initialization
    let desktop_arc = init_desktop_engine();
    let app_state = init_app_state(desktop_arc);

    // Build a minimal Tauri app on the current (main) thread to satisfy macOS EventLoop requirements
    let app = tauri::Builder::default()
        // Make `AppState` available to plugins that may access it during initialization
        .manage(app_state)
        // Store first: the voice plugin reads the saved STT provider out of it
        // during its own setup hook, and hooks run in registration order.
        // Before the store: replace any unreadable store file so the store never
        // starts empty over a file it would then overwrite.
        .plugin(crate::settings::persist::guard_plugin())
        .plugin(tauri_plugin_store::Builder::default().build())
        .plugin(tauri_plugin_voice_transcription::init_with_saved_provider(
            crate::commands::stt_models::saved_stt_provider,
        ))
        .plugin(tauri_plugin_process::init())
        .setup(|_app| {
            // Additional setup not required for headless mode
            info!("Headless Tauri app setup completed");
            Ok(())
        })
        .build(crate::get_tauri_context())
        .map_err(|e| JunoError::SystemError(format!("Failed to build Tauri app: {}", e)))?;

    // Leak the app to keep it alive for the duration of headless execution
    let app_ref: &'static mut tauri::App = Box::leak(Box::new(app));
    let handle = app_ref.handle().clone();
    Ok(handle)
}

/// Initialize application state with desktop instance
pub fn init_app_state(desktop_arc: Option<Arc<Desktop>>) -> state::AppState {
    let app_state = state::AppState::new(desktop_arc);

    // Initialize shell state
    commands::shell::init_shell_state(&app_state);

    app_state
}

/// Logging, first: everything after it, the single-instance check included, has
/// something to say. Call once, before [`StartupSequence::run`].
pub fn init_logging() {
    init_tracing();
    info!("🚀 Starting Juno application...");
}

/// Startup sequence coordinator
pub struct StartupSequence;

impl StartupSequence {
    /// Execute the complete startup sequence
    pub fn run() -> Result<(Option<Arc<Desktop>>, state::AppState), String> {
        // Step 1: Load environment variables
        Self::init_environment();

        // Step 2: Initialize desktop engine
        let desktop_arc = Self::init_desktop();

        // Step 3: Initialize AI providers
        Self::init_providers();

        // Step 4: Handle CLI commands (may exit early)
        match Self::handle_cli(&desktop_arc) {
            Ok(should_continue) => {
                if !should_continue {
                    return Err("CLI command executed, application should exit".to_string());
                }
            }
            Err(e) => {
                cli::output::mark_failed();
                return Err(format!("CLI command failed: {}", e));
            }
        }

        // Step 5: Initialize application state
        let app_state = Self::init_state(desktop_arc.clone());

        Ok((desktop_arc, app_state))
    }

    fn init_environment() {
        info!("🌍 Initializing environment...");
        init_environment();
    }

    fn init_desktop() -> Option<Arc<Desktop>> {
        info!("🖥️ Initializing Desktop Automation Engine...");
        init_desktop_engine()
    }

    fn init_providers() {
        info!("🧠 Initializing AI providers...");
        init_ai_providers();
    }

    fn handle_cli(
        desktop_arc: &Option<Arc<Desktop>>,
    ) -> Result<bool, crate::error_handling::JunoError> {
        info!("⚡ Processing CLI arguments...");
        handle_cli_processing(desktop_arc)
    }

    fn init_state(desktop_arc: Option<Arc<Desktop>>) -> state::AppState {
        info!("🎯 Initializing application state...");
        init_app_state(desktop_arc)
    }
}

/// Quick startup for development and testing
pub fn quick_startup() -> Result<(Option<Arc<Desktop>>, state::AppState), String> {
    // Simplified startup sequence for tests and development
    init_tracing();
    init_environment();
    let desktop_arc = init_desktop_engine();
    init_ai_providers();
    let app_state = init_app_state(desktop_arc.clone());
    Ok((desktop_arc, app_state))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Smoke test: validation must not panic on whatever environment the test
    /// runner happens to have. Reaching the end of the function *is* the
    /// assertion; there is no return value to inspect.
    #[test]
    fn test_environment_validation_safety() {
        validate_environment_variables();
    }

    /// Smoke test: startup must surface a missing desktop engine or absent
    /// permissions as `Err`, never as a panic. Either outcome is valid — CI has
    /// no accessibility grants, a dev machine does — so the assertion is that we
    /// return at all.
    #[test]
    fn test_quick_startup_safety() {
        let _ = quick_startup();
    }

    #[test]
    fn test_headless_cli_detection() {
        // Test CLI headless mode detection
        let cli = cli::Cli::parse_from(vec!["juno", "--headless", "query", "test"]);
        assert!(cli.is_headless(), "Should detect headless mode");

        let cli_with_command = cli::Cli::parse_from(vec!["juno", "agent", "status"]);
        assert!(
            cli_with_command.is_headless(),
            "Should detect headless mode with subcommands"
        );

        let cli_gui = cli::Cli::parse_from(vec!["juno"]);
        assert!(
            !cli_gui.is_headless(),
            "Should not detect headless mode for GUI"
        );
    }

    fn command_line(args: &[&str]) -> Result<Option<cli::Cli>, clap::Error> {
        parse_command_line(args.iter().map(OsString::from).collect())
    }

    #[test]
    fn a_link_launch_starts_the_app() {
        // What Windows runs for a clicked link: `"<exe>" "%1"`.
        for link in ["juno://settings", "juno://settings/voice?highlight=voice"] {
            let parsed = command_line(&["juno.exe", link]);
            assert!(matches!(parsed, Ok(None)), "{link} should start the app");
        }
    }

    #[test]
    fn a_link_inside_a_command_is_still_parsed() {
        assert!(matches!(
            command_line(&["juno", "query", "juno://settings"]),
            Ok(Some(cli)) if cli.is_headless()
        ));
        assert!(command_line(&["juno", "--no-such-flag", "juno://settings"]).is_err());
    }

    #[test]
    fn a_launch_without_a_link_is_still_parsed() {
        assert!(matches!(command_line(&["juno"]), Ok(Some(_))));
        assert!(matches!(
            command_line(&["juno", "agent", "status"]),
            Ok(Some(cli)) if cli.is_headless()
        ));
        assert!(command_line(&["juno", "https://example.com"]).is_err());
        assert!(command_line(&["juno", "--no-such-flag"]).is_err());
    }

    #[test]
    fn test_legacy_cli_detection() {
        // Test legacy CLI flag detection
        let cli = cli::Cli::parse_from(vec![
            "juno",
            "--tts-provider",
            "system",
            "--tts-text",
            "test",
        ]);
        assert!(cli.has_legacy_flags(), "Should detect legacy TTS flags");

        let cli_normal = cli::Cli::parse_from(vec!["juno", "query", "test"]);
        assert!(
            !cli_normal.has_legacy_flags(),
            "Should not detect legacy flags in modern CLI"
        );
    }
}

#[cfg(test)]
mod tracing_filter_tests {
    use super::{log_filter, should_quiet_onnx_runtime};

    /// The filter's directives, in a stable order.
    fn directives(rust_log: &str) -> Vec<String> {
        let mut all: Vec<String> = log_filter(rust_log)
            .to_string()
            .split(',')
            .map(str::to_ascii_lowercase)
            .collect();
        all.sort();
        all
    }

    #[test]
    fn info_is_the_default() {
        assert_eq!(directives(""), ["info", "ort=warn"]);
    }

    #[test]
    fn a_bare_level_survives() {
        for level in ["trace", "debug", "warn", "error", "off"] {
            let mut expected = [level, "ort=warn"];
            expected.sort_unstable();
            assert_eq!(directives(level), expected);
        }
        assert_eq!(directives("DEBUG"), ["debug", "ort=warn"]);
    }

    #[test]
    fn a_target_only_filter_keeps_info_for_everything_else() {
        assert_eq!(directives("juno=debug"), ["info", "juno=debug", "ort=warn"]);
    }

    #[test]
    fn a_global_level_beside_a_target_survives() {
        assert_eq!(
            directives("juno=trace,warn"),
            ["juno=trace", "ort=warn", "warn"]
        );
    }

    #[test]
    fn an_invalid_directive_falls_back_to_info() {
        assert_eq!(directives("juno=loud"), ["info", "ort=warn"]);
    }

    #[test]
    fn naming_ort_keeps_the_requested_level() {
        assert_eq!(directives("debug,ort=trace"), ["debug", "ort=trace"]);
    }

    #[test]
    fn onnx_runtime_is_quiet_by_default() {
        // The common case: nobody set RUST_LOG, and a launch should not cost
        // several thousand lines of ORT graph-optimisation narration.
        assert!(should_quiet_onnx_runtime(""));
    }

    #[test]
    fn a_plain_level_still_silences_onnx_runtime() {
        // `RUST_LOG=debug` means "I want Juno's debug logs", not "bury me in
        // arena reservations".
        assert!(should_quiet_onnx_runtime("debug"));
        assert!(should_quiet_onnx_runtime("juno=debug"));
    }

    #[test]
    fn naming_ort_hands_the_decision_back() {
        // Someone debugging the ONNX session asked for it by name.
        assert!(!should_quiet_onnx_runtime("ort=info"));
        assert!(!should_quiet_onnx_runtime("ort=debug"));
        assert!(!should_quiet_onnx_runtime("juno=debug,ort=trace"));
    }
}
