// "Zero `.unwrap()` in production Rust" (CLAUDE.md) is a gate (LAC-8449, after
// LAC-8436 did the same for src-tauri). `not(test)` leaves `#[cfg(test)]` code
// alone. Do not add `#[allow]` to land a branch: use `?`, `ok_or`, or
// `unwrap_or_else`.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

use std::sync::{Arc, Mutex};
use tauri::{
    plugin::{Builder, TauriPlugin},
    Emitter, Manager, Runtime,
};

pub mod always_listening;
pub mod caption_boilerplate;
pub mod capture_failure;
pub mod capture_timing;
pub mod clip_source;
pub mod commands;
pub mod config;
pub mod constants;
pub mod controller;
pub mod device_identity;
pub mod devices;
pub mod dictionary;
pub mod engine;
pub mod engine_manager;
pub mod english_words;
// The Parakeet loader only links on Apple Silicon; see parakeet_model for the
// part every build needs.
#[cfg(target_arch = "aarch64")]
pub mod engine_parakeet;
pub mod engine_whisper;
pub mod error;
pub mod fillers;
pub mod mic_permissions;
pub mod parakeet_model;
pub mod scoring;
pub mod shared_whisper;
pub mod streaming_commit;
pub mod utils;
pub mod wake_word;

pub use always_listening::AlwaysListeningController;
pub use capture_failure::CaptureStartFailure;
pub use clip_source::{Clip, Pacing};
pub use config::VoiceTranscriptionConfig;
pub use controller::VoiceController;
pub use device_identity::{
    device_audio_id, device_ref, device_uid, find_device, uid_for_legacy_name, DeviceChoice,
    DeviceRef,
};
pub use devices::{
    effective_input_device_name, list_input_devices, on_hardware_change, preferred_input_device,
    set_preferred_input_device, watch_audio_hardware, AudioDeviceInfo,
};
pub use dictionary::{apply_dictionary, prepare_transcript};
pub use engine::{startup_provider, SttProvider, TranscriptionEngine, TranscriptionSession};
pub use engine_manager::EngineManager;
pub use english_words::{is_ordinary_english_word, prime as prime_english_words};
pub use error::{Error, Result};
pub use fillers::strip_fillers;
pub use parakeet_model::{
    missing_parakeet_files, parakeet_ready, parakeet_unsupported_reason, ParakeetFile,
    ParakeetModelStatus, ParakeetVariant, PARAKEET_SUPPORTED, PARAKEET_UNSUPPORTED_REASON,
};
pub use shared_whisper::SharedWhisperManager;
pub use utils::{downloaded_models_dir, resolve_model_path, resolve_parakeet_model_dir};

use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

/// While true, the always-listening loop drops every mic chunk instead of
/// buffering or transcribing it. The app raises this whenever Juno is speaking
/// (TTS playback), so she never hears her own voice and wakes on it. It is the
/// echo/self-listening guard, driven from the app's single TTS play/stop point.
static CAPTURE_SUPPRESSED: AtomicBool = AtomicBool::new(false);

/// Mute (true) or unmute (false) always-listening capture. Called by the app
/// around TTS playback. Cheap and lock-free; safe to call from any thread.
pub fn set_capture_suppressed(suppressed: bool) {
    CAPTURE_SUPPRESSED.store(suppressed, AtomicOrdering::SeqCst);
}

/// Whether always-listening capture is currently suppressed (Juno is speaking).
pub fn is_capture_suppressed() -> bool {
    CAPTURE_SUPPRESSED.load(AtomicOrdering::SeqCst)
}

/// True from the plugin's setup until its background engine load ends, either
/// way. The engine is never on the launch critical path, so something can ask
/// for it while it is still loading; this is how a caller tells "still coming"
/// from "never coming".
static ENGINE_LOADING: AtomicBool = AtomicBool::new(false);

/// Is the speech engine still loading in the background at launch?
pub fn engine_loading() -> bool {
    ENGINE_LOADING.load(AtomicOrdering::SeqCst)
}

/// Woken once the background engine load ends, either way, so a recording
/// asked for during it waits on the event instead of polling the flag.
pub(crate) fn engine_settled() -> &'static tokio::sync::Notify {
    static SETTLED: std::sync::OnceLock<tokio::sync::Notify> = std::sync::OnceLock::new();
    SETTLED.get_or_init(tokio::sync::Notify::new)
}

/// Clears [`ENGINE_LOADING`] however the load task ends: done, failed, or
/// panicked, and wakes whoever is waiting on it.
struct EngineLoadingGuard;

impl Drop for EngineLoadingGuard {
    fn drop(&mut self) {
        ENGINE_LOADING.store(false, AtomicOrdering::SeqCst);
        engine_settled().notify_waiters();
    }
}

/// Reads the STT provider name the host app has persisted, e.g. `"parakeet"`.
///
/// The plugin is registered on the Tauri builder, long before any `AppHandle`
/// exists, so the host cannot simply hand over a value — it hands over this,
/// and the plugin calls it once inside its own setup hook, where an
/// `AppHandle` finally does exist. `None` means "no saved preference", which
/// boots Whisper. Keeping the reader on the host side is what keeps the
/// settings-store layout (file name, key, schema) out of this crate.
pub type SavedSttProviderReader<R> = Arc<dyn Fn(&tauri::AppHandle<R>) -> SavedStt + Send + Sync>;

/// What the host app remembers about the person's dictation engine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedStt {
    /// The provider name as saved, e.g. `"parakeet"`. `None` when nothing
    /// was saved, which boots Whisper.
    pub provider: Option<String>,
    /// The Parakeet model directory as saved (`"models/parakeet-tdt"`), when
    /// the person chose a Parakeet model. `None` means the plugin's default,
    /// which is the directory every install before TDT used.
    pub parakeet_model_dir: Option<String>,
}

/// Initialize the Voice Transcription plugin, always booting Whisper.
///
/// Prefer [`init_with_saved_provider`] in an app that persists a provider
/// choice: this entry point has no way to know about it and will load Whisper
/// even when the person picked Parakeet.
pub fn init<R: Runtime + 'static>() -> TauriPlugin<R> {
    build_plugin(None)
}

/// Initialize the plugin so it boots the engine the person actually saved.
///
/// `read_saved_provider` is called once during setup; see
/// [`SavedSttProviderReader`]. Anything it returns that is not a provider this
/// plugin knows — and any Parakeet choice whose model is not on disk — falls
/// back to Whisper. It never fails startup.
pub fn init_with_saved_provider<R, F>(read_saved_provider: F) -> TauriPlugin<R>
where
    R: Runtime + 'static,
    F: Fn(&tauri::AppHandle<R>) -> SavedStt + Send + Sync + 'static,
{
    build_plugin(Some(Arc::new(read_saved_provider)))
}

fn build_plugin<R: Runtime + 'static>(
    read_saved_provider: Option<SavedSttProviderReader<R>>,
) -> TauriPlugin<R> {
    Builder::<R>::new("voice-transcription")
        .invoke_handler(tauri::generate_handler![
            commands::start_dictation,
            commands::stop_dictation,
            commands::cancel_dictation,
            commands::toggle_dictation,
            commands::get_dictation_status,
            commands::get_initialization_status,
            commands::transcribe_file,
            commands::set_model_path,
            commands::get_model_path,
            commands::start_always_listening,
            commands::stop_always_listening,
            commands::toggle_always_listening,
            commands::get_always_listening_status,
            commands::set_always_listening_sensitivity,
            commands::get_always_listening_sensitivity,
            commands::set_always_listening_wake_words,
            commands::get_always_listening_wake_words,
            commands::set_transcription_debugging,
            commands::set_audio_level_monitoring,
            commands::set_live_partial_transcription,
            commands::test_whisper_model,
            commands::force_transcription_test,
            commands::check_microphone_permission,
            commands::request_microphone_permission,
            commands::ensure_microphone_ready,
            commands::get_stt_provider,
            commands::set_stt_provider,
            commands::get_parakeet_model_status,
        ])
        .setup(move |app, _api| {
            tracing::info!("=== Voice Transcription Plugin Initialization Starting ===");

            // Read the English word list now rather than on the first
            // dictation: it is a 2.4 MB read and 211,000 hashes, and the path
            // between letting go of the hotkey and seeing text is the one
            // place it must not land. Its own thread, because nothing here
            // waits for it and a failure leaves the dictionary strict.
            std::thread::spawn(english_words::prime);

            // Get model path from config or use default
            let config = VoiceTranscriptionConfig::default();
            tracing::info!("Default config model path: {}", config.model_path);

            // Try to resolve the model path for both development and production
            let resolved_model_path = resolve_model_path(app, &config.model_path);
            tracing::info!("Resolved model path: {}", resolved_model_path);

            // Check if resolved path exists before trying to create controller
            let model_path_exists = std::path::Path::new(&resolved_model_path).exists();
            tracing::info!("Model path exists: {}", model_path_exists);

            if !model_path_exists {
                tracing::warn!("Preferred model not found at: {}", resolved_model_path);
                // List available files in the models directory for debugging
                if let Ok(entries) = std::fs::read_dir("models") {
                    tracing::info!("Available files in models directory:");
                    for entry in entries.flatten() {
                        tracing::info!("  - {}", entry.path().display());
                    }
                } else {
                    tracing::warn!("Could not read models directory");
                }
                // Notify frontend so it can offer to download the preferred model
                let _ = app.emit(crate::constants::engine::WHISPER_MODEL_NOT_FOUND, serde_json::json!({
                    "preferred": &config.model_path,
                    "resolved": &resolved_model_path
                }));
            }

            // Fallback: if preferred model missing, try tiny.en as a working fallback
            let active_model_path = if !model_path_exists {
                let fallback_path = resolve_model_path(app, "models/ggml-tiny.en.bin");
                if std::path::Path::new(&fallback_path).exists() {
                    tracing::info!("Falling back to tiny model: {}", fallback_path);
                    fallback_path
                } else {
                    tracing::warn!("Fallback tiny model also missing — voice will be unavailable until a model is downloaded");
                    resolved_model_path.clone()
                }
            } else {
                resolved_model_path.clone()
            };

            // Resolve Parakeet model directory
            let parakeet_model_dir = resolve_parakeet_model_dir(app, &config.parakeet_model_dir);

            // Manage uninitialized controllers immediately so Tauri state is always
            // valid (commands won't panic on missing state) even before the engine loads.
            let voice_arc = Arc::new(Mutex::new(VoiceController::new_uninitialized(
                &active_model_path,
                "Engine initializing in background".to_string(),
            )));
            let alc_arc = Arc::new(Mutex::new(AlwaysListeningController::new_uninitialized(
                &active_model_path,
            )));
            app.manage(voice_arc.clone());
            app.manage(alc_arc.clone());

            // Load the STT model in a background task — model files can be >1 GB
            // and would freeze the Tauri startup if loaded on the setup thread.
            let model_path_bg = active_model_path.clone();
            let parakeet_dir_bg = parakeet_model_dir.clone();
            let app_handle_bg = app.clone();

            configure_metal_shader_path(app);

            // Everything from here runs off the launch path: the microphone
            // permission read, the saved-provider read and the Parakeet file
            // checks used to sit here on the main thread, before the first
            // window was even built (30 to 250 ms of a launch).
            ENGINE_LOADING.store(true, AtomicOrdering::SeqCst);
            let read_saved_provider = read_saved_provider.clone();
            tracing::info!("Spawning background task to initialize the speech engine...");
            tauri::async_runtime::spawn(async move {
                let _loading = EngineLoadingGuard;
                let app = &app_handle_bg;
                // Check microphone permissions first
                tracing::info!("Checking microphone permissions...");
                let permission_status = mic_permissions::check_microphone_permission();
                match permission_status {
                    mic_permissions::MicrophonePermissionStatus::Granted => {
                        tracing::info!("✅ Microphone permission is already granted");
                        // Have the microphone built and waiting before the
                        // first press, and again after every device change.
                        devices::keep_microphone_warm();
                    }
                    mic_permissions::MicrophonePermissionStatus::Denied => {
                        tracing::warn!("⚠️ Microphone permission is denied. Voice features will not work until permission is granted.");
                        tracing::warn!("💡 Please grant microphone access in System Settings > Privacy & Security > Microphone");
                    }
                    mic_permissions::MicrophonePermissionStatus::Undetermined => {
                        tracing::info!("🔔 Microphone permission not yet requested. Will request when voice features are first used.");
                    }
                    mic_permissions::MicrophonePermissionStatus::NotApplicable => {
                        tracing::info!("ℹ️ Microphone permission check not applicable on this platform");
                    }
                }

                // Which engine to boot. `config.stt_provider` is only this crate's
                // default (Whisper); the host app knows what the person saved, so ask
                // it first. Booting the wrong engine is not free: it loads a model,
                // allocates its Metal buffers and warms it up, and all of that is
                // thrown away seconds later when the app applies the saved choice.
                let saved = read_saved_provider
                    .as_ref()
                    .map(|read| read(app))
                    .unwrap_or_default();
                let saved_provider = saved.provider;
                // The saved Parakeet model (CTC or TDT) is a directory; the
                // config default is the CTC one every older install has.
                let parakeet_model_dir = saved
                    .parakeet_model_dir
                    .as_deref()
                    .map(|dir| resolve_parakeet_model_dir(app, dir))
                    .unwrap_or(parakeet_dir_bg);
                // Both halves of the question: does this build contain Parakeet,
                // and is the model on disk. An Intel build answers false to the
                // first, so a saved "parakeet" boots Whisper instead of asking
                // for an engine that was never linked in.
                let parakeet_usable =
                    crate::parakeet_model::parakeet_ready(std::path::Path::new(&parakeet_model_dir));
                let provider = startup_provider(saved_provider.as_deref(), parakeet_usable);
                tracing::info!(
                    "[VoicePlugin] STT provider: {} (saved: {}, parakeet dir: {}, parakeet usable: {}, parakeet supported by this build: {})",
                    provider,
                    saved_provider.as_deref().unwrap_or("<none>"),
                    parakeet_model_dir,
                    parakeet_usable,
                    crate::parakeet_model::PARAKEET_SUPPORTED
                );


                let model_path_bl = model_path_bg.clone();
                let parakeet_bl = parakeet_model_dir.clone();

                let engine = match tokio::task::spawn_blocking(move || {
                    EngineManager::initialize(provider, &model_path_bl, Some(&parakeet_bl))
                })
                .await
                {
                    Ok(Ok(engine)) => engine,
                    Ok(Err(e)) => {
                        tracing::error!(
                            "[VoicePlugin] Failed to initialize '{}' engine: {}. Voice features unavailable.",
                            provider, e
                        );
                        if let Ok(mut vc) = voice_arc.lock() {
                            vc.adopt(VoiceController::new_uninitialized(&model_path_bg, e));
                        }
                        let _ = app_handle_bg.emit(crate::constants::engine::FAILED, ());
                        return;
                    }
                    Err(join_err) => {
                        tracing::error!("[VoicePlugin] Engine init task panicked: {}", join_err);
                        let _ = app_handle_bg.emit(crate::constants::engine::FAILED, ());
                        return;
                    }
                };

                let engine_name = engine.name();
                tracing::info!("[VoicePlugin] Engine '{}' ready — updating controllers", engine_name);

                match VoiceController::new_with_engine(&model_path_bg, engine.clone()) {
                    Ok(new_vc) => {
                        if let Ok(mut vc) = voice_arc.lock() {
                            // `adopt`, not `*vc = new_vc`: the app may already have
                            // applied the persisted live-partial flag to the
                            // placeholder controller, and it must survive the swap.
                            vc.adopt(new_vc);
                            tracing::info!(
                                "[VoicePlugin] VoiceController initialized (live_partial: {})",
                                vc.live_partial()
                            );
                        }
                    }
                    Err(e) => tracing::error!("[VoicePlugin] VoiceController creation failed: {}", e),
                }

                match AlwaysListeningController::new_with_engine(&model_path_bg, engine) {
                    Ok(new_alc) => {
                        if let Ok(mut alc) = alc_arc.lock() {
                            *alc = new_alc;
                            tracing::info!("[VoicePlugin] AlwaysListeningController initialized");
                        }
                    }
                    Err(e) => tracing::error!("[VoicePlugin] AlwaysListeningController creation failed: {}", e),
                }

                tracing::info!("=== Voice Transcription Plugin Initialization Complete (background) ===");
                let _ = app_handle_bg.emit(
                    crate::constants::engine::READY,
                    serde_json::json!({ "provider": engine_name }),
                );
            });

            Ok(())
        })
        .build()
}

/// whisper.cpp (1.5.x) loads its Metal kernels at runtime from `ggml-metal.metal`, looked up
/// in `GGML_METAL_PATH_RESOURCES`, then the main bundle, then the cwd. The build script only
/// sets that variable for the compiler, so a packaged app would silently fall back to CPU.
/// Point it at the copy we ship in the app's resource directory before the model loads.
fn configure_metal_shader_path<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    use tauri::Manager;

    if std::env::var_os("GGML_METAL_PATH_RESOURCES").is_some() {
        return;
    }
    let Ok(resource_dir) = app.path().resource_dir() else {
        tracing::warn!("[VoicePlugin] No resource dir; Metal shader path not configured");
        return;
    };
    for candidate in [resource_dir.join("resources"), resource_dir.clone()] {
        if candidate.join("ggml-metal.metal").is_file() {
            std::env::set_var("GGML_METAL_PATH_RESOURCES", &candidate);
            tracing::info!(
                "[VoicePlugin] GGML_METAL_PATH_RESOURCES = {}",
                candidate.display()
            );
            return;
        }
    }
    tracing::warn!(
        "[VoicePlugin] ggml-metal.metal not found under {}; whisper will run on CPU",
        resource_dir.display()
    );
}
