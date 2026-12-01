use crate::always_listening::AlwaysListeningController;
use crate::capture_timing;
use crate::config::VoiceTranscriptionConfig;
use crate::constants;
use crate::controller::VoiceController;
use crate::engine::SttProvider;
use crate::engine_manager::EngineManager;
use crate::error::Error;
use crate::parakeet_model::ParakeetModelStatus;
use crate::utils::{resolve_model_path, resolve_parakeet_model_dir};
use serde_json::json;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};
use tracing::{error, info};

/// Enhanced helper function to check VoiceController status and provide comprehensive error messages
/// Uses try_lock to avoid blocking if the mutex is held by another thread
fn check_voice_controller_availability<R: tauri::Runtime>(app: &AppHandle<R>) -> Result<(), Error> {
    match app.try_state::<Arc<Mutex<VoiceController>>>() {
        Some(controller_state) => {
            // State is managed, try to check if controller is actually initialized
            // Use try_lock to avoid blocking - if lock is held, assume controller is busy but available
            match controller_state.try_lock() {
                Ok(controller) => {
                    if !controller.is_initialized() {
                        let error_msg = if let Some(init_error) =
                            controller.get_initialization_error()
                        {
                            format!(
                                "Voice transcription is not available. Initialization failed: {}\n\
                                     This usually happens when:\n\
                                     1. The Whisper model file is missing or corrupted\n\
                                     2. The model path cannot be resolved\n\
                                     3. WhisperContext creation failed\n\
                                     Check the app logs for detailed initialization errors.",
                                init_error
                            )
                        } else {
                            "Voice transcription is not available. VoiceController failed to initialize.\n\
                             Check the app logs for initialization errors.".to_string()
                        };
                        error!("[Plugin] VoiceController not initialized: {}", error_msg);
                        return Err(Error::InitializationError(error_msg));
                    }
                    info!("[Plugin] VoiceController availability check passed");
                    Ok(())
                }
                Err(std::sync::TryLockError::WouldBlock) => {
                    // Lock is held - controller exists and is busy, which is fine for availability check
                    info!("[Plugin] VoiceController lock is busy - assuming controller is available (in use)");
                    Ok(())
                }
                Err(std::sync::TryLockError::Poisoned(e)) => {
                    error!("[Plugin] VoiceController mutex is poisoned: {}", e);
                    Err(Error::LockError(format!(
                        "VoiceController mutex is poisoned: {}",
                        e
                    )))
                }
            }
        }
        None => {
            let error_msg = "Voice transcription is not available. The VoiceController state is not managed by Tauri.\n\
                            This indicates a critical plugin initialization failure.\n\
                            Check the app logs for initialization errors.";
            error!("[Plugin] VoiceController state not managed: {}", error_msg);
            Err(Error::InitializationError(error_msg.to_string()))
        }
    }
}

#[tauri::command]
pub async fn get_initialization_status(
    controller: State<'_, Arc<Mutex<VoiceController>>>,
) -> Result<serde_json::Value, Error> {
    info!("[Plugin] get_initialization_status command called");

    let voice_controller = match controller.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => {
            return Ok(json!({
                "is_initialized": true,
                "model_path": null,
                "initialization_error": null,
                "is_dictating": null,
                "state_managed": true,
                "lock_busy": true
            }));
        }
        Err(std::sync::TryLockError::Poisoned(e)) => {
            return Err(Error::LockError(format!(
                "VoiceController mutex is poisoned: {}",
                e
            )));
        }
    };

    let status = json!({
        "is_initialized": voice_controller.is_initialized(),
        "model_path": voice_controller.model_path,
        "initialization_error": voice_controller.get_initialization_error(),
        "is_dictating": voice_controller.is_dictating(),
        "state_managed": true
    });

    info!("[Plugin] Initialization status: {}", status);
    Ok(status)
}

/// How long a recording started at launch waits for the speech engine before
/// it gives up and reports the engine missing, as it always did.
const ENGINE_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// Wait while the launch-time engine load is still running and the controller
/// has no engine yet. Returns at once in every other case: an engine that is
/// ready, or a load that already ended without one.
///
/// Woken by the load ending ([`crate::engine_settled`]), not by a 50 ms poll
/// of the flag. The wait is registered before the flag is read, so a load
/// that ends in between still wakes it.
async fn wait_for_engine(controller: &Arc<Mutex<VoiceController>>) {
    let settled = crate::engine_settled().notified();
    tokio::pin!(settled);
    settled.as_mut().enable();

    if !crate::engine_loading() {
        return;
    }
    let ready = controller
        .try_lock()
        .map(|c| c.is_initialized())
        .unwrap_or(false);
    if ready {
        return;
    }
    info!("[Plugin] Speech engine still loading; the recording waits for it");
    if tokio::time::timeout(ENGINE_WAIT, settled).await.is_err() {
        info!("[Plugin] Speech engine still loading after {ENGINE_WAIT:?}; going ahead without it");
    }
}

/// Which refusal closed the capture, in one word for the timing line.
///
/// `VoiceController::start_dictation` has five exits before the microphone
/// opens and they are not interchangeable: `already_dictating` is the double
/// press, `mic_permission_denied` is a person who has not granted access, and
/// `no_input_device` is a microphone that went away. One close site, but the
/// line still says which.
fn refusal_outcome(e: &Error) -> &'static str {
    match e {
        Error::NotInitialized | Error::InitializationError(_) => "controller_not_initialized",
        Error::AlreadyDictating => "already_dictating",
        Error::MicrophonePermissionDenied => "mic_permission_denied",
        Error::AudioDevice(_) => "no_input_device",
        _ => "start_refused",
    }
}

#[tauri::command]
pub async fn start_dictation<R: tauri::Runtime + 'static>(
    app: AppHandle<R>,
    controller: State<'_, Arc<Mutex<VoiceController>>>,
    capture: Option<u64>,
) -> Result<(), Error> {
    info!("[Plugin] start_dictation command called");
    // `capture` says which press's timing line this start belongs to, or
    // `None` for a start no dictation key press began. Every mark and close
    // below is scoped to it, because this function can still be inside
    // `wait_for_engine` (up to 15 s) while later presses open captures of
    // their own. See `capture_timing`.
    capture_timing::mark_for(capture, capture_timing::Stage::StartCmd);

    // Check microphone permissions first. A test build dictating from a file
    // opens no microphone, so it needs none.
    let permission = match crate::clip_source::env_clip_path() {
        Some(_) => {
            info!("[Plugin] Microphone permission not checked: dictating from a file");
            Ok(())
        }
        None => crate::mic_permissions::ensure_microphone_ready()
            .await
            .inspect(|()| info!("[Plugin] Microphone permissions verified")),
    };
    match permission {
        Ok(()) => {
            capture_timing::mark_for(capture, capture_timing::Stage::MicReady);
        }
        Err(e) => {
            error!("[Plugin] Microphone permission check failed: {}", e);
            capture_timing::finish_for(capture, "permission_denied");
            return Err(Error::PermissionError(e));
        }
    }

    // The engine loads in the background at launch, off the path to the
    // first pixel. A recording asked for in that window waits for it.
    wait_for_engine(&controller).await;
    capture_timing::mark_for(capture, capture_timing::Stage::EngineReady);

    // Check initialization status before proceeding
    if let Err(e) = check_voice_controller_availability(&app) {
        capture_timing::finish_for(capture, "controller_unavailable");
        return Err(e);
    }

    // Use try_lock to avoid blocking if another operation is in progress
    let mut voice_controller = match controller.try_lock() {
        Ok(guard) => {
            capture_timing::mark_for(capture, capture_timing::Stage::Locked);
            guard
        }
        Err(std::sync::TryLockError::WouldBlock) => {
            info!(
                "[Plugin] VoiceController is busy - dictation may already be starting or stopping"
            );
            capture_timing::finish_for(capture, "controller_busy");
            return Err(Error::LockError(
                "VoiceController is busy - please try again".to_string(),
            ));
        }
        Err(std::sync::TryLockError::Poisoned(e)) => {
            error!("[Plugin] VoiceController mutex is poisoned: {}", e);
            capture_timing::finish_for(capture, "controller_poisoned");
            return Err(Error::LockError(format!(
                "VoiceController mutex is poisoned: {}",
                e
            )));
        }
    };

    // One close for every refusal inside `VoiceController::start_dictation`,
    // which is five of them and includes `AlreadyDictating` - the double press.
    // Without this the press stayed open and the next one reported it as
    // `superseded`, which reads like a race rather than a refusal.
    if let Err(e) = voice_controller.start_dictation(&app, capture) {
        capture_timing::finish_for(capture, refusal_outcome(&e));
        return Err(e);
    }

    // The started events come from the audio thread once the microphone is
    // actually running, not from here: this returns while it is still opening.
    info!("[Plugin] Dictation started successfully; the microphone opens on its own thread");
    Ok(())
}

/// End the recording, waiting for the controller if it is busy, off the async
/// runtime because joining the audio thread blocks (a stop also runs the final
/// decode). See [`crate::controller::end_dictation_waiting`] for why this no
/// longer gives up on a busy lock.
async fn end_dictation(
    controller: &Arc<Mutex<VoiceController>>,
    discard: bool,
) -> Result<bool, Error> {
    let controller = Arc::clone(controller);
    tauri::async_runtime::spawn_blocking(move || {
        crate::controller::end_dictation_waiting(&controller, discard)
    })
    .await
    .map_err(|e| Error::ControlError(format!("Dictation end task failed: {e}")))?
}

/// The invariant every end path must leave behind: no dictation input, and
/// with always-listening off, no input at all.
///
/// Logged only. The person never hears about it; the stop itself lives in
/// [`crate::devices::LiveInput`], and this is the tripwire that says in the
/// log, with numbers, if a new path ever opens an input it does not close.
/// Skipped rather than waited for when either controller is busy, because a
/// busy controller is a recording starting or stopping right now and the
/// count would be read mid-change.
fn verify_no_stray_input<R: tauri::Runtime>(
    app: &AppHandle<R>,
    controller: &Arc<Mutex<VoiceController>>,
) {
    let Ok(dictation) = controller.try_lock() else {
        return;
    };
    if dictation.is_dictating() {
        return;
    }
    let dictation_captures = dictation.active_capture_handles();
    let wake_state = app.try_state::<Arc<Mutex<AlwaysListeningController>>>();
    let wake_captures = match wake_state.as_ref().map(|s| s.try_lock()) {
        Some(Ok(wake)) => wake.active_capture_handles(),
        Some(Err(_)) => return,
        None => 0,
    };
    let open = crate::devices::open_input_streams();
    let stray = crate::devices::stray_input_streams(open, dictation_captures, wake_captures);
    if stray > 0 || dictation_captures > 0 {
        error!(
            "[Plugin] Microphone invariant broken after a recording ended: {open} input stream(s) open, {dictation_captures} held by dictation, {wake_captures} by always-listening"
        );
    }
}

/// Stop listening and throw the audio away.
///
/// `stop_dictation` always finalises and emits a result, which downstream
/// becomes a submitted query. There was no way to change your mind mid
/// sentence: the only control on screen said "Stop" and sent what you had
/// said. This is the one that does not.
#[tauri::command]
pub async fn cancel_dictation<R: tauri::Runtime>(
    app: AppHandle<R>,
    controller: State<'_, Arc<Mutex<VoiceController>>>,
) -> Result<bool, Error> {
    info!("[Plugin] cancel_dictation command called");

    let result = end_dictation(controller.inner(), true).await?;
    verify_no_stray_input(&app, controller.inner());

    if result {
        app.emit(constants::plugin::VOICE_TRANSCRIPTION_DICTATION_STOPPED, ())
            .map_err(|e| {
                Error::EventError(format!("Failed to emit dictation-stopped event: {}", e))
            })?;
    }

    info!("[Plugin] Dictation cancelled: {}", result);
    Ok(result)
}

#[tauri::command]
pub async fn stop_dictation<R: tauri::Runtime>(
    app: AppHandle<R>,
    controller: State<'_, Arc<Mutex<VoiceController>>>,
) -> Result<bool, Error> {
    info!("[Plugin] stop_dictation command called");

    let result = end_dictation(controller.inner(), false).await?;
    verify_no_stray_input(&app, controller.inner());

    if result {
        // Emit stopped event through the plugin system - sound will be handled automatically by backend
        app.emit(constants::plugin::VOICE_TRANSCRIPTION_DICTATION_STOPPED, ())
            .map_err(|e| {
                Error::EventError(format!("Failed to emit dictation-stopped event: {}", e))
            })?;
    }

    info!("[Plugin] Dictation stopped: {}", result);
    Ok(result)
}

#[tauri::command]
pub async fn toggle_dictation<R: tauri::Runtime + 'static>(
    app: AppHandle<R>,
    controller: State<'_, Arc<Mutex<VoiceController>>>,
) -> Result<bool, Error> {
    info!("[Plugin] toggle_dictation command called");

    // A toggle at launch may land before the engine has loaded.
    wait_for_engine(&controller).await;

    // Enhanced check that verifies both state management and initialization status
    check_voice_controller_availability(&app)?;

    // Acquire-check-release in a block so the MutexGuard (which is !Send) is
    // dropped before any .await, satisfying the Send bound on Tauri command futures.
    let was_dictating = {
        let voice_controller = match controller.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::WouldBlock) => {
                info!("[Plugin] VoiceController is busy - toggle deferred");
                return Err(Error::LockError(
                    "VoiceController is busy - please try again".to_string(),
                ));
            }
            Err(std::sync::TryLockError::Poisoned(e)) => {
                error!("[Plugin] VoiceController mutex is poisoned: {}", e);
                return Err(Error::LockError(format!(
                    "VoiceController mutex is poisoned: {}",
                    e
                )));
            }
        };
        voice_controller.is_dictating()
    }; // guard dropped here — before any .await

    if was_dictating {
        let mut voice_controller = match controller.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::WouldBlock) => {
                return Err(Error::LockError(
                    "VoiceController is busy - please try again".to_string(),
                ));
            }
            Err(std::sync::TryLockError::Poisoned(e)) => {
                return Err(Error::LockError(format!(
                    "VoiceController mutex is poisoned: {}",
                    e
                )));
            }
        };
        voice_controller.stop_dictation()?;

        app.emit(constants::plugin::VOICE_TRANSCRIPTION_DICTATION_STOPPED, ())
            .map_err(|e| {
                Error::EventError(format!("Failed to emit dictation-stopped event: {}", e))
            })?;
        Ok(false)
    } else {
        crate::mic_permissions::ensure_microphone_ready()
            .await
            .map_err(|e| {
                error!(
                    "[Plugin] Microphone permission check failed in toggle: {}",
                    e
                );
                Error::PermissionError(e)
            })?;
        info!("[Plugin] Microphone permissions verified for toggle");

        let mut voice_controller = match controller.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::WouldBlock) => {
                return Err(Error::LockError(
                    "VoiceController is busy after permission check".to_string(),
                ));
            }
            Err(std::sync::TryLockError::Poisoned(e)) => {
                return Err(Error::LockError(format!(
                    "VoiceController mutex is poisoned: {}",
                    e
                )));
            }
        };

        // Announced by the audio thread once the microphone is running.
        //
        // `None`: a toggle is not a dictation key press, so it records no
        // timing. Passing a capture here would write this start's stages into
        // the line of a press that is still waiting for its microphone.
        voice_controller.start_dictation(&app, None)?;
        Ok(true)
    }
}

#[tauri::command]
pub async fn get_dictation_status(
    controller: State<'_, Arc<Mutex<VoiceController>>>,
) -> Result<bool, Error> {
    info!("[Plugin] get_dictation_status command called");

    let voice_controller = match controller.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => {
            // Lock held means some operation is in progress, assume dictating
            info!("[Plugin] VoiceController lock busy - assuming active");
            return Ok(true);
        }
        Err(std::sync::TryLockError::Poisoned(e)) => {
            return Err(Error::LockError(format!(
                "VoiceController mutex is poisoned: {}",
                e
            )));
        }
    };

    Ok(voice_controller.is_dictating())
}

#[tauri::command]
pub async fn transcribe_file<R: tauri::Runtime>(
    path: String,
    app: AppHandle<R>,
    controller: State<'_, Arc<Mutex<VoiceController>>>,
) -> Result<String, Error> {
    info!("[Plugin] transcribe_file command called for path: {}", path);

    // Check initialization status before proceeding
    check_voice_controller_availability(&app)?;

    let voice_controller = match controller.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => {
            return Err(Error::LockError(
                "VoiceController is busy - please try again".to_string(),
            ));
        }
        Err(std::sync::TryLockError::Poisoned(e)) => {
            return Err(Error::LockError(format!(
                "VoiceController mutex is poisoned: {}",
                e
            )));
        }
    };

    voice_controller
        .transcribe_audio_file(&path)
        .map_err(Error::TranscriptionError)
}

#[tauri::command]
pub async fn set_model_path<R: tauri::Runtime>(
    path: String,
    app: AppHandle<R>,
) -> Result<(), Error> {
    info!("[Plugin] set_model_path command called with path: {}", path);

    // Resolve the model path relative to the app directory
    let resolved_model_path = resolve_model_path(&app, &path);

    // Update config
    let _config = VoiceTranscriptionConfig {
        model_path: resolved_model_path.clone(),
        ..VoiceTranscriptionConfig::default()
    };
    // Note: Configuration is now managed through centralized settings

    // Reinitialize the shared Whisper context with the new model
    use crate::shared_whisper::SharedWhisperManager;

    info!(
        "[Plugin] Reinitializing shared Whisper context with new model path: {}",
        resolved_model_path
    );
    let shared_context = match SharedWhisperManager::reinitialize(&resolved_model_path) {
        Ok(context) => {
            info!("[Plugin] Shared Whisper context reinitialized successfully");
            context
        }
        Err(e) => {
            error!(
                "[Plugin] Failed to reinitialize shared Whisper context: {}",
                e
            );
            return Err(Error::ModelError(format!("Failed to load model: {}", e)));
        }
    };

    // Update existing VoiceController with new shared context (proper state management)
    if let Some(voice_controller_state) = app.try_state::<Arc<Mutex<VoiceController>>>() {
        match voice_controller_state.try_lock() {
            Ok(mut controller) => {
                match controller.update_shared_context(&resolved_model_path, shared_context.clone())
                {
                    Ok(_) => {
                        info!("[Plugin] Voice controller updated with shared context");
                    }
                    Err(e) => {
                        error!(
                            "[Plugin] Failed to update voice controller with shared context: {}",
                            e
                        );
                        return Err(Error::ModelError(format!(
                            "Failed to update voice controller: {}",
                            e
                        )));
                    }
                }
            }
            Err(std::sync::TryLockError::WouldBlock) => {
                error!("[Plugin] VoiceController is busy - cannot update model path now");
                return Err(Error::LockError(
                    "VoiceController is busy - cannot update model while in use".to_string(),
                ));
            }
            Err(std::sync::TryLockError::Poisoned(e)) => {
                error!("[Plugin] VoiceController mutex is poisoned: {}", e);
                return Err(Error::LockError(format!(
                    "VoiceController mutex is poisoned: {}",
                    e
                )));
            }
        }
    } else {
        let error_msg =
            "VoiceController state not found - should be managed during plugin initialization";
        error!("[Plugin] {}", error_msg);
        return Err(Error::InitializationError(error_msg.to_string()));
    }

    // Update existing AlwaysListeningController with new shared context (proper state management)
    if let Some(always_listening_state) =
        app.try_state::<Arc<Mutex<crate::always_listening::AlwaysListeningController>>>()
    {
        match always_listening_state.try_lock() {
            Ok(mut controller) => {
                match controller.update_shared_context(&resolved_model_path, shared_context.clone())
                {
                    Ok(_) => {
                        info!("[Plugin] AlwaysListeningController updated with shared context");
                    }
                    Err(e) => {
                        error!("[Plugin] Failed to update AlwaysListeningController with shared context: {}", e);
                        // Don't fail the whole operation, voice controller still works
                    }
                }
            }
            Err(std::sync::TryLockError::WouldBlock) => {
                error!("[Plugin] AlwaysListeningController is busy - skipping model update");
                // Don't fail the whole operation
            }
            Err(std::sync::TryLockError::Poisoned(e)) => {
                error!(
                    "[Plugin] AlwaysListeningController mutex is poisoned: {}",
                    e
                );
                // Don't fail the whole operation
            }
        }
    } else {
        error!("[Plugin] AlwaysListeningController state not found - should be managed during plugin initialization");
    }

    Ok(())
}

#[tauri::command]
pub async fn get_model_path() -> Result<String, Error> {
    let config = VoiceTranscriptionConfig::default();
    Ok(config.model_path)
}

// Always Listening Mode Commands

#[tauri::command]
pub async fn start_always_listening<R: tauri::Runtime + 'static>(
    app: AppHandle<R>,
    controller: State<'_, Arc<Mutex<AlwaysListeningController>>>,
) -> Result<(), Error> {
    info!("[Plugin] start_always_listening command called");

    // Check microphone permissions first
    match crate::mic_permissions::ensure_microphone_ready().await {
        Ok(()) => {
            info!("[Plugin] Microphone permissions verified for always listening");
        }
        Err(e) => {
            error!("[Plugin] Microphone permission check failed: {}", e);
            return Err(Error::PermissionError(e));
        }
    }

    let mut always_listening_controller = match controller.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => {
            return Err(Error::LockError(
                "AlwaysListeningController is busy - please try again".to_string(),
            ));
        }
        Err(std::sync::TryLockError::Poisoned(e)) => {
            return Err(Error::LockError(format!(
                "AlwaysListeningController mutex is poisoned: {}",
                e
            )));
        }
    };

    always_listening_controller.start_always_listening(&app)?;

    // Emit started event through the plugin system
    app.emit(constants::plugin::ALWAYS_LISTENING_STARTED, ())
        .map_err(|e| {
            Error::EventError(format!(
                "Failed to emit always-listening-started event: {}",
                e
            ))
        })?;

    info!("[Plugin] Always listening started successfully");
    Ok(())
}

#[tauri::command]
pub async fn stop_always_listening<R: tauri::Runtime>(
    app: AppHandle<R>,
    controller: State<'_, Arc<Mutex<AlwaysListeningController>>>,
) -> Result<bool, Error> {
    info!("[Plugin] stop_always_listening command called");

    // Wait for the lock. This used to `try_lock` and, when another call held
    // the controller (a wake-word update, an engine swap, a status read),
    // return Ok(false) with "stop deferred", deferred to nothing: the caller
    // had already written the setting off, so the microphone stayed open and
    // every later stop believed it was already stopped. A stop must always
    // happen. It blocks while the worker is joined, so run it off the async
    // runtime. A poisoned lock still holds the controller, so recover it.
    let controller = Arc::clone(controller.inner());
    let result = tauri::async_runtime::spawn_blocking(move || {
        let mut guard = controller.lock().unwrap_or_else(|p| p.into_inner());
        guard.stop_always_listening()
    })
    .await
    .map_err(|e| Error::ControlError(format!("Always listening stop task failed: {e}")))??;

    if result {
        // Emit stopped event through the plugin system
        app.emit(constants::plugin::ALWAYS_LISTENING_STOPPED, ())
            .map_err(|e| {
                Error::EventError(format!(
                    "Failed to emit always-listening-stopped event: {}",
                    e
                ))
            })?;
    }

    info!("[Plugin] Always listening stopped: {}", result);
    Ok(result)
}

#[tauri::command]
pub async fn toggle_always_listening<R: tauri::Runtime + 'static>(
    app: AppHandle<R>,
    controller: State<'_, Arc<Mutex<AlwaysListeningController>>>,
) -> Result<bool, Error> {
    info!("[Plugin] toggle_always_listening command called");

    let was_active = {
        let always_listening_controller = match controller.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::WouldBlock) => {
                return Err(Error::LockError(
                    "AlwaysListeningController is busy - please try again".to_string(),
                ));
            }
            Err(std::sync::TryLockError::Poisoned(e)) => {
                return Err(Error::LockError(format!(
                    "AlwaysListeningController mutex is poisoned: {}",
                    e
                )));
            }
        };
        always_listening_controller.is_active()
    }; // guard dropped here — before any .await

    if was_active {
        let mut always_listening_controller = match controller.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::WouldBlock) => {
                return Err(Error::LockError(
                    "AlwaysListeningController is busy - please try again".to_string(),
                ));
            }
            Err(std::sync::TryLockError::Poisoned(e)) => {
                return Err(Error::LockError(format!(
                    "AlwaysListeningController mutex is poisoned: {}",
                    e
                )));
            }
        };
        always_listening_controller.stop_always_listening()?;
        app.emit(constants::plugin::ALWAYS_LISTENING_STOPPED, ())
            .map_err(|e| {
                Error::EventError(format!(
                    "Failed to emit always-listening-stopped event: {}",
                    e
                ))
            })?;
        Ok(false)
    } else {
        crate::mic_permissions::ensure_microphone_ready()
            .await
            .map_err(|e| {
                error!(
                    "[Plugin] Microphone permission check failed in always-listening toggle: {}",
                    e
                );
                Error::PermissionError(e)
            })?;
        info!("[Plugin] Microphone permissions verified for always-listening toggle");

        let mut always_listening_controller = match controller.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::WouldBlock) => {
                return Err(Error::LockError(
                    "AlwaysListeningController is busy after permission check".to_string(),
                ));
            }
            Err(std::sync::TryLockError::Poisoned(e)) => {
                return Err(Error::LockError(format!(
                    "AlwaysListeningController mutex is poisoned: {}",
                    e
                )));
            }
        };

        always_listening_controller.start_always_listening(&app)?;
        app.emit(constants::plugin::ALWAYS_LISTENING_STARTED, ())
            .map_err(|e| {
                Error::EventError(format!(
                    "Failed to emit always-listening-started event: {}",
                    e
                ))
            })?;
        Ok(true)
    }
}

#[tauri::command]
pub async fn get_always_listening_status(
    controller: State<'_, Arc<Mutex<AlwaysListeningController>>>,
) -> Result<bool, Error> {
    info!("[Plugin] get_always_listening_status command called");

    let always_listening_controller = match controller.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => {
            info!("[Plugin] AlwaysListeningController lock busy - assuming active");
            return Ok(true);
        }
        Err(std::sync::TryLockError::Poisoned(e)) => {
            return Err(Error::LockError(format!(
                "AlwaysListeningController mutex is poisoned: {}",
                e
            )));
        }
    };

    Ok(always_listening_controller.is_active())
}

#[tauri::command]
pub async fn set_always_listening_sensitivity(
    sensitivity: f32,
    controller: State<'_, Arc<Mutex<AlwaysListeningController>>>,
) -> Result<(), Error> {
    info!(
        "[Plugin] set_always_listening_sensitivity command called with sensitivity: {}",
        sensitivity
    );

    let mut always_listening_controller = match controller.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => {
            return Err(Error::LockError(
                "AlwaysListeningController is busy - please try again".to_string(),
            ));
        }
        Err(std::sync::TryLockError::Poisoned(e)) => {
            return Err(Error::LockError(format!(
                "AlwaysListeningController mutex is poisoned: {}",
                e
            )));
        }
    };

    always_listening_controller.set_sensitivity(sensitivity)?;
    Ok(())
}

#[tauri::command]
pub async fn get_always_listening_sensitivity(
    controller: State<'_, Arc<Mutex<AlwaysListeningController>>>,
) -> Result<f32, Error> {
    let always_listening_controller = match controller.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => {
            return Err(Error::LockError(
                "AlwaysListeningController is busy - please try again".to_string(),
            ));
        }
        Err(std::sync::TryLockError::Poisoned(e)) => {
            return Err(Error::LockError(format!(
                "AlwaysListeningController mutex is poisoned: {}",
                e
            )));
        }
    };

    Ok(always_listening_controller.get_sensitivity())
}

#[tauri::command]
pub async fn set_always_listening_wake_words(
    wake_words: Vec<String>,
    controller: State<'_, Arc<Mutex<AlwaysListeningController>>>,
) -> Result<(), Error> {
    info!(
        "[Plugin] set_always_listening_wake_words command called with wake words: {:?}",
        wake_words
    );

    let mut always_listening_controller = match controller.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => {
            return Err(Error::LockError(
                "AlwaysListeningController is busy - please try again".to_string(),
            ));
        }
        Err(std::sync::TryLockError::Poisoned(e)) => {
            return Err(Error::LockError(format!(
                "AlwaysListeningController mutex is poisoned: {}",
                e
            )));
        }
    };

    always_listening_controller.set_wake_words(wake_words)?;
    Ok(())
}

#[tauri::command]
pub async fn get_always_listening_wake_words(
    controller: State<'_, Arc<Mutex<AlwaysListeningController>>>,
) -> Result<Vec<String>, Error> {
    info!("[Plugin] get_always_listening_wake_words command called");

    let always_listening_controller = match controller.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => {
            return Err(Error::LockError(
                "AlwaysListeningController is busy - please try again".to_string(),
            ));
        }
        Err(std::sync::TryLockError::Poisoned(e)) => {
            return Err(Error::LockError(format!(
                "AlwaysListeningController mutex is poisoned: {}",
                e
            )));
        }
    };

    Ok(always_listening_controller.get_wake_words())
}

// Enhanced Debugging Commands

#[tauri::command]
pub async fn set_transcription_debugging<R: tauri::Runtime>(
    enabled: bool,
    app: AppHandle<R>,
    controller: State<'_, Arc<Mutex<AlwaysListeningController>>>,
) -> Result<(), Error> {
    info!(
        "[Plugin] set_transcription_debugging command called with enabled: {}",
        enabled
    );

    let mut always_listening_controller = match controller.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => {
            return Err(Error::LockError(
                "AlwaysListeningController is busy - please try again".to_string(),
            ));
        }
        Err(std::sync::TryLockError::Poisoned(e)) => {
            return Err(Error::LockError(format!(
                "AlwaysListeningController mutex is poisoned: {}",
                e
            )));
        }
    };

    always_listening_controller.set_transcription_debugging(enabled, &app)?;

    info!("[Plugin] Transcription debugging set to: {}", enabled);
    Ok(())
}

#[tauri::command]
pub async fn set_audio_level_monitoring<R: tauri::Runtime>(
    enabled: bool,
    app: AppHandle<R>,
    controller: State<'_, Arc<Mutex<AlwaysListeningController>>>,
) -> Result<(), Error> {
    info!(
        "[Plugin] set_audio_level_monitoring command called with enabled: {}",
        enabled
    );

    let mut always_listening_controller = match controller.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => {
            return Err(Error::LockError(
                "AlwaysListeningController is busy - please try again".to_string(),
            ));
        }
        Err(std::sync::TryLockError::Poisoned(e)) => {
            return Err(Error::LockError(format!(
                "AlwaysListeningController mutex is poisoned: {}",
                e
            )));
        }
    };

    always_listening_controller.set_audio_level_monitoring(enabled, &app)?;

    info!("[Plugin] Audio level monitoring set to: {}", enabled);
    Ok(())
}

/// Enable or disable live streaming partial transcription on the voice
/// controller. Takes effect on the next dictation session. Display-only: live
/// partials are rendered in Juno's own bar and are never typed into the app.
#[tauri::command]
pub async fn set_live_partial_transcription(
    enabled: bool,
    controller: State<'_, Arc<Mutex<VoiceController>>>,
) -> Result<(), Error> {
    info!(
        "[Plugin] set_live_partial_transcription command called with enabled: {}",
        enabled
    );

    let mut voice_controller = match controller.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => {
            return Err(Error::LockError(
                "VoiceController is busy - please try again".to_string(),
            ));
        }
        Err(std::sync::TryLockError::Poisoned(e)) => {
            return Err(Error::LockError(format!(
                "VoiceController mutex is poisoned: {}",
                e
            )));
        }
    };

    voice_controller.set_live_partial(enabled);
    Ok(())
}

#[tauri::command]
pub async fn test_whisper_model(
    controller: State<'_, Arc<Mutex<AlwaysListeningController>>>,
) -> Result<serde_json::Value, Error> {
    info!("[Plugin] test_whisper_model command called");

    let always_listening_controller = match controller.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => {
            return Err(Error::LockError(
                "AlwaysListeningController is busy - please try again".to_string(),
            ));
        }
        Err(std::sync::TryLockError::Poisoned(e)) => {
            return Err(Error::LockError(format!(
                "AlwaysListeningController mutex is poisoned: {}",
                e
            )));
        }
    };

    let test_result = always_listening_controller.test_whisper_model()?;

    info!("[Plugin] Whisper model test completed");
    Ok(test_result)
}

#[tauri::command]
pub async fn force_transcription_test<R: tauri::Runtime>(
    app: AppHandle<R>,
    controller: State<'_, Arc<Mutex<AlwaysListeningController>>>,
) -> Result<serde_json::Value, Error> {
    info!("[Plugin] force_transcription_test command called");

    let mut always_listening_controller = match controller.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => {
            return Err(Error::LockError(
                "AlwaysListeningController is busy - please try again".to_string(),
            ));
        }
        Err(std::sync::TryLockError::Poisoned(e)) => {
            return Err(Error::LockError(format!(
                "AlwaysListeningController mutex is poisoned: {}",
                e
            )));
        }
    };

    let test_result = always_listening_controller.force_transcription_test(&app)?;

    info!("[Plugin] Force transcription test completed");
    Ok(test_result)
}

// Microphone Permission Commands

#[tauri::command]
pub async fn check_microphone_permission() -> Result<String, Error> {
    info!("[Plugin] check_microphone_permission command called");

    let status = crate::mic_permissions::check_microphone_permission();
    let status_str = match status {
        crate::mic_permissions::MicrophonePermissionStatus::Granted => "granted",
        crate::mic_permissions::MicrophonePermissionStatus::Denied => "denied",
        crate::mic_permissions::MicrophonePermissionStatus::Undetermined => "undetermined",
        crate::mic_permissions::MicrophonePermissionStatus::NotApplicable => "not_applicable",
    };

    info!("[Plugin] Microphone permission status: {}", status_str);
    Ok(status_str.to_string())
}

#[tauri::command]
pub async fn request_microphone_permission() -> Result<String, Error> {
    info!("[Plugin] request_microphone_permission command called");

    match crate::mic_permissions::request_microphone_permission().await {
        Ok(status) => {
            let status_str = match status {
                crate::mic_permissions::MicrophonePermissionStatus::Granted => "granted",
                crate::mic_permissions::MicrophonePermissionStatus::Denied => "denied",
                crate::mic_permissions::MicrophonePermissionStatus::Undetermined => "undetermined",
                crate::mic_permissions::MicrophonePermissionStatus::NotApplicable => {
                    "not_applicable"
                }
            };
            info!(
                "[Plugin] Microphone permission request result: {}",
                status_str
            );
            Ok(status_str.to_string())
        }
        Err(e) => {
            error!("[Plugin] Failed to request microphone permission: {}", e);
            Err(Error::Other(format!(
                "Failed to request microphone permission: {}",
                e
            )))
        }
    }
}

#[tauri::command]
pub async fn ensure_microphone_ready() -> Result<(), Error> {
    info!("[Plugin] ensure_microphone_ready command called");

    match crate::mic_permissions::ensure_microphone_ready().await {
        Ok(()) => {
            info!("[Plugin] Microphone is ready");
            Ok(())
        }
        Err(e) => {
            error!("[Plugin] Failed to ensure microphone ready: {}", e);
            Err(Error::Other(e))
        }
    }
}

#[tauri::command]
pub fn get_stt_provider() -> Result<String, Error> {
    info!("[Plugin] get_stt_provider called");
    Ok(EngineManager::current_provider_name().to_string())
}

#[tauri::command]
pub async fn set_stt_provider<R: tauri::Runtime>(
    provider: String,
    app: AppHandle<R>,
) -> Result<String, Error> {
    info!(
        "[Plugin] set_stt_provider called with provider: {}",
        provider
    );

    let stt_provider: SttProvider = match provider.to_lowercase().as_str() {
        "whisper" => SttProvider::Whisper,
        "parakeet" => SttProvider::Parakeet,
        other => return Err(Error::Other(format!("Unknown STT provider: '{}'", other))),
    };

    // Resolve paths needed for engine initialization
    let config = VoiceTranscriptionConfig::default();
    let whisper_path = resolve_model_path(&app, &config.model_path);
    let parakeet_dir = resolve_parakeet_model_dir(&app, &config.parakeet_model_dir);

    let engine = EngineManager::switch(stt_provider, &whisper_path, Some(&parakeet_dir))
        .map_err(|e| Error::ModelError(format!("Failed to switch STT engine: {}", e)))?;

    let provider_name = engine.name().to_string();
    info!("[Plugin] STT engine switched to '{}'", provider_name);

    // Push new engine to VoiceController. A busy or recording controller
    // takes it at its next start rather than losing it.
    if let Some(vc_state) = app.try_state::<Arc<Mutex<VoiceController>>>() {
        crate::controller::offer_engine(&vc_state, engine.clone());
    }

    // Push new engine to AlwaysListeningController
    if let Some(al_state) = app.try_state::<Arc<Mutex<AlwaysListeningController>>>() {
        match al_state.try_lock() {
            Ok(mut al) => {
                if let Err(e) = al.update_engine(engine) {
                    error!(
                        "[Plugin] Failed to update AlwaysListeningController engine: {}",
                        e
                    );
                }
            }
            Err(std::sync::TryLockError::WouldBlock) => {
                error!("[Plugin] AlwaysListeningController busy - engine swap will take effect on next session");
            }
            Err(std::sync::TryLockError::Poisoned(e)) => {
                error!("[Plugin] AlwaysListeningController mutex poisoned: {}", e);
            }
        }
    }

    Ok(provider_name)
}

/// What Parakeet's model directory holds, and whether this build could use it.
///
/// Answers on every architecture. On an Intel Mac the status comes back with
/// `supported: false` and an `unsupported_reason` to show in place of the
/// option, so the UI never has to work out availability for itself.
#[tauri::command]
pub fn get_parakeet_model_status<R: tauri::Runtime>(
    app: AppHandle<R>,
) -> Result<ParakeetModelStatus, Error> {
    info!("[Plugin] get_parakeet_model_status called");
    let config = VoiceTranscriptionConfig::default();
    let parakeet_dir = resolve_parakeet_model_dir(&app, &config.parakeet_model_dir);
    Ok(ParakeetModelStatus::check(std::path::Path::new(
        &parakeet_dir,
    )))
}
