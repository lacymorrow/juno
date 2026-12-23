// CIDRE-powered native permission system - eliminates osascript admin privilege prompts
// All permission checking now uses native APIs through NativePermissionChecker

use crate::commands::native_permissions::{NativePermissionChecker, NativePermissionStatus};
use crate::constants::errors::templates::FAILED_TO_EMIT;
use crate::constants::events;
use crate::constants::timeouts;
use log::{debug, error, info, warn};
use serde::{Deserialize, Serialize};
use std::process::Command;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};
use tauri::async_runtime::JoinHandle;
use tauri::{AppHandle, Emitter, Manager};
use tokio_util::sync::CancellationToken;

// ── Per-permission dialog deduplication ──────────────────────────────────────
//
// Each AtomicBool tracks whether the native system dialog was already shown
// during this launch. First call → trigger the OS dialog. Subsequent calls →
// open System Settings directly (avoids no-op dialog re-shows).
// Reset automatically on each app launch via LazyLock initialization.

static SCREEN_RECORDING_DIALOG_SHOWN: std::sync::LazyLock<AtomicBool> =
    std::sync::LazyLock::new(|| AtomicBool::new(false));
static MICROPHONE_DIALOG_SHOWN: std::sync::LazyLock<AtomicBool> =
    std::sync::LazyLock::new(|| AtomicBool::new(false));
static INPUT_MONITORING_DIALOG_SHOWN: std::sync::LazyLock<AtomicBool> =
    std::sync::LazyLock::new(|| AtomicBool::new(false));

/// Helper function to format error messages with proper template substitution
fn format_error(template: &str, context: &str, error: impl std::fmt::Display) -> String {
    template
        .replacen("{}", context, 1)
        .replacen("{}", &error.to_string(), 1)
}

/// Permission status information for frontend consumption
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionStatus {
    pub permission_type: String,
    pub granted: bool,
    pub required: bool,
    pub description: String,
    pub instructions: String,
}

/// Complete permissions state for the application
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionsState {
    pub accessibility: PermissionStatus,
    pub screen_recording: PermissionStatus,
    pub microphone: PermissionStatus,
    pub input_monitoring: PermissionStatus,
    /// Accessibility and Screen Recording only. Gates whether Juno can act at
    /// all, so it deliberately ignores the optional two.
    pub all_granted: bool,
    /// Every permission, optional ones included. Setup uses this to decide
    /// whether it still has anything to offer: `all_granted` dropped the whole
    /// step the moment the required two landed, which made Microphone and
    /// Input Monitoring unreachable from onboarding forever.
    pub everything_granted: bool,
    pub app_name: String,
}

// Permission monitoring task handle
type MonitoringTask = Arc<Mutex<Option<(JoinHandle<()>, CancellationToken)>>>;
static MONITORING_TASK: std::sync::LazyLock<MonitoringTask> =
    std::sync::LazyLock::new(|| Arc::new(Mutex::new(None)));

// Short-TTL cache for check_permissions_status_native — eliminates redundant native calls during startup.
// INVARIANT: lock must NEVER be held across an .await point — always released within its own {} scope.
type PermissionsCache = Mutex<Option<(Instant, PermissionsState)>>;
static PERMISSIONS_CACHE: std::sync::LazyLock<PermissionsCache> =
    std::sync::LazyLock::new(|| Mutex::new(None));

/// Returns true if a cache entry timestamped at `cached_at` is still within the TTL window.
fn is_cache_fresh(cached_at: Instant) -> bool {
    cached_at.elapsed() < Duration::from_secs(timeouts::PERMISSIONS_CACHE_TTL_SECONDS)
}

/// Check the status of all required macOS permissions using NATIVE APIs ONLY
#[tauri::command]
pub async fn check_permissions_status_native(app: AppHandle) -> Result<PermissionsState, String> {
    // Check cache before making expensive native calls — permissions don't change sub-second.
    // Lock is held only for the duration of the cache read, released before any await points.
    {
        let cache = PERMISSIONS_CACHE
            .lock()
            .map_err(|_| "Permissions cache lock poisoned".to_string())?;
        if let Some((cached_at, ref state)) = *cache {
            if is_cache_fresh(cached_at) {
                debug!(
                    "Returning cached permissions state (age: {:?})",
                    cached_at.elapsed()
                );
                return Ok(state.clone());
            }
        }
    }

    // Behind the lock screen the OS reports Accessibility and Screen Recording
    // as untrusted whatever is granted. Answer with the last reading we have, even
    // a stale one, and never store this one: it would read as "missing" for the
    // whole cache window after the unlock (LAC-9311). Known gap: with an empty
    // cache (launched or invalidated while locked) there is nothing to return,
    // so the OS reading is passed through uncached; the unlock notification
    // re-reads it. Gates (`permission_gate::require`) are unaffected: they
    // probe the lock themselves and never show a card while locked.
    let locked = crate::platform::session_lock::is_locked();
    if locked {
        if let Ok(cache) = PERMISSIONS_CACHE.lock() {
            if let Some((_, ref state)) = *cache {
                debug!("Screen is locked; returning the last permissions reading");
                return Ok(state.clone());
            }
        }
    }

    debug!("Checking macOS permissions status using native APIs (no password prompts)");

    let app_name = app.package_info().name.clone();

    // Use native APIs only - no osascript, no admin privileges
    let native_accessibility = NativePermissionChecker::get_accessibility_status().await?;
    let native_screen_recording = NativePermissionChecker::get_screen_recording_status()?;
    let native_microphone = NativePermissionChecker::get_microphone_status().await?;
    let native_input_monitoring = NativePermissionChecker::get_input_monitoring_status().await?;

    // Convert to frontend format
    let accessibility = convert_native_to_frontend_status(native_accessibility);
    let screen_recording = convert_native_to_frontend_status(native_screen_recording);
    let microphone = convert_native_to_frontend_status(native_microphone);
    let input_monitoring = convert_native_to_frontend_status(native_input_monitoring);

    // Only consider REQUIRED permissions for all_granted status
    let all_granted = accessibility.granted && screen_recording.granted;
    let everything_granted = all_granted && microphone.granted && input_monitoring.granted;

    let permissions_state = PermissionsState {
        accessibility,
        screen_recording,
        microphone,
        input_monitoring,
        all_granted,
        everything_granted,
        app_name,
    };

    debug!("Native permissions checked - no password prompts required");
    debug!("Permissions state: {:?}", permissions_state);

    // Store result in cache for subsequent calls within the TTL window, unless
    // it was read behind the lock screen (or the screen locked mid-read).
    if !locked && !crate::platform::session_lock::is_locked() {
        match PERMISSIONS_CACHE.lock() {
            Ok(mut cache) => *cache = Some((Instant::now(), permissions_state.clone())),
            Err(_) => warn!("Failed to update permissions cache — lock poisoned"),
        }
    }

    Ok(permissions_state)
}

/// Invalidate the permissions cache so the next call fetches fresh data from native APIs.
/// Call this after a permission request dialog has been shown to the user.
#[allow(dead_code)] // called only from #[cfg(target_os = "macos")] blocks; dead on other platforms
pub fn invalidate_permissions_cache() {
    match PERMISSIONS_CACHE.lock() {
        Ok(mut cache) => *cache = None,
        Err(_) => warn!("Failed to invalidate permissions cache — lock poisoned"),
    }
}

/// Convert native permission status to frontend format
fn convert_native_to_frontend_status(native: NativePermissionStatus) -> PermissionStatus {
    PermissionStatus {
        permission_type: native.permission_type,
        granted: native.granted,
        required: native.required,
        description: native.description,
        instructions: native.instructions,
    }
}

/// Get cached permissions state (for onboarding flow) - returns reset state if available
#[tauri::command]
pub async fn get_permissions_state(app: AppHandle) -> Result<PermissionsState, String> {
    let app_state = app.state::<crate::state::AppState>();

    // Check if we have cached permissions state (from reset_onboarding)
    if let Some(cached_state) = app_state.get_permissions_state().await {
        info!(
            "Returning cached permissions state: all_granted={}",
            cached_state.all_granted
        );
        return Ok(cached_state);
    }

    // Fallback to checking actual system permissions
    info!("No cached permissions state, checking system permissions");
    check_permissions_status_native(app).await
}

/// Request accessibility permissions using native APIs - NO password prompts.
///
/// First call: triggers the native OS dialog (AXIsProcessTrustedWithOptions).
/// Subsequent calls: opens System Settings directly (dialog already shown this launch).
#[tauri::command]
pub async fn request_accessibility_permission_native(app: AppHandle) -> Result<bool, String> {
    // A locked screen reads as "untrusted"; opening Settings now would be for nothing.
    if crate::platform::session_lock::is_locked() {
        info!("Screen is locked; not asking for accessibility");
        return Ok(false);
    }
    // Juno is about to send them somewhere to answer a prompt, and the
    // bar floats above ordinary windows. Get out of the way first.
    step_aside_for_prompt(&app);
    info!("Requesting accessibility permissions using native APIs");

    #[cfg(target_os = "macos")]
    {
        let result = match NativePermissionChecker::check_accessibility_permission() {
            Ok(true) => {
                info!("Accessibility permissions already granted");
                Ok(true)
            }
            Ok(false) => {
                // One destination, every time. There used to be a first-call
                // branch that raised the system alert and a later branch that
                // opened the pane; since the alert's only real button opened
                // the same pane, the split bought nothing but a second window.
                match NativePermissionChecker::request_accessibility_permission() {
                    Ok(()) => {
                        // The pane is opening. Point at the row, because the
                        // list it opens on says nothing about which one is
                        // Juno's. The other route into a pane is
                        // `open_system_preferences`, which does the same.
                        crate::permission_coach::point_at(
                            &app,
                            crate::constants::permissions::types::ACCESSIBILITY,
                        );
                        tokio::time::sleep(tokio::time::Duration::from_millis(
                            timeouts::PERMISSION_CHECK_DELAY_MS,
                        ))
                        .await;
                        match NativePermissionChecker::check_accessibility_permission() {
                            Ok(granted) => Ok(granted),
                            Err(e) => {
                                error!("Error re-checking accessibility permissions: {}", e);
                                Ok(false)
                            }
                        }
                    }
                    Err(e) => {
                        error!("Error opening the Accessibility pane: {}", e);
                        Err(format!("Failed to open accessibility settings: {}", e))
                    }
                }
            }
            Err(e) => {
                error!("Error checking accessibility permissions: {}", e);
                Err(format!("Failed to check accessibility permissions: {}", e))
            }
        };
        invalidate_permissions_cache();
        result
    }

    #[cfg(not(target_os = "macos"))]
    {
        Ok(true)
    }
}

/// Request microphone permissions using native APIs - NO password prompts.
///
/// First call: triggers the native TCC dialog.
/// Subsequent calls: opens System Settings directly (dialog already shown this launch).
#[tauri::command]
pub async fn request_microphone_permission_native(app: AppHandle) -> Result<bool, String> {
    // Juno is about to send them somewhere to answer a prompt, and the
    // bar floats above ordinary windows. Get out of the way first.
    step_aside_for_prompt(&app);
    info!("Requesting microphone permissions using native APIs");

    #[cfg(target_os = "macos")]
    {
        let result = match NativePermissionChecker::check_microphone_permission() {
            Ok(true) => {
                info!("Microphone permissions already granted");
                Ok(true)
            }
            Ok(false) => {
                let already_shown = MICROPHONE_DIALOG_SHOWN.swap(true, Ordering::AcqRel);
                if already_shown {
                    info!("Microphone dialog already shown this launch, opening System Settings directly");
                    let _ = Command::new("open")
                        .args(["x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"])
                        .status();
                    // Only an explicit refusal pins this process. If macOS has
                    // never been asked, the grant they are about to make will
                    // be visible straight away and no restart is owed.
                    if NativePermissionChecker::microphone_explicitly_denied() {
                        note_relaunch_pending("microphone");
                    }
                    Ok(false)
                } else {
                    info!("Requesting microphone permissions with native dialog (first time this launch)");
                    match NativePermissionChecker::request_microphone_permission().await {
                        Ok(granted) => {
                            if granted {
                                info!("Microphone permissions granted by user");
                            } else {
                                info!("Microphone not granted");
                                // A refusal now is one macOS will keep giving
                                // this process; an undetermined answer is not.
                                if NativePermissionChecker::microphone_explicitly_denied() {
                                    note_relaunch_pending("microphone");
                                }
                            }
                            Ok(granted)
                        }
                        Err(e) => {
                            error!("Error requesting microphone permissions: {}", e);
                            Err(format!("Failed to request microphone permissions: {}", e))
                        }
                    }
                }
            }
            Err(e) => {
                error!("Error checking microphone permissions: {}", e);
                Err(format!("Failed to check microphone permissions: {}", e))
            }
        };
        invalidate_permissions_cache();
        result
    }

    #[cfg(not(target_os = "macos"))]
    {
        Ok(true)
    }
}

/// Request screen recording permissions using native APIs - NO password prompts.
///
/// First call: triggers the native OS dialog (CGRequestScreenCaptureAccess).
/// Subsequent calls: opens System Settings directly (dialog already shown this launch).
#[tauri::command]
pub async fn request_screen_recording_permission_native(app: AppHandle) -> Result<bool, String> {
    // A locked screen reads as "untrusted"; opening Settings now would be for nothing.
    if crate::platform::session_lock::is_locked() {
        info!("Screen is locked; not asking for screen recording");
        return Ok(false);
    }
    // Juno is about to send them somewhere to answer a prompt, and the
    // bar floats above ordinary windows. Get out of the way first.
    step_aside_for_prompt(&app);
    info!("Requesting screen recording permissions using native APIs");

    #[cfg(target_os = "macos")]
    {
        let result = match NativePermissionChecker::check_screen_recording_permission() {
            Ok(true) => {
                info!("Screen recording permissions already granted");
                Ok(true)
            }
            Ok(false) => {
                let already_shown = SCREEN_RECORDING_DIALOG_SHOWN.swap(true, Ordering::AcqRel);
                if already_shown {
                    info!("Screen recording dialog already shown this launch — opening System Settings directly");
                    let _ = Command::new("open")
                        .args(["x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"])
                        .status();
                    // Juno has asked and macOS said no, and for screen capture
                    // that answer is fixed for the life of the process: the
                    // WindowServer decides what a client may capture when the
                    // client connects. So whatever they do in that pane, this
                    // process will not see it. The ledger was never written
                    // here, which is why the one permission that always needs
                    // a restart was the one that never asked for one.
                    note_relaunch_pending("screen_recording");
                    Ok(false)
                } else {
                    info!("Requesting screen recording permissions with native prompt (first time this launch)");
                    match NativePermissionChecker::request_screen_recording_permission() {
                        Ok(()) => {
                            info!("Screen recording permission request triggered successfully");
                            tokio::time::sleep(tokio::time::Duration::from_millis(
                                timeouts::PERMISSION_CHECK_DELAY_MS,
                            ))
                            .await;
                            match NativePermissionChecker::check_screen_recording_permission() {
                                Ok(granted) => {
                                    if granted {
                                        info!("Screen recording permissions now granted");
                                    } else {
                                        info!("Screen recording permissions still not granted - user needs to manually enable in System Settings");
                                        // See the branch above: a refusal here
                                        // cannot be undone without a restart.
                                        note_relaunch_pending("screen_recording");
                                    }
                                    Ok(granted)
                                }
                                Err(e) => {
                                    error!("Error checking screen recording permissions after request: {}", e);
                                    Ok(false)
                                }
                            }
                        }
                        Err(e) => {
                            error!("Error requesting screen recording permissions: {}", e);
                            Err(format!(
                                "Failed to request screen recording permissions: {}",
                                e
                            ))
                        }
                    }
                }
            }
            Err(e) => {
                error!("Error checking screen recording permissions: {}", e);
                Err(format!(
                    "Failed to check screen recording permissions: {}",
                    e
                ))
            }
        };
        invalidate_permissions_cache();
        result
    }

    #[cfg(not(target_os = "macos"))]
    {
        Ok(true)
    }
}

/// Request input monitoring permissions using native APIs - NO password prompts.
///
/// First call: triggers the native OS prompt.
/// Subsequent calls: opens System Settings directly (dialog already shown this launch).
#[tauri::command]
pub async fn request_input_monitoring_permission_native(app: AppHandle) -> Result<bool, String> {
    // Juno is about to send them somewhere to answer a prompt, and the
    // bar floats above ordinary windows. Get out of the way first.
    step_aside_for_prompt(&app);
    info!("Requesting input monitoring permissions using native APIs");

    #[cfg(target_os = "macos")]
    {
        let result = match NativePermissionChecker::check_input_monitoring_permission() {
            Ok(true) => {
                info!("Input monitoring permissions already granted");
                Ok(true)
            }
            Ok(false) => {
                let already_shown = INPUT_MONITORING_DIALOG_SHOWN.swap(true, Ordering::AcqRel);
                if already_shown {
                    info!("Input monitoring dialog already shown this launch, opening System Settings directly");
                    let _ = Command::new("open")
                        .args(["x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"])
                        .status();
                    if NativePermissionChecker::input_monitoring_explicitly_denied() {
                        note_relaunch_pending("input_monitoring");
                    }
                    Ok(false)
                } else {
                    info!("Requesting input monitoring permissions with native prompt (first time this launch)");
                    match NativePermissionChecker::request_input_monitoring_permission() {
                        Ok(()) => {
                            info!("Input monitoring permission request triggered successfully");
                            tokio::time::sleep(tokio::time::Duration::from_millis(
                                timeouts::PERMISSION_CHECK_DELAY_MS,
                            ))
                            .await;
                            match NativePermissionChecker::check_input_monitoring_permission() {
                                Ok(granted) => {
                                    if granted {
                                        info!("Input monitoring permissions now granted");
                                    } else {
                                        info!("Input monitoring not granted");
                                        if NativePermissionChecker::input_monitoring_explicitly_denied()
                                        {
                                            note_relaunch_pending("input_monitoring");
                                        }
                                    }
                                    Ok(granted)
                                }
                                Err(e) => {
                                    error!("Error checking input monitoring permissions after request: {}", e);
                                    Ok(false)
                                }
                            }
                        }
                        Err(e) => {
                            error!("Error requesting input monitoring permissions: {}", e);
                            Err(format!(
                                "Failed to request input monitoring permissions: {}",
                                e
                            ))
                        }
                    }
                }
            }
            Err(e) => {
                error!("Error checking input monitoring permissions: {}", e);
                Err(format!(
                    "Failed to check input monitoring permissions: {}",
                    e
                ))
            }
        };
        invalidate_permissions_cache();
        result
    }

    #[cfg(not(target_os = "macos"))]
    {
        Ok(true)
    }
}

/// Open system preferences for a specific permission type.
///
/// Also the moment the coaching card goes up: the person is about to be looking
/// at a list of applications with no idea which row is Juno's.
/// `permission_coach` returns without doing anything for a pane it does not
/// coach, so every route into a Privacy pane can call it.
#[tauri::command]
pub async fn open_system_preferences(
    app: AppHandle,
    preference_pane: String,
) -> Result<(), String> {
    info!("Opening system preferences for: {}", preference_pane);
    crate::permission_coach::point_at(&app, &preference_pane);

    #[cfg(target_os = "macos")]
    {
        let url = match preference_pane.as_str() {
            "accessibility" => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
            "microphone" => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"
            }
            "screen_recording" => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
            }
            "input_monitoring" => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"
            }
            // Not a Privacy & Security row: notifications live in their own
            // pane, and it is the only place a person can let Juno's banners
            // through. The Notifications row uses `open_notification_settings`.
            "notifications" => {
                "x-apple.systempreferences:com.apple.Notifications-Settings.extension"
            }
            _ => return Err(format!("Unknown preference pane: {}", preference_pane)),
        };

        match Command::new("open").args([url]).status() {
            Ok(status) => {
                if status.success() {
                    info!(
                        "Successfully opened system preferences for {}",
                        preference_pane
                    );
                    Ok(())
                } else {
                    Err(format!(
                        "Failed to open system preferences for {}",
                        preference_pane
                    ))
                }
            }
            Err(e) => {
                error!("Error opening system preferences: {}", e);
                Err(format!("Error opening system preferences: {}", e))
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        warn!("System preferences opening not available on this platform");
        Ok(())
    }
}

/// Enhanced system settings opening with better URL handling.
///
/// What the permission card's one button calls, so the coaching card goes up
/// through the same path as every other route into a Privacy pane.
#[tauri::command]
pub async fn open_system_settings_enhanced(
    app: AppHandle,
    permission_type: String,
) -> Result<(), String> {
    info!("Opening enhanced system settings for: {}", permission_type);
    open_system_preferences(app, permission_type).await
}

/// Start continuous permission monitoring at 1-second intervals.
///
/// Emits `permissions-changed` on every poll tick.
/// Emits `permission-granted` with the permission type immediately when a specific
/// permission flips from denied → granted, enabling onboarding auto-advance.
#[tauri::command]
pub async fn start_permissions_monitoring(app: AppHandle) -> Result<(), String> {
    info!("Starting permissions monitoring (1s continuous polling)");

    let task_handle = MONITORING_TASK.clone();
    let mut task_guard = task_handle
        .lock()
        .map_err(|e| format!("Failed to lock monitoring task: {}", e))?;

    // Stop existing monitoring if running
    if let Some((handle, token)) = task_guard.take() {
        token.cancel();
        handle.abort();
        info!("Stopped existing permissions monitoring");
    }

    let (handle, cancellation_token) = spawn_monitor(app);

    STOP_DEFERRED.store(false, Ordering::SeqCst);
    *task_guard = Some((handle, cancellation_token));
    info!("Permissions monitoring started successfully (1s interval)");
    Ok(())
}

/// Spawn the 1s poll loop, so the command above and
/// [`ensure_permissions_monitoring`] share one loop rather than growing two.
fn spawn_monitor(app: AppHandle) -> (JoinHandle<()>, CancellationToken) {
    let cancellation_token = CancellationToken::new();
    let token_clone = cancellation_token.clone();
    let app_clone = app;

    let handle = tauri::async_runtime::spawn(async move {
        // 1-second tick for responsive onboarding auto-advance
        let mut interval = tokio::time::interval(tokio::time::Duration::from_secs(1));

        // Track the last known grant state for delta detection
        let mut last_accessibility = false;
        let mut last_screen_recording = false;
        let mut last_microphone = false;
        let mut last_input_monitoring = false;
        let mut initialized = false;

        loop {
            tokio::select! {
                _ = token_clone.cancelled() => {
                    info!("Permissions monitoring cancelled");
                    break;
                }
                _ = interval.tick() => {
                    // Bypass the short-TTL cache (5s) so we detect changes within 1s.
                    // Invalidate before each poll so the native APIs are always queried.
                    invalidate_permissions_cache();
                    match check_permissions_status_native(app_clone.clone()).await {
                        Ok(status) => {
                            // Always emit the full state for UI reactivity
                            if let Err(e) = app_clone.emit(events::permissions::CHANGED, &status) {
                                warn!("{}", format_error(FAILED_TO_EMIT, "permissions change", e));
                            }

                            // On first tick just record baseline; don't emit false "granted" events
                            if initialized {
                                emit_granted_if_flipped(&app_clone, "accessibility",     last_accessibility,     status.accessibility.granted);
                                emit_granted_if_flipped(&app_clone, "screen_recording",  last_screen_recording,  status.screen_recording.granted);
                                emit_granted_if_flipped(&app_clone, "microphone",        last_microphone,        status.microphone.granted);
                                emit_granted_if_flipped(&app_clone, "input_monitoring",  last_input_monitoring,  status.input_monitoring.granted);
                            }

                            last_accessibility    = status.accessibility.granted;
                            last_screen_recording = status.screen_recording.granted;
                            last_microphone       = status.microphone.granted;
                            last_input_monitoring = status.input_monitoring.granted;
                            initialized = true;
                        }
                        Err(e) => {
                            warn!("Error checking permissions during monitoring: {}", e);
                        }
                    }
                }
            }
        }
    });

    (handle, cancellation_token)
}

/// Make sure *something* is watching for a permission flip, without disturbing a
/// watcher that is already running. `true` means this call started it, so the
/// caller owes a [`release_permissions_monitoring`] once nobody needs it.
///
/// Not the same as calling the command. `start_permissions_monitoring`
/// deliberately restarts, which resets the delta baseline, and a flip that
/// lands in that gap is recorded as the baseline and never reported as a
/// change. Anything that merely needs *a* watcher has to come through here.
///
/// This exists because the coaching card leaves on an event and on nothing
/// else, and monitoring used to start only when `PermissionsFlow` or
/// `Onboarding` mounted (and stop again when they unmounted). A card raised
/// from any other route therefore had nothing able to take it down, and went on
/// saying "turn its switch on" for two minutes after the person had.
pub(crate) fn ensure_permissions_monitoring(app: &AppHandle) -> bool {
    match MONITORING_TASK.lock() {
        Ok(mut guard) => {
            if guard.is_some() {
                return false;
            }
            info!("Nothing was watching for a permission flip; starting monitoring");
            STOP_DEFERRED.store(false, Ordering::SeqCst);
            *guard = Some(spawn_monitor(app.clone()));
            true
        }
        Err(e) => {
            warn!("Could not lock the monitoring task to start it: {}", e);
            false
        }
    }
}

/// The last coaching card is down. Stop the watcher if this caller started it,
/// or if somebody else's stop was deferred while the card still needed it.
///
/// Called only once no card is up, so both branches are safe. Without the
/// deferred half, a stop refused during a card would never be taken and a 1s
/// native permission poll would run for the life of the process, which is
/// exactly the leak LAC-2070 fixed.
pub(crate) fn release_permissions_monitoring(started_here: bool) {
    if started_here || STOP_DEFERRED.load(Ordering::SeqCst) {
        stop_monitoring_now();
    }
}

/// Emit `permission-granted` when a permission flips from denied → granted.
fn emit_granted_if_flipped(
    app: &AppHandle,
    permission_type: &str,
    was_granted: bool,
    now_granted: bool,
) {
    if !was_granted && now_granted {
        info!("Permission flipped to granted: {}", permission_type);
        // Seeing the flip at all is proof this process is not stuck with an
        // old answer, so whatever we recorded earlier is moot: no restart is
        // owed for this one.
        clear_relaunch_pending(permission_type);
        // Whatever prompt was up has been answered.
        restore_bar_after_prompt(app);
        // The coaching card beside System Settings has nothing left to point
        // at. It says the switch is on for a moment, then goes. This is the
        // event the card leaves on: it never polls for the grant itself.
        crate::permission_coach::note_granted(app, permission_type);
        // The person granted it in System Settings and is on their way back
        // to setup. Meet them there rather than leave it behind Settings.
        crate::window_management::bring_onboarding_forward(app);
        // The stop-key monitor skips its global half while untrusted (adding
        // it would raise the system Accessibility alert); complete it now.
        if permission_type == "accessibility" {
            if let Err(e) = crate::platform::stop_key_monitor::ensure_global(app) {
                warn!("Could not add the global stop-key monitor: {}", e);
            }
            // Same for a bare-modifier trigger such as Fn: its global half
            // waits for this grant so macOS never raises its own alert.
            if let Err(e) = crate::platform::modifier_key_monitor::ensure_global(app) {
                warn!("Could not add the global modifier-key monitor: {}", e);
            }
        }
        if let Err(e) = app.emit(
            events::permissions::GRANTED,
            serde_json::json!({ "permission_type": permission_type }),
        ) {
            warn!(
                "Failed to emit permission-granted for {}: {}",
                permission_type, e
            );
        }
    }
}

/// A stop that arrived while a coaching card still needed the watcher. Honoured
/// the moment it stops being needed, so a deferred stop cannot become a leak.
static STOP_DEFERRED: AtomicBool = AtomicBool::new(false);

/// Stop background permission monitoring.
///
/// Refuses while a coaching card is up, because that card is dismissed by
/// `permission-granted` and by nothing else: stopping the poll strands it,
/// still pointing at a switch the person may have flipped already. The stop is
/// remembered and taken as soon as the card goes.
///
/// This used to be unconditional, on the premise written at its caller in
/// `window_management::restore_after_onboarding` — that setup was the only
/// thing wanting permissions polled every second. The coaching card made that
/// false, and there are four callers (setup closing by any route,
/// `PermissionsFlow` unmounting, and this command from the UI), so the check
/// belongs here rather than at each of them.
#[tauri::command]
pub async fn stop_permissions_monitoring() -> Result<(), String> {
    info!("Stopping permissions monitoring");

    if crate::permission_coach::a_card_needs_the_watcher() {
        STOP_DEFERRED.store(true, Ordering::SeqCst);
        info!("A coaching card still needs permission monitoring; stop deferred");
        return Ok(());
    }

    stop_monitoring_now();
    Ok(())
}

/// Take the watcher down. No stakeholder check: callers have done it.
fn stop_monitoring_now() {
    STOP_DEFERRED.store(false, Ordering::SeqCst);
    match MONITORING_TASK.lock() {
        Ok(mut guard) => match guard.take() {
            Some((handle, token)) => {
                token.cancel();
                handle.abort();
                info!("Permissions monitoring stopped");
            }
            None => info!("No permissions monitoring was running"),
        },
        Err(e) => warn!("Could not lock the monitoring task to stop it: {}", e),
    }
}

/// Restart app after permissions are granted (if needed)
#[tauri::command]
pub async fn restart_app_after_permissions(app: AppHandle) -> Result<(), String> {
    info!("Restarting app after permissions granted");

    // Give a moment for the user to see any completion messages
    tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;

    // `request_restart`, not `restart()`: it always delivers `RunEvent::Exit`,
    // so exit cleanup and `crash_marker::clean_exit` run. The command resolves
    // just before the app exits.
    // Mark the quit first so a launch landing before the exit waits (LAC-9538).
    crate::single_instance::quitting();
    app.request_restart();
    Ok(())
}

/// Prompt user about app restart after permissions
#[tauri::command]
pub async fn prompt_app_restart_after_permissions(app: AppHandle) -> Result<String, String> {
    info!("Prompting user about app restart after permissions");

    let permissions = check_permissions_status_native(app).await?;

    if permissions.all_granted {
        Ok("All required permissions are now granted. The app will work optimally.".to_string())
    } else {
        Ok(
            "Some permissions are still missing. Please grant them for full functionality."
                .to_string(),
        )
    }
}

/// Permissions whose grant a running process does not see until it restarts,
/// *once it has already been refused one*.
///
/// The restart is not about the permission, it is about the refusal. macOS
/// answers a process from a cached decision, and only a decision it already
/// gave can be cached. An app that has never asked has nothing cached, so the
/// first grant is visible immediately and no restart is owed. An app that was
/// explicitly denied keeps hearing "denied" for the life of the process,
/// however many times the person flips the switch, which is why that case ends
/// in a "quit and reopen" sheet.
///
/// So callers must only record a pending relaunch on an explicit denial, never
/// on "not granted yet".
///
/// Accessibility is deliberately absent. Auto-grant drives System Settings in
/// this same process the moment Accessibility is granted, which only works
/// because that one takes effect live.
const NEEDS_RELAUNCH: [&str; 3] = ["screen_recording", "input_monitoring", "microphone"];

/// Permissions granted during this launch that the process cannot act on yet.
static RELAUNCH_PENDING: std::sync::LazyLock<Mutex<std::collections::HashSet<String>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

/// Record that Juno has sent someone to grant this, and will not see the
/// result until it restarts.
///
/// Called when Juno *acts*, not when it observes a flip. That distinction is
/// the whole point: for Microphone and Input Monitoring the running process
/// never sees the flip, which is exactly why they need a relaunch. A ledger
/// written from the observation would stay empty for the two permissions it
/// exists to cover.
pub fn note_relaunch_pending(permission_type: &str) {
    note_grant_needing_relaunch(permission_type)
}

/// Record a grant that will not take effect until Juno restarts.
pub fn note_grant_needing_relaunch(permission_type: &str) {
    if !NEEDS_RELAUNCH.contains(&permission_type) {
        return;
    }
    if let Ok(mut pending) = RELAUNCH_PENDING.lock() {
        pending.insert(permission_type.to_string());
        info!(
            "{} is granted but needs a relaunch before Juno can use it",
            permission_type
        );
    }
}

/// How long a permission prompt might reasonably sit on screen unanswered.
const PROMPT_GRACE: Duration = Duration::from_secs(90);

/// Step the floating bar out of the way while a permission prompt is expected.
///
/// The bar is always on top, and the alerts macOS raises on Juno's behalf are
/// not: a screen-recording prompt appeared *behind* the bar, unreadable and
/// unclickable, asking for a permission the person could not grant because
/// Juno was sitting on the button. Lowering the bar out of the always-on-top
/// band is the only thing that reliably keeps it out of the way, since the
/// prompt's own level is the system's business and not ours to predict.
///
/// Released on a timer rather than on an answer, because there is no event for
/// "the person dismissed a system alert". The permissions poller also releases
/// it early the moment the grant lands.
///
/// Where the bar then goes is not decided here. This records one fact for
/// `crate::bar_stacking`, which owns the decision. That is what stops a prompt
/// answered while the person is still reading settings from putting the bar
/// back on top of settings, which is what the old unconditional restore did.
pub fn step_aside_for_prompt(app: &AppHandle) {
    crate::bar_stacking::hold_for_system_prompt(app);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(PROMPT_GRACE).await;
        crate::bar_stacking::release_system_prompt_hold(&app);
    });
}

/// The prompt has been answered, so stop expecting one.
pub fn restore_bar_after_prompt(app: &AppHandle) {
    crate::bar_stacking::clear_system_prompt_holds(app);
}

/// Forget a pending relaunch, because the grant turned out to be visible.
pub fn clear_relaunch_pending(permission_type: &str) {
    if let Ok(mut pending) = RELAUNCH_PENDING.lock() {
        if pending.remove(permission_type) {
            info!(
                "{} became visible without a restart after all",
                permission_type
            );
        }
    }
}

/// Which granted permissions are waiting on a restart, for the UI to name them.
#[tauri::command]
pub async fn permissions_awaiting_relaunch() -> Result<Vec<String>, String> {
    let pending = RELAUNCH_PENDING
        .lock()
        .map_err(|_| "Relaunch ledger lock poisoned".to_string())?;
    let mut names: Vec<String> = pending.iter().cloned().collect();
    names.sort();
    Ok(names)
}

/// Whether a restart is needed for something Juno sent the person to grant.
///
/// Used to return a flat `false` with a comment claiming the app detects
/// permission changes dynamically. That is true for Accessibility and false
/// for the other three, which is why granting Microphone mid-setup left its
/// row grey for the rest of the run.
#[tauri::command]
pub async fn check_restart_needed_after_permissions() -> Result<bool, String> {
    Ok(RELAUNCH_PENDING
        .lock()
        .map(|pending| !pending.is_empty())
        .unwrap_or(false))
}

/// Where the person stands with one capability, right now.
///
/// The ask card used to answer this out of the permissions-state blob, which
/// has a row for Accessibility and Screen Recording and none for Microphone,
/// so a microphone ask could never turn into its own receipt, and nothing
/// anywhere could tell "not granted" apart from "granted, but this process
/// cannot use it". One uncached answer per capability closes both holes.
///
/// The decision itself is `permission_gate::restart_is_the_missing_step`, a
/// pure function with a test per capability.
#[tauri::command]
pub async fn permission_moment(
    permission: String,
) -> Result<crate::permission_gate::PermissionMoment, String> {
    crate::permission_gate::moment_for(&permission)
}

/// The ask Juno has already made and nobody has answered yet, if there is one.
///
/// Every surface that can draw the card mounts after the `permission-needed`
/// event it would have been drawn by: the Pill opens its pane *on* the event,
/// and the Island mounts the conversation only on its chat face. So the card
/// reads this once on mount, and the question survives being asked into a
/// surface that was not there (juno#946).
#[tauri::command]
pub async fn standing_permission_ask(
) -> Result<Option<crate::permission_gate::PermissionAsk>, String> {
    Ok(crate::permission_gate::standing_ask())
}

/// Not now. Take the ask away so another surface does not put it back.
#[tauri::command]
pub async fn dismiss_permission_ask() -> Result<(), String> {
    crate::permission_gate::forget_standing_ask();
    Ok(())
}

/// Let macOS raise its Automation dialog, because the person pressed Allow.
///
/// This is the only place the system's Automation prompt is triggered on
/// purpose, and it only runs behind Juno's own card, so the dialog arrives
/// with the explanation already read rather than out of nowhere mid-task.
#[tauri::command]
pub async fn allow_automation_permission(app: AppHandle, target: String) -> Result<bool, String> {
    let target = crate::platform::automation::AutomationTarget::from_key(&target)
        .ok_or_else(|| format!("Juno does not drive '{}'", target))?;
    Ok(crate::permission_gate::allow_automation(&app, target).await)
}

/// Handle restart logic after permissions are granted
#[tauri::command]
pub async fn handle_restart_after_permissions(
    app: AppHandle,
    auto_restart: bool,
) -> Result<String, String> {
    let status = prompt_app_restart_after_permissions(app.clone()).await?;

    if auto_restart {
        restart_app_after_permissions(app).await?;
        Ok("App is restarting...".to_string())
    } else {
        Ok(status)
    }
}

/// Test microphone functionality using the actual voice transcription plugin
#[tauri::command]
pub async fn test_microphone_functionality(app: AppHandle) -> Result<serde_json::Value, String> {
    info!("Testing actual microphone functionality using voice transcription plugin");

    // Try to get the voice transcription initialization status
    let voice_status = match app.try_state::<std::sync::Arc<std::sync::Mutex<tauri_plugin_voice_transcription::VoiceController>>>() {
        Some(controller_state) => {
            let controller = controller_state.lock()
                .map_err(|e| format!("Failed to lock VoiceController: {}", e))?;

            serde_json::json!({
                "voice_controller_available": true,
                "is_initialized": controller.is_initialized(),
                "model_path": controller.model_path,
                "initialization_error": controller.get_initialization_error(),
                "is_dictating": controller.is_dictating()
            })
        }
        None => {
            serde_json::json!({
                "voice_controller_available": false,
                "error": "Voice transcription plugin not available"
            })
        }
    };

    // Try to test the always listening controller as well
    let always_listening_status = serde_json::json!({
        "always_listening_available": true,
        "controller_status": "available",
        "note": "Always listening controller is present but individual status methods not implemented"
    });

    // Get system audio devices information
    let audio_devices_status = check_audio_devices_system().await;

    // Provide comprehensive microphone functionality assessment
    let recommendation = determine_microphone_recommendation(
        &voice_status,
        &always_listening_status,
        &audio_devices_status,
    );

    Ok(serde_json::json!({
        "voice_transcription": voice_status,
        "always_listening": always_listening_status,
        "audio_devices": audio_devices_status,
        "recommendation": recommendation,
        "overall_status": if voice_status.get("voice_controller_available").unwrap_or(&serde_json::Value::Bool(false)).as_bool().unwrap_or(false) {
            "functional"
        } else {
            "needs_attention"
        }
    }))
}

/// Check system audio devices without admin privileges
async fn check_audio_devices_system() -> serde_json::Value {
    #[cfg(target_os = "macos")]
    {
        match Command::new("system_profiler")
            .args(["SPAudioDataType", "-json", "-detailLevel", "basic"])
            .output()
        {
            Ok(output) => {
                if output.status.success() {
                    let result = String::from_utf8_lossy(&output.stdout);

                    // Try to parse as JSON first
                    if let Ok(json_value) = serde_json::from_str::<serde_json::Value>(&result) {
                        serde_json::json!({
                            "status": "success",
                            "method": "system_profiler_json",
                            "data": json_value,
                            "has_audio_devices": true
                        })
                    } else {
                        // Fallback to text parsing
                        let has_microphone = result.contains("Built-in Microphone")
                            || result.contains("Microphone")
                            || result.contains("Input");
                        serde_json::json!({
                            "status": "success",
                            "method": "system_profiler_text",
                            "has_microphone": has_microphone,
                            "has_audio_devices": true,
                            "raw_output_length": result.len()
                        })
                    }
                } else {
                    serde_json::json!({
                        "status": "failed",
                        "error": "system_profiler command failed",
                        "stderr": String::from_utf8_lossy(&output.stderr)
                    })
                }
            }
            Err(e) => {
                serde_json::json!({
                    "status": "error",
                    "error": format!("Failed to run system_profiler: {}", e)
                })
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        serde_json::json!({
            "status": "not_applicable",
            "platform": "non_macos"
        })
    }
}

/// Determine microphone recommendation based on system state
fn determine_microphone_recommendation(
    voice_status: &serde_json::Value,
    always_listening_status: &serde_json::Value,
    audio_devices_status: &serde_json::Value,
) -> String {
    let voice_available = voice_status
        .get("voice_controller_available")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let always_listening_available = always_listening_status
        .get("always_listening_available")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let audio_devices_detected = audio_devices_status
        .get("has_audio_devices")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    if voice_available && always_listening_available && audio_devices_detected {
        "All microphone systems are functional. Voice features should work properly.".to_string()
    } else if audio_devices_detected {
        "Audio hardware detected but voice systems may need initialization. Try using voice features to test.".to_string()
    } else {
        "Unable to detect microphone hardware or voice systems. Check microphone permissions and hardware.".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_permissions_cache_invalidation() {
        // Seed the cache with a dummy entry
        let dummy = PermissionsState {
            accessibility: PermissionStatus {
                permission_type: "accessibility".to_string(),
                granted: true,
                required: true,
                description: String::new(),
                instructions: String::new(),
            },
            screen_recording: PermissionStatus {
                permission_type: "screen_recording".to_string(),
                granted: true,
                required: true,
                description: String::new(),
                instructions: String::new(),
            },
            microphone: PermissionStatus {
                permission_type: "microphone".to_string(),
                granted: false,
                required: false,
                description: String::new(),
                instructions: String::new(),
            },
            input_monitoring: PermissionStatus {
                permission_type: "input_monitoring".to_string(),
                granted: false,
                required: false,
                description: String::new(),
                instructions: String::new(),
            },
            all_granted: true,

            everything_granted: true,
            app_name: "test".to_string(),
        };

        {
            let mut cache = PERMISSIONS_CACHE.lock().unwrap();
            *cache = Some((Instant::now(), dummy));
        }

        // Cache should be populated
        {
            let cache = PERMISSIONS_CACHE.lock().unwrap();
            assert!(cache.is_some(), "cache should hold a value after seeding");
        }

        // Invalidation should clear it
        invalidate_permissions_cache();
        {
            let cache = PERMISSIONS_CACHE.lock().unwrap();
            assert!(cache.is_none(), "cache should be None after invalidation");
        }
    }

    #[test]
    fn test_permissions_cache_ttl_respected() {
        // Verify is_cache_fresh() correctly classifies entries on both sides of the TTL boundary.
        let expired =
            Instant::now() - Duration::from_secs(timeouts::PERMISSIONS_CACHE_TTL_SECONDS + 1);
        assert!(
            !is_cache_fresh(expired),
            "entry older than TTL should not be fresh"
        );

        let fresh = Instant::now();
        assert!(is_cache_fresh(fresh), "entry just created should be fresh");
    }

    #[test]
    fn test_permission_status_creation() {
        let status = PermissionStatus {
            permission_type: "test".to_string(),
            granted: true,
            required: false,
            description: "Test permission".to_string(),
            instructions: "Test instructions".to_string(),
        };

        assert_eq!(status.permission_type, "test");
        assert!(status.granted);
        assert!(!status.required);
    }

    #[test]
    fn test_permissions_state_all_granted_logic() {
        let accessibility = PermissionStatus {
            permission_type: "accessibility".to_string(),
            granted: true,
            required: true,
            description: "".to_string(),
            instructions: "".to_string(),
        };

        let screen_recording = PermissionStatus {
            permission_type: "screen_recording".to_string(),
            granted: true,
            required: true,
            description: "".to_string(),
            instructions: "".to_string(),
        };

        let microphone = PermissionStatus {
            permission_type: "microphone".to_string(),
            granted: false, // Optional permission
            required: false,
            description: "".to_string(),
            instructions: "".to_string(),
        };

        let input_monitoring = PermissionStatus {
            permission_type: "input_monitoring".to_string(),
            granted: false, // Optional permission
            required: false,
            description: "".to_string(),
            instructions: "".to_string(),
        };

        // Should be true because only required permissions (accessibility, screen_recording) are granted
        let all_granted = accessibility.granted && screen_recording.granted;
        assert!(all_granted);

        let permissions_state = PermissionsState {
            accessibility,
            screen_recording,
            microphone,
            input_monitoring,
            all_granted,
            everything_granted: all_granted,
            app_name: "test".to_string(),
        };

        assert!(permissions_state.all_granted);
    }

    #[test]
    fn test_system_settings_url_safety() {
        // Test that our system settings URLs are safe and properly formatted
        let accessibility_url =
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";
        let microphone_url =
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone";

        assert!(accessibility_url.starts_with("x-apple.systempreferences:"));
        assert!(microphone_url.contains("Privacy_Microphone"));
    }

    #[test]
    fn test_permission_error_handling() {
        // Test that permission checking handles errors gracefully
        let result = convert_native_to_frontend_status(NativePermissionStatus {
            permission_type: "test".to_string(),
            granted: false,
            required: true,
            description: "Test failed".to_string(),
            instructions: "Fix test".to_string(),
        });

        assert!(!result.granted);
        assert_eq!(result.description, "Test failed");
    }
}
