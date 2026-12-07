use crate::constants;
use crate::engine::{TranscriptionEngine, TranscriptionSession};
use hound;
use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Runtime};
use tracing::info;

use crate::always_listening::CaptureGuard;
use crate::capture_failure::{self, CaptureStartFailure};
use crate::capture_timing;
use crate::clip_source::{self, Clip, Pacing};
use crate::devices;
use crate::error::{Error, Result};
use crate::streaming_commit::{self, CommitOutcome, CommitPlanner, SegmentCommitter};
use crate::utils::downmix_i16_to_mono;

const WHISPER_SAMPLE_RATE: u32 = 16000;
const SINC_LENGTH: usize = 256;
const OVERSAMPLING_FACTOR: usize = 256;

/// Calculate RMS volume of an audio chunk (0.0 = silence, higher = louder).
fn calculate_rms_volume(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f32 = samples.iter().map(|&s| s * s).sum();
    (sum_sq / samples.len() as f32).sqrt()
}

/// Quietest level the bar meters show: below this is room noise.
const METER_FLOOR_DB: f32 = -55.0;
/// Level at which the meters are full: a raised voice, not a shout.
const METER_CEILING_DB: f32 = -20.0;

/// Map an RMS volume to the 0..1 level the bar meters draw.
///
/// Loudness is logarithmic, so the meter is too: a linear scale left quiet
/// speech on the first bar and only shouting reached the top. Quiet speech
/// (about -45 dBFS) lands near a third, a normal voice past half.
pub(crate) fn meter_level(rms: f32) -> f32 {
    if !rms.is_finite() || rms <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * rms.log10();
    ((db - METER_FLOOR_DB) / (METER_CEILING_DB - METER_FLOOR_DB)).clamp(0.0, 1.0)
}

/// Create standard sinc interpolation parameters for audio resampling.
fn sinc_resampling_params() -> SincInterpolationParameters {
    SincInterpolationParameters {
        sinc_len: SINC_LENGTH,
        f_cutoff: 0.95,
        interpolation: SincInterpolationType::Linear,
        oversampling_factor: OVERSAMPLING_FACTOR,
        window: WindowFunction::BlackmanHarris2,
    }
}

/// Bring a window of captured audio down (or up) to the 16 kHz the engines
/// want, for the **partial** decodes only.
///
/// Partials cannot share the session's `SincFixedIn`, and sharing it is why
/// "show words as I speak" did nothing for most people. That resampler is
/// built for a fixed 1024-frame chunk and, given a longer buffer, rubato
/// silently uses only the first `chunk_size` frames of it
/// (`asynchro_sinc.rs`: `copy_from_slice(&wave_in[chan][..self.chunk_size])`).
/// So a ten-second live window reached the engine as the first 21 ms of
/// itself, decoded to nothing, and no partial was ever emitted — on every
/// microphone that does not already run at 16 kHz. The final decode builds
/// its own correctly sized resampler, which is why the finished sentence was
/// always right and only the live words were missing. It looked like the
/// model's fault; it was the microphone's sample rate.
///
/// A fixed-chunk resampler is also stateful, and the live window re-sends
/// overlapping audio on every cadence, which a stateful resampler cannot be
/// fed correctly. Hence a pure, per-call conversion: stateless by
/// construction, sized to whatever it is handed, and cheap enough for a
/// 600 ms cadence. Partials are display-only provisional text, so averaging
/// the input frames that fall inside each output frame (a crude anti-alias)
/// is accurate enough; the final decode keeps the sinc resampler.
fn resample_for_partial(audio: &[f32], from_rate: u32) -> Vec<f32> {
    if audio.is_empty() || from_rate == 0 || from_rate == WHISPER_SAMPLE_RATE {
        return audio.to_vec();
    }

    let out_len = (audio.len() as u64 * WHISPER_SAMPLE_RATE as u64 / from_rate as u64) as usize;
    if out_len == 0 {
        return Vec::new();
    }

    let step = f64::from(from_rate) / f64::from(WHISPER_SAMPLE_RATE);
    let last = audio.len() - 1;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let start = ((i as f64 * step).floor() as usize).min(last);
        let end = ((((i + 1) as f64) * step).ceil() as usize).min(audio.len());
        if end <= start {
            out.push(audio[start]);
            continue;
        }
        let span = &audio[start..end];
        out.push(span.iter().sum::<f32>() / span.len() as f32);
    }
    out
}

/// True when `samples` at `rate` is shorter than whisper.cpp's decode floor
/// ([`crate::engine_whisper::MIN_FINAL_SAMPLES`] at 16 kHz), so it reaches
/// the decoder only because LAC-10093 pads it.
fn is_under_decoder_floor(samples: usize, rate: u32) -> bool {
    (samples as u64) * u64::from(WHISPER_SAMPLE_RATE)
        < (crate::engine_whisper::MIN_FINAL_SAMPLES as u64) * u64::from(rate)
}

/// Bring captured audio to 16 kHz for a **final-quality** decode: the whole
/// utterance, a committed segment, or the tail after the last segment. One
/// sinc resampler sized to exactly this buffer (see `resample_for_partial`
/// for why a fixed-chunk one must never be reused). Segments are cut inside
/// pauses, so the resampler's edge effects at a cut fall on silence.
pub(crate) fn resample_for_final(
    raw: &[f32],
    actual_rate: u32,
) -> std::result::Result<Vec<f32>, String> {
    sinc_resample(raw, actual_rate, WHISPER_SAMPLE_RATE)
}

/// The sinc conversion behind [`resample_for_final`], for any pair of rates.
pub(crate) fn sinc_resample(
    raw: &[f32],
    from_rate: u32,
    to_rate: u32,
) -> std::result::Result<Vec<f32>, String> {
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    if from_rate == to_rate {
        return Ok(raw.to_vec());
    }
    let mut resampler = SincFixedIn::new(
        f64::from(to_rate) / f64::from(from_rate),
        2.0,
        sinc_resampling_params(),
        raw.len(),
        1,
    )
    .map_err(|e| format!("Failed to create final resampler: {:?}", e))?;
    let waves_in = vec![raw.to_vec()];
    let mut waves = resampler
        .process(&waves_in, None)
        .map_err(|e| format!("Error during final resampling: {:?}", e))?;
    if waves.is_empty() {
        return Ok(Vec::new());
    }
    Ok(waves.remove(0))
}

/// A recording shorter than this is not transcribed: an empty result closes
/// its session. Recording starts on the press, so this is how long the key was
/// down, and too short to hold a word; decoding it only invents one.
const MIN_TRANSCRIBE_MS: u64 = 500;

/// How long capture continues after the key comes up.
///
/// A release lands on the last syllable, not after it: the person lets go as
/// they finish the word, and the device still owes a buffer or two of it. Every
/// sample the recording does not hold is speech the decoder never sees, so the
/// end of the last word simply went missing (LAC-9298).
///
/// One deadline, set at the release and waited on once in
/// [`VoiceController::ingest_tail`]. Not a poll, not a timer, nothing to
/// cancel. The same shape Orca uses (`use-audio-capture-stop-tail.ts`, 250 ms)
/// and Handy offers as an "extra recording buffer"; no code is taken from
/// either.
///
/// It is not a setting, deliberately. 250 ms is below the ~400 ms a person
/// notices as lag on a release that is already waiting for a decode, and a
/// knob here is a knob nobody can tune by ear.
pub(crate) const STOP_TAIL: Duration = Duration::from_millis(250);

/// How often the live-partial window is re-decoded, at most.
const LIVE_PARTIAL_CADENCE: Duration = Duration::from_millis(600);
/// How much audio the live-partial window keeps; caps the per-decode cost.
const LIVE_PARTIAL_WINDOW_SECS: u64 = 10;

/// The bounded sliding window behind live streaming partials. Audio is
/// appended as it arrives and the oldest samples fall off past `capacity`;
/// `take_due` hands back the whole window when it is time to decode again.
/// Pure state with no I/O, so the window math is testable without a mic.
struct LivePartialWindow {
    buffer: Vec<f32>,
    capacity: usize,
    cadence: Duration,
    last_emit: Option<Instant>,
}

impl LivePartialWindow {
    fn new(capacity: usize, cadence: Duration) -> Self {
        Self {
            buffer: Vec::with_capacity(capacity),
            capacity,
            cadence,
            last_emit: None,
        }
    }

    fn push(&mut self, chunk: &[f32]) {
        self.buffer.extend_from_slice(chunk);
        if self.buffer.len() > self.capacity {
            let overflow = self.buffer.len() - self.capacity;
            self.buffer.drain(0..overflow);
        }
    }

    fn samples(&self) -> &[f32] {
        &self.buffer
    }

    /// The cumulative window to decode now, or None when nothing is due:
    /// no audio yet, or the cadence has not elapsed since the last decode.
    /// The first chunk is due immediately; the decode itself is what waits
    /// for enough speech to say something.
    fn take_due(&mut self, now: Instant) -> Option<&[f32]> {
        if self.buffer.is_empty() {
            return None;
        }
        if let Some(last) = self.last_emit {
            if now.duration_since(last) < self.cadence {
                return None;
            }
        }
        self.last_emit = Some(now);
        Some(&self.buffer)
    }
}

enum AudioThreadMessage {
    /// Finish: transcribe what was captured and emit the result.
    Stop,
    /// Throw it away: stop recording without transcribing and without
    /// emitting a result. "Stop" always finalised and submitted, so there was
    /// no way to change your mind mid-sentence.
    Discard,
}

/// Opens the dictation microphone on the audio thread and hands back whatever
/// keeps it open. Dropping that value is what stops capture, and parks the
/// paused stream for the next press (see [`devices::WarmInput`]); a test hands
/// in a token instead of a real stream.
pub(crate) type CaptureOpen = Box<
    dyn FnOnce(Sender<Vec<f32>>) -> std::result::Result<Box<dyn std::any::Any>, CaptureStartFailure>
        + Send,
>;

pub struct VoiceController {
    engine: Option<Arc<dyn TranscriptionEngine>>,
    pub model_path: String,
    is_dictating: bool,
    audio_thread: Option<(thread::JoinHandle<()>, Sender<AudioThreadMessage>)>,
    last_processed_audio_buffer: Arc<Mutex<Option<Vec<f32>>>>,
    actual_recording_sample_rate: Arc<Mutex<Option<u32>>>,
    is_initialized: bool,
    initialization_error: Option<String>,
    /// "Show words as I speak". When true the audio thread keeps a sliding
    /// window and emits cumulative provisional text on a fast cadence. When
    /// false no partial is decoded or emitted at all. Display-only; never typed.
    /// Shared with the audio thread, which reads it on every pass, so a toggle
    /// takes effect inside a running session.
    live_partial: PartialGate,
    /// How many dictation microphone streams are open right now. Counted by
    /// the [`CaptureGuard`] that owns the stream on the audio thread, so "is
    /// the mic still open after this turn ended" is a number a test can read.
    live_captures: Arc<AtomicUsize>,
    /// Decode finished segments at pauses while the person is still talking
    /// (see [`crate::streaming_commit`]). Always on in the app; the accuracy
    /// score turns it off to measure what the cuts cost.
    cut_at_pauses: bool,
    /// Which decode path the last finished recording took; `None` until one
    /// reaches its final decode.
    last_commit: Arc<Mutex<Option<CommitOutcome>>>,
}

/// The one switch that decides whether a partial transcript may exist.
///
/// Cloning shares the flag. Every partial emission goes through
/// [`partial_event`], which asks this gate, so the setting cannot be bypassed
/// by a new code path that forgets to check it.
#[derive(Clone, Debug, Default)]
pub struct PartialGate(Arc<AtomicBool>);

impl PartialGate {
    pub fn set(&self, enabled: bool) {
        self.0.store(enabled, Ordering::SeqCst);
    }

    pub fn is_open(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// The payload of a partial-result event, or `None` when the setting is off.
/// The only place a partial event is built.
fn partial_event(gate: &PartialGate, text: &str, provisional: bool) -> Option<serde_json::Value> {
    if !gate.is_open() {
        return None;
    }
    // Live text is a preview of what is about to be typed, so the thinking
    // sounds go here too (see [`crate::fillers`]). A partial that shows "um"
    // and a final that does not reads as Juno changing its mind.
    let text = crate::fillers::strip_fillers(text);
    // Someone who has so far said only "um" has said nothing to show. An
    // empty partial is no partial, which is what `None` already means here,
    // rather than a flash of empty text in the bar.
    if text.is_empty() {
        return None;
    }
    Some(serde_json::json!({ "text": text, "provisional": provisional }))
}

impl VoiceController {
    /// Create a VoiceController backed by an already-initialized STT engine.
    /// Preferred constructor — engine is provided by `EngineManager`.
    pub fn new_with_engine(
        model_path_str: &str,
        engine: Arc<dyn TranscriptionEngine>,
    ) -> Result<Self> {
        info!(
            "[VoiceController] Creating controller with '{}' engine",
            engine.name()
        );
        Ok(Self {
            engine: Some(engine),
            model_path: model_path_str.to_string(),
            is_dictating: false,
            audio_thread: None,
            last_processed_audio_buffer: Arc::new(Mutex::new(None)),
            actual_recording_sample_rate: Arc::new(Mutex::new(None)),
            is_initialized: true,
            initialization_error: None,
            live_partial: PartialGate::default(),
            live_captures: Arc::new(AtomicUsize::new(0)),
            cut_at_pauses: true,
            last_commit: Arc::new(Mutex::new(None)),
        })
    }

    /// Backward-compat constructor for callers that still pass a `WhisperContext` directly
    /// (e.g. the `set_model_path` command). Wraps the context in a `WhisperEngine`.
    pub fn new_with_shared_context(
        model_path_str: &str,
        shared_context: Arc<whisper_rs::WhisperContext>,
    ) -> Result<Self> {
        use crate::engine_whisper::WhisperEngine;
        info!("[VoiceController] Creating controller with shared WhisperContext (legacy path)");
        let engine: Arc<dyn TranscriptionEngine> = Arc::new(WhisperEngine::new(shared_context));
        Self::new_with_engine(model_path_str, engine)
    }

    /// Create an uninitialized controller that can be managed by Tauri but will return errors for operations
    pub fn new_uninitialized(model_path_str: &str, error_message: String) -> Self {
        Self {
            engine: None,
            model_path: model_path_str.to_string(),
            is_dictating: false,
            audio_thread: None,
            last_processed_audio_buffer: Arc::new(Mutex::new(None)),
            actual_recording_sample_rate: Arc::new(Mutex::new(None)),
            is_initialized: false,
            initialization_error: Some(error_message),
            live_partial: PartialGate::default(),
            live_captures: Arc::new(AtomicUsize::new(0)),
            cut_at_pauses: true,
            last_commit: Arc::new(Mutex::new(None)),
        }
    }

    /// Check if the controller was successfully initialized
    pub fn is_initialized(&self) -> bool {
        self.is_initialized
    }

    /// Toggle live streaming partial transcription. Takes effect on the next
    /// dictation session. Display-only; partials are never injected as keystrokes.
    pub fn set_live_partial(&mut self, enabled: bool) {
        info!(
            "[VoiceController] Live partial transcription set to {}",
            enabled
        );
        self.live_partial.set(enabled);
    }

    /// Turn decoding at pauses off, so the next session decodes its whole
    /// recording at once. For measuring accuracy; the app never calls it.
    pub fn set_cut_at_pauses(&mut self, enabled: bool) {
        self.cut_at_pauses = enabled;
    }

    /// Whether live streaming partial transcription is on for the next session.
    pub fn live_partial(&self) -> bool {
        self.live_partial.is_open()
    }

    /// Replace this controller with `replacement`, keeping the user-facing
    /// settings that the constructors do not know about.
    ///
    /// The plugin builds a fresh controller from a background task once the
    /// STT engine has loaded, and the app applies the persisted live-partial
    /// flag on its own schedule. Whichever runs second used to win: a plain
    /// `*slot = new` silently reset `live_partial` to false, so a flag applied
    /// before the engine finished loading never reached a recording.
    pub fn adopt(&mut self, replacement: VoiceController) {
        if self.live_partial.is_open() {
            info!("[VoiceController] Carrying live_partial=true across controller replacement");
        }
        replacement.live_partial.set(self.live_partial.is_open());
        *self = replacement;
    }

    /// Get the initialization error if any
    pub fn get_initialization_error(&self) -> Option<&String> {
        self.initialization_error.as_ref()
    }

    /// Update the shared Whisper context and model path for this controller
    /// This allows updating the model without recreating the entire controller
    pub fn update_shared_context(
        &mut self,
        model_path: &str,
        shared_context: Arc<whisper_rs::WhisperContext>,
    ) -> Result<()> {
        info!(
            "[VoiceController] Updating shared Whisper context with new model: {}",
            model_path
        );

        // Stop dictation if it's currently active
        let was_dictating = self.is_dictating;
        if was_dictating {
            info!("[VoiceController] Stopping dictation before model update");
            self.stop_dictation()?;
        }

        // Update the model path and shared context (wrap legacy WhisperContext in WhisperEngine)
        use crate::engine_whisper::WhisperEngine;
        let engine: Arc<dyn TranscriptionEngine> = Arc::new(WhisperEngine::new(shared_context));
        self.model_path = model_path.to_string();
        self.engine = Some(engine);
        self.is_initialized = true;
        self.initialization_error = None;

        info!("[VoiceController] Successfully updated shared Whisper context (no model reload needed)");

        // If it was dictating before, we'll let the caller decide whether to restart
        if was_dictating {
            info!("[VoiceController] Controller was dictating before update - caller should restart if needed");
        }

        Ok(())
    }

    /// Swap the active STT engine without restarting the controller.
    ///
    /// Never ends a recording to do it. This used to stop a live dictation
    /// inline, which finalised and typed whatever had been said so far because
    /// a model download finished. A recording keeps the engine it started
    /// with; the new one is held and installed by the next start.
    pub fn update_engine(&mut self, engine: Arc<dyn TranscriptionEngine>) -> Result<()> {
        if self.is_dictating {
            info!(
                "[VoiceController] Recording in progress; '{}' applies from the next one",
                engine.name()
            );
            set_pending_engine(Some(engine));
            return Ok(());
        }
        set_pending_engine(None);
        self.install_engine(engine);
        Ok(())
    }

    fn install_engine(&mut self, engine: Arc<dyn TranscriptionEngine>) {
        info!("[VoiceController] Updating engine to '{}'", engine.name());
        self.engine = Some(engine);
        self.is_initialized = true;
        self.initialization_error = None;
    }

    /// Helper method to check initialization before performing operations
    fn ensure_initialized(&self) -> Result<&Arc<dyn TranscriptionEngine>> {
        if !self.is_initialized {
            let error_msg = self
                .initialization_error
                .as_ref()
                .map(|e| e.to_string())
                .unwrap_or_else(|| "Voice controller not initialized".to_string());
            return Err(Error::InitializationError(error_msg));
        }
        self.engine.as_ref().ok_or(Error::NotInitialized)
    }

    pub fn transcribe_audio_file(
        &self,
        audio_path_str: &str,
    ) -> std::result::Result<String, String> {
        let engine = self.ensure_initialized().map_err(|e| e.to_string())?;

        let audio_path = Path::new(audio_path_str);
        if !audio_path.exists() {
            return Err(format!("Audio file not found: {}", audio_path_str));
        }

        let mut session = engine.create_session()?;

        let mut reader = hound::WavReader::open(audio_path_str)
            .map_err(|e| format!("Failed to open audio file: {}", e))?;

        let hound::WavSpec {
            channels,
            sample_rate,
            bits_per_sample: _,
            sample_format: _,
        } = reader.spec();

        let mut samples_i16 = Vec::new();
        for sample_result in reader.samples::<i16>() {
            match sample_result {
                Ok(sample) => samples_i16.push(sample),
                Err(e) => return Err(format!("Failed to read audio sample: {}", e)),
            }
        }

        // i16 → f32 normalization ([-32768, 32767] → [-1.0, 1.0]), averaging
        // however many channels the file carries down to the single channel
        // Whisper wants.
        let mut processed_audio = downmix_i16_to_mono(&samples_i16, channels as usize);

        // Resample if needed
        if sample_rate != WHISPER_SAMPLE_RATE {
            let resample_params = sinc_resampling_params();

            let mut resampler = SincFixedIn::new(
                WHISPER_SAMPLE_RATE as f64 / sample_rate as f64,
                2.0,
                resample_params,
                processed_audio.len(),
                1,
            )
            .map_err(|e| format!("Failed to create resampler: {:?}", e))?;

            let waves_in = vec![processed_audio];
            let waves_out = resampler
                .process(&waves_in, None)
                .map_err(|e| format!("Resampling failed: {:?}", e))?;

            if waves_out.is_empty() || waves_out[0].is_empty() {
                return Err("Resampling produced empty audio".to_string());
            }

            processed_audio = waves_out
                .into_iter()
                .next()
                .ok_or_else(|| "Resampling failed to produce audio data".to_string())?;
        }

        session.transcribe_final(&processed_audio)
    }

    pub fn start_dictation<R: Runtime + 'static>(
        &mut self,
        app_handle: &AppHandle<R>,
        capture_id: Option<u64>,
    ) -> Result<()> {
        // The press, as near as the plugin sees it: the log line that says
        // when the microphone went live measures from here.
        let requested = Instant::now();

        self.ready_to_dictate()?;

        // A development or branch build told to dictate from a file never
        // opens the microphone.
        if let Some(path) = clip_source::env_clip_path() {
            let clip = Clip::read_wav(&path).map_err(Error::AudioDevice)?;
            tracing::warn!(
                "[VoiceController] Dictating from {} instead of the microphone ({} is set)",
                path.display(),
                clip_source::AUDIO_FILE_ENV
            );
            return self.start_clip(app_handle, clip, Pacing::RealTime, requested, capture_id);
        }

        // Check microphone permission
        info!("[VoiceController] Checking microphone permission before starting dictation...");
        let permission_status = crate::mic_permissions::check_microphone_permission();
        match permission_status {
            crate::mic_permissions::MicrophonePermissionStatus::Granted => {
                info!("[VoiceController] Microphone permission is granted");
            }
            crate::mic_permissions::MicrophonePermissionStatus::Denied => {
                return Err(Error::MicrophonePermissionDenied);
            }
            crate::mic_permissions::MicrophonePermissionStatus::Undetermined => {
                // Permission will be requested when we try to use the microphone
                info!("[VoiceController] Microphone permission is undetermined, will be requested");
            }
            crate::mic_permissions::MicrophonePermissionStatus::NotApplicable => {
                // Non-macOS platform, continue
                info!(
                    "[VoiceController] Microphone permission check not applicable on this platform"
                );
            }
        }

        info!("[VoiceController] Starting dictation...");

        // No "started" event here. It means the microphone is running, so the
        // audio thread sends it once the device is open; the pill, the tray
        // and the start cue all wait for it.

        self.forget_last_recording();

        let preferred = devices::preferred_input_device();
        // The microphone choice is read; everything after this talks to
        // CoreAudio. Marked separately from `Claimed` so the HAL call can be
        // blamed on its own rather than as part of a span (LAC-6118).
        capture_timing::mark_for(capture_id, capture_timing::Stage::Preferred);

        // The microphone, built before the press and waiting. Starting it
        // takes milliseconds; resolving and building one took up to three
        // seconds while the person was already talking.
        if let Some(warm) = devices::claim_warm_input(preferred.as_ref()) {
            let actual_rate = warm.sample_rate();
            let channels = warm.channels();
            capture_timing::note_device_for(capture_id, warm.name(), actual_rate, true);
            capture_timing::mark_for(capture_id, capture_timing::Stage::Claimed);
            self.set_recording_rate(actual_rate);
            let open: CaptureOpen = Box::new(move |audio_data_tx: Sender<Vec<f32>>| {
                let name = warm.name().to_string();
                capture_timing::mark_for(capture_id, capture_timing::Stage::Opening);
                let stream = warm.resume(audio_data_tx)?;
                info!("[AudioThread] Audio stream resumed on {name}.");
                Ok(Box::new(stream) as Box<dyn std::any::Any>)
            });
            return self.spawn_audio_worker(
                app_handle,
                open,
                actual_rate,
                channels,
                requested,
                capture_id,
            );
        }

        // The microphone the person picked, or the system's, or the system's
        // standing in for one that was unplugged. A failure here is a sentence
        // the UI can show, which is why it comes from `CaptureStartFailure`
        // rather than being written out again.
        let resolved = devices::resolve_input_device(preferred.as_ref())
            .map_err(|failure| Error::AudioDevice(failure.message()))?;
        if let Some(requested) = &resolved.substituted_for {
            tracing::warn!(
                "[VoiceController] {requested} is not connected; dictating through {}",
                resolved.name
            );
            let _ = app_handle.emit(
                constants::voice_capture::DEVICE_SUBSTITUTED,
                serde_json::json!({ "requested": requested, "used": &resolved.name }),
            );
        }
        let device_name = resolved.name;
        let device = resolved.device;

        let (config, sample_format) = devices::input_config(&device, &device_name)
            .map_err(|failure| Error::AudioDevice(failure.message()))?;
        let actual_rate = config.sample_rate.0;
        let channels = config.channels;

        capture_timing::note_device_for(capture_id, &device_name, actual_rate, false);
        capture_timing::mark_for(capture_id, capture_timing::Stage::Claimed);
        self.set_recording_rate(actual_rate);

        let open: CaptureOpen = Box::new(move |audio_data_tx: Sender<Vec<f32>>| {
            let name = device_name.clone();
            capture_timing::mark_for(capture_id, capture_timing::Stage::Opening);
            let stream = devices::start_warm_stream(
                device,
                device_name,
                config,
                sample_format,
                audio_data_tx,
            )?;
            info!("[AudioThread] Audio stream started on {name}.");
            Ok(Box::new(stream) as Box<dyn std::any::Any>)
        });

        self.spawn_audio_worker(
            app_handle,
            open,
            actual_rate,
            channels,
            requested,
            capture_id,
        )
    }

    /// Dictate from a recorded clip instead of the microphone. Everything
    /// after the device is the path a person's voice takes; end it with
    /// [`stop_dictation`](Self::stop_dictation) as usual.
    pub fn start_dictation_from_clip<R: Runtime + 'static>(
        &mut self,
        app_handle: &AppHandle<R>,
        clip: Clip,
        pacing: Pacing,
    ) -> Result<()> {
        self.ready_to_dictate()?;
        self.start_clip(app_handle, clip, pacing, Instant::now(), None)
    }

    fn start_clip<R: Runtime + 'static>(
        &mut self,
        app_handle: &AppHandle<R>,
        clip: Clip,
        pacing: Pacing,
        requested: Instant,
        capture_id: Option<u64>,
    ) -> Result<()> {
        self.forget_last_recording();
        let rate = clip.sample_rate;
        self.set_recording_rate(rate);
        self.spawn_audio_worker(
            app_handle,
            clip_source::open(clip, pacing),
            rate,
            1,
            requested,
            capture_id,
        )
    }

    /// What has to hold before any recording starts, whatever feeds it.
    fn ready_to_dictate(&mut self) -> Result<()> {
        // An engine chosen while the controller was busy lands here, before
        // anything reads it.
        if !self.is_dictating {
            if let Some(engine) = take_pending_engine() {
                self.install_engine(engine);
            }
        }

        // Check if controller is initialized before starting dictation
        self.ensure_initialized()?;

        if self.is_dictating {
            return Err(Error::AlreadyDictating);
        }
        Ok(())
    }

    /// Clear what is remembered about the last recording.
    fn forget_last_recording(&self) {
        if let Ok(mut outcome) = self.last_commit.lock() {
            *outcome = None;
        }
        if let Ok(mut buffer_guard) = self.last_processed_audio_buffer.lock() {
            *buffer_guard = None;
        }
    }

    /// The rate the microphone records at, for the final decode to resample
    /// from.
    fn set_recording_rate(&self, rate: u32) {
        if let Ok(mut rate_guard) = self.actual_recording_sample_rate.lock() {
            *rate_guard = Some(rate);
        } else {
            tracing::error!(
                "Failed to acquire lock for actual_recording_sample_rate - lock may be poisoned"
            );
        }
    }

    /// Start the thread that owns the microphone. Everything after device
    /// resolution, so a test can run it with a fake microphone. `requested`
    /// is when the start was asked for, for the log line that says how long
    /// the microphone took.
    fn spawn_audio_worker<R: Runtime + 'static>(
        &mut self,
        app_handle: &AppHandle<R>,
        open: CaptureOpen,
        actual_rate: u32,
        channels: u16,
        requested: Instant,
        capture_id: Option<u64>,
    ) -> Result<()> {
        let (control_tx, control_rx) = channel::<AudioThreadMessage>();
        let (audio_data_tx, audio_data_rx) = channel::<Vec<f32>>();

        let last_buffer_arc_for_thread = Arc::clone(&self.last_processed_audio_buffer);
        let app_handle_for_thread = app_handle.clone();
        let live_partial_for_thread = self.live_partial.clone();
        let live_captures_for_thread = Arc::clone(&self.live_captures);
        let last_commit_for_thread = Arc::clone(&self.last_commit);
        let planner = if self.cut_at_pauses {
            CommitPlanner::new(actual_rate)
        } else {
            CommitPlanner::disabled(actual_rate)
        };

        let engine = self
            .engine
            .as_ref()
            .ok_or_else(|| Error::InitializationError("STT engine not initialized".to_string()))?
            .clone();

        let audio_thread_handle = thread::spawn(move || {
            Self::audio_thread_worker(
                engine,
                last_buffer_arc_for_thread,
                actual_rate,
                channels,
                app_handle_for_thread,
                control_rx,
                audio_data_tx,
                audio_data_rx,
                open,
                requested,
                capture_id,
                live_partial_for_thread,
                live_captures_for_thread,
                planner,
                last_commit_for_thread,
            );
        });

        self.audio_thread = Some((audio_thread_handle, control_tx));
        self.is_dictating = true;

        Ok(())
    }

    /// How many dictation microphone streams are open right now.
    ///
    /// Zero whenever no dictation or spoken query is recording. Anything else
    /// after a stop or a cancel is a hot microphone nobody asked for.
    pub fn active_capture_handles(&self) -> usize {
        self.live_captures.load(Ordering::SeqCst)
    }

    /// Stop claiming to be recording, and say why.
    ///
    /// [`capture_failure::report`] puts the sentence where the person can read
    /// it; `DICTATION_STOPPED` is the event the bar and the app already use to
    /// unwind a session, so a capture that never started unwinds exactly like
    /// one that ended rather than leaving the UI mid-dictation forever.
    fn give_up_on_capture<R: Runtime>(app_handle: &AppHandle<R>, failure: CaptureStartFailure) {
        capture_failure::report(
            app_handle,
            capture_failure::CaptureSource::Recording,
            &failure,
        );
        if let Err(e) = app_handle.emit(constants::voice_transcription::DICTATION_STOPPED, ()) {
            tracing::error!("[AudioThread] Could not report the stop: {e}");
        }
    }

    /// The microphone is running. Sent once per recording, from the audio
    /// thread, the moment the device opened and never before. The start cue
    /// waits for this (`commands::sound::StartCueGate`, LAC-5281) so it never
    /// invites a word the microphone cannot hear; the pill and the tray show on
    /// the press and do not. A capture
    /// that fails to open sends `DICTATION_STOPPED` instead and never this.
    fn announce_live<R: Runtime>(app_handle: &AppHandle<R>) {
        for event in [
            constants::voice_transcription::DICTATION_STARTED,
            constants::plugin::VOICE_TRANSCRIPTION_DICTATION_STARTED,
        ] {
            if let Err(e) = app_handle.emit(event, ()) {
                tracing::error!(
                    "[AudioThread] Could not announce the live microphone ({event}): {e}"
                );
            }
        }
    }

    /// Close out a session that has no audio: the empty transcript it is
    /// still owed, then the stop. See [`Self::process_final_audio`] for why
    /// the empty result is not optional.
    fn emit_empty_result<R: Runtime>(app_handle: &AppHandle<R>) {
        let _ = app_handle.emit(
            constants::voice_transcription::FINAL_RESULT,
            serde_json::json!({ "text": "" }),
        );
        let _ = app_handle.emit(constants::voice_transcription::DICTATION_STOPPED, ());
    }

    #[allow(clippy::too_many_arguments)]
    fn audio_thread_worker<R: Runtime + 'static>(
        engine: Arc<dyn TranscriptionEngine>,
        last_buffer_arc: Arc<Mutex<Option<Vec<f32>>>>,
        actual_rate: u32,
        channels: u16,
        app_handle: AppHandle<R>,
        control_rx: std::sync::mpsc::Receiver<AudioThreadMessage>,
        audio_data_tx: std::sync::mpsc::Sender<Vec<f32>>,
        audio_data_rx: std::sync::mpsc::Receiver<Vec<f32>>,
        open: CaptureOpen,
        requested: Instant,
        capture_id: Option<u64>,
        live_partial: PartialGate,
        live_captures: Arc<AtomicUsize>,
        mut planner: CommitPlanner,
        last_commit: Arc<Mutex<Option<CommitOutcome>>>,
    ) {
        let engine_name = engine.name();
        info!(
            "[AudioThread] Thread started. Engine: '{}', live_partial: {}",
            engine_name,
            live_partial.is_open()
        );
        capture_timing::mark_for(capture_id, capture_timing::Stage::Thread);

        // A stop or cancel that is already waiting (a quick press whose release
        // beat this thread here) is honoured before any input is opened.
        // Opening the device only to close it again still flashes the orange
        // indicator, and nothing would be recorded anyway.
        match control_rx.try_recv() {
            Ok(AudioThreadMessage::Stop) => {
                info!("[AudioThread] Stopped before the microphone opened.");
                if let Ok(mut buffer_guard) = last_buffer_arc.lock() {
                    *buffer_guard = Some(Vec::new());
                }
                capture_timing::finish_for(capture_id, "stopped_before_open");
                Self::emit_empty_result(&app_handle);
                return;
            }
            Ok(AudioThreadMessage::Discard) => {
                info!("[AudioThread] Cancelled before the microphone opened.");
                capture_timing::finish_for(capture_id, "cancelled_before_open");
                let _ = app_handle.emit(constants::voice_transcription::DICTATION_STOPPED, ());
                return;
            }
            Err(TryRecvError::Disconnected) => {
                info!("[AudioThread] Control channel gone before the microphone opened.");
                capture_timing::finish_for(capture_id, "control_gone_before_open");
                return;
            }
            Err(TryRecvError::Empty) => {}
        }

        // The microphone first, before the transcription session and the
        // segment worker, so the person is recorded from the earliest moment
        // this thread can manage. Audio that arrives while those are set up
        // waits in `audio_data_rx`; none of it is lost.
        //
        // The one exit between here and a running microphone, and it tells the
        // person why. Before this, each of these failures logged an error and
        // returned, leaving the bar drawn as if it were recording.
        let keepalive = match open(audio_data_tx.clone()) {
            Ok(keepalive) => keepalive,
            Err(failure) => {
                // On macOS a refused stream is usually microphone access, and
                // the cached answer is now stale.
                crate::mic_permissions::invalidate_permission_cache();
                capture_timing::finish_for(capture_id, "device_would_not_open");
                Self::give_up_on_capture(&app_handle, failure);
                return;
            }
        };
        // Held for as long as the loop runs. Dropping it stops the microphone,
        // and the end path joins this thread, so by the time a stop or cancel
        // returns the stream is gone. It is dropped explicitly after the loop,
        // ahead of the segment worker declared below it, so on a cancel the
        // microphone is released first and the worker (at most one segment in
        // flight) is joined after. Every exit from the loop is a `break` for
        // that reason; an early return would drop the worker first.
        // `capture` here is the open-microphone guard, which is why the
        // timing id is `capture_id` throughout this file: naming it
        // `capture` shadows this binding, and `drop(capture)` below still
        // has to reach the guard.
        let capture = CaptureGuard::new(keepalive, live_captures);
        capture_timing::mark_for(capture_id, capture_timing::Stage::Live);
        info!(
            "[AudioThread] Microphone live {} ms after start_dictation",
            requested.elapsed().as_millis()
        );
        Self::announce_live(&app_handle);

        let mut session = match engine.create_session() {
            Ok(s) => s,
            Err(e) => {
                tracing::error!(
                    "[AudioThread] The {engine_name} engine could not open a session: {e}"
                );
                capture_timing::finish_for(capture_id, "engine_unavailable");
                Self::give_up_on_capture(
                    &app_handle,
                    CaptureStartFailure::EngineUnavailable {
                        detail: e.to_string(),
                    },
                );
                return;
            }
        };

        // Decodes pause-delimited segments at final quality while the person is
        // still talking, so the release only waits for the tail.
        let committer = SegmentCommitter::spawn(engine.clone(), actual_rate, resample_for_final);

        info!("[AudioThread] Recording at {} Hz with {} channel(s), will resample to {} Hz for Whisper.",
              actual_rate, channels, WHISPER_SAMPLE_RATE);

        let mut raw_full_session_audio: Vec<f32> = Vec::new();

        // The first buffer the device delivers closes the capture timing line.
        // A flag rather than letting `mark` decide, so the rest of the
        // recording does not take a lock per chunk for a stage already
        // recorded.
        let mut first_sample_seen = false;

        // Audio level emission: throttled to ~70ms to match Clicky's sampling rate
        let level_emit_interval = Duration::from_millis(70);
        let mut last_level_emit = Instant::now() - level_emit_interval;

        // Live streaming partial mode: emit cumulative provisional text on a fast
        // cadence and keep a bounded sliding window so decode cost stays capped.
        let mut live_window = LivePartialWindow::new(
            (actual_rate as u64 * LIVE_PARTIAL_WINDOW_SECS) as usize,
            LIVE_PARTIAL_CADENCE,
        );

        loop {
            // Check for control messages
            match control_rx.try_recv() {
                Ok(AudioThreadMessage::Stop) => {
                    // The one deadline, read once, before anything else on
                    // this path can spend time. Everything below it is bounded
                    // by it; see [`STOP_TAIL`].
                    let tail_deadline = Instant::now() + STOP_TAIL;
                    info!("[AudioThread] Stop message received.");
                    // Everything the microphone delivered before the release
                    // belongs to this utterance, including chunks still queued
                    // behind a slow partial decode.
                    let backlog = Self::ingest_pending(
                        &audio_data_rx,
                        &mut raw_full_session_audio,
                        &mut planner,
                        &committer,
                        None,
                    );
                    // A release before the loop took any chunk: the first
                    // sample is in this backlog. Marked here rather than after
                    // the tail, because this line reports when audio actually
                    // began and the tail is about to spend 250 ms. A press
                    // whose every sample arrives inside the tail marks nothing
                    // and closes no line, exactly as it did before the tail
                    // existed: it is a tap too short to decode either way.
                    if backlog > 0 && !first_sample_seen {
                        capture_timing::mark_for(capture_id, capture_timing::Stage::FirstSample);
                    }
                    if backlog > 0 {
                        info!(
                            "[AudioThread] Took in {} queued chunk(s) at release",
                            backlog
                        );
                    }
                    // How much of this recording the key was actually down
                    // for, settled before the tail adds to it. What is too
                    // short to decode is judged on this and not on the whole
                    // buffer: a stray tap plus 250 ms of a quiet room would
                    // otherwise clear `MIN_TRANSCRIBE_MS` and be decoded, and
                    // Whisper answers silence with a stock phrase.
                    let held_samples = raw_full_session_audio.len();
                    // The word still being finished as the key came up.
                    let tail_chunks = Self::ingest_tail(
                        &audio_data_rx,
                        &mut raw_full_session_audio,
                        &mut planner,
                        &committer,
                        tail_deadline,
                    );
                    info!(
                        "[AudioThread] Stop tail {} ms: {} chunk(s), {} sample(s) kept after the release",
                        STOP_TAIL.as_millis(),
                        tail_chunks,
                        raw_full_session_audio.len().saturating_sub(held_samples)
                    );
                    // As of the release, not including the tail: the tail is
                    // deliberately not pushed into this window. It only feeds
                    // partial decodes, which are display-only and cannot be
                    // emitted once the release has been read.
                    info!(
                        "[AudioThread] Live window: {} samples",
                        live_window.samples().len()
                    );
                    info!(
                        "[AudioThread] Raw session audio size: {} samples ({:.2} seconds)",
                        raw_full_session_audio.len(),
                        raw_full_session_audio.len() as f32 / actual_rate as f32
                    );

                    // Process final audio
                    let committed = planner.committed_samples();
                    Self::process_final_audio(
                        session.as_mut(),
                        &raw_full_session_audio,
                        held_samples,
                        actual_rate,
                        &app_handle,
                        &last_buffer_arc,
                        Some(committer),
                        committed,
                        planner.last_cut_threshold(),
                        &last_commit,
                    );

                    // Reset waveform to baseline when recording ends
                    let _ = app_handle.emit(
                        constants::voice_transcription::AUDIO_LEVEL,
                        serde_json::json!({ "level": 0.0_f32 }),
                    );

                    break;
                }
                Ok(AudioThreadMessage::Discard) => {
                    info!(
                        "[AudioThread] Discard message received; dropping {} samples unheard.",
                        raw_full_session_audio.len()
                    );
                    // No transcription, no FINAL_RESULT: emitting one is what
                    // submits the query downstream, and this path exists
                    // precisely so nothing is submitted.
                    let _ = app_handle.emit(
                        constants::voice_transcription::AUDIO_LEVEL,
                        serde_json::json!({ "level": 0.0_f32 }),
                    );
                    let _ = app_handle.emit(constants::voice_transcription::DICTATION_STOPPED, ());
                    break;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    info!("[AudioThread] Control channel disconnected.");
                    break;
                }
            }

            // Process audio data
            if let Ok(audio_chunk) = audio_data_rx.recv_timeout(Duration::from_millis(100)) {
                if !first_sample_seen {
                    first_sample_seen = true;
                    capture_timing::mark_for(capture_id, capture_timing::Stage::FirstSample);
                }
                // Read live, every pass: the setting can change mid-session.
                let live = live_partial.is_open();
                Self::ingest_chunk(
                    &audio_chunk,
                    &mut raw_full_session_audio,
                    &mut planner,
                    &committer,
                );
                if live {
                    live_window.push(&audio_chunk);
                }
                // Then everything else already queued, so one pass of this
                // loop (and the partial decode at its end) never leaves audio
                // behind. Taking one chunk per pass let a ~1 s partial decode
                // fall further behind the microphone on every pass, and the
                // release finalised only what had been taken: the first few
                // words.
                Self::ingest_pending(
                    &audio_data_rx,
                    &mut raw_full_session_audio,
                    &mut planner,
                    &committer,
                    live.then_some(&mut live_window),
                );

                // Emit audio level at ~70ms intervals for waveform visualization
                if last_level_emit.elapsed() >= level_emit_interval {
                    let level = meter_level(calculate_rms_volume(&audio_chunk));
                    let _ = app_handle.emit(
                        constants::voice_transcription::AUDIO_LEVEL,
                        serde_json::json!({ "level": level }),
                    );
                    last_level_emit = Instant::now();
                }

                // Process partial transcriptions. Off means off: nothing is
                // decoded, so nothing can be emitted.
                if live {
                    // Decode the whole bounded window (never cleared) and emit
                    // the cumulative text as provisional. Display-only.
                    if let Some(window) = live_window.take_due(Instant::now()) {
                        Self::process_partial_transcription(
                            session.as_mut(),
                            window,
                            actual_rate,
                            &app_handle,
                            &live_partial,
                        );
                    }
                }
            }
        }

        // The microphone before the segment worker; see where `capture` is
        // declared.
        drop(capture);
    }

    /// Adds one microphone chunk to the recording: the full session audio
    /// the final pass decodes, and the commit planner.
    fn ingest_chunk(
        chunk: &[f32],
        raw_full_session_audio: &mut Vec<f32>,
        planner: &mut CommitPlanner,
        committer: &SegmentCommitter,
    ) {
        raw_full_session_audio.extend_from_slice(chunk);
        planner.push(chunk);
        if let Some(segment) = planner.next_commit() {
            if let Some(raw) = raw_full_session_audio.get(segment) {
                committer.submit(raw.to_vec());
            }
        }
    }

    /// Takes in every chunk already waiting on the channel, without blocking,
    /// feeding the live window too when one is given. Returns how many there
    /// were.
    fn ingest_pending(
        audio_data_rx: &std::sync::mpsc::Receiver<Vec<f32>>,
        raw_full_session_audio: &mut Vec<f32>,
        planner: &mut CommitPlanner,
        committer: &SegmentCommitter,
        mut live_window: Option<&mut LivePartialWindow>,
    ) -> usize {
        let mut taken = 0;
        while let Ok(chunk) = audio_data_rx.try_recv() {
            Self::ingest_chunk(&chunk, raw_full_session_audio, planner, committer);
            if let Some(window) = live_window.as_mut() {
                window.push(&chunk);
            }
            taken += 1;
        }
        taken
    }

    /// Keeps taking microphone audio until `deadline`, so the word the person
    /// was still finishing when the key came up is part of the recording.
    /// Returns how many chunks arrived in that window.
    ///
    /// The deadline is set once, at the release, and this is the only thing
    /// that waits on it. `recv_timeout` is given the time left, so the only
    /// way it reports an error is the deadline arriving or the device closing,
    /// and both end the tail: there is no poll and no clock read per chunk.
    ///
    /// No control message can arrive while this runs, so there is nothing to
    /// interrupt it and no second end to race. The end path holds the
    /// controller and has already taken the sender out of it, so a cancel
    /// cannot reach this thread; Escape either got here first, in which case
    /// the `Discard` arm above threw the audio away without a tail, or it
    /// cannot get here at all.
    fn ingest_tail(
        audio_data_rx: &std::sync::mpsc::Receiver<Vec<f32>>,
        raw_full_session_audio: &mut Vec<f32>,
        planner: &mut CommitPlanner,
        committer: &SegmentCommitter,
        deadline: Instant,
    ) -> usize {
        let mut taken = 0;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match audio_data_rx.recv_timeout(left) {
                Ok(chunk) => {
                    Self::ingest_chunk(&chunk, raw_full_session_audio, planner, committer);
                    taken += 1;
                }
                // The deadline, or a device that stopped delivering. Nothing
                // more belongs to this recording either way.
                Err(_) => break,
            }
        }
        taken
    }

    fn process_partial_transcription<R: Runtime>(
        session: &mut dyn TranscriptionSession,
        audio_buffer: &[f32],
        actual_rate: u32,
        app_handle: &AppHandle<R>,
        gate: &PartialGate,
    ) {
        if !gate.is_open() {
            return;
        }
        let audio_to_transcribe = resample_for_partial(audio_buffer, actual_rate);

        if audio_to_transcribe.is_empty() {
            return;
        }

        match session.transcribe_partial(&audio_to_transcribe) {
            Ok(Some(text)) if !text.is_empty() => {
                tracing::debug!(
                    "[AudioThread] Live partial ({} samples): '{}'",
                    audio_to_transcribe.len(),
                    text
                );
                if let Some(payload) = partial_event(gate, &text, true) {
                    let _ =
                        app_handle.emit(constants::voice_transcription::PARTIAL_RESULT, payload);
                }
            }
            Ok(_) => {}
            Err(e) => tracing::error!("[AudioThread] Error transcribing partial chunk: {}", e),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn process_final_audio<R: Runtime>(
        session: &mut dyn TranscriptionSession,
        raw_full_session_audio: &[f32],
        held_samples: usize,
        actual_rate: u32,
        app_handle: &AppHandle<R>,
        last_buffer_arc: &Arc<Mutex<Option<Vec<f32>>>>,
        committer: Option<SegmentCommitter>,
        committed_samples: usize,
        tail_pause_threshold: Option<f32>,
        last_commit: &Mutex<Option<CommitOutcome>>,
    ) {
        let released = Instant::now();

        // Store raw audio for potential playback
        if let Ok(mut buffer_guard) = last_buffer_arc.lock() {
            *buffer_guard = Some(raw_full_session_audio.to_vec());
        }

        let too_short =
            (held_samples as u64) * 1000 < MIN_TRANSCRIBE_MS * u64::from(actual_rate.max(1));
        if too_short {
            drop(committer);
            // An empty transcript is still this session's transcript, and it
            // has to be emitted.
            //
            // The app registers a voice session when the microphone opens and
            // retires it when the transcript arrives. A stop moves it to
            // "finishing" and leaves it registered, because a transcript is
            // still owed. This branch used to owe one and never pay it: it
            // announced the stop and nothing else, so the session stayed
            // registered forever — and a session standing is what makes the
            // app refuse every later start. Say nothing at all into a
            // dictation and dictation was dead until the app restarted, with
            // the liveness flag already down so nothing looked wrong.
            //
            // So the rule is: a session that was asked to finalise always gets
            // exactly one result, even when there was nothing to decode.
            //
            // A recording under `MIN_TRANSCRIBE_MS` takes this branch too: too
            // short to hold a word, and decoding it only invents one. Judged
            // on `held_samples`, the audio from while the key was down, so the
            // stop tail cannot lift a tap over the line.
            info!(
                "[AudioThread] {} samples held is too short to transcribe; emitting an empty result so the session is closed out",
                held_samples
            );
            Self::emit_empty_result(app_handle);
            return;
        }

        let result = Self::final_transcript(
            session,
            raw_full_session_audio,
            actual_rate,
            committer,
            committed_samples,
            tail_pause_threshold,
            last_commit,
        );
        info!(
            "[AudioThread] Release to final text: {} ms ({:.2}s of audio)",
            released.elapsed().as_millis(),
            raw_full_session_audio.len() as f32 / actual_rate.max(1) as f32
        );

        match result {
            Ok(transcription_text) => {
                info!(
                    "[AudioThread] Final transcription result: '{}'",
                    transcription_text
                );
                let _ = app_handle.emit(
                    constants::voice_transcription::FINAL_RESULT,
                    serde_json::json!({ "text": transcription_text }),
                );
                let _ = app_handle.emit(constants::voice_transcription::DICTATION_STOPPED, ());
            }
            Err(e) => {
                tracing::error!("Final transcription failed: {}", e);
                let _ = app_handle.emit(
                    constants::voice_transcription::ERROR,
                    serde_json::json!({
                        "type": "transcription_failed",
                        "message": format!("Final transcription failed: {}", e)
                    }),
                );
                let _ = app_handle.emit(constants::voice_transcription::DICTATION_STOPPED, ());
            }
        }
    }

    /// The transcript for a finished recording.
    ///
    /// With committed segments (see [`crate::streaming_commit`]): waits for
    /// every outstanding segment decode, then decodes only the audio after
    /// the last cut, with the committed text as context, and joins. Without
    /// them, or if any segment failed, decodes the whole recording exactly
    /// as before. Either way near-silent audio is not decoded at all, and
    /// neither is a tail under the decoder floor that is only the rest of the
    /// pause the last cut was made in (`tail_pause_threshold`, see
    /// [`streaming_commit::is_rest_of_pause`]).
    fn final_transcript(
        session: &mut dyn TranscriptionSession,
        raw: &[f32],
        actual_rate: u32,
        committer: Option<SegmentCommitter>,
        committed_samples: usize,
        tail_pause_threshold: Option<f32>,
        last_commit: &Mutex<Option<CommitOutcome>>,
    ) -> std::result::Result<String, String> {
        let tail_raw = raw
            .get(committed_samples..)
            .filter(|_| committed_samples > 0);
        let committed = match (committer, tail_raw) {
            // Joins the worker: no segment decode outlives this line.
            (Some(c), Some(tail)) => c.finish().map(|texts| (texts, tail)),
            (Some(c), None) => {
                drop(c);
                None
            }
            (None, _) => None,
        };
        if let Ok(mut outcome) = last_commit.lock() {
            *outcome = Some(match &committed {
                Some((texts, _)) => CommitOutcome::Committed(texts.len()),
                None if committed_samples > 0 => CommitOutcome::FellBack,
                None => CommitOutcome::Whole,
            });
        }

        match committed {
            Some((texts, tail_raw)) => {
                // Judged on the raw capture, where the planner measured the
                // threshold, before any resampling. Only a tail under the
                // decoder floor is skipped: the padding that made it
                // decodable is what made skipping it necessary, and a longer
                // tail was always decoded, so a quietly said last word there
                // still is.
                if is_under_decoder_floor(tail_raw.len(), actual_rate)
                    && tail_pause_threshold.is_some_and(|threshold| {
                        streaming_commit::is_rest_of_pause(tail_raw, actual_rate, threshold)
                    })
                {
                    info!(
                        "[AudioThread] Streaming commit: {} segment(s) ready, the {:.2}s tail is the rest of a pause, not decoded",
                        texts.len(),
                        tail_raw.len() as f32 / actual_rate.max(1) as f32
                    );
                    return Ok(streaming_commit::join_segments(&texts));
                }
                let tail = resample_for_final(tail_raw, actual_rate)?;
                info!(
                    "[AudioThread] Streaming commit: {} segment(s) ready, decoding a {:.2}s tail",
                    texts.len(),
                    tail.len() as f32 / WHISPER_SAMPLE_RATE as f32
                );
                let tail_text = streaming_commit::decode_segment(session, &tail, &texts)?;
                let mut parts = texts;
                parts.push(tail_text);
                Ok(streaming_commit::join_segments(&parts))
            }
            None => {
                if committed_samples > 0 {
                    tracing::warn!(
                        "[AudioThread] A committed segment failed; decoding the whole recording"
                    );
                }
                let audio = resample_for_final(raw, actual_rate)?;
                info!(
                    "[AudioThread] Performing final transcription on {} samples ({:.2} seconds at 16kHz)",
                    audio.len(),
                    audio.len() as f32 / WHISPER_SAMPLE_RATE as f32
                );
                streaming_commit::decode_segment(session, &audio, &[])
            }
        }
    }

    pub fn stop_dictation(&mut self) -> Result<bool> {
        self.end_dictation(AudioThreadMessage::Stop)
    }

    /// Stop listening and throw the audio away, so nothing is transcribed and
    /// nothing is submitted.
    pub fn cancel_dictation(&mut self) -> Result<bool> {
        self.end_dictation(AudioThreadMessage::Discard)
    }

    fn end_dictation(&mut self, message: AudioThreadMessage) -> Result<bool> {
        if !self.is_dictating {
            return Ok(false);
        }

        self.is_dictating = false;

        if let Some((thread_handle, control_tx)) = self.audio_thread.take() {
            let _ = control_tx.send(message);

            match thread_handle.join() {
                Ok(_) => {
                    info!("[VoiceController] Audio thread joined successfully.");
                    Ok(true)
                }
                Err(_) => {
                    tracing::error!("[VoiceController] Failed to join audio thread.");
                    Err(Error::Other("Failed to join audio thread".to_string()))
                }
            }
        } else {
            Ok(false)
        }
    }

    pub fn toggle_dictation<R: Runtime + 'static>(
        &mut self,
        app_handle: AppHandle<R>,
    ) -> Result<bool> {
        if self.is_dictating {
            self.stop_dictation()?;
            Ok(false)
        } else {
            // Not a key press, so it records no timing.
            self.start_dictation(&app_handle, None)?;
            Ok(true)
        }
    }

    pub fn is_dictating(&self) -> bool {
        self.is_dictating
    }

    /// Which decode path the last finished recording took. `None` while one
    /// is running, and for one that was discarded or too short to decode.
    pub fn last_commit_outcome(&self) -> Option<CommitOutcome> {
        self.last_commit.lock().ok().and_then(|outcome| *outcome)
    }

    pub fn get_last_processed_audio_buffer(&self) -> Option<(Vec<f32>, u32)> {
        let buffer = self.last_processed_audio_buffer.lock().ok()?.clone()?;
        let rate = (*self.actual_recording_sample_rate.lock().ok()?)?;
        Some((buffer, rate))
    }
}

/// An engine chosen while the controller could not take it: busy (a final
/// decode holds the lock through the join) or recording. The log used to say
/// "applies on next recording" and nothing stored it, so the old engine stayed
/// until relaunch. The next start installs it.
static PENDING_ENGINE: Mutex<Option<Arc<dyn TranscriptionEngine>>> = Mutex::new(None);

fn set_pending_engine(engine: Option<Arc<dyn TranscriptionEngine>>) {
    *PENDING_ENGINE.lock().unwrap_or_else(|p| p.into_inner()) = engine;
}

fn take_pending_engine() -> Option<Arc<dyn TranscriptionEngine>> {
    PENDING_ENGINE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take()
}

/// Hand the dictation controller a new engine without waiting for it and
/// without ending a recording. Installed now when the controller is free and
/// idle, otherwise by the next start.
pub fn offer_engine(controller: &Mutex<VoiceController>, engine: Arc<dyn TranscriptionEngine>) {
    match controller.try_lock() {
        Ok(mut vc) => {
            let _ = vc.update_engine(engine);
        }
        Err(std::sync::TryLockError::WouldBlock) => {
            info!(
                "[VoiceController] Busy; '{}' applies from the next recording",
                engine.name()
            );
            set_pending_engine(Some(engine));
        }
        Err(std::sync::TryLockError::Poisoned(p)) => {
            let _ = p.into_inner().update_engine(engine);
        }
    }
}

/// The one end path for a recording, shared by stop (finalise) and cancel
/// (discard). Waits for the controller rather than giving up when it is busy.
///
/// The commands used to `try_lock` and answer `Ok(false)` when another call
/// held the controller ("cancel will land when the lock frees"). Nothing ever
/// landed it: every caller took `Ok` as done, retired the session, and put the
/// bar back to rest while the audio thread kept the microphone open. With no
/// session left to own it, no later stop or cancel reached it either, which is
/// the stuck orange indicator. Joining the audio thread is what drops the
/// stream, so when this returns the microphone is closed. A poisoned lock still
/// holds the controller, so it is recovered rather than left recording.
pub fn end_dictation_waiting(controller: &Mutex<VoiceController>, discard: bool) -> Result<bool> {
    let mut guard = controller.lock().unwrap_or_else(|p| p.into_inner());
    if discard {
        guard.cancel_dictation()
    } else {
        guard.stop_dictation()
    }
}

impl Drop for VoiceController {
    fn drop(&mut self) {
        if self.is_dictating {
            tracing::info!("[VoiceController] Drop: stopping active dictation");
            self.is_dictating = false;
            if let Some((thread_handle, control_tx)) = self.audio_thread.take() {
                let _ = control_tx.send(AudioThreadMessage::Stop);
                // Give the thread a moment to finish, but don't block indefinitely
                let _ = thread_handle.join();
            }
        }
    }
}

// SAFETY NOTE: VoiceController is always wrapped in Arc<Mutex<VoiceController>> at call sites
// (see lib.rs). The Mutex provides the necessary synchronization, so we only need Send.
// All fields are individually Send (Arc, Mutex, Option, bool, String).
// We do NOT impl Sync because mutable fields (is_dictating, audio_thread) lack interior
// mutability — the wrapping Mutex handles thread safety.
unsafe impl Send for VoiceController {}

#[cfg(test)]
mod tests {
    use super::*;

    /// Quiet speech must move the meter well past its first bar; silence and
    /// garbage stay at zero, and a loud voice tops out without overflowing.
    #[test]
    fn meter_level_lifts_quiet_speech() {
        assert_eq!(meter_level(0.0), 0.0);
        assert_eq!(meter_level(f32::NAN), 0.0);
        assert_eq!(meter_level(0.001), 0.0); // -60 dBFS: room noise
        let quiet = meter_level(0.005); // about -46 dBFS
        assert!(quiet > 0.2 && quiet < 0.4, "quiet speech at {quiet}");
        let normal = meter_level(0.03); // about -30 dBFS
        assert!(normal > 0.6, "normal speech at {normal}");
        assert_eq!(meter_level(0.5), 1.0);
    }

    // The bug these pin: the old partial path shared a `SincFixedIn` built for
    // 1024-frame chunks, which silently used only the first 1024 frames of
    // whatever it was handed. A ten-second window became 21 ms of audio and
    // decoded to nothing, so "show words as I speak" did nothing on every
    // microphone that does not run at 16 kHz.

    #[test]
    fn a_partial_window_keeps_its_whole_duration_at_48k() {
        // Ten seconds at 48 kHz must come back as ten seconds at 16 kHz, not
        // as the first 1024 input frames.
        let ten_seconds = vec![0.25_f32; 48_000 * 10];
        let out = resample_for_partial(&ten_seconds, 48_000);
        assert_eq!(out.len(), 16_000 * 10);
    }

    #[test]
    fn a_partial_window_at_whisper_rate_is_passed_through_untouched() {
        let audio: Vec<f32> = (0..100).map(|i| i as f32).collect();
        assert_eq!(resample_for_partial(&audio, WHISPER_SAMPLE_RATE), audio);
    }

    #[test]
    fn a_partial_window_keeps_its_signal_rather_than_its_first_frame() {
        // Averaging, not decimation-by-dropping: a ramp stays a ramp.
        let audio: Vec<f32> = (0..48).map(|i| i as f32).collect();
        let out = resample_for_partial(&audio, 48_000);
        assert_eq!(out.len(), 16);
        assert_eq!(out[0], 1.0, "mean of 0,1,2");
        assert_eq!(out[15], 46.0, "mean of 45,46,47");
    }

    #[test]
    fn a_partial_window_survives_rates_that_do_not_divide_evenly() {
        // 44.1 kHz is not a whole multiple of 16 kHz; the window must still
        // come back whole and in range rather than empty or panicking.
        let one_second = vec![0.1_f32; 44_100];
        let out = resample_for_partial(&one_second, 44_100);
        assert_eq!(out.len(), 16_000);
        assert!(out.iter().all(|s| (*s - 0.1).abs() < 1e-6));
    }

    #[test]
    fn a_partial_window_at_a_lower_rate_is_brought_up_not_dropped() {
        let audio: Vec<f32> = (0..8).map(|i| i as f32).collect();
        let out = resample_for_partial(&audio, 8_000);
        assert_eq!(out.len(), 16);
        assert!(out.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn an_empty_or_nonsense_rate_yields_nothing_rather_than_panicking() {
        assert!(resample_for_partial(&[], 48_000).is_empty());
        assert_eq!(resample_for_partial(&[1.0, 2.0], 0), vec![1.0, 2.0]);
        // Fewer input frames than one output frame is worth: no output, no panic.
        assert!(resample_for_partial(&[1.0], 48_000).is_empty());
    }

    #[test]
    fn live_window_keeps_only_the_newest_samples() {
        let mut window = LivePartialWindow::new(5, LIVE_PARTIAL_CADENCE);
        window.push(&[1.0, 2.0, 3.0, 4.0]);
        window.push(&[5.0, 6.0, 7.0]);
        assert_eq!(window.samples(), &[3.0, 4.0, 5.0, 6.0, 7.0][..]);
    }

    #[test]
    fn live_window_at_mic_rate_is_capped_at_ten_seconds() {
        let rate = 16_000usize;
        let mut window = LivePartialWindow::new(
            rate * LIVE_PARTIAL_WINDOW_SECS as usize,
            LIVE_PARTIAL_CADENCE,
        );
        // Thirty seconds of audio in cpal-sized chunks.
        for _ in 0..(30 * rate / 512) {
            window.push(&[0.25; 512]);
        }
        assert_eq!(window.samples().len(), rate * 10);
    }

    #[test]
    fn live_window_never_decodes_an_empty_window() {
        let mut window = LivePartialWindow::new(10, LIVE_PARTIAL_CADENCE);
        assert!(window.take_due(Instant::now()).is_none());
    }

    #[test]
    fn live_window_decodes_at_most_once_per_cadence_and_always_cumulatively() {
        let cadence = Duration::from_millis(600);
        let mut window = LivePartialWindow::new(100, cadence);
        let t0 = Instant::now();

        window.push(&[0.1; 8]);
        assert!(
            window.take_due(t0).is_some(),
            "the first chunk is decoded right away"
        );
        assert!(window.take_due(t0 + Duration::from_millis(100)).is_none());

        window.push(&[0.1; 8]);
        assert!(window.take_due(t0 + Duration::from_millis(599)).is_none());
        let due = window
            .take_due(t0 + cadence)
            .expect("due again once the cadence has elapsed");
        assert_eq!(
            due.len(),
            16,
            "the cumulative window, not only the new chunk"
        );
    }

    #[test]
    fn no_partial_is_built_while_the_setting_is_off_and_one_is_when_on() {
        let gate = PartialGate::default();
        assert!(
            partial_event(&gate, "hello", true).is_none(),
            "off by default: no partial event exists"
        );

        gate.set(true);
        let on = partial_event(&gate, "hello", true).expect("on: a partial is built");
        assert_eq!(on["text"], "hello");
        assert_eq!(on["provisional"], true);

        gate.set(false);
        assert!(partial_event(&gate, "hello", true).is_none());
    }

    /// A live partial shows what is about to be typed, and what is about to
    /// be typed has no thinking sounds in it.
    #[test]
    fn a_live_partial_has_the_thinking_sounds_taken_out() {
        let gate = PartialGate::default();
        gate.set(true);
        let event = partial_event(&gate, "um, so I think", true).expect("a partial is built");
        assert_eq!(event["text"], "so I think");
        // A word with meaning is not a thinking sound, here as anywhere.
        let kept = partial_event(&gate, "so I think", true).expect("a partial is built");
        assert_eq!(kept["text"], "so I think");
        // Nothing said yet but a thinking sound is nothing to show.
        assert!(partial_event(&gate, "um", true).is_none());
    }

    #[test]
    fn the_gate_is_read_live_through_a_clone_held_by_the_audio_thread() {
        let mut controller = VoiceController::new_uninitialized("m.bin", "x".into());
        let held_by_audio_thread = controller.live_partial.clone();

        controller.set_live_partial(true);
        assert!(
            held_by_audio_thread.is_open(),
            "toggle reaches a running session"
        );
        controller.set_live_partial(false);
        assert!(!held_by_audio_thread.is_open());
    }

    /// Pins the link: the setting is consulted at the decision point, and the
    /// event name is used nowhere else, so no new path can emit around it.
    #[test]
    fn partial_results_are_only_emitted_through_the_gate() {
        let src = include_str!("controller.rs");
        let production = src.split("#[cfg(test)]").next().unwrap();
        assert_eq!(
            production
                .matches("voice_transcription::PARTIAL_RESULT")
                .count(),
            1,
            "one emit site for partials"
        );
        let emit = production
            .find("voice_transcription::PARTIAL_RESULT")
            .unwrap();
        let before = &production[..emit];
        let tail = &before[before.len().saturating_sub(400)..];
        assert!(
            tail.contains("partial_event(gate"),
            "the emit is fed by partial_event, which reads the setting"
        );
        assert!(
            production.contains("let live = live_partial.is_open();"),
            "the audio loop reads the setting on every pass"
        );
    }

    #[test]
    fn adopt_carries_live_partial_across_controller_replacement() {
        let mut slot = VoiceController::new_uninitialized("models/a.bin", "loading".into());
        slot.set_live_partial(true);

        // What the plugin does once its background engine load finishes.
        slot.adopt(VoiceController::new_uninitialized(
            "models/b.bin",
            "still loading".into(),
        ));

        assert!(
            slot.live_partial(),
            "the flag applied before the swap survives it"
        );
        assert_eq!(
            slot.model_path, "models/b.bin",
            "everything else is the replacement's"
        );

        let mut off = VoiceController::new_uninitialized("models/a.bin", "loading".into());
        off.adopt(VoiceController::new_uninitialized(
            "models/b.bin",
            "x".into(),
        ));
        assert!(
            !off.live_partial(),
            "a flag that was never on does not turn on"
        );
    }

    // ── Every way a recording ends drops the microphone ──
    //
    // A fake microphone stands in for cpal: a token the audio thread holds the
    // way it holds the real stream, counted by the same guard. "Is the mic
    // still open" is then a number, read the moment the end path returns.

    struct SilentEngine;
    struct SilentSession;

    impl TranscriptionSession for SilentSession {
        fn transcribe_partial(
            &mut self,
            _audio: &[f32],
        ) -> std::result::Result<Option<String>, String> {
            Ok(None)
        }
        fn transcribe_final(&mut self, _audio: &[f32]) -> std::result::Result<String, String> {
            Ok(String::new())
        }
    }

    impl TranscriptionEngine for SilentEngine {
        fn name(&self) -> &'static str {
            "silent"
        }
        fn supports_streaming(&self) -> bool {
            false
        }
        fn is_initialized(&self) -> bool {
            true
        }
        fn create_session(&self) -> std::result::Result<Box<dyn TranscriptionSession>, String> {
            Ok(Box::new(SilentSession))
        }
    }

    type OpenResult = std::result::Result<Box<dyn std::any::Any>, CaptureStartFailure>;

    fn fake_microphone() -> CaptureOpen {
        Box::new(|tx: Sender<Vec<f32>>| -> OpenResult {
            let _ = tx.send(vec![0.0; 1600]);
            Ok(Box::new(tx) as Box<dyn std::any::Any>)
        })
    }

    fn controller() -> VoiceController {
        VoiceController::new_with_engine("test", Arc::new(SilentEngine)).expect("controller")
    }

    fn start_fake<R: Runtime + 'static>(c: &mut VoiceController, app: &AppHandle<R>) {
        c.spawn_audio_worker(
            app,
            fake_microphone(),
            WHISPER_SAMPLE_RATE,
            1,
            Instant::now(),
            None,
        )
        .expect("start");
        let deadline = Instant::now() + Duration::from_secs(5);
        while c.active_capture_handles() != 1 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(c.active_capture_handles(), 1, "the fake microphone opened");
    }

    // ── A recorded clip is heard whole, and the decode path is known ──

    /// Dictate `clip` all at once, release as soon as the microphone is
    /// announced, and return the final text.
    fn dictate_clip(c: &mut VoiceController, clip: Clip) -> String {
        use tauri::Listener;

        let app = tauri::test::mock_app();
        let (started_tx, started_rx) = channel::<()>();
        let started_tx = Mutex::new(started_tx);
        app.listen_any(
            constants::voice_transcription::DICTATION_STARTED,
            move |_| {
                let _ = started_tx.lock().unwrap().send(());
            },
        );
        let (final_tx, final_rx) = channel::<String>();
        let final_tx = Mutex::new(final_tx);
        app.listen_any(constants::voice_transcription::FINAL_RESULT, move |event| {
            let text = serde_json::from_str::<serde_json::Value>(event.payload())
                .ok()
                .and_then(|v| v["text"].as_str().map(str::to_owned))
                .unwrap_or_default();
            let _ = final_tx.lock().unwrap().send(text);
        });

        c.start_dictation_from_clip(app.handle(), clip, Pacing::Instant)
            .expect("start");
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("dictation started");
        assert!(c.stop_dictation().expect("stop"));
        final_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("a final result")
    }

    #[test]
    fn a_clip_stopped_once_started_is_recorded_to_its_last_sample() {
        // Not a whole number of chunks, and every sample distinct, so a lost,
        // repeated or reordered one shows.
        let length = 48_000 * 5 + 123;
        let clip = Clip {
            samples: (0..length).map(|i| i as f32 / length as f32).collect(),
            sample_rate: 48_000,
        };
        let mut c = controller();

        dictate_clip(&mut c, clip.clone());

        let (heard, rate) = c.get_last_processed_audio_buffer().expect("a recording");
        assert_eq!(rate, clip.sample_rate);
        assert_eq!(heard.len(), clip.samples.len());
        assert!(heard == clip.samples, "the samples arrived changed");
    }

    /// An engine whose first session (the one the release decodes with) works,
    /// and whose later ones (the segment worker's) fail when `broken`.
    struct SegmentEngine {
        broken: bool,
        sessions: AtomicUsize,
    }
    struct SegmentSession {
        broken: bool,
    }

    impl TranscriptionSession for SegmentSession {
        fn transcribe_partial(
            &mut self,
            _audio: &[f32],
        ) -> std::result::Result<Option<String>, String> {
            Ok(None)
        }
        fn transcribe_final(&mut self, _audio: &[f32]) -> std::result::Result<String, String> {
            if self.broken {
                return Err("segment decode broke".into());
            }
            Ok("words".into())
        }
    }

    impl TranscriptionEngine for SegmentEngine {
        fn name(&self) -> &'static str {
            "segment"
        }
        fn supports_streaming(&self) -> bool {
            false
        }
        fn is_initialized(&self) -> bool {
            true
        }
        fn create_session(&self) -> std::result::Result<Box<dyn TranscriptionSession>, String> {
            let earlier = self.sessions.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(SegmentSession {
                broken: self.broken && earlier > 0,
            }))
        }
    }

    #[test]
    fn a_failed_segment_decode_is_reported_and_fails_the_score() {
        // Long enough to cut, a real pause, then a tail.
        let mut samples = vec![0.2; 16_000 * 4];
        samples.extend(crate::clip_source::room_noise(1_000, 16_000));
        samples.extend(vec![0.2; 16_000 * 2]);
        let clip = Clip {
            samples,
            sample_rate: 16_000,
        };

        for (broken, text, outcome) in [
            (false, "words words", CommitOutcome::Committed(1)),
            // The whole-recording fallback: good text from a broken path.
            (true, "words", CommitOutcome::FellBack),
        ] {
            let engine = Arc::new(SegmentEngine {
                broken,
                sessions: AtomicUsize::new(0),
            });
            let mut c = VoiceController::new_with_engine("test", engine).expect("controller");

            assert_eq!(dictate_clip(&mut c, clip.clone()), text);
            assert_eq!(c.last_commit_outcome(), Some(outcome));
            let problems = crate::scoring::cut_path_problems(
                "row",
                "clip",
                true,
                c.last_commit_outcome(),
                Some(CommitOutcome::Whole),
            );
            assert_eq!(problems.is_empty(), !broken, "{problems:?}");
        }
    }

    // ── With partials on, the final pass still hears the whole utterance ──
    //
    // The bug: "Show words as I speak" on, and only the first few words were
    // typed or sent. The audio loop took one microphone chunk per pass, and a
    // pass that decoded a partial took about a second, so the loop fell
    // further behind the microphone with every partial. The release then
    // finalised only the audio taken so far (2.9 s of a 24 s hold in the
    // field log). This engine makes a partial decode slow and reports, as
    // its final text, how much audio the final pass was given.

    /// Ten seconds of steady, clearly non-silent audio at 16 kHz, in 10 ms
    /// chunks. Steady so no pause is found and the final pass is one decode.
    const UTTERANCE_CHUNKS: usize = 1_000;
    const CHUNK_SAMPLES: usize = 160;

    struct SlowPartialEngine;
    struct SlowPartialSession;

    impl TranscriptionSession for SlowPartialSession {
        fn transcribe_partial(
            &mut self,
            _audio: &[f32],
        ) -> std::result::Result<Option<String>, String> {
            thread::sleep(Duration::from_millis(300));
            Ok(Some("the first few words".into()))
        }
        fn transcribe_final(&mut self, audio: &[f32]) -> std::result::Result<String, String> {
            Ok(audio.len().to_string())
        }
    }

    impl TranscriptionEngine for SlowPartialEngine {
        fn name(&self) -> &'static str {
            "slow-partial"
        }
        fn supports_streaming(&self) -> bool {
            false
        }
        fn is_initialized(&self) -> bool {
            true
        }
        fn create_session(&self) -> std::result::Result<Box<dyn TranscriptionSession>, String> {
            Ok(Box::new(SlowPartialSession))
        }
    }

    /// A microphone that has delivered the whole utterance by the time it
    /// reports open, so all of it is queued before the loop takes any.
    fn talkative_microphone() -> CaptureOpen {
        Box::new(|tx: Sender<Vec<f32>>| -> OpenResult {
            for _ in 0..UTTERANCE_CHUNKS {
                let _ = tx.send(vec![0.2; CHUNK_SAMPLES]);
            }
            Ok(Box::new(tx) as Box<dyn std::any::Any>)
        })
    }

    #[test]
    fn with_partials_on_the_final_result_is_the_whole_utterance() {
        use tauri::Listener;

        for partials in [true, false] {
            let app = tauri::test::mock_app();
            let (final_tx, final_rx) = channel::<String>();
            let final_tx = Mutex::new(final_tx);
            app.listen_any(constants::voice_transcription::FINAL_RESULT, move |event| {
                let text = serde_json::from_str::<serde_json::Value>(event.payload())
                    .ok()
                    .and_then(|v| v["text"].as_str().map(str::to_owned))
                    .unwrap_or_default();
                let _ = final_tx.lock().unwrap().send(text);
            });

            let mut c = VoiceController::new_with_engine("test", Arc::new(SlowPartialEngine))
                .expect("controller");
            c.set_live_partial(partials);
            c.spawn_audio_worker(
                app.handle(),
                talkative_microphone(),
                WHISPER_SAMPLE_RATE,
                1,
                Instant::now(),
                None,
            )
            .expect("start");
            let deadline = Instant::now() + Duration::from_secs(5);
            while c.active_capture_handles() != 1 && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(c.active_capture_handles(), 1, "the microphone opened");

            // Released at once: before the loop's first pass, or while its
            // first partial decodes. Either way the whole queue is owed.
            assert!(c.stop_dictation().expect("stop"));

            let text = final_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("a final result");
            assert_eq!(
                text,
                (UTTERANCE_CHUNKS * CHUNK_SAMPLES).to_string(),
                "the final pass decoded every sample spoken (partials={partials})"
            );
        }
    }

    // ── The last word is never clipped ──
    //
    // A release lands on the last syllable, so capture runs on for
    // `STOP_TAIL` past it. These fix the three things that can go wrong: the
    // tail audio is not kept, the tail never ends, and the tail makes a tap
    // long enough to decode.

    /// One value while the key is down, another from the moment it comes up,
    /// so a sample says which side of the release it was spoken on. Both are
    /// loud and steady: a pause between them would be cut as a segment
    /// boundary and a near-silent run would not be decoded at all.
    const BEFORE_RELEASE: f32 = 0.2;
    const LAST_WORD: f32 = -0.4;

    /// A microphone that is still delivering when the key comes up, the way a
    /// device is. Paced against a deadline rather than by sleeping a fixed
    /// time, so a stalled thread catches up and the audio delivered in a
    /// window is that window's worth however jittery the machine is - the
    /// property the tail assertions below rest on.
    fn still_talking_microphone(released: Arc<AtomicBool>, rate: u32) -> CaptureOpen {
        Box::new(move |tx: Sender<Vec<f32>>| -> OpenResult {
            let chunk = (rate as usize / 100).max(1); // 10 ms, as a callback does
            let speaker = thread::Builder::new()
                .name("juno-test-still-talking".into())
                .spawn(move || {
                    let mut due = Instant::now();
                    loop {
                        let value = if released.load(Ordering::Relaxed) {
                            LAST_WORD
                        } else {
                            BEFORE_RELEASE
                        };
                        // The audio thread has gone: the recording is over.
                        if tx.send(vec![value; chunk]).is_err() {
                            break;
                        }
                        due += Duration::from_millis(10);
                        thread::sleep(due.saturating_duration_since(Instant::now()));
                    }
                })
                .expect("the speaker thread starts");
            Ok(Box::new(speaker) as Box<dyn std::any::Any>)
        })
    }

    /// Transcribes a recording as the number of samples in it that were
    /// spoken after the release, so "was the last word kept" is a number.
    struct CountsTheLastWord;
    struct CountsTheLastWordSession;

    impl TranscriptionSession for CountsTheLastWordSession {
        fn transcribe_partial(
            &mut self,
            _audio: &[f32],
        ) -> std::result::Result<Option<String>, String> {
            Ok(None)
        }
        fn transcribe_final(&mut self, audio: &[f32]) -> std::result::Result<String, String> {
            Ok(audio
                .iter()
                .filter(|s| **s < LAST_WORD / 2.0)
                .count()
                .to_string())
        }
    }

    impl TranscriptionEngine for CountsTheLastWord {
        fn name(&self) -> &'static str {
            "counts-the-last-word"
        }
        fn supports_streaming(&self) -> bool {
            false
        }
        fn is_initialized(&self) -> bool {
            true
        }
        fn create_session(&self) -> std::result::Result<Box<dyn TranscriptionSession>, String> {
            Ok(Box::new(CountsTheLastWordSession))
        }
    }

    /// Listens for one final result and reports the text.
    fn final_result_of<R: Runtime>(app: &AppHandle<R>) -> std::sync::mpsc::Receiver<String> {
        use tauri::Listener;
        let (tx, rx) = channel::<String>();
        let tx = Mutex::new(tx);
        app.listen_any(constants::voice_transcription::FINAL_RESULT, move |event| {
            let text = serde_json::from_str::<serde_json::Value>(event.payload())
                .ok()
                .and_then(|v| v["text"].as_str().map(str::to_owned))
                .unwrap_or_default();
            if let Ok(tx) = tx.lock() {
                let _ = tx.send(text);
            }
        });
        rx
    }

    /// Waits for the microphone to be open, the way [`start_fake`] does.
    fn wait_for_microphone(c: &VoiceController) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while c.active_capture_handles() != 1 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(c.active_capture_handles(), 1, "the microphone opened");
    }

    #[test]
    fn a_word_still_being_spoken_at_the_release_reaches_the_decoder() {
        // What the person does: lets go as they finish the word, so the end of
        // it is spoken after the key is already up. The microphone here keeps
        // delivering past the release, as a device does, and everything it
        // delivers after it is marked `LAST_WORD`.
        let app = tauri::test::mock_app();
        let final_rx = final_result_of(app.handle());
        let released = Arc::new(AtomicBool::new(false));

        let mut c = VoiceController::new_with_engine("test", Arc::new(CountsTheLastWord))
            .expect("controller");
        c.spawn_audio_worker(
            app.handle(),
            still_talking_microphone(Arc::clone(&released), WHISPER_SAMPLE_RATE),
            WHISPER_SAMPLE_RATE,
            1,
            Instant::now(),
            None,
        )
        .expect("start");
        wait_for_microphone(&c);

        // A sentence's worth first: under `MIN_TRANSCRIBE_MS` nothing is
        // decoded at all and the count would be a measurement of nothing.
        thread::sleep(Duration::from_millis(600));

        // The key comes up mid-word.
        released.store(true, Ordering::Relaxed);
        assert!(c.stop_dictation().expect("stop"));

        let text = final_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("a final result");
        let kept: usize = text.parse().expect("the engine counts what it decoded");

        // 250 ms at 16 kHz is 4,000 samples, and this microphone is paced, so
        // that is roughly what a working tail keeps. Without one, only the
        // chunk or two already in flight when the release was seen could be
        // here: 160 to 320 samples. The bar is 100 ms, well clear of that
        // leak and with room for a loaded machine to miss a few wakeups; the
        // literal "the word ends after the release" case is pinned
        // without a scheduler in `the_tail_ends_on_its_deadline_...`.
        //
        // If this ever flakes, widen the upper bound; do not lower the lower
        // one. Below about 50 ms it stops telling a working tail apart from
        // the chunks that were already in flight, which is the whole test.
        let ms = |n: usize| n * WHISPER_SAMPLE_RATE as usize / 1000;
        assert!(
            kept >= ms(100),
            "the last word was clipped: only {kept} sample(s) spoken after the release were decoded"
        );
        // And it ends: the tail is a deadline, not "until the decode starts".
        assert!(
            kept <= ms(600),
            "capture ran on past the tail: {kept} sample(s) after the release"
        );
    }

    #[test]
    fn the_tail_ends_on_its_deadline_whether_or_not_audio_arrives() {
        // The deadline is the only thing that ends the wait, so both a silent
        // device and a talkative one have to come back on time.
        let engine: Arc<dyn TranscriptionEngine> = Arc::new(SilentEngine);
        for talking in [false, true] {
            let (tx, rx) = channel::<Vec<f32>>();
            let mut raw: Vec<f32> = Vec::new();
            let mut planner = CommitPlanner::new(WHISPER_SAMPLE_RATE);
            let committer = SegmentCommitter::spawn(
                Arc::clone(&engine),
                WHISPER_SAMPLE_RATE,
                resample_for_final,
            );

            // The last word lands 50 ms after the release, inside the tail.
            // That leaves 200 ms of slack before the deadline, so a loaded
            // runner that wakes this thread late still delivers it in time
            // (150 ms left only 100 ms and flaked, LAC-9579).
            let late = thread::Builder::new()
                .name("juno-test-late-word".into())
                .spawn(move || {
                    if talking {
                        thread::sleep(Duration::from_millis(50));
                        let _ = tx.send(vec![LAST_WORD; 160]);
                    }
                    // Held until the tail is over, so a `Disconnected` cannot
                    // be what ends it.
                    thread::sleep(Duration::from_millis(500));
                    drop(tx);
                })
                .expect("the late word thread starts");

            let started = Instant::now();
            let taken = VoiceController::ingest_tail(
                &rx,
                &mut raw,
                &mut planner,
                &committer,
                started + STOP_TAIL,
            );
            let waited = started.elapsed();
            let _ = late.join();

            assert!(
                waited >= STOP_TAIL,
                "the tail returned early ({waited:?}, talking={talking})"
            );
            assert!(
                waited < STOP_TAIL * 3,
                "the tail outlived its deadline ({waited:?}, talking={talking})"
            );
            assert_eq!(taken, usize::from(talking), "talking={talking}");
            assert_eq!(
                raw.len(),
                if talking { 160 } else { 0 },
                "the late word is part of the recording (talking={talking})"
            );
        }
    }

    #[test]
    fn a_device_that_closes_mid_tail_ends_the_tail_rather_than_waiting_it_out() {
        // The other half of `Err(_) => break`. A microphone that is gone is
        // not going to deliver the rest of the word, and the release should
        // not sit on a deadline waiting for audio that cannot come.
        let engine: Arc<dyn TranscriptionEngine> = Arc::new(SilentEngine);
        let (tx, rx) = channel::<Vec<f32>>();
        let mut raw: Vec<f32> = Vec::new();
        let mut planner = CommitPlanner::new(WHISPER_SAMPLE_RATE);
        let committer = SegmentCommitter::spawn(engine, WHISPER_SAMPLE_RATE, resample_for_final);

        // One last chunk, then the device is gone.
        let _ = tx.send(vec![LAST_WORD; 160]);
        drop(tx);

        let started = Instant::now();
        let taken = VoiceController::ingest_tail(
            &rx,
            &mut raw,
            &mut planner,
            &committer,
            started + STOP_TAIL,
        );
        let waited = started.elapsed();

        assert_eq!(
            taken, 1,
            "the chunk already sent is still the person's word"
        );
        assert_eq!(raw.len(), 160);
        assert!(
            waited < STOP_TAIL,
            "the tail waited out a device that had already closed ({waited:?})"
        );
    }

    #[test]
    fn the_tail_cannot_make_a_tap_long_enough_to_transcribe() {
        // The regression the tail could have introduced. A recording under
        // `MIN_TRANSCRIBE_MS` is not decoded, because Whisper answers a
        // fragment with a stock phrase it invented ("Thank you."). Add 250 ms
        // of a quiet room to a 350 ms tap and the pair clears 500 ms, so the
        // test has to be on the audio from while the key was down.
        let app = tauri::test::mock_app();
        let final_rx = final_result_of(app.handle());

        // 350 ms of speech, then a room that keeps being delivered. The
        // speech goes out as one chunk rather than the 10 ms a real callback
        // delivers, so how much of it is in the recording at the release is
        // not a matter of timing: all of it is, and `held_samples` is 350 ms
        // plus however little room noise got in behind it. Under 500 ms with
        // 150 ms to spare, and over it the moment the tail is counted too.
        let tap: CaptureOpen = Box::new(|tx: Sender<Vec<f32>>| -> OpenResult {
            let held = (WHISPER_SAMPLE_RATE as usize / 1000) * 350;
            let _ = tx.send(vec![BEFORE_RELEASE; held]);
            let speaker = thread::Builder::new()
                .name("juno-test-quiet-room".into())
                .spawn(move || {
                    let noise = clip_source::room_noise(10, WHISPER_SAMPLE_RATE);
                    let mut due = Instant::now();
                    loop {
                        if tx.send(noise.clone()).is_err() {
                            break;
                        }
                        due += Duration::from_millis(10);
                        thread::sleep(due.saturating_duration_since(Instant::now()));
                    }
                })
                .expect("the quiet room thread starts");
            Ok(Box::new(speaker) as Box<dyn std::any::Any>)
        });

        let mut c = VoiceController::new_with_engine("test", Arc::new(CountsTheLastWord))
            .expect("controller");
        // The start paths record this; `spawn_audio_worker` does not, and
        // reading the recording back needs it.
        c.set_recording_rate(WHISPER_SAMPLE_RATE);
        c.spawn_audio_worker(
            app.handle(),
            tap,
            WHISPER_SAMPLE_RATE,
            1,
            Instant::now(),
            None,
        )
        .expect("start");
        wait_for_microphone(&c);
        assert!(c.stop_dictation().expect("stop"));

        let text = final_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("a final result is still owed, even for a tap");
        assert_eq!(
            text, "",
            "a 350 ms tap was decoded because the tail padded it out"
        );

        // The tail did run: the recording is longer than the tap was, so the
        // assertion above is about which length the guard reads and not about
        // a tail that never happened.
        let (heard, _) = c.get_last_processed_audio_buffer().expect("a recording");
        let held = (WHISPER_SAMPLE_RATE as usize / 1000) * 350;
        assert!(
            heard.len() > held,
            "no tail audio was captured, so this proves nothing: {} samples",
            heard.len()
        );
    }

    #[test]
    fn send_leaves_no_microphone_open() {
        let app = tauri::test::mock_app();
        let mut c = controller();
        start_fake(&mut c, app.handle());
        assert!(c.stop_dictation().expect("stop"));
        assert_eq!(c.active_capture_handles(), 0);
        assert!(!c.is_dictating());
    }

    #[test]
    fn cancel_leaves_no_microphone_open() {
        let app = tauri::test::mock_app();
        let mut c = controller();
        start_fake(&mut c, app.handle());
        assert!(c.cancel_dictation().expect("cancel"));
        assert_eq!(c.active_capture_handles(), 0);
        // A second end (X after Send, Escape after X) is harmless.
        assert!(!c.cancel_dictation().expect("cancel again"));
        assert!(!c.stop_dictation().expect("stop after cancel"));
        assert_eq!(c.active_capture_handles(), 0);
    }

    #[test]
    fn dropping_the_controller_leaves_no_microphone_open() {
        let app = tauri::test::mock_app();
        let mut c = controller();
        start_fake(&mut c, app.handle());
        let live = Arc::clone(&c.live_captures);
        drop(c);
        assert_eq!(live.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_microphone_that_never_opened_counts_nothing_and_ends_cleanly() {
        let app = tauri::test::mock_app();
        let mut c = controller();
        c.spawn_audio_worker(
            app.handle(),
            Box::new(|_tx: Sender<Vec<f32>>| -> OpenResult {
                Err(CaptureStartFailure::NoInputDevice)
            }),
            WHISPER_SAMPLE_RATE,
            1,
            Instant::now(),
            None,
        )
        .expect("start");
        assert!(c.cancel_dictation().is_ok());
        assert_eq!(c.active_capture_handles(), 0);
        assert!(!c.is_dictating());
    }

    /// The stuck-mic bug. The plugin's stop and cancel used to `try_lock` and
    /// return `Ok(false)` while anything else held the controller; the caller
    /// took that as done and the microphone stayed open with no session left
    /// to own it. The shared end path now waits, for both verbs.
    #[test]
    fn ending_while_the_controller_is_busy_still_closes_the_microphone() {
        for discard in [true, false] {
            let app = tauri::test::mock_app();
            let mut c = controller();
            start_fake(&mut c, app.handle());
            let live = Arc::clone(&c.live_captures);
            let shared = Arc::new(Mutex::new(c));

            let (held_tx, held_rx) = channel::<()>();
            let holder = {
                let shared = Arc::clone(&shared);
                thread::spawn(move || {
                    let _guard = shared.lock().unwrap();
                    held_tx.send(()).unwrap();
                    thread::sleep(Duration::from_millis(150));
                })
            };
            held_rx.recv().unwrap();

            let ended = end_dictation_waiting(&shared, discard).expect("end");
            assert!(
                ended,
                "the end waited for the controller instead of giving up"
            );
            assert_eq!(
                live.load(Ordering::SeqCst),
                0,
                "no capture handle survives the end path (discard={discard})"
            );
            holder.join().unwrap();
        }
    }

    // ── The device itself is stopped, in every order a quick press can take ──
    //
    // The tests above count the guard that owns the stream. On macOS that was
    // not the same as the microphone: cpal's stream survived its own drop, so
    // the count said zero while the orange indicator stayed up. These use a
    // fake device that, like cpal's, keeps running when merely dropped, and
    // assert on the device and on a count of open inputs, for a stop and a
    // cancel, at each point the release can land.

    use crate::devices::fake_input;

    /// Blocks the audio thread's first call into the engine (its name, read
    /// as the thread starts) until released, so an end can be queued before
    /// the thread reaches the microphone. The microphone now opens before the
    /// session is created, so `create_session` is too late to hold it.
    struct GatedEngine {
        go: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }

    impl TranscriptionEngine for GatedEngine {
        fn name(&self) -> &'static str {
            if let Some(go) = self.go.lock().unwrap().take() {
                let _ = go.recv_timeout(Duration::from_secs(5));
            }
            "gated"
        }
        fn supports_streaming(&self) -> bool {
            false
        }
        fn is_initialized(&self) -> bool {
            true
        }
        fn create_session(&self) -> std::result::Result<Box<dyn TranscriptionSession>, String> {
            Ok(Box::new(SilentSession))
        }
    }

    struct FakeDevice {
        open: Arc<AtomicUsize>,
        running: Arc<AtomicBool>,
        ever_opened: Arc<AtomicBool>,
    }

    impl FakeDevice {
        fn new() -> Self {
            Self {
                open: Arc::new(AtomicUsize::new(0)),
                running: Arc::new(AtomicBool::new(false)),
                ever_opened: Arc::new(AtomicBool::new(false)),
            }
        }

        /// Opens the fake device. With `entered`, says so and then waits for
        /// `go` before finishing, to hold the audio thread mid-open.
        fn microphone(
            &self,
            entered: Option<Sender<()>>,
            go: Option<std::sync::mpsc::Receiver<()>>,
        ) -> CaptureOpen {
            let open = Arc::clone(&self.open);
            let running = Arc::clone(&self.running);
            let ever_opened = Arc::clone(&self.ever_opened);
            Box::new(move |tx: Sender<Vec<f32>>| -> OpenResult {
                ever_opened.store(true, Ordering::SeqCst);
                let input = fake_input::start(&open, &running);
                if let Some(entered) = entered {
                    let _ = entered.send(());
                }
                if let Some(go) = go {
                    let _ = go.recv_timeout(Duration::from_secs(5));
                }
                let _ = tx.send(vec![0.0; 1600]);
                Ok(Box::new((input, tx)) as Box<dyn std::any::Any>)
            })
        }

        fn assert_closed(&self, c: &VoiceController, case: &str) {
            assert_eq!(
                self.open.load(Ordering::SeqCst),
                0,
                "{case}: an input stream is still open"
            );
            assert!(
                !self.running.load(Ordering::SeqCst),
                "{case}: the device is still running (orange indicator)"
            );
            assert_eq!(c.active_capture_handles(), 0, "{case}: capture handle");
            assert!(!c.is_dictating(), "{case}: still dictating");
        }
    }

    fn end(c: &mut VoiceController, discard: bool) -> bool {
        if discard {
            c.cancel_dictation().expect("cancel")
        } else {
            c.stop_dictation().expect("stop")
        }
    }

    /// Held long enough to open, then let go.
    #[test]
    fn an_end_after_the_microphone_opened_stops_the_device() {
        for discard in [true, false] {
            let app = tauri::test::mock_app();
            let device = FakeDevice::new();
            let mut c = controller();
            c.spawn_audio_worker(
                app.handle(),
                device.microphone(None, None),
                16000,
                1,
                Instant::now(),
                None,
            )
            .expect("start");
            let deadline = Instant::now() + Duration::from_secs(5);
            while device.open.load(Ordering::SeqCst) != 1 && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(device.open.load(Ordering::SeqCst), 1, "it opened");
            assert!(end(&mut c, discard));
            device.assert_closed(&c, &format!("after open, discard={discard}"));
        }
    }

    /// Let go while the device was still opening.
    #[test]
    fn an_end_while_the_microphone_is_opening_stops_the_device() {
        for discard in [true, false] {
            let app = tauri::test::mock_app();
            let device = FakeDevice::new();
            let (entered_tx, entered_rx) = channel::<()>();
            let (go_tx, go_rx) = channel::<()>();
            let mut c = controller();
            c.spawn_audio_worker(
                app.handle(),
                device.microphone(Some(entered_tx), Some(go_rx)),
                16000,
                1,
                Instant::now(),
                None,
            )
            .expect("start");
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("the audio thread reached the device");
            let releaser = thread::spawn(move || {
                thread::sleep(Duration::from_millis(50));
                let _ = go_tx.send(());
            });
            assert!(end(&mut c, discard));
            releaser.join().unwrap();
            device.assert_closed(&c, &format!("mid-open, discard={discard}"));
        }
    }

    /// Let go before the audio thread reached the device at all: it must not
    /// be opened, not even for a moment.
    #[test]
    fn an_end_before_the_microphone_is_reached_never_opens_it() {
        for discard in [true, false] {
            let app = tauri::test::mock_app();
            let device = FakeDevice::new();
            let (go_tx, go_rx) = channel::<()>();
            let engine = Arc::new(GatedEngine {
                go: Mutex::new(None),
            });
            let mut c =
                VoiceController::new_with_engine("test", engine.clone()).expect("controller");
            // Armed only now, so nothing the constructor asks the engine can
            // spend the gate meant for the audio thread.
            *engine.go.lock().unwrap() = Some(go_rx);
            c.spawn_audio_worker(
                app.handle(),
                device.microphone(None, None),
                16000,
                1,
                Instant::now(),
                None,
            )
            .expect("start");
            let releaser = thread::spawn(move || {
                thread::sleep(Duration::from_millis(50));
                let _ = go_tx.send(());
            });
            assert!(end(&mut c, discard));
            releaser.join().unwrap();
            device.assert_closed(&c, &format!("before open, discard={discard}"));
            assert!(
                !device.ever_opened.load(Ordering::SeqCst),
                "an end that was already waiting opened the microphone (discard={discard})"
            );
        }
    }

    // ── "Started" means the microphone is running ──
    //
    // The pill, the tray and the start cue all follow the started events, so
    // they must come from the audio thread after the device opened, once, and
    // never for a capture that failed to open.

    fn wait_until(done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn started_is_announced_once_the_microphone_is_running() {
        use tauri::Listener;
        let app = tauri::test::mock_app();
        let device = FakeDevice::new();
        let announced: Arc<Mutex<Vec<(&'static str, bool)>>> = Arc::new(Mutex::new(Vec::new()));
        for event in [
            constants::voice_transcription::DICTATION_STARTED,
            constants::plugin::VOICE_TRANSCRIPTION_DICTATION_STARTED,
        ] {
            let seen = Arc::clone(&announced);
            let running = Arc::clone(&device.running);
            app.handle().listen(event, move |_| {
                seen.lock()
                    .unwrap()
                    .push((event, running.load(Ordering::SeqCst)));
            });
        }

        let mut c = controller();
        c.spawn_audio_worker(
            app.handle(),
            device.microphone(None, None),
            16000,
            1,
            Instant::now(),
            None,
        )
        .expect("start");
        wait_until(|| announced.lock().unwrap().len() == 2);
        assert!(c.stop_dictation().expect("stop"));

        let announced = announced.lock().unwrap();
        assert_eq!(announced.len(), 2, "each started event once: {announced:?}");
        assert!(
            announced.iter().all(|(_, running)| *running),
            "announced before the microphone was running: {announced:?}"
        );
    }

    #[test]
    fn a_microphone_that_fails_to_open_is_never_announced() {
        use tauri::Listener;
        let app = tauri::test::mock_app();
        let started = Arc::new(AtomicUsize::new(0));
        let stopped = Arc::new(AtomicUsize::new(0));
        for event in [
            constants::voice_transcription::DICTATION_STARTED,
            constants::plugin::VOICE_TRANSCRIPTION_DICTATION_STARTED,
        ] {
            let started = Arc::clone(&started);
            app.handle().listen(event, move |_| {
                started.fetch_add(1, Ordering::SeqCst);
            });
        }
        {
            let stopped = Arc::clone(&stopped);
            app.handle().listen(
                constants::voice_transcription::DICTATION_STOPPED,
                move |_| {
                    stopped.fetch_add(1, Ordering::SeqCst);
                },
            );
        }

        let mut c = controller();
        c.spawn_audio_worker(
            app.handle(),
            Box::new(|_tx: Sender<Vec<f32>>| -> OpenResult {
                Err(CaptureStartFailure::NoInputDevice)
            }),
            WHISPER_SAMPLE_RATE,
            1,
            Instant::now(),
            None,
        )
        .expect("start");
        wait_until(|| stopped.load(Ordering::SeqCst) > 0);
        assert!(c.cancel_dictation().is_ok());
        assert!(stopped.load(Ordering::SeqCst) > 0, "the failure unwound");
        assert_eq!(started.load(Ordering::SeqCst), 0, "a failed open announced");
    }

    /// The end waited on a busy controller (#687, #694), with the real
    /// device check this time.
    #[test]
    fn an_end_behind_a_busy_controller_stops_the_device() {
        for discard in [true, false] {
            let app = tauri::test::mock_app();
            let device = FakeDevice::new();
            let mut c = controller();
            c.spawn_audio_worker(
                app.handle(),
                device.microphone(None, None),
                16000,
                1,
                Instant::now(),
                None,
            )
            .expect("start");
            let deadline = Instant::now() + Duration::from_secs(5);
            while device.open.load(Ordering::SeqCst) != 1 && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            let shared = Arc::new(Mutex::new(c));
            let (held_tx, held_rx) = channel::<()>();
            let holder = {
                let shared = Arc::clone(&shared);
                thread::spawn(move || {
                    let _guard = shared.lock().unwrap();
                    held_tx.send(()).unwrap();
                    thread::sleep(Duration::from_millis(100));
                })
            };
            held_rx.recv().unwrap();
            assert!(end_dictation_waiting(&shared, discard).expect("end"));
            holder.join().unwrap();
            let c = shared.lock().unwrap();
            device.assert_closed(&c, &format!("busy controller, discard={discard}"));
        }
    }

    /// The release path's wiring of the tail skip (LAC-10093): a real
    /// planner finds the cut, a real committer decodes the segment, and
    /// `final_transcript` decides about the tail. The skip is what makes
    /// padding short decodes safe, so if it comes unwired the invented
    /// "Thank you." comes back.
    mod final_transcript_tail {
        use crate::controller::VoiceController;
        use crate::streaming_commit::tests::{
            breath, cat, feed, identity, speech, FakeEngine, FakeSession, Log, RATE,
        };
        use crate::streaming_commit::{
            is_near_silent, join_segments, CommitPlanner, SegmentCommitter,
        };
        use std::sync::{Arc, Mutex};

        struct Released {
            text: String,
            decodes: usize,
            tail_samples: usize,
        }

        fn release(audio: &[f32]) -> Released {
            let log = Arc::new(Log::default());
            let committer =
                SegmentCommitter::spawn(Arc::new(FakeEngine(Arc::clone(&log))), RATE, identity);
            let mut planner = CommitPlanner::new(RATE);
            for range in feed(&mut planner, audio, 160) {
                committer.submit(audio[range].to_vec());
            }
            let committed = planner.committed_samples();
            assert!(committed > 0, "the pause was cut");
            let mut session = FakeSession(Arc::clone(&log));
            let text = VoiceController::final_transcript(
                &mut session,
                audio,
                RATE,
                Some(committer),
                committed,
                planner.last_cut_threshold(),
                &Mutex::new(None),
            )
            .expect("transcribed");
            let decodes = log.calls.lock().unwrap().len();
            Released {
                text,
                decodes,
                tail_samples: audio.len() - committed,
            }
        }

        #[test]
        fn a_pause_level_tail_is_never_decoded_and_the_segments_come_back() {
            let audio = cat(&[speech(4_000, RATE), breath(800, RATE)]);
            let r = release(&audio);
            assert!(
                !is_near_silent(&audio[audio.len() - r.tail_samples..], RATE),
                "the silence gate alone would have decoded this tail"
            );
            assert_eq!(r.decodes, 1, "only the committed segment was decoded");
            assert_eq!(r.text, "seg0.");
        }

        #[test]
        fn a_speech_level_tail_is_decoded() {
            let audio = cat(&[
                speech(4_000, RATE),
                breath(500, RATE),
                speech(300, RATE),
                breath(250, RATE),
            ]);
            let r = release(&audio);
            assert_eq!(r.decodes, 2, "the segment, then the tail");
            assert_eq!(r.text, join_segments(&["seg0.", "seg1."]));
        }

        #[test]
        fn a_pause_level_tail_past_the_decoder_floor_is_still_decoded() {
            // A tail this long was decoded before LAC-10093, so a quiet last
            // word in it must still be.
            let audio = cat(&[speech(4_000, RATE), breath(1_500, RATE)]);
            let r = release(&audio);
            assert!(r.tail_samples >= crate::engine_whisper::MIN_FINAL_SAMPLES);
            assert_eq!(r.decodes, 2, "the segment, then the tail");
        }
    }
}
