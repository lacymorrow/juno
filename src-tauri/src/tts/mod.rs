pub mod account_keys;
pub mod elevenlabs;
pub mod kokoro;
mod kokoro_recovery;
pub mod no_voice;
pub mod pcm_player;
pub mod prerender;
pub mod rate;
#[cfg(target_os = "macos")]
mod rendered;
pub mod replicate;
pub mod speech_level;
pub mod supertonic;
pub mod system;
pub mod voices;

use crate::state::AppState;
use regex::Regex;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use tauri::{AppHandle, Manager, State};
use tokio::sync::Mutex;
use tracing::{debug, error, info, warn};

// Global flags for TTS coordination
static TTS_STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
static TTS_PLAYING: AtomicBool = AtomicBool::new(false);
/// Unix millis when playback last stopped; 0 until Juno has spoken (LAC-9596).
static TTS_LAST_ENDED_MS: AtomicU64 = AtomicU64::new(0);

/// How long after Juno stops speaking an overheard "send it" still counts as
/// her own voice (room reverb, transcriber lag), not the person's.
///
/// Capture unmutes the instant playback ends, so tail audio is captured at
/// about end+0.3s, but a pause-split fragment can be delivered 2.5s or more
/// later (LAC-6492). The window is tested at delivery, so it has to outlast
/// that lag.
pub const POST_SPEECH_ECHO_WINDOW: std::time::Duration = std::time::Duration::from_millis(4000);

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_else(|_| std::time::Duration::from_secs(0))
        .as_millis() as u64
}

/// Pure rule behind [`heard_own_voice_recently`].
fn within_echo_window(
    playing: bool,
    queued: bool,
    last_end_ms: u64,
    now_ms: u64,
    window_ms: u64,
) -> bool {
    // `playing` drops between chunks while the next one renders, so a queued
    // chunk counts as speaking too.
    playing || queued || (last_end_ms != 0 && now_ms.saturating_sub(last_end_ms) < window_ms)
}

/// True while Juno speaks and for a short tail afterwards. An ambient
/// transcript in this span may be her own read-aloud body, so it must never
/// approve a send (LAC-9596).
pub fn heard_own_voice_recently() -> bool {
    within_echo_window(
        is_tts_playing(),
        with_queue(|queue| queue.is_busy()),
        TTS_LAST_ENDED_MS.load(Ordering::SeqCst),
        now_unix_ms(),
        POST_SPEECH_ECHO_WINDOW.as_millis() as u64,
    )
}

// Global mutex for preventing concurrent TTS operations
static TTS_MUTEX: Mutex<()> = Mutex::const_new(());

/// What a turn has left to say, in order.
///
/// A reply is spoken a sentence at a time (see `agent::tts_tags`), so a second
/// chunk usually arrives while the first is still playing. `invoke_tts` drops a
/// request that arrives mid-speech, which is right for a greeting or an
/// approval prompt and wrong for sentence two of an answer. Chunks from a turn
/// go through this queue instead: one worker drains it in order, holding the
/// speaking state (echo guard, Escape key) for the whole run so there is no
/// unmute and re-mute between sentences.
///
/// Pure bookkeeping, so the ordering and cancel rules are unit-tested without
/// an audio device.
#[derive(Debug)]
struct SpeechQueue {
    items: VecDeque<String>,
    /// A worker owns the queue and will keep popping until it is empty.
    running: bool,
    /// Bumped by every stop and every new turn. A chunk is only ever queued
    /// under the generation it was produced in.
    generation: u64,
    /// False from a stop until the next turn begins. A cancelled turn keeps
    /// streaming for a moment; its sentences must never reach the speaker.
    turn_open: bool,
}

impl Default for SpeechQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl SpeechQueue {
    const fn new() -> Self {
        Self {
            items: VecDeque::new(),
            running: false,
            generation: 0,
            turn_open: true,
        }
    }

    /// Add a chunk of the current turn's reply. `None` when the turn was
    /// stopped: the chunk is from a cancelled turn and is dropped.
    fn push_turn(&mut self, text: String) -> Option<bool> {
        if !self.turn_open {
            return None;
        }
        Some(self.push(text))
    }

    /// Escape or any stop: drop what is queued and refuse the rest of the
    /// turn that was running.
    fn stop(&mut self) -> u64 {
        self.items.clear();
        self.generation += 1;
        self.turn_open = false;
        self.generation
    }

    /// A new turn: drop what is left of the last one and accept chunks again.
    fn begin_turn(&mut self) -> u64 {
        self.items.clear();
        self.generation += 1;
        self.turn_open = true;
        self.generation
    }

    /// Add a chunk. True when the caller must start the worker.
    fn push(&mut self, text: String) -> bool {
        self.items.push_back(text);
        if self.running {
            false
        } else {
            self.running = true;
            true
        }
    }

    /// The worker's next chunk. An empty queue ends the worker's run, in the
    /// same step, so a chunk pushed a moment later starts a new worker rather
    /// than waiting on one that has already decided to leave.
    fn pop_or_finish(&mut self) -> Option<String> {
        let next = self.items.pop_front();
        if next.is_none() {
            self.running = false;
        }
        next
    }

    /// The next chunk, if one is already waiting. Does not end the run.
    fn try_pop(&mut self) -> Option<String> {
        self.items.pop_front()
    }

    /// Drop everything and release the worker slot (the worker is leaving).
    fn abandon(&mut self) {
        self.items.clear();
        self.running = false;
    }

    fn is_busy(&self) -> bool {
        self.running
    }
}

static SPEECH_QUEUE: StdMutex<SpeechQueue> = StdMutex::new(SpeechQueue::new());

/// Woken each time playback ends.
static SPEECH_ENDED: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Woken on every push, so the worker can start rendering the next chunk while
/// the current one is still playing.
static SPEECH_NOTIFY: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Run `f` on the queue. A poisoned lock still holds a usable queue.
fn with_queue<R>(f: impl FnOnce(&mut SpeechQueue) -> R) -> R {
    match SPEECH_QUEUE.lock() {
        Ok(mut queue) => f(&mut queue),
        Err(poisoned) => f(&mut poisoned.into_inner()),
    }
}

/// True when a status string came back instead of audio. Base64 has no
/// underscore, so the `TTS_` prefix cannot be audio.
///
/// `renders_ahead` treats any `Ok` that is not a status as audio, so a new status
/// string must start with `TTS_` and be added to `statuses_are_told_apart_from_audio`.
fn is_status_result(result: &str) -> bool {
    result.starts_with("TTS_")
}

/// The processes playing Juno's speech, and whether she is being held silent.
///
/// # Juno does not talk into an open microphone
///
/// The echo guard (#567) mutes only the wake-phrase engine while Juno speaks.
/// A dictation or a spoken query records through a different capture, which
/// nothing muted, so dictating while Juno was answering typed her own words
/// into the person's document. While a voice session is open her playback is
/// held: every player is stopped with `SIGSTOP`, a player spawned meanwhile is
/// stopped the moment it registers, and `SIGCONT` resumes all of them, mid
/// word, when the session ends. Nothing is lost and nothing is re-rendered.
///
/// Pausing beats acoustic echo cancellation here because every player is a
/// child process Juno owns: no audio-unit rewrite, no change to capture
/// quality, and the cost is one signal per player. What it cannot stop is
/// audio already inside the output buffer when the signal lands (tens of
/// milliseconds), which is still well inside the time the microphone takes
/// to open after the key goes down.
///
/// The hold is only ever changed under this lock, together with the pid
/// list, so a player cannot register between "held" and "stop everything"
/// and slip through, nor be stopped after the release that should free it.
#[derive(Debug, Default)]
struct AudioProcesses {
    pids: Vec<u32>,
    /// When the hold began, while Juno is being held silent.
    held_since: Option<std::time::Instant>,
}

/// A hold older than this is a leak, not a dictation: some session ended
/// without releasing it. Every real session is far shorter (a held key is
/// force-stopped at 30 seconds), and a Juno that never speaks again is a
/// worse failure than one that talks over a very long dictation.
const STALE_HOLD: std::time::Duration = std::time::Duration::from_secs(300);

impl AudioProcesses {
    const fn new() -> Self {
        Self {
            pids: Vec::new(),
            held_since: None,
        }
    }

    /// A player started. `true`: stop it now, Juno is being held silent.
    fn register(&mut self, pid: u32) -> bool {
        self.pids.push(pid);
        self.held_since.is_some()
    }

    fn unregister(&mut self, pid: u32) {
        self.pids.retain(|&p| p != pid);
    }

    /// Hold Juno silent. Returns the players to stop; empty when already held.
    fn hold(&mut self, now: std::time::Instant) -> Vec<u32> {
        if self.held_since.is_some() {
            return Vec::new();
        }
        self.held_since = Some(now);
        self.pids.clone()
    }

    /// Let her speak again. Returns the players to resume; empty when she was
    /// not held.
    fn release(&mut self) -> Vec<u32> {
        if self.held_since.take().is_none() {
            return Vec::new();
        }
        self.pids.clone()
    }

    /// Release a hold that has outlived any real session. Returns the players
    /// to resume, as [`AudioProcesses::release`] does.
    fn release_if_stale(&mut self, now: std::time::Instant) -> Vec<u32> {
        match self.held_since {
            Some(since) if now.saturating_duration_since(since) >= STALE_HOLD => self.release(),
            _ => Vec::new(),
        }
    }
}

// Global registry of PIDs for Juno-spawned audio processes (not system-wide killall)
static JUNO_AUDIO: StdMutex<AudioProcesses> = StdMutex::new(AudioProcesses::new());

fn audio_processes() -> std::sync::MutexGuard<'static, AudioProcesses> {
    JUNO_AUDIO
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The hold, readable without the lock. Audio played inside Juno (the
/// greeting through `pcm_player`) has no process to `SIGSTOP`; its audio callback
/// reads this instead, plays silence while it is set and resumes from the same
/// sample when it clears. Written only under `JUNO_AUDIO`, next to
/// `held_since`.
static HELD_SILENT: AtomicBool = AtomicBool::new(false);

fn sync_held(processes: &AudioProcesses) {
    HELD_SILENT.store(processes.held_since.is_some(), Ordering::SeqCst);
}

/// True while a microphone is open and Juno must not be heard.
pub(crate) fn is_held_silent() -> bool {
    HELD_SILENT.load(Ordering::SeqCst)
}

/// In-process playback started: the same stale-hold check a spawned player
/// gets in [`register_audio_pid`], so a leaked hold cannot silence it for good.
pub(crate) fn release_stale_hold() {
    let mut processes = audio_processes();
    let stale = processes.release_if_stale(std::time::Instant::now());
    sync_held(&processes);
    if !stale.is_empty() {
        warn!("[TTS] A capture hold outlived its session; letting Juno speak again");
        #[cfg(unix)]
        signal_players(&stale, libc::SIGCONT);
    }
}

/// Send `signal` to each of Juno's players. Unix only; a no-op elsewhere.
fn signal_players(pids: &[u32], signal: i32) {
    #[cfg(unix)]
    for &pid in pids {
        // SAFETY: plain syscall on a pid Juno spawned; failure (ESRCH, the
        // player already exited) is harmless and only logged.
        let result = unsafe { libc::kill(pid as libc::pid_t, signal) };
        if result != 0 {
            debug!(
                "[TTS] kill({}, {}) failed: {}",
                pid,
                signal,
                std::io::Error::last_os_error()
            );
        }
    }
    #[cfg(not(unix))]
    let _ = (pids, signal);
}

/// Every process that plays Juno's speech (`afplay`, `aplay`, `say`) passes
/// through here the moment it is spawned, which makes it the one place that
/// knows audio has started.
pub(crate) fn register_audio_pid(pid: u32) {
    crate::turn_timing::mark(crate::turn_timing::Stage::FirstAudio);
    let mut processes = audio_processes();
    let stale = processes.release_if_stale(std::time::Instant::now());
    sync_held(&processes);
    if !stale.is_empty() {
        warn!("[TTS] A capture hold outlived its session; letting Juno speak again");
        #[cfg(unix)]
        signal_players(&stale, libc::SIGCONT);
    }
    if processes.register(pid) {
        #[cfg(unix)]
        signal_players(&[pid], libc::SIGSTOP);
    }
}

pub(crate) fn unregister_audio_pid(pid: u32) {
    audio_processes().unregister(pid);
}

/// A microphone opened for a voice session: hold Juno silent until it closes.
/// Idempotent. Paired with [`release_after_capture`] by the voice session
/// registry, so every way a session ends releases it.
pub fn hold_for_capture() {
    let mut processes = audio_processes();
    let pids = processes.hold(std::time::Instant::now());
    sync_held(&processes);
    if !pids.is_empty() {
        info!(
            "[TTS] Holding {} player(s) while the microphone is open",
            pids.len()
        );
    }
    #[cfg(unix)]
    signal_players(&pids, libc::SIGSTOP);
}

/// The voice session ended: Juno carries on from where she stopped.
/// Idempotent.
pub fn release_after_capture() {
    let mut processes = audio_processes();
    let pids = processes.release();
    sync_held(&processes);
    if !pids.is_empty() {
        info!("[TTS] Resuming {} held player(s)", pids.len());
    }
    #[cfg(unix)]
    signal_players(&pids, libc::SIGCONT);
}

// Structure to track audio playback completion with error propagation
#[derive(Debug)]
struct AudioPlaybackHandle {
    completion_notify: Arc<tokio::sync::Notify>,
    error_notify: Arc<tokio::sync::Notify>,
    playback_error: Arc<Mutex<Option<String>>>,
    start_time: std::time::Instant,
    #[allow(dead_code)] // May be used for future playback status checking
    playback_started: Arc<AtomicBool>,
    // Keep the spawn handle alive to prevent task cancellation
    _task_handle: tauri::async_runtime::JoinHandle<()>,
}

impl AudioPlaybackHandle {
    async fn wait_for_completion(&self) -> Result<(), String> {
        // Wait for either completion or error notification from the background task
        tokio::select! {
            _ = self.completion_notify.notified() => {
                // Check if there was an error even after completion
                if let Some(error) = self.playback_error.lock().await.as_ref() {
                    return Err(error.clone());
                }
            }
            _ = self.error_notify.notified() => {
                // Error occurred, propagate it
                if let Some(error) = self.playback_error.lock().await.as_ref() {
                    return Err(error.clone());
                } else {
                    return Err("Unknown audio playback error occurred".to_string());
                }
            }
        }

        let elapsed = self.start_time.elapsed();
        // OPTIMIZATION: Use event-driven completion instead of hardcoded minimum duration
        // Only add minimal delay if audio completed suspiciously fast (< 50ms)
        if elapsed < std::time::Duration::from_millis(50) {
            let safety_delay = std::time::Duration::from_millis(25);
            info!(
                "Audio completed very quickly ({}ms), adding safety delay of {}ms",
                elapsed.as_millis(),
                safety_delay.as_millis()
            );
            tokio::time::sleep(safety_delay).await;
        }

        info!(
            "Audio playback completion confirmed after {}ms",
            elapsed.as_millis()
        );
        Ok(())
    }
}

/// Minimal TTS filtering: remove explicit TTS tags and normalize whitespace only.
/// The AI is expected to produce speakable text; avoid deterministic content stripping here.
pub fn filter_tts_content(text: &str) -> String {
    debug!("[TTS Filter] Original text length: {} chars", text.len());

    let mut filtered_text = text.to_string();

    // Remove only TTS tags (if present); do not strip other content
    filtered_text = match Regex::new(r"</?TTS>") {
        Ok(regex) => regex.replace_all(&filtered_text, "").to_string(),
        Err(e) => {
            warn!("Failed to compile regex '</?TTS>': {}", e);
            filtered_text
        }
    };

    // // 4. Remove function calls and method chaining (e.g., getData(), object.method())
    // let function_call_regex = Regex::new(r"\w+\([^)]*\)").unwrap();
    // filtered_text = function_call_regex.replace_all(&filtered_text, " ").to_string();

    // // 5. Remove property access patterns (e.g., object.property, config.server.port)
    // let property_access_regex = Regex::new(r"\w+\.\w+(\.\w+)*").unwrap();
    // filtered_text = property_access_regex.replace_all(&filtered_text, " ").to_string();

    // // 6. Remove URLs and file paths
    // let url_regex = Regex::new(r"https?://[^\s]+").unwrap();
    // filtered_text = url_regex.replace_all(&filtered_text, " ").to_string();
    // let path_regex = Regex::new(r"[/~][^\s]+").unwrap();
    // filtered_text = path_regex.replace_all(&filtered_text, " ").to_string();

    // // 7. Remove programming keywords and operators
    // let programming_regex = Regex::new(r"\b(const|let|var|if|else|function|return|class|import|export|from|async|await|try|catch|throw|new|this|super|extends|implements|interface|type|enum|namespace|module|public|private|protected|static|abstract|override|readonly|keyof|typeof|instanceof|in|of|for|while|do|switch|case|default|break|continue|finally|with|debugger|delete|void|yield|get|set)\b").unwrap();
    // filtered_text = programming_regex.replace_all(&filtered_text, " ").to_string();

    // // 8. Remove variable assignments and declarations
    // let assignment_regex = Regex::new(r"\w+\s*[=:]\s*").unwrap();
    // filtered_text = assignment_regex.replace_all(&filtered_text, " ").to_string();

    // // 9. Remove JSON structures
    // let json_regex = Regex::new(r"\{[^}]*\}|\[[^\]]*\]").unwrap();
    // filtered_text = json_regex.replace_all(&filtered_text, " ").to_string();

    // // 10. Remove CSS selectors and rules
    // let css_regex = Regex::new(r"\.[a-zA-Z-]+\s*\{[^}]*\}|#[a-zA-Z-]+\s*\{[^}]*\}|\w+\s*\{[^}]*\}").unwrap();
    // filtered_text = css_regex.replace_all(&filtered_text, " ").to_string();

    // // 11. Remove emojis (Unicode ranges for common emoji blocks)
    // let emoji_regex = Regex::new(r"[\u{1f600}-\u{1f64f}]|[\u{1f300}-\u{1f5ff}]|[\u{1f680}-\u{1f6ff}]|[\u{1f1e0}-\u{1f1ff}]|[\u{2600}-\u{26ff}]|[\u{2700}-\u{27bf}]").unwrap();
    // filtered_text = emoji_regex.replace_all(&filtered_text, " ").to_string();

    // Clean up whitespace and normalize
    match Regex::new(r"\s+") {
        Ok(whitespace_regex) => {
            filtered_text = whitespace_regex
                .replace_all(&filtered_text, " ")
                .to_string();
        }
        Err(e) => {
            tracing::warn!("Failed to compile whitespace regex: {}", e);
            // Fallback to simple space normalization
            filtered_text = filtered_text
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
        }
    }
    filtered_text = filtered_text.trim().to_string();

    debug!(
        "[TTS Filter] Filtered text length: {} chars",
        filtered_text.len()
    );
    if filtered_text.len() != text.len() {
        debug!(
            "[TTS Filter] Content was filtered: '{}' -> '{}'",
            text.chars().take(100).collect::<String>(),
            filtered_text.chars().take(100).collect::<String>()
        );
    }

    filtered_text
}

/// Counts every stop. A clip still being decoded for the chosen speaker has
/// no process to signal and no player session yet, so it compares this with
/// what it read when it began.
static STOP_EPOCH: AtomicU64 = AtomicU64::new(0);

/// The speaker chosen in Settings. A failed read also gives `None`, the
/// system output, so it is logged: otherwise it looks like nobody chose one.
fn chosen_speaker(state: &AppState) -> Option<tauri_plugin_voice_transcription::DeviceChoice> {
    state.get_output_device().unwrap_or_else(|e| {
        warn!("[TTS] Could not read the chosen speaker: {e}; using the system output");
        None
    })
}

/// Start `afplay` on `path`, on the system output. The returned future waits
/// for it to finish; the process is already registered, so a stop reaches it
/// before the first poll.
#[cfg(target_os = "macos")]
fn start_afplay(
    path: &std::path::Path,
    level_source: speech_level::LevelSource,
) -> Result<impl std::future::Future<Output = Result<(), String>>, String> {
    let mut child = tokio::process::Command::new("afplay")
        .arg(path)
        .spawn()
        .map_err(|e| format!("Failed to spawn afplay: {}", e))?;
    // The mouth follows these samples on afplay's clock, and stops
    // when afplay exits or is killed.
    let level_session = speech_level::begin(
        level_source,
        std::time::Duration::from_millis(speech_level::PLAYER_LEAD_MS),
    );

    // Capture PID before moving child into the future so we can kill it precisely
    let child_pid = child.id();
    if let Some(pid) = child_pid {
        register_audio_pid(pid);
    }

    Ok(async move {
        let result = child.wait().await;
        drop(level_session);

        // Unregister PID now that the process has exited
        if let Some(pid) = child_pid {
            unregister_audio_pid(pid);
        }

        match result {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(format!(
                "macOS afplay exited with non-zero status: {}",
                status
            )),
            Err(e) => Err(format!("Failed to wait for macOS afplay process: {}", e)),
        }
    })
}

/// Play a clip on the speaker chosen in Settings. A clip that cannot get
/// there is played on the system output instead: the wrong speaker is better
/// than silence.
#[cfg(target_os = "macos")]
async fn play_on_chosen_speaker(
    path: std::path::PathBuf,
    audio_bytes: Vec<u8>,
    level_source: speech_level::LevelSource,
    choice: tauri_plugin_voice_transcription::DeviceChoice,
    epoch: u64,
) -> Result<(), String> {
    let stopped = || is_tts_stop_requested() || STOP_EPOCH.load(Ordering::SeqCst) != epoch;
    let decoding = std::time::Instant::now();
    let reason = match rendered::decode(&path, &audio_bytes).await {
        Ok((samples, rate)) => {
            info!(
                "[TTS] Decoded audio for the chosen speaker in {}ms",
                decoding.elapsed().as_millis()
            );
            match pcm_player::play_rendered_clip(
                &samples,
                f64::from(rate),
                level_source.clone(),
                &choice,
                stopped,
            )
            .await
            {
                pcm_player::Spoken::Status(_) => return Ok(()),
                pcm_player::Spoken::Unplayable(reason) => reason,
            }
        }
        Err(reason) => reason,
    };
    if stopped() {
        return Ok(());
    }
    warn!(
        "[TTS] Could not play on {}: {}; using the system output",
        choice.label(),
        reason
    );
    start_afplay(&path, level_source)?.await
}

/// Play base64 audio with proper completion tracking and error handling, on
/// the speaker chosen in Settings (`None` follows the system).
/// Returns an AudioPlaybackHandle that can be awaited for completion
async fn play_base64_audio_with_tracking(
    base64_audio: &str,
    speaker: Option<tauri_plugin_voice_transcription::DeviceChoice>,
) -> Result<AudioPlaybackHandle, String> {
    use base64::prelude::*;
    use std::io::Write;
    use tempfile::Builder as TempFileBuilder;

    info!(
        "Playing TTS audio with completion tracking ({} bytes)",
        base64_audio.len()
    );

    // Decode base64 audio data
    let audio_bytes = BASE64_STANDARD
        .decode(base64_audio)
        .map_err(|e| format!("Failed to decode base64 TTS audio: {}", e))?;

    // Create temporary file for audio playback
    let mut temp_file = TempFileBuilder::new()
        .prefix("tts_audio_")
        .suffix(".m4a") // Use .m4a for compatibility
        .tempfile()
        .map_err(|e| format!("Failed to create temporary file for TTS audio: {}", e))?;

    // Write audio data to temporary file
    temp_file
        .write_all(&audio_bytes)
        .map_err(|e| format!("Failed to write TTS audio to temporary file: {}", e))?;

    temp_file
        .flush()
        .map_err(|e| format!("Failed to flush TTS audio to temporary file: {}", e))?;

    // Measured when the engine handed back WAV, a talking rhythm otherwise.
    let level_source = speech_level::LevelSource::from_audio_bytes(&audio_bytes);

    let temp_path = temp_file.path().to_path_buf();
    let completion_notify = Arc::new(tokio::sync::Notify::new());
    let completion_notify_clone = completion_notify.clone();
    let playback_started = Arc::new(AtomicBool::new(false));
    let error_notify = Arc::new(tokio::sync::Notify::new());
    let error_notify_clone = error_notify.clone();
    let playback_error = Arc::new(Mutex::new(Option::<String>::None));
    let playback_error_clone = playback_error.clone();

    info!("Playing TTS audio from temporary file: {:?}", temp_path);

    // Platform-specific audio playback with proper completion tracking and error propagation
    let task_handle = {
        #[cfg(target_os = "macos")]
        {
            let playback: std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<(), String>> + Send>,
            > = match rendered::route(speaker) {
                rendered::Route::SystemOutput => Box::pin(start_afplay(&temp_path, level_source)?),
                rendered::Route::Chosen(choice) => Box::pin(play_on_chosen_speaker(
                    temp_path,
                    audio_bytes,
                    level_source,
                    choice,
                    STOP_EPOCH.load(Ordering::SeqCst),
                )),
            };

            let playback_started_clone = playback_started.clone();

            // FIXED: Move temp_file into the spawned task to ensure proper lifecycle management
            tauri::async_runtime::spawn(async move {
                playback_started_clone.store(true, Ordering::SeqCst);

                match playback.await {
                    Ok(()) => info!("macOS TTS playback completed successfully"),
                    Err(error_msg) => {
                        error!("{}", error_msg);

                        // Store error for propagation
                        *playback_error_clone.lock().await = Some(error_msg);
                        error_notify_clone.notify_one();
                    }
                }

                // Notify completion regardless of success/failure
                completion_notify_clone.notify_one();
                debug!("macOS playback task completed and notified");

                // FIXED: Keep temp file alive until task completes - prevents race condition
                // temp_file is now owned by this task and will be dropped here
                drop(temp_file);
            })
        }

        #[cfg(target_os = "linux")]
        {
            // aplay follows the system output; the speaker setting is macOS.
            let _ = speaker;
            let mut child = tokio::process::Command::new("aplay")
                .arg(&temp_path)
                .spawn()
                .map_err(|e| format!("Failed to spawn aplay: {}", e))?;
            let level_session = speech_level::begin(
                level_source,
                std::time::Duration::from_millis(speech_level::PLAYER_LEAD_MS),
            );

            // Capture PID before moving child into the task so we can kill it precisely
            let child_pid = child.id();
            if let Some(pid) = child_pid {
                register_audio_pid(pid);
            }

            let playback_started_clone = playback_started.clone();

            // FIXED: Move temp_file into the spawned task to ensure proper lifecycle management
            tauri::async_runtime::spawn(async move {
                // Add a small delay to ensure aplay has time to start
                tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
                playback_started_clone.store(true, Ordering::SeqCst);

                let result = child.wait().await;
                drop(level_session);

                // Unregister PID now that the process has exited
                if let Some(pid) = child_pid {
                    unregister_audio_pid(pid);
                }

                match result {
                    Ok(status) => {
                        if status.success() {
                            info!("Linux aplay completed successfully");
                        } else {
                            let error_msg =
                                format!("Linux aplay exited with non-zero status: {}", status);
                            error!("{}", error_msg);

                            // Store error for propagation
                            *playback_error_clone.lock().await = Some(error_msg);
                            error_notify_clone.notify_one();

                            // Check if it failed immediately
                            let pid_check =
                                std::process::Command::new("pgrep").arg("aplay").output();

                            if let Ok(output) = pid_check {
                                if output.stdout.is_empty() {
                                    warn!(
                                        "aplay process not found - audio may have failed to start"
                                    );
                                }
                            }
                        }
                    }
                    Err(e) => {
                        let error_msg = format!("Failed to wait for Linux aplay process: {}", e);
                        error!("{}", error_msg);

                        // Store error for propagation
                        *playback_error_clone.lock().await = Some(error_msg);
                        error_notify_clone.notify_one();
                    }
                }

                completion_notify_clone.notify_one();
                debug!("Linux aplay task completed and notified");

                // FIXED: Keep temp file alive until task completes - prevents race condition
                // temp_file is now owned by this task and will be dropped here
                drop(temp_file);
            })
        }

        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            return Err("Audio playback is only supported on macOS and Linux".to_string());
        }
    };

    // FIXED: Return handle with actual task handle and error propagation support
    Ok(AudioPlaybackHandle {
        completion_notify,
        error_notify,
        playback_error,
        start_time: std::time::Instant::now(),
        playback_started,
        _task_handle: task_handle,
    })
}

/// Legacy wrapper for compatibility - now properly waits for completion with error propagation
#[allow(dead_code)] // Direct audio playback function - kept for future use
async fn play_base64_audio_directly(base64_audio: &str) -> Result<(), String> {
    let handle = play_base64_audio_with_tracking(base64_audio, None).await?;
    handle.wait_for_completion().await?;
    info!("TTS audio playback completed");
    Ok(())
}

// Stop speech playback by sending SIGTERM only to PIDs that Juno spawned.
// This replaces the previous `killall afplay/say/aplay` approach, which terminated
// all system-wide instances and interfered with other apps' audio.
pub fn stop_speech() {
    info!("[TTS] Stop speech requested - killing Juno-owned audio processes");
    // Queue first, flag second, under the queue's lock: the worker resets the
    // flag in the same lock when it takes a chunk, so a chunk is either
    // already in flight (and killed by the flag) or still queued (and cleared
    // here). Neither survives an Escape.
    let generation = with_queue(|queue| {
        let generation = queue.stop();
        TTS_STOP_REQUESTED.store(true, Ordering::SeqCst);
        generation
    });
    debug!("[TTS] Speech generation is now {} (stopped)", generation);
    kill_audio_processes();
}

/// Stop everything Juno is playing: SIGTERM to every audio process it
/// spawned, and the in-process player. Every stop
/// (Escape, `stop_coordinator`, a new turn, an audition) comes through here.
/// Does not touch the queue.
fn kill_audio_processes() {
    // Before the player is stopped: a clip either has a session `stop_all`
    // finds, or adopts one afterwards and sees the new count.
    STOP_EPOCH.fetch_add(1, Ordering::SeqCst);
    pcm_player::stop_all();
    let pids_to_kill: Vec<u32> = audio_processes().pids.clone();

    if pids_to_kill.is_empty() {
        debug!("[TTS] No Juno-owned audio processes to stop");
        return;
    }

    info!(
        "[TTS] Stopping {} Juno audio process(es): {:?}",
        pids_to_kill.len(),
        pids_to_kill
    );

    #[cfg(unix)]
    for pid in pids_to_kill {
        let result = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
        if result == 0 {
            debug!("[TTS] Sent SIGTERM to Juno audio process PID {}", pid);
        } else {
            // ESRCH (errno 3) means process already exited — not an error
            debug!(
                "[TTS] kill({}) returned error: {} (process may have already exited)",
                pid,
                std::io::Error::last_os_error()
            );
        }
        // A player held by `hold_for_capture` is stopped, and a stopped
        // process does not act on SIGTERM until it is continued: without
        // this, Escape during a dictation would leave the killed sentence
        // waiting to finish the moment the hold was released.
        let _ = unsafe { libc::kill(pid as libc::pid_t, libc::SIGCONT) };
    }
}

// Check if TTS stop was requested
pub fn is_tts_stop_requested() -> bool {
    TTS_STOP_REQUESTED.load(Ordering::SeqCst)
}

// Reset the stop flag - CRITICAL: This fixes the permanent disablement bug
pub fn reset_tts_stop_flag() {
    TTS_STOP_REQUESTED.store(false, Ordering::SeqCst);
}

// Check if TTS is currently playing
pub fn is_tts_playing() -> bool {
    TTS_PLAYING.load(Ordering::SeqCst)
}

// Set TTS playing state
fn set_tts_playing(playing: bool) {
    TTS_PLAYING.store(playing, Ordering::SeqCst);
    if !playing {
        TTS_LAST_ENDED_MS.store(now_unix_ms(), Ordering::SeqCst);
    }
    // Echo guard: mute the always-listening mic while Juno speaks so she never
    // wakes on her own TTS, and unmute the instant playback ends. This is the
    // single choke point for both (start at play, stop when playback finishes).
    tauri_plugin_voice_transcription::set_capture_suppressed(playing);
    if !playing {
        SPEECH_ENDED.notify_waiters();
    }
}

/// Resolves once nothing is being spoken and nothing is waiting to be. A
/// queued message waits on this, so sending it never cuts the reply off.
pub async fn wait_until_quiet() {
    loop {
        let ended = SPEECH_ENDED.notified();
        tokio::pin!(ended);
        // Registered before the check, so an end between the two still wakes.
        ended.as_mut().enable();
        if !is_tts_playing() && !with_queue(|queue| queue.is_busy()) {
            return;
        }
        ended.await;
    }
}

// Register escape key for TTS cancellation - CENTRALIZED
pub async fn register_tts_escape_key(app_handle: &AppHandle) {
    let coordinator = crate::commands::escape_key_coordinator::get_escape_key_coordinator();
    if let Err(e) = coordinator
        .register_escape_user(app_handle, "tts_playback")
        .await
    {
        warn!("[TTS] Failed to register escape key for TTS: {} - TTS will still work but escape key may not stop it", e);
    } else {
        info!("[TTS] Registered escape key for TTS cancellation");
    }
}

// Unregister escape key after TTS completion - CENTRALIZED
pub async fn unregister_tts_escape_key(app_handle: &AppHandle) {
    let coordinator = crate::commands::escape_key_coordinator::get_escape_key_coordinator();
    if let Err(e) = coordinator
        .unregister_escape_user(app_handle, "tts_playback")
        .await
    {
        warn!(
            "[TTS] Failed to unregister escape key after TTS: {} - continuing anyway",
            e
        );
    } else {
        info!("[TTS] Unregistered escape key after TTS completion");
    }
}

// Tauri command to stop TTS from frontend
#[tauri::command]
pub async fn stop_tts() -> Result<(), String> {
    info!("Stop TTS command received from frontend");
    stop_speech();
    Ok(())
}

/// Change the engine Juno speaks with.
///
/// Answers with the new engine's voices, resolved and in force, so the pane
/// draws exactly what Rust decided rather than guessing and being corrected.
/// The work lives in [`voices::switch_engine`], which also warms or frees the
/// local model to match.
#[tauri::command]
pub async fn set_tts_provider_command(
    provider: String,
    app_handle: AppHandle,
    state: State<'_, AppState>,
) -> Result<voices::JunoVoiceList, String> {
    info!("Setting TTS provider to: {}", provider);
    voices::switch_engine(&provider, &app_handle, state.inner()).await
}

// Command to get the Kokoro voice from centralized settings
#[tauri::command]
pub async fn get_kokoro_voice_command(app_handle: AppHandle) -> Result<String, String> {
    let settings_manager = crate::settings::manager::SettingsManager::new(app_handle.clone())
        .map_err(|e| format!("Failed to create settings manager: {}", e))?;
    let audio_settings = settings_manager
        .get_audio_settings()
        .await
        .map_err(|e| format!("Failed to get audio settings: {}", e))?;
    Ok(audio_settings.kokoro_voice)
}

// Command to set the Kokoro voice in centralized settings
#[tauri::command]
pub async fn set_kokoro_voice_command(
    voice: String,
    app_handle: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    info!("Setting Kokoro voice to: {}", voice);

    let settings_manager = crate::settings::manager::SettingsManager::new(app_handle.clone())
        .map_err(|e| format!("Failed to create settings manager: {}", e))?;

    let mut audio_settings = settings_manager
        .get_audio_settings()
        .await
        .map_err(|e| format!("Failed to get audio settings: {}", e))?;

    audio_settings.kokoro_voice = voice.clone();
    settings_manager
        .set_audio_settings(&audio_settings)
        .await
        .map_err(|e| format!("Failed to save audio settings: {}", e))?;

    state
        .set_kokoro_voice(voice.clone())
        .map_err(|e| format!("Failed to set kokoro_voice in state: {}", e))?;

    info!("Kokoro voice set to: {}", voice);
    Ok(())
}

// Command to get Chatterbox settings
#[tauri::command]
pub async fn get_chatterbox_settings_command(
    app_handle: AppHandle,
) -> Result<serde_json::Value, String> {
    let settings_manager = crate::settings::manager::SettingsManager::new(app_handle)
        .map_err(|e| format!("Failed to create settings manager: {}", e))?;
    let audio_settings = settings_manager
        .get_audio_settings()
        .await
        .map_err(|e| format!("Failed to get audio settings: {}", e))?;
    Ok(serde_json::json!({
        "reference_audio_url": audio_settings.chatterbox_reference_audio_url,
        "exaggeration": audio_settings.chatterbox_exaggeration,
        "use_hd": audio_settings.chatterbox_use_hd,
    }))
}

/// Save the account key a cloud voice engine speaks with, or clear it with an
/// empty one. See `account_keys`.
#[tauri::command]
pub async fn set_tts_account_key_command(
    engine: String,
    key: String,
    app_handle: AppHandle,
) -> Result<(), String> {
    let which = account_keys::KeyedEngine::from_id(&engine)
        .ok_or_else(|| format!("{engine} does not take an account key"))?;
    let saved = if key.trim().is_empty() {
        crate::secrets::delete(which.secret()).await
    } else {
        crate::secrets::save(which.secret(), key).await
    };
    saved.map_err(|e| format!("Failed to save the key: {}", e))?;
    info!("[TTS] Account key for {:?} saved", which);

    let manager = crate::settings::manager::SettingsManager::new(app_handle.clone())
        .map_err(|e| format!("Failed to create settings manager: {}", e))?;

    // This key decides which engine gets prepared: without it the chosen
    // cloud engine cannot speak, so Kokoro is what is kept warm and what the
    // greeting is cached in (`effective_engine`, LAC-6340). Adding or
    // clearing a key moves that answer, so it is resolved again here.
    match manager.get_audio_settings().await {
        Ok(audio) => voices::sync_engine_model(&app_handle, &audio.tts_provider),
        Err(e) => warn!("[TTS] Could not re-check which engine speaks: {e}"),
    }
    Ok(())
}

/// Whether a cloud voice engine has a key to speak with. The key itself never
/// goes back to the page.
#[tauri::command]
pub async fn has_tts_account_key_command(engine: String) -> Result<bool, String> {
    let which = account_keys::KeyedEngine::from_id(&engine)
        .ok_or_else(|| format!("{engine} does not take an account key"))?;
    Ok(account_keys::key(which).is_ok())
}

// Command to update Chatterbox settings
#[tauri::command]
pub async fn set_chatterbox_settings_command(
    reference_audio_url: Option<String>,
    exaggeration: f32,
    use_hd: bool,
    app_handle: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    info!(
        "Setting Chatterbox settings: ref_audio={:?}, exaggeration={:.2}, hd={}",
        reference_audio_url, exaggeration, use_hd
    );

    if !(0.0..=2.0).contains(&exaggeration) {
        return Err(format!(
            "Chatterbox exaggeration must be between 0.0 and 2.0, got {}",
            exaggeration
        ));
    }

    let _change = voices::lock_voice_change().await;
    let settings_manager = crate::settings::manager::SettingsManager::new(app_handle)
        .map_err(|e| format!("Failed to create settings manager: {}", e))?;

    let mut audio_settings = settings_manager
        .get_audio_settings()
        .await
        .map_err(|e| format!("Failed to get audio settings: {}", e))?;

    audio_settings.chatterbox_reference_audio_url = reference_audio_url.clone();
    audio_settings.chatterbox_exaggeration = exaggeration;
    audio_settings.chatterbox_use_hd = use_hd;

    settings_manager
        .set_audio_settings(&audio_settings)
        .await
        .map_err(|e| format!("Failed to save Chatterbox settings: {}", e))?;

    state
        .set_chatterbox_reference_audio_url(reference_audio_url)
        .map_err(|e| {
            format!(
                "Failed to set Chatterbox reference audio URL in state: {}",
                e
            )
        })?;
    state
        .set_chatterbox_exaggeration(exaggeration)
        .map_err(|e| format!("Failed to set Chatterbox exaggeration in state: {}", e))?;
    state
        .set_chatterbox_use_hd(use_hd)
        .map_err(|e| format!("Failed to set Chatterbox HD mode in state: {}", e))?;

    info!("Chatterbox settings saved");
    Ok(())
}

// New command to get current TTS provider
#[tauri::command]
pub async fn get_tts_provider_command(app_handle: AppHandle) -> Result<String, String> {
    // Get provider from centralized settings
    let settings_manager = crate::settings::manager::SettingsManager::new(app_handle.clone())
        .map_err(|e| format!("Failed to create settings manager: {}", e))?;

    let audio_settings = settings_manager
        .get_audio_settings()
        .await
        .map_err(|e| format!("Failed to get audio settings: {}", e))?;

    // Reduced logging frequency - only log at debug level
    tracing::debug!(
        "Current TTS provider from centralized settings: {}",
        audio_settings.tts_provider
    );
    Ok(audio_settings.tts_provider)
}

// FIXED: Proper concurrency control, stop flag lifecycle, and state access
#[tauri::command]
pub async fn invoke_tts(
    text: String,
    state: State<'_, AppState>,
    app_handle: AppHandle,
) -> Result<String, String> {
    // A turn's sentences are being spoken (or about to be). Greetings and
    // approval prompts do not wait their turn behind an answer; they skip,
    // exactly as they did when only one thing could speak.
    if is_tts_playing() || with_queue(|queue| queue.is_busy()) {
        info!("TTS is already playing, ignoring new request to prevent overlapping audio");
        return Ok("TTS_ALREADY_PLAYING".to_string());
    }

    // CRITICAL FIX 1: Use mutex to prevent any race conditions in concurrent access
    let _guard = TTS_MUTEX.lock().await;

    // CRITICAL FIX 2: Double-check TTS playing state after acquiring mutex
    if is_tts_playing() {
        info!("TTS is already playing, ignoring new request to prevent overlapping audio");
        return Ok("TTS_ALREADY_PLAYING".to_string());
    }

    // CRITICAL FIX 3: Reset stop flag at the start of each operation
    reset_tts_stop_flag();

    let provider = state
        .get_tts_provider()
        .map_err(|e| format!("Failed to get tts_provider for invoke_tts: {}", e))?;
    crate::turn_timing::mark(crate::turn_timing::Stage::FirstTtsText);

    if provider.is_empty() || provider.to_lowercase() == "off" {
        let short_text = text.chars().take(30).collect::<String>();
        info!(
            "TTS is set to '{}'. Skipping TTS for text: {}...",
            provider, short_text
        );
        return Ok("TTS_DISABLED_BY_SETTING".to_string());
    }

    // Filter content to prevent code, emojis, and unwanted content from being spoken
    let filtered_text = filter_tts_content(&text);

    // If filtering removed all content, skip TTS
    if filtered_text.is_empty() {
        info!("TTS content was filtered out (appears to be code/unwanted content), skipping TTS");
        return Ok("TTS_CONTENT_FILTERED".to_string());
    }

    // CRITICAL FIX 4: Set TTS as playing AFTER acquiring mutex to prevent race conditions
    set_tts_playing(true);

    // CRITICAL FIX 5: Register escape key management
    register_tts_escape_key(&app_handle).await;

    // Execute TTS with proper completion tracking
    let result =
        execute_tts_with_completion_tracking(filtered_text, &provider, &state, &app_handle).await;

    // CRITICAL FIX 6: Cleanup happens in execute_tts_with_completion_tracking after actual audio completion
    result
}

/// Play a line rendered ahead of time (the launch greeting), with everything
/// [`invoke_tts`] gives a spoken line: it skips when something is already
/// speaking, honours speech being off, holds the echo guard and the Escape
/// key while it plays, and stops on every stop path. The Mac's voice plays on
/// the chosen speaker through the in-process player; other engines' audio
/// plays the way theirs always does.
///
/// `Err` only when the audio could not be played at all, so the caller can
/// speak the line the ordinary way instead.
pub async fn speak_prerendered(
    audio: prerender::Prerendered,
    state: State<'_, AppState>,
    app_handle: AppHandle,
) -> Result<String, String> {
    if is_tts_playing() || with_queue(|queue| queue.is_busy()) {
        return Ok("TTS_ALREADY_PLAYING".to_string());
    }
    let _guard = TTS_MUTEX.lock().await;
    if is_tts_playing() {
        return Ok("TTS_ALREADY_PLAYING".to_string());
    }
    reset_tts_stop_flag();

    let provider = state
        .get_tts_provider()
        .map_err(|e| format!("Failed to get tts_provider: {}", e))?;
    if provider.is_empty() || provider.eq_ignore_ascii_case("off") {
        return Ok("TTS_DISABLED_BY_SETTING".to_string());
    }
    crate::turn_timing::mark(crate::turn_timing::Stage::FirstTtsText);

    set_tts_playing(true);
    register_tts_escape_key(&app_handle).await;

    let result = match audio {
        prerender::Prerendered::Pcm { samples, rate } => {
            let device = chosen_speaker(&state);
            match pcm_player::play_pcm(&samples, rate, device.as_ref()).await {
                pcm_player::Spoken::Status(status) => Ok(status.to_string()),
                pcm_player::Spoken::Unplayable(reason) => Err(reason),
            }
        }
        prerender::Prerendered::Encoded(encoded) => play_rendered(Ok(encoded), &state).await,
    };

    set_tts_playing(false);
    unregister_tts_escape_key(&app_handle).await;
    result
}

/// Speak one chunk of a turn's reply, after whatever is already queued.
///
/// This is the path for streamed answers: each sentence arrives as soon as the
/// model finishes writing it, and they play in the order they were queued with
/// no gap beyond the engine's own. Callers that are not part of a turn
/// (greeting, approval prompt) use `invoke_tts`, which skips when something is
/// already speaking.
///
/// Returns immediately; the order of calls is the order of speech.
pub fn enqueue_speech(text: String, app_handle: AppHandle) {
    enqueue(text, app_handle, true);
}

/// Like [`enqueue_speech`] for speech that belongs to no turn (a finished
/// timer): an earlier Escape does not silence it.
pub fn enqueue_speech_always(text: String, app_handle: AppHandle) {
    enqueue(text, app_handle, false);
}

fn enqueue(text: String, app_handle: AppHandle, part_of_turn: bool) {
    let spawn_worker = {
        let Some(state) = app_handle.try_state::<AppState>() else {
            warn!("AppState not available for TTS processing, skipping");
            return;
        };
        match state.get_tts_provider() {
            Ok(provider) if !provider.is_empty() && !provider.eq_ignore_ascii_case("off") => {}
            Ok(provider) => {
                info!("TTS is set to '{}'. Not queueing speech.", provider);
                crate::turn_timing::mark(crate::turn_timing::Stage::FirstTtsText);
                crate::turn_timing::finish(None, "tts_off");
                return;
            }
            Err(e) => {
                warn!("Failed to read tts_provider for enqueue_speech: {}", e);
                return;
            }
        }
        let filtered = filter_tts_content(&text);
        if filtered.is_empty() {
            info!("TTS content was filtered out, nothing to queue");
            return;
        }
        let queued = with_queue(|queue| {
            if part_of_turn {
                queue.push_turn(filtered)
            } else {
                Some(queue.push(filtered))
            }
        });
        match queued {
            Some(spawn) => {
                // First chunk of the turn reaching the queue; the tracker
                // keeps only the first mark.
                crate::turn_timing::mark(crate::turn_timing::Stage::FirstTtsText);
                spawn
            }
            None => {
                info!("[TTS] Dropping speech from a stopped turn");
                return;
            }
        }
    };

    SPEECH_NOTIFY.notify_one();
    if spawn_worker {
        tauri::async_runtime::spawn(async move {
            drain_speech_queue(app_handle).await;
        });
    }
}

/// A new turn begins: whatever the last one had left to say is not wanted.
/// Silent when nothing is speaking.
pub fn begin_turn() {
    // Queue, latch and stop flag change under one lock, as in `stop_speech`.
    let (speaking, generation) = with_queue(|queue| {
        let speaking = is_tts_playing() || queue.is_busy();
        let generation = queue.begin_turn();
        if speaking {
            TTS_STOP_REQUESTED.store(true, Ordering::SeqCst);
        }
        (speaking, generation)
    });
    debug!("[TTS] Speech generation is now {} (new turn)", generation);
    if speaking {
        info!("[TTS] New turn: dropping the previous turn's speech");
        kill_audio_processes();
    }
}

/// Take the next chunk for the worker, with the speech generation it was taken
/// under. Taking a chunk clears the stop flag in the same lock `stop_speech`
/// clears the queue under, so a stop that came before this chunk was queued
/// cannot silence it, and a stop that comes after still reaches it.
///
/// The generation is what lets the worker tell, once the chunk has been
/// rendered, that a stop or a new turn happened meanwhile. The stop flag cannot:
/// the next chunk taken clears it, and an audition resets it, so a sentence
/// that was rendering when Escape landed would otherwise be played over
/// whatever came next.
fn next_speech_chunk(finish_when_empty: bool) -> Option<(String, u64)> {
    with_queue(|queue| {
        let next = if finish_when_empty {
            queue.pop_or_finish()
        } else {
            queue.try_pop()
        };
        if next.is_some() {
            TTS_STOP_REQUESTED.store(false, Ordering::SeqCst);
        }
        next.map(|text| (text, queue.generation))
    })
}

/// True while `generation` is still the one speech is in: no stop and no new
/// turn since the chunk was taken.
fn speech_generation_is(generation: u64) -> bool {
    with_queue(|queue| queue.generation == generation)
}

type PendingRender = (
    String,
    u64,
    tauri::async_runtime::JoinHandle<Result<String, String>>,
);

/// Start rendering `text` in the background, for a chunk that plays next.
fn spawn_prefetch(
    text: String,
    generation: u64,
    provider: &str,
    app_state: &AppState,
) -> PendingRender {
    let provider = provider.to_string();
    let state = app_state.clone();
    let task_text = text.clone();
    let handle = tauri::async_runtime::spawn(async move {
        execute_tts_with_fallback(task_text, &provider, state, false).await
    });
    (text, generation, handle)
}

/// Whether the next chunk can be rendered while this one plays: yes when this
/// one came back as audio. A status means there is nothing to play over the
/// render (`say` has already spoken, or nothing could).
///
/// The configured engine says nothing about this. With the Mac's voice
/// configured and the System Voice not a Siri voice, Kokoro is what speaks
/// (see `fallback_chain`), and asking the setting left every sentence waiting
/// for the one before it to finish playing (LAC-9077).
fn renders_ahead(rendered: &Result<String, String>) -> bool {
    matches!(rendered, Ok(result) if !is_status_result(result))
}

/// The one worker that speaks a turn's queued chunks, in order.
///
/// Holds `TTS_MUTEX`, the playing flag (echo guard) and the Escape key for the
/// whole run. While chunk N plays, chunk N+1 is already being rendered when
/// the engine that spoke chunk N returns audio (Kokoro, Supertonic,
/// ElevenLabs, Replicate), so the wait between sentences is only whatever
/// rendering takes beyond playback. The Mac's own voice speaks straight out
/// of `say`, which starts in about a tenth of a second, so it has nothing to
/// render ahead.
async fn drain_speech_queue(app_handle: AppHandle) {
    let _guard = TTS_MUTEX.lock().await;

    let Some(state) = app_handle.try_state::<AppState>() else {
        with_queue(|queue| queue.abandon());
        SPEECH_ENDED.notify_waiters();
        return;
    };
    let app_state: AppState = (*state).clone();

    set_tts_playing(true);
    register_tts_escape_key(&app_handle).await;

    let mut prefetched: Option<PendingRender> = None;
    loop {
        let provider = state.get_tts_provider().unwrap_or_default();
        if provider.is_empty() || provider.eq_ignore_ascii_case("off") {
            with_queue(|queue| queue.abandon());
            break;
        }

        let (text, chunk_generation, rendered) = match prefetched.take() {
            Some((text, generation, handle)) => {
                // Rendered ahead for speech that has since been stopped or
                // replaced: not worth waiting on, and never played.
                if !speech_generation_is(generation) {
                    handle.abort();
                    continue;
                }
                match handle.await {
                    Ok(Ok(audio)) => (text, generation, Ok(audio)),
                    // A failed render-ahead gets the full chain, system voice included.
                    _ => {
                        let rendered = execute_tts_with_fallback(
                            text.clone(),
                            &provider,
                            app_state.clone(),
                            true,
                        )
                        .await;
                        (text, generation, rendered)
                    }
                }
            }
            None => {
                let Some((text, generation)) = next_speech_chunk(true) else {
                    break;
                };
                let rendered =
                    execute_tts_with_fallback(text.clone(), &provider, app_state.clone(), true)
                        .await;
                (text, generation, rendered)
            }
        };
        // A stop or a new turn landed while this sentence was rendering. The
        // stop flag may already be clear again (the next chunk taken clears it,
        // and an audition resets it), so ask the generation: that sentence
        // belongs to speech the person has since ended.
        if !speech_generation_is(chunk_generation) {
            info!("[TTS] Dropping a sentence rendered for speech that was stopped");
            if let Some((_, _, handle)) = prefetched.take() {
                handle.abort();
            }
            continue;
        }
        debug!(
            "[TTS] Queue: playing chunk of {} chars",
            text.chars().count()
        );

        let can_render_ahead = renders_ahead(&rendered);

        let play = play_rendered(rendered, &app_state);
        tokio::pin!(play);
        let result = loop {
            if can_render_ahead && prefetched.is_none() {
                if let Some((next, generation)) = next_speech_chunk(false) {
                    prefetched = Some(spawn_prefetch(next, generation, &provider, &app_state));
                }
            }
            tokio::select! {
                result = &mut play => break result,
                _ = SPEECH_NOTIFY.notified(), if can_render_ahead && prefetched.is_none() => {}
            }
        };

        match result.as_deref() {
            Ok("TTS_STOPPED_BY_USER") => {
                // Escape already emptied the queue; what was rendered ahead
                // belongs to the speech that was just stopped.
                if let Some((_, _, handle)) = prefetched.take() {
                    handle.abort();
                }
            }
            Ok("TTS_DISABLED_BY_SETTING") | Ok("TTS_SOUND_DISABLED") => {
                let outcome = if matches!(result.as_deref(), Ok("TTS_SOUND_DISABLED")) {
                    "sound_off"
                } else {
                    "tts_off"
                };
                crate::turn_timing::finish(None, outcome);
                if let Some((_, _, handle)) = prefetched.take() {
                    handle.abort();
                }
                with_queue(|queue| queue.abandon());
                break;
            }
            Ok(_) => {}
            // One sentence failing must not silence the rest of the answer.
            Err(e) => warn!("[TTS] Queued chunk failed, moving on: {}", e),
        }
    }

    set_tts_playing(false);
    unregister_tts_escape_key(&app_handle).await;
    info!("[TTS] Speech queue drained, flags and escape key cleaned up");
}

// Execute TTS with proper completion tracking and cleanup
async fn execute_tts_with_completion_tracking(
    text: String,
    primary_provider: &str,
    state: &State<'_, AppState>,
    app_handle: &AppHandle,
) -> Result<String, String> {
    info!("Starting TTS with provider: {}", primary_provider);

    // Clone AppState (cheap — all fields are Arc<>) so settings propagate to provider dispatch
    let app_state = (**state).clone();

    // Execute TTS with fallback logic, then play what came back
    let rendered = execute_tts_with_fallback(text, primary_provider, app_state, true).await;
    let result = play_rendered(rendered, state).await;

    // CRITICAL FIX: Always clean up after actual completion (not just function completion)
    set_tts_playing(false);
    unregister_tts_escape_key(app_handle).await;
    info!("TTS operation completed, flags and escape key cleaned up");

    result
}

/// Turn what an engine returned into sound, and wait until it has finished.
///
/// `rendered` is either a status (`TTS_COMPLETED` when the engine already
/// spoke, as `say` does) or base64 audio to play. Shared by `invoke_tts` and
/// the turn queue so both play, stop and fail the same way.
async fn play_rendered(
    rendered: Result<String, String>,
    state: &AppState,
) -> Result<String, String> {
    match rendered {
        Ok(result) => {
            if result == "TTS_STOPPED_BY_USER" {
                info!("TTS was stopped by user during execution");
                Ok(result)
            } else if result == "TTS_DISABLED_BY_SETTING" {
                info!("TTS is disabled by setting");
                Ok(result)
            } else if result == "TTS_CONTENT_FILTERED" {
                info!("TTS content was filtered out");
                Ok(result)
            } else if result == NO_VOICE {
                // Nothing allowed to speak it. The text is on screen, and the
                // silence is said once per run rather than left to read as a
                // broken app (LAC-8231).
                no_voice::report_silence();
                Ok(result)
            } else if result == "TTS_COMPLETED" {
                // Already spoken. The system provider streams out of `say`
                // rather than handing back audio to play, so there is nothing
                // left to do and nothing here that could be decoded.
                info!("TTS spoke directly; no playback step needed");
                Ok(result)
            } else {
                // This should be base64 audio data - play it with completion tracking!
                info!("TTS audio generated, attempting playback with completion tracking...");

                // Check if stop was requested before playback
                if is_tts_stop_requested() {
                    info!("TTS stop was requested before playback, aborting");
                    return Ok("TTS_STOPPED_BY_USER".to_string());
                }

                // Access current state instead of using cloned/stale state
                match state.get_sound_enabled() {
                    Ok(sound_enabled) => {
                        if !sound_enabled {
                            info!("Sound is disabled, skipping TTS audio playback");
                            Ok("TTS_SOUND_DISABLED".to_string())
                        } else {
                            // CRITICAL FIX: Use completion tracking with enhanced error detection and proper error propagation
                            let speaker = chosen_speaker(state);
                            match play_base64_audio_with_tracking(&result, speaker).await {
                                Ok(handle) => {
                                    info!("TTS audio playback started, waiting for completion...");

                                    // Enhanced completion tracking with safeguards and error propagation
                                    let completion_start = std::time::Instant::now();

                                    // Wait for actual audio completion or stop signal
                                    let playback_result = tokio::select! {
                                        completion_result = handle.wait_for_completion() => {
                                            match completion_result {
                                                Ok(()) => {
                                                    let total_duration = completion_start.elapsed();
                                                    info!("TTS audio playback completed successfully after {}ms", total_duration.as_millis());

                                                    // SAFEGUARD: If completion happened too quickly, check if audio actually played
                                                    if total_duration < std::time::Duration::from_millis(300) {
                                                        warn!("Audio completed very quickly ({}ms), verifying no audio processes are still running", total_duration.as_millis());

                                                        // Give any remaining audio processes time to complete
                                                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

                                                        // Check for remaining audio processes
                                                        #[cfg(target_os = "macos")]
                                                        {
                                                            let afplay_check = std::process::Command::new("pgrep")
                                                                .arg("afplay")
                                                                .output();

                                                            if let Ok(output) = afplay_check {
                                                                if !output.stdout.is_empty() {
                                                                    info!("Found running afplay processes, waiting for them to complete...");
                                                                    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
                                                                }
                                                            }
                                                        }
                                                    }

                                                    Ok("TTS_COMPLETED".to_string())
                                                }
                                                Err(playback_error) => {
                                                    error!("TTS audio playback failed: {}", playback_error);
                                                    Err(format!("Audio playback failed: {}", playback_error))
                                                }
                                            }
                                        }
                                        _ = async {
                                            // Poll for stop signal every 100ms
                                            loop {
                                                if is_tts_stop_requested() {
                                                    info!("TTS stop requested during playback");
                                                    stop_speech(); // Kill any running audio processes
                                                    break;
                                                }
                                                tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
                                            }
                                        } => {
                                            info!("TTS playback was stopped by user");
                                            Ok("TTS_STOPPED_BY_USER".to_string())
                                        }
                                    };

                                    playback_result
                                }
                                Err(e) => {
                                    warn!("TTS audio playback error: {}", e);
                                    Err(format!("TTS playback failed: {}", e))
                                }
                            }
                        }
                    }
                    Err(e) => {
                        warn!("Failed to check sound enabled status: {}", e);
                        Err(format!("Failed to access sound settings: {}", e))
                    }
                }
            }
        }
        Err(e) => {
            error!("TTS failed: {}", e);
            Err(e)
        }
    }
}

/// The status for a sentence nothing was allowed to speak: the System Voice
/// is not a Siri voice and no other engine could take it. The text is on
/// screen, and the silence itself is reported once per run by
/// [`no_voice::report_silence`], which names the setting that causes it
/// (LAC-8231). The status stays an `Ok`: one sentence that cannot be spoken
/// is not an error, and the rest of the answer still has to get through.
pub(crate) const NO_VOICE: &str = "TTS_NO_VOICE";

/// The engines tried for one utterance, in order. Pure.
///
/// Every chain ends in the Mac's own voice, which needs nothing, so a failing
/// engine never means silence, but only while that voice is a Siri voice
/// (`mac_voice_allowed`, see `voices::mac_voice_is_siri_or_unknown`). When it
/// is not, the Mac's voice is dropped from every chain, and a chain left empty
/// (the Mac was the engine) falls to Kokoro when its model is on disk, or to
/// nothing at all: silence beats a voice that is not Siri.
///
/// # The empty chain stays empty (LAC-8225)
///
/// LAC-7987 made the Mac's voice the default engine on macOS, which turned
/// the empty chain from a path somebody chose into a default path: anyone
/// whose Read and Speak voice is a non-Siri voice, with no Kokoro model on
/// disk, now reaches it without having picked anything. That was decided on
/// purpose rather than left as it fell, and the decision is to keep it.
///
/// The alternative was to resolve the default against the System Voice
/// reading at first run so a fresh install always lands on an engine that
/// can speak. It does not survive `voices::engine_needs`: **no engine but
/// the Mac's is free.** Kokoro is an 82 MB download, Supertonic needs a
/// server somebody starts, and every other engine needs an account key. So
/// "prefer an engine that can speak" has only one candidate, and choosing it
/// charges a fresh install exactly the download LAC-7987 removed, which
/// [`AccountKeys::can_stand_in`] already refuses on purpose ("a minute of
/// downloading is not a fallback"). It would also make the default depend on
/// a runtime reading, which is the drift
/// `state::the_default_voice_engine_needs_no_credentials` exists to catch,
/// and the condition is not even permanent: picking a Siri voice in Read and
/// Speak makes the Mac's voice work again, so a download started here can be
/// wasted outright.
///
/// Two tests hold this. `the_default_path_without_siri_is_deliberate_silence`
/// pins the outcome, and `no_engine_but_the_mac_is_free` pins the premise:
/// if a credential-free, download-free engine is ever added, that test fails
/// and this decision should be made again rather than inherited.
///
/// The silence being *unexplained* was the separate half, and that half was
/// a defect rather than a judgement call. It is fixed: the first sentence
/// nothing can speak posts one notification naming the Accessibility setting
/// behind it and what to change (`no_voice`, LAC-8231). Keeping the chain
/// rule here never depended on it, and still does not.
pub(crate) fn fallback_chain(
    primary_provider: &str,
    mac_voice_allowed: bool,
    kokoro_on_disk: bool,
) -> Vec<&'static str> {
    let mut chain = match primary_provider.to_lowercase().as_str() {
        "replicate" => vec!["replicate", "kokoro", "system"],
        "elevenlabs" => vec!["elevenlabs", "kokoro", "system"],
        "chatterbox" => vec!["chatterbox", "kokoro", "system"],
        "supertonic" => vec!["supertonic", "kokoro", "system"],
        "kokoro" => vec!["kokoro", "system"],
        "system" => vec!["system"],
        _ => {
            warn!(
                "Unknown primary TTS provider: '{}'. Using system fallback only.",
                primary_provider
            );
            vec!["system"]
        }
    };
    if !mac_voice_allowed {
        chain.retain(|engine| *engine != "system");
        if chain.is_empty() && kokoro_on_disk {
            chain.push("kokoro");
        }
    }
    chain
}

/// Which account keys are present. Everything a cloud engine needs before it
/// can speak at all.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct AccountKeys {
    pub elevenlabs: bool,
    pub replicate: bool,
}

impl AccountKeys {
    /// Whether `engine` has the account it speaks with, which local engines
    /// do not need. Pure.
    ///
    /// A cloud engine with no key anywhere fails instantly, every time, with
    /// no network call, which makes it the one thing about an engine that is
    /// knowable before it is asked. A network that is down, a spent quota or
    /// a revoked key are all either unknowable here or temporary, and count
    /// as able to speak.
    fn has_key_for(self, engine: &str) -> bool {
        match account_keys::KeyedEngine::from_id(engine) {
            Some(account_keys::KeyedEngine::ElevenLabs) => self.elevenlabs,
            Some(account_keys::KeyedEngine::Replicate) => self.replicate,
            None => true,
        }
    }

    /// Whether `engine` can speak *now*, for an engine nobody chose. Pure.
    ///
    /// Kokoro with no model on disk is an 82 MB download: a minute of
    /// waiting, which is the engine's own business when somebody picked it
    /// and not something to start behind a fallback. See
    /// [`effective_engine`], which exempts the chosen engine from this.
    fn can_stand_in(self, engine: &str, kokoro_on_disk: bool) -> bool {
        if engine.eq_ignore_ascii_case("kokoro") && !kokoro_on_disk {
            return false;
        }
        self.has_key_for(engine)
    }

    /// The keys that matter to `configured`, read from Settings.
    ///
    /// One key at most, and none when the choice is local: the only keyed
    /// engine in any chain is the primary itself, because every chain falls
    /// through to Kokoro and the Mac's voice, which need no account. A test
    /// holds that invariant (`no_chain_falls_through_to_a_second_keyed_engine`),
    /// since a chain that gained a second cloud engine would have its key
    /// read as absent here.
    async fn present_for(configured: &str) -> Self {
        let mut keys = Self::default();
        if let Some(keyed) = account_keys::KeyedEngine::from_id(configured.trim()) {
            let present = account_keys::key(keyed).is_ok();
            match keyed {
                account_keys::KeyedEngine::ElevenLabs => keys.elevenlabs = present,
                account_keys::KeyedEngine::Replicate => keys.replicate = present,
            }
        }
        keys
    }
}

/// The engine that will actually speak, which is not always the configured
/// one. Pure.
///
/// This is the engine to *prepare*. Everything that gets audio ready before
/// it is wanted has to ask this rather than read the setting: the Kokoro
/// model is kept warm for this engine (`kokoro::sync_with_engine`) and the
/// launch line is rendered ahead in it (`prerender`).
///
/// Preparing the configured engine instead is LAC-6340. With a key-less
/// ElevenLabs selected, Juno released the Kokoro model *and* cached nothing,
/// then paid a 2.0 s model load and a 2.2 s synthesis on the launch
/// greeting: 4.3 s from the line being ready to the first word, every
/// launch, on the first thing anybody hears.
///
/// The chosen engine is judged only on whether it has its account, never on
/// what it will cost to get ready. Choosing an engine is a statement that
/// its cost is acceptable, which is why selecting Kokoro on a new Mac starts
/// the download at launch rather than on the first sentence. An engine
/// standing in for it has to be ready now ([`AccountKeys::can_stand_in`]):
/// a minute of downloading is not a fallback.
///
/// `None` when nothing can speak at all: speech is off, or the chain is
/// empty (a System Voice that is not Siri, with no Kokoro on disk).
pub(crate) fn effective_engine(
    configured: &str,
    mac_voice_allowed: bool,
    kokoro_on_disk: bool,
    keys: AccountKeys,
) -> Option<&'static str> {
    let configured = configured.trim();
    if configured.is_empty() || configured.eq_ignore_ascii_case("off") {
        return None;
    }
    let chain = fallback_chain(configured, mac_voice_allowed, kokoro_on_disk);
    let primary = chain.first().copied()?;
    if keys.has_key_for(primary) {
        return Some(primary);
    }
    chain
        .iter()
        .skip(1)
        .copied()
        .find(|engine| keys.can_stand_in(engine, kokoro_on_disk))
        // Nothing can stand in. The chosen engine stands as it did before
        // any of this: it will fail, but a silent `None` here would mean
        // nothing was prepared at all.
        .or(Some(primary))
}

/// [`effective_engine`] for the engine configured now, reading the System
/// Voice, the Kokoro model and the account keys.
pub(crate) async fn effective_engine_now(configured: &str) -> Option<String> {
    let keys = AccountKeys::present_for(configured).await;
    let effective = effective_engine(
        configured,
        mac_voice_allowed_logged().await,
        voices::kokoro_model_on_disk(),
        keys,
    )?;
    if !effective.eq_ignore_ascii_case(configured.trim()) {
        info!(
            "[TTS] {} cannot speak (no account key); {effective} is what gets ready instead",
            configured.trim()
        );
    }
    Some(effective.to_string())
}

/// The local engine that speaks when the chosen one cannot (offline, or a
/// network error): the Mac's own voice when it may speak, else Kokoro when its
/// model is on disk, else nothing. Pure.
pub(crate) fn local_floor(mac_voice_allowed: bool, kokoro_on_disk: bool) -> Option<&'static str> {
    if mac_voice_allowed {
        Some("system")
    } else if kokoro_on_disk {
        Some("kokoro")
    } else {
        None
    }
}

/// Whether the Mac's voice may stand in while Kokoro downloads. When it may
/// not, the stand-in line is never said, so "Ah, that's better." never
/// follows it either (`kokoro::STAND_IN_HEARD` stays false). Pure.
pub(crate) fn mac_stands_in_for_download(mac_voice_allowed: bool) -> bool {
    mac_voice_allowed
}

/// What the Mac's voice may do, logged once each time the answer changes.
static MAC_VOICE_DECISION: StdMutex<Option<bool>> = StdMutex::new(None);

/// Whether the Mac's own voice may speak now, logging the decision when it
/// changes so a silent Juno can be explained from the log.
async fn mac_voice_allowed_logged() -> bool {
    let allowed = voices::mac_voice_allowed().await;
    let changed = MAC_VOICE_DECISION
        .lock()
        .map(|mut last| last.replace(allowed) != Some(allowed))
        .unwrap_or(false);
    if changed {
        if allowed {
            info!("[TTS] The Mac's voice may speak: the System Voice is Siri or unread");
        } else {
            info!(
                "[TTS] The System Voice is not a Siri voice: the Mac's voice is left out; Kokoro speaks if it is on disk, else nothing"
            );
        }
    }
    allowed
}

/// Whether what an engine returned means it actually said the words: audio
/// to play, or `TTS_COMPLETED`, which is the Mac's voice having already
/// spoken it straight out of `say`. Every other `TTS_*` status (filtered,
/// disabled, already playing, no voice) means nothing was said. Pure.
fn rendered_was_spoken(rendered: &str) -> bool {
    !rendered.starts_with("TTS_") || rendered == "TTS_COMPLETED"
}

/// Record which engine actually said it, for the TurnTiming line.
///
/// The configured engine is a guess, and it used to be what the line
/// reported: a turn where ElevenLabs failed and Kokoro spoke read
/// `tts=elevenlabs`, so a slow row was blamed on an engine that never ran
/// (LAC-6340). Only the chain knows which engine produced the audio, so only
/// the chain says.
fn note_engine_that_spoke(engine: &str, rendered: &str) {
    if rendered_was_spoken(rendered) {
        crate::turn_timing::note_tts_engine(engine);
    }
}

/// Speak with the local floor (see [`local_floor`]), or stay silent.
async fn speak_with_local_floor(text: String, app_state: AppState) -> Result<String, String> {
    let mac_allowed = mac_voice_allowed_logged().await;
    match local_floor(mac_allowed, voices::kokoro_model_on_disk()) {
        Some(engine) => {
            let rendered = invoke_tts_for_provider(text, Some(app_state), engine).await?;
            note_engine_that_spoke(engine, &rendered);
            Ok(rendered)
        }
        None => Ok(NO_VOICE.to_string()),
    }
}

// Execute TTS with fallback logic (no blocking, no race conditions)
//
// `allow_direct` is false when this render runs while another chunk is still
// playing. The Mac's own voice speaks straight out of `say` instead of
// returning audio, so rendering it early would talk over the chunk in
// progress: it is left out of the chain, and a failure here just means the
// chunk is rendered again, with the full chain, when its turn comes.
async fn execute_tts_with_fallback(
    text: String,
    primary_provider: &str,
    app_state: AppState,
    allow_direct: bool,
) -> Result<String, String> {
    // Check network connectivity for cloud-based providers
    let is_cloud_provider = matches!(
        primary_provider.to_lowercase().as_str(),
        "replicate" | "elevenlabs" | "chatterbox"
    );

    // If it's a cloud provider, do a quick network check first
    if is_cloud_provider {
        info!("Cloud TTS provider detected, checking network connectivity...");
        // The network monitor already knows when there is no route, and
        // answers at once. The probe that used to follow it cost 0.25 to 1 s
        // before every sentence; a route that is up but cannot reach the
        // engine fails its request, and the fallback chain speaks instead.
        let is_online = crate::connectivity::network_up();
        if !is_online {
            if !allow_direct {
                return Err("offline; system voice cannot be rendered ahead".to_string());
            }
            warn!("Device appears offline, using a local voice directly");
            return speak_with_local_floor(text, app_state).await;
        }
    }

    if primary_provider.eq_ignore_ascii_case("off") {
        return Ok("TTS_DISABLED_BY_SETTING".to_string());
    }

    // Kokoro still downloading is a wait of a minute or more, not seconds.
    // The Mac's voice speaks meanwhile and says why, once; Kokoro says it is
    // back when the download lands (`kokoro::announce_return`). Only when the
    // Mac's voice is a Siri voice: otherwise nothing speaks until Kokoro can,
    // and neither line is said.
    if primary_provider.eq_ignore_ascii_case("kokoro") && kokoro::downloading() {
        if !allow_direct {
            return Err("Kokoro is downloading; system voice cannot be rendered ahead".to_string());
        }
        if !mac_stands_in_for_download(mac_voice_allowed_logged().await) {
            kokoro::keep_downloading();
            return Ok(NO_VOICE.to_string());
        }
        info!("[Kokoro] Still downloading; the Mac's voice stands in");
        let line = kokoro::stand_in(&text);
        let rendered = invoke_tts_for_provider(line, Some(app_state), "system").await?;
        note_engine_that_spoke("system", &rendered);
        return Ok(rendered);
    }

    let mac_allowed = mac_voice_allowed_logged().await;
    let fallback_providers = fallback_chain(
        primary_provider,
        mac_allowed,
        voices::kokoro_model_on_disk(),
    );
    if fallback_providers.is_empty() {
        return Ok(NO_VOICE.to_string());
    }

    let fallback_providers: Vec<&str> = fallback_providers
        .into_iter()
        .filter(|provider| allow_direct || *provider != "system")
        .collect();
    if fallback_providers.is_empty() {
        return Err("no engine can render ahead of playback".to_string());
    }

    let mut last_error = String::new();

    for (index, fallback_provider) in fallback_providers.iter().enumerate() {
        // Check if stop was requested before each attempt
        if is_tts_stop_requested() {
            info!("TTS stop was requested during fallback attempts, aborting");
            return Ok("TTS_STOPPED_BY_USER".to_string());
        }

        let is_primary = index == 0;
        info!(
            "Attempting TTS with provider: {} ({})",
            fallback_provider,
            if is_primary { "primary" } else { "fallback" }
        );

        let attempt =
            invoke_tts_for_provider(text.clone(), Some(app_state.clone()), fallback_provider).await;
        match attempt {
            Ok(result) => {
                if result == "TTS_STOPPED_BY_USER" {
                    return Ok(result);
                }
                note_engine_that_spoke(fallback_provider, &result);
                if !is_primary {
                    warn!(
                        "Primary TTS provider '{}' failed, but fallback '{}' succeeded",
                        primary_provider, fallback_provider
                    );
                }
                return Ok(result);
            }
            Err(e) => {
                last_error = e.clone();

                // Check if this is a network-related error
                let is_network_error = crate::utils::network::is_network_error(&e);

                if !allow_direct && is_network_error {
                    return Err(e);
                }
                if is_primary && is_network_error {
                    warn!("Primary TTS provider '{}' failed with network error: {}. Trying a local voice immediately.", fallback_provider, e);
                    // For network errors, skip other cloud providers and go straight to a local voice
                    match speak_with_local_floor(text.clone(), app_state.clone()).await {
                        Ok(local_result) => {
                            warn!("Network error detected, fell back to a local voice");
                            return Ok(local_result);
                        }
                        Err(local_error) => {
                            error!("Even the local voice failed: {}", local_error);
                            return Err(format!("Network error with primary provider and the local voice also failed: {}", local_error));
                        }
                    }
                } else {
                    warn!("TTS provider '{}' failed: {}", fallback_provider, e);
                }
            }
        }
    }

    let final_error = format!("All TTS providers failed. Last error: {}", last_error);
    error!("{}", final_error);
    Err(final_error)
}

/// Render one short utterance with a named engine, bypassing the fallback
/// chain.
///
/// This is the audition path. A sample is how somebody checks what an engine
/// sounds like, so quietly handing the sentence to a different engine would be
/// a lie: an engine that cannot speak has to say so. `Ok(None)` means the
/// engine already spoke it, which is the Mac's own voice streaming out of
/// `say`; `Ok(Some(audio))` is base64 for [`play_sample`].
pub async fn render_sample(
    text: String,
    provider: &str,
    state: AppState,
) -> Result<Option<String>, String> {
    let rendered = invoke_tts_for_provider(text, Some(state), provider).await?;
    let already_done = matches!(
        rendered.as_str(),
        "TTS_COMPLETED"
            | "TTS_STOPPED_BY_USER"
            | "TTS_DISABLED_BY_SETTING"
            | "TTS_CONTENT_FILTERED"
            | "TTS_ALREADY_PLAYING"
            | "TTS_SOUND_DISABLED"
            | NO_VOICE
    );
    Ok(if already_done { None } else { Some(rendered) })
}

/// Play a rendered sample on the chosen speaker and wait for it to finish.
pub async fn play_sample(base64_audio: &str, state: &AppState) -> Result<(), String> {
    let speaker = chosen_speaker(state);
    let handle = play_base64_audio_with_tracking(base64_audio, speaker).await?;
    handle.wait_for_completion().await
}

/// The stored voice rate, or normal pace when state is unavailable.
fn stored_rate(state: Option<&AppState>) -> f64 {
    state
        .and_then(|s| s.get_voice_rate().ok())
        .unwrap_or(rate::DEFAULT_RATE)
}

// Invoke TTS for a specific provider name
pub async fn invoke_tts_for_provider(
    text: String,
    _state: Option<AppState>,
    provider: &str,
) -> Result<String, String> {
    info!("Invoking TTS for provider: {}", provider);

    // Check if stop was requested before starting
    if is_tts_stop_requested() {
        info!("TTS stop was requested before starting, aborting");
        return Ok("TTS_STOPPED_BY_USER".to_string());
    }

    match provider.to_lowercase().as_str() {
        "elevenlabs" => {
            let speed = rate::effective("elevenlabs", stored_rate(_state.as_ref()));
            elevenlabs::invoke_elevenlabs_tts(text, speed).await
        }
        "kokoro" => {
            // An embedding that is not on disk is not a slow voice: `any_tts`
            // loads `voices/<id>.pt` straight off disk and never fetches a
            // missing one, so an id with no file is an error and then
            // silence. The stored name is checked against the files here
            // because this is the speaking path, where no settings window has
            // been open to have resolved it.
            let stored = _state.as_ref().and_then(|s| s.get_kokoro_voice().ok());
            let voice = voices::resolve_kokoro_voice(stored.as_deref());
            let speed = rate::effective("kokoro", stored_rate(_state.as_ref()))
                .unwrap_or(rate::DEFAULT_RATE);
            kokoro::invoke_kokoro_tts(text, voice, speed).await
        }
        "replicate" => replicate::invoke_replicate_tts(text).await,
        "chatterbox" => {
            let (ref_url, exaggeration, use_hd) = _state
                .as_ref()
                .map(|s| {
                    (
                        s.get_chatterbox_reference_audio_url().ok().flatten(),
                        s.get_chatterbox_exaggeration().unwrap_or(0.5),
                        s.get_chatterbox_use_hd().unwrap_or(false),
                    )
                })
                .unwrap_or((None, 0.5, false));
            replicate::invoke_chatterbox_tts(text, ref_url, exaggeration, use_hd).await
        }
        "supertonic" => {
            let (server_url, voice, speed) = _state
                .as_ref()
                .map(|s| {
                    (
                        s.get_supertonic_server_url()
                            .unwrap_or_else(|_| supertonic::DEFAULT_SERVER_URL.to_string()),
                        s.get_supertonic_voice()
                            .unwrap_or_else(|_| supertonic::DEFAULT_VOICE.to_string()),
                        s.get_supertonic_speed()
                            .unwrap_or(supertonic::DEFAULT_SPEED),
                    )
                })
                .unwrap_or((
                    supertonic::DEFAULT_SERVER_URL.to_string(),
                    supertonic::DEFAULT_VOICE.to_string(),
                    supertonic::DEFAULT_SPEED,
                ));
            // The Supertonic setting is the engine's own trim; the voice rate
            // scales it, so 1.0x leaves it exactly where it was.
            let speed = (speed
                * rate::effective("supertonic", stored_rate(_state.as_ref()))
                    .unwrap_or(rate::DEFAULT_RATE))
            .clamp(0.5, 2.0);
            supertonic::invoke_supertonic_tts(text, server_url, voice, speed).await
        }
        // The System Voice, through `say` with no `-v`: the only way to speak
        // with a Siri voice. Straight to the speakers rather than to a file
        // and back, and pointed at the chosen speaker (`say -a`). Refused
        // outright when the System Voice is not a Siri voice, so no caller
        // can reach a non-Siri Mac voice by naming this engine.
        "system" => {
            if !mac_voice_allowed_logged().await {
                return Err("the System Voice is not a Siri voice".to_string());
            }
            let chosen = _state.as_ref().and_then(chosen_speaker);
            let device = crate::commands::audio_devices::say_device_argument(chosen.as_ref());
            let words_per_minute = rate::effective("system", stored_rate(_state.as_ref()))
                .and_then(rate::say_words_per_minute);
            system::speak_with_say(text, device, words_per_minute).await
        }
        "off" => {
            warn!("invoke_tts_for_provider called with 'off', this should ideally be handled by invoke_tts. Skipping.");
            Ok("TTS_DISABLED_BY_SETTING".to_string())
        }
        _ => {
            warn!(
                "Unknown TTS provider specified: '{}'. Cannot invoke.",
                provider
            );
            Err(format!("Unknown TTS provider: {}", provider))
        }
    }
}

#[tauri::command]
pub async fn get_supertonic_settings_command(
    app_handle: AppHandle,
) -> Result<serde_json::Value, String> {
    let settings_manager = crate::settings::manager::SettingsManager::new(app_handle)
        .map_err(|e| format!("Failed to create settings manager: {}", e))?;
    let audio_settings = settings_manager
        .get_audio_settings()
        .await
        .map_err(|e| format!("Failed to get audio settings: {}", e))?;
    Ok(serde_json::json!({
        "server_url": audio_settings.supertonic_server_url,
        "voice": audio_settings.supertonic_voice,
        "speed": audio_settings.supertonic_speed,
    }))
}

#[tauri::command]
pub async fn set_supertonic_settings_command(
    server_url: String,
    voice: Option<String>,
    speed: f64,
    app_handle: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    info!(
        "Setting Supertonic settings: server_url={}, voice={:?}, speed={:.2}",
        server_url, voice, speed
    );

    if !(0.5..=2.0).contains(&speed) {
        return Err(format!(
            "Supertonic speed must be between 0.5 and 2.0, got {}",
            speed
        ));
    }

    // The voice is chosen in the voice list, which writes it under the same
    // lock. Taking it here, and leaving the voice alone unless one is passed,
    // is what stops saving the server URL from writing an old voice back.
    let _change = voices::lock_voice_change().await;
    let settings_manager = crate::settings::manager::SettingsManager::new(app_handle)
        .map_err(|e| format!("Failed to create settings manager: {}", e))?;

    let mut audio_settings = settings_manager
        .get_audio_settings()
        .await
        .map_err(|e| format!("Failed to get audio settings: {}", e))?;

    audio_settings.supertonic_server_url = server_url.clone();
    if let Some(voice) = &voice {
        audio_settings.supertonic_voice = voice.clone();
    }
    audio_settings.supertonic_speed = speed;

    settings_manager
        .set_audio_settings(&audio_settings)
        .await
        .map_err(|e| format!("Failed to save Supertonic settings: {}", e))?;

    state
        .set_supertonic_server_url(server_url)
        .map_err(|e| format!("Failed to set Supertonic server URL in state: {}", e))?;
    if let Some(voice) = voice {
        state
            .set_supertonic_voice(voice)
            .map_err(|e| format!("Failed to set Supertonic voice in state: {}", e))?;
    }
    state
        .set_supertonic_speed(speed)
        .map_err(|e| format!("Failed to set Supertonic speed in state: {}", e))?;

    info!("Supertonic settings saved");
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn echo_window_covers_playback_and_a_short_tail_only() {
        assert!(within_echo_window(true, false, 0, 10_000, 4_000));
        assert!(within_echo_window(false, false, 8_000, 10_000, 4_000));
        // A fragment delivered just outside the window is not echo.
        assert!(!within_echo_window(false, false, 5_999, 10_000, 4_000));
        // Between chunks: not playing, tail long expired, queue still busy.
        assert!(within_echo_window(false, true, 1_000, 10_000, 4_000));
        // Never spoke: not in the window.
        assert!(!within_echo_window(false, false, 0, 10, 4_000));
    }

    use super::*;

    /// LAC-7987. On a Mac the default engine *is* the Mac's own voice, so the
    /// default chain is the Mac alone and nothing has to be downloaded or
    /// fetched before Juno speaks. Off macOS there is no `say`, so the default
    /// is Kokoro and the Mac still ends its chain.
    #[test]
    fn the_default_engine_speaks_with_nothing_downloaded() {
        let default = crate::constants::settings::defaults::TTS_PROVIDER;
        if cfg!(target_os = "macos") {
            assert_eq!(default, "system");
            assert_eq!(fallback_chain(default, true, false), vec!["system"]);
        } else {
            assert_eq!(default, "kokoro");
            assert_eq!(
                fallback_chain(default, true, false),
                vec!["kokoro", "system"]
            );
        }
    }

    /// While the Mac's voice is Siri (or unread), every chain ends in it.
    #[test]
    fn every_chain_ends_in_the_mac_voice_when_it_is_siri() {
        for engine in crate::tts::voices::ENGINES
            .iter()
            .copied()
            .chain(["KOKORO", "unknown"])
        {
            for kokoro_on_disk in [true, false] {
                assert_eq!(
                    fallback_chain(engine, true, kokoro_on_disk).last(),
                    Some(&"system"),
                    "{engine}"
                );
            }
        }
    }

    /// A System Voice that is not Siri is in no chain at all.
    #[test]
    fn a_non_siri_mac_voice_is_in_no_chain() {
        for engine in crate::tts::voices::ENGINES
            .iter()
            .copied()
            .chain(["KOKORO", "unknown"])
        {
            for kokoro_on_disk in [true, false] {
                assert!(
                    !fallback_chain(engine, false, kokoro_on_disk).contains(&"system"),
                    "{engine}"
                );
            }
        }
    }

    /// The Mac as the engine, with its voice not Siri: Kokoro when it is on
    /// disk, otherwise nothing speaks.
    #[test]
    fn the_mac_as_engine_without_siri_is_kokoro_or_silence() {
        assert_eq!(fallback_chain("system", false, true), vec!["kokoro"]);
        assert!(fallback_chain("system", false, false).is_empty());
        assert_eq!(fallback_chain("kokoro", false, true), vec!["kokoro"]);
        assert_eq!(fallback_chain("kokoro", false, false), vec!["kokoro"]);
        assert_eq!(
            fallback_chain("elevenlabs", false, false),
            vec!["elevenlabs", "kokoro"]
        );
        assert_eq!(fallback_chain("system", true, true), vec!["system"]);
    }

    /// LAC-8225. The shipped default, a System Voice that is positively not
    /// Siri, and no Kokoro model: nothing speaks, and that is the decision
    /// rather than an oversight. See `fallback_chain`'s own docs for why the
    /// alternative was rejected. This pins the *default* path specifically,
    /// which is what LAC-7987 changed: before it, reaching an empty chain
    /// took somebody choosing the Mac's voice themselves.
    #[test]
    fn the_default_path_without_siri_is_deliberate_silence() {
        let default = crate::constants::settings::defaults::TTS_PROVIDER;
        let chain = fallback_chain(default, false, false);
        if cfg!(target_os = "macos") {
            assert!(
                chain.is_empty(),
                "the default chain should be empty, got {chain:?}"
            );
            assert_eq!(
                effective_engine(default, false, false, AccountKeys::default()),
                None,
                "an empty chain prepares nothing, and the utterance is NO_VOICE"
            );
            // The model landing on disk is the whole difference.
            assert_eq!(fallback_chain(default, false, true), vec!["kokoro"]);
        } else {
            // No `say` off macOS, so the default is Kokoro and speaks here.
            assert_eq!(chain, vec!["kokoro"], "{default}");
        }
        // Picking a Siri voice in Read and Speak clears it, on every platform:
        // the condition is a setting, not a property of the install.
        assert!(!fallback_chain(default, true, false).is_empty());
    }

    /// LAC-8225's premise, as a tripwire. The decision to let the chain stay
    /// empty rests on there being no engine that can speak for free: Kokoro
    /// is a download, Supertonic needs a server, the rest need an account
    /// key. If a credential-free, download-free engine is ever added, this
    /// fails, and "prefer an engine that can actually speak" becomes possible
    /// at no cost to a fresh install. Make the decision again then.
    #[test]
    fn no_engine_but_the_mac_is_free() {
        for engine in crate::tts::voices::ENGINES.iter().copied() {
            let free = crate::tts::voices::engine_needs(engine).nothing();
            assert_eq!(
                free,
                engine == "system",
                "{engine} is free={free}; LAC-8225 assumed only the Mac's voice is"
            );
        }
    }

    /// LAC-6340. ElevenLabs with no key cannot speak, so the engine that
    /// actually speaks the next line is Kokoro, and Kokoro is what has to be
    /// warm and cached. Juno used to prepare the configured engine and
    /// release Kokoro, which cost a 2.0 s model load on the launch greeting
    /// every launch.
    #[test]
    fn a_keyless_cloud_engine_prepares_the_engine_that_speaks() {
        for engine in ["elevenlabs", "replicate", "chatterbox"] {
            assert_eq!(
                effective_engine(engine, true, true, AccountKeys::default()),
                Some("kokoro"),
                "{engine}"
            );
        }
    }

    /// A key present means the cloud engine is what gets ready, so the
    /// memory the release was built to free stays free. Whether the call
    /// then succeeds is not knowable here, and a network failure still costs
    /// one load; a missing key is the case that costs it on every launch.
    #[test]
    fn a_cloud_engine_with_its_key_is_what_gets_ready() {
        let keys = AccountKeys {
            elevenlabs: true,
            replicate: false,
        };
        assert_eq!(
            effective_engine("elevenlabs", true, true, keys),
            Some("elevenlabs")
        );
        assert_eq!(
            effective_engine("chatterbox", true, true, keys),
            Some("kokoro"),
            "Chatterbox speaks with the Replicate key, which is not set here"
        );
    }

    /// Kokoro with nothing on disk is still prepared when it is the engine
    /// somebody chose: preparing it is what starts the download, which is
    /// the point of warming at launch.
    #[test]
    fn the_chosen_engine_is_prepared_whatever_it_costs() {
        for on_disk in [true, false] {
            assert_eq!(
                effective_engine("kokoro", true, on_disk, AccountKeys::default()),
                Some("kokoro")
            );
        }
    }

    /// But Kokoro with nothing on disk never stands in for somebody else's
    /// engine: that is an 82 MB download started behind a fallback, and the
    /// greeting would wait on it before speaking. The Mac's voice is ready
    /// now, so it is what gets prepared.
    #[test]
    fn a_download_is_not_a_fallback() {
        assert_eq!(
            effective_engine("elevenlabs", true, false, AccountKeys::default()),
            Some("system")
        );
        assert_eq!(
            effective_engine("elevenlabs", true, true, AccountKeys::default()),
            Some("kokoro"),
            "on disk, Kokoro stands in and the Mac's voice is not needed"
        );
    }

    /// Nothing can stand in and the chosen engine cannot speak: it is still
    /// what gets prepared, exactly as before this existed. It will fail, and
    /// preparing nothing at all would be worse.
    #[test]
    fn the_chosen_engine_stands_when_nothing_can_replace_it() {
        assert_eq!(
            effective_engine("elevenlabs", false, false, AccountKeys::default()),
            Some("elevenlabs"),
            "no Siri voice, no Kokoro on disk: the chain has no stand-in"
        );
    }

    /// Nothing to prepare: speech off, no engine at all, or a chain that is
    /// empty because the System Voice is not Siri and Kokoro is not on disk.
    #[test]
    fn nothing_is_prepared_when_nothing_can_speak() {
        let keys = AccountKeys {
            elevenlabs: true,
            replicate: true,
        };
        assert_eq!(effective_engine("off", true, true, keys), None);
        assert_eq!(effective_engine("", true, true, keys), None);
        assert_eq!(effective_engine("  ", true, true, keys), None);
        assert_eq!(effective_engine("system", false, false, keys), None);
    }

    /// The Mac's voice and Kokoro need no account, so a missing key is never
    /// the reason a chain moves past them.
    #[test]
    fn the_local_engines_need_no_account() {
        let no_keys = AccountKeys::default();
        assert!(no_keys.has_key_for("system"));
        assert!(no_keys.has_key_for("kokoro"));
        assert!(no_keys.has_key_for("supertonic"));
        assert!(!no_keys.has_key_for("elevenlabs"));
        assert!(!no_keys.has_key_for("chatterbox"));
    }

    /// `AccountKeys::present_for` reads the primary's key and no other, on
    /// the grounds that nothing a chain falls through to needs an account.
    /// A chain that gained a second cloud engine would have that engine's
    /// key read as absent, and would be prepared as if it could never speak.
    #[test]
    fn no_chain_falls_through_to_a_second_keyed_engine() {
        for engine in crate::tts::voices::ENGINES
            .iter()
            .copied()
            .chain(["KOKORO", "unknown"])
        {
            for mac_allowed in [true, false] {
                for kokoro_on_disk in [true, false] {
                    let chain = fallback_chain(engine, mac_allowed, kokoro_on_disk);
                    for later in chain.iter().skip(1) {
                        assert!(
                            account_keys::KeyedEngine::from_id(later).is_none(),
                            "{engine} falls through to {later}, which needs an account key"
                        );
                    }
                }
            }
        }
    }

    /// LAC-6340. The TurnTiming line has to name the engine that produced
    /// the audio, and the Mac's voice produces a status rather than audio
    /// because `say` speaks it directly. Reading that as "nothing spoke"
    /// would leave `tts=-` on every turn the Mac's voice took, which is the
    /// commonest fallback there is.
    #[test]
    fn the_macs_voice_counts_as_having_spoken() {
        assert!(rendered_was_spoken("TTS_COMPLETED"));
        assert!(rendered_was_spoken("UklGRiQAAABXQVZF"));
        for status in [
            "TTS_DISABLED_BY_SETTING",
            "TTS_CONTENT_FILTERED",
            "TTS_ALREADY_PLAYING",
            "TTS_SOUND_DISABLED",
            "TTS_STOPPED_BY_USER",
            NO_VOICE,
        ] {
            assert!(!rendered_was_spoken(status), "{status}");
        }
    }

    /// Offline or on a network error: the Mac's voice when it is Siri, then
    /// Kokoro on disk, then nothing.
    #[test]
    fn the_local_floor_is_never_a_non_siri_mac_voice() {
        assert_eq!(local_floor(true, false), Some("system"));
        assert_eq!(local_floor(false, true), Some("kokoro"));
        assert_eq!(local_floor(false, false), None);
    }

    /// While Kokoro downloads, the Mac stands in (and says why) only when its
    /// voice is Siri; otherwise neither line is said.
    #[test]
    fn the_download_stand_in_needs_a_siri_voice() {
        assert!(mac_stands_in_for_download(true));
        assert!(!mac_stands_in_for_download(false));
    }

    /// Silence is a status, so it is never mistaken for audio to decode.
    #[test]
    fn no_voice_is_a_status_not_audio() {
        assert!(is_status_result(NO_VOICE));
    }

    #[test]
    fn holding_stops_every_player_once_and_releasing_resumes_them() {
        let now = std::time::Instant::now();
        let mut audio = AudioProcesses::new();
        assert!(!audio.register(11), "nothing held: the player runs");
        assert_eq!(audio.hold(now), vec![11]);
        assert!(audio.hold(now).is_empty(), "a second hold signals nothing");
        assert_eq!(audio.release(), vec![11]);
        assert!(
            audio.release().is_empty(),
            "a second release signals nothing"
        );
    }

    #[test]
    fn a_player_started_while_held_is_stopped_at_once_and_resumed_with_the_rest() {
        // The next sentence of the answer starts while the person is still
        // dictating. It must not play into the open microphone.
        let mut audio = AudioProcesses::new();
        assert!(audio.hold(std::time::Instant::now()).is_empty());
        assert!(audio.register(21), "held: stop it the moment it registers");
        assert_eq!(audio.release(), vec![21]);
        assert!(!audio.register(22), "released: the next player runs");
    }

    #[test]
    fn a_finished_player_is_not_resumed() {
        let mut audio = AudioProcesses::new();
        audio.register(31);
        audio.register(32);
        audio.hold(std::time::Instant::now());
        audio.unregister(31);
        assert_eq!(audio.release(), vec![32]);
    }

    #[test]
    fn a_leaked_hold_cannot_silence_juno_for_good() {
        let start = std::time::Instant::now();
        let mut audio = AudioProcesses::new();
        audio.register(41);
        audio.hold(start);
        assert!(
            audio
                .release_if_stale(start + std::time::Duration::from_secs(30))
                .is_empty(),
            "a dictation-length hold is honoured"
        );
        assert_eq!(audio.release_if_stale(start + STALE_HOLD), vec![41]);
        assert!(
            !audio.register(42),
            "after the stale release the next player runs"
        );
    }

    #[test]
    fn test_filter_code_blocks() {
        let input = "Here's some text ```rust\nfn hello() {\n    println!(\"world\");\n}\n``` and more text.";
        // Minimal filtering retains code; only whitespace normalized
        let result = filter_tts_content(input);
        assert!(result.contains("```"));
    }

    #[test]
    fn test_filter_inline_code() {
        let input = "Use the `console.log()` function to debug your `variable` values.";
        let result = filter_tts_content(input);
        assert!(result.contains("`console.log()`"));
    }

    #[test]
    fn test_filter_jsx_tags() {
        let input = "Here's a React component: <Card><CardContent><div className=\"flex justify-center my-4\">Hello</div></CardContent></Card>";
        let result = filter_tts_content(input);
        assert!(result.contains("<Card>"));
    }

    #[test]
    fn test_filter_html_tags() {
        let input = "This is <strong>bold</strong> and <em>italic</em> text.";
        let result = filter_tts_content(input);
        assert!(result.contains("<strong>bold</strong>"));
    }

    #[test]
    fn test_filter_function_calls() {
        let input = "Call the function getData() and then processResult(data) to continue.";
        let result = filter_tts_content(input);
        assert!(result.contains("getData()"));
    }

    #[test]
    fn test_filter_method_chaining() {
        let input = "Use object.method().anotherMethod() to chain calls.";
        let result = filter_tts_content(input);
        assert!(result.contains("object.method().anotherMethod()"));
    }

    #[test]
    fn test_filter_property_access() {
        let input = "Access config.server.port for the port number.";
        let result = filter_tts_content(input);
        assert!(result.contains("config.server.port"));
    }

    #[test]
    fn test_filter_urls_and_paths() {
        let input =
            "Visit https://example.com or check /home/user/file.txt and ~/documents/readme.md";
        let result = filter_tts_content(input);
        assert!(result.contains("https://example.com"));
    }

    #[test]
    fn test_filter_programming_keywords() {
        let input = "const myVar = 5; let result = getData(); if (condition) { return value; }";
        let result = filter_tts_content(input);
        assert!(result.contains("const myVar = 5;"));
    }

    #[test]
    fn test_filter_emojis() {
        let input = "Hello world! 😀 This is great! 🎉 Let's code! 💻";
        let result = filter_tts_content(input);
        assert!(result.contains("😀"));
    }

    #[test]
    fn test_filter_json_structures() {
        let input =
            "The config is {\"port\": 8080, \"host\": \"localhost\"} and array is [1, 2, 3].";
        let result = filter_tts_content(input);
        assert!(result.contains("\"port\": 8080"));
    }

    #[test]
    fn test_filter_css() {
        let input = "Add .button { color: red; } to your stylesheet.";
        let result = filter_tts_content(input);
        assert!(result.contains(".button { color: red; }"));
    }

    #[test]
    fn test_mostly_code_content_returns_not_empty() {
        let input = "```javascript\nconst x = 5;\n```";
        // Minimal filtering keeps content
        let result = filter_tts_content(input);
        assert!(!result.is_empty());
    }

    #[test]
    fn test_jsx_example_from_logs() {
        let input = "<Card><CardContent><div className=\"flex justify-center my-4\">Content here</div></CardContent></Card>";
        let result = filter_tts_content(input);
        assert!(result.contains("Content here"));
    }

    #[test]
    fn test_preserve_normal_text() {
        let input = "This is a normal sentence with regular words and punctuation.";
        let result = filter_tts_content(input);
        assert_eq!(result, input);
    }

    #[test]
    fn test_mixed_content() {
        let input = "Here's normal text. ```code block``` More normal text with `inline code` and regular content.";
        let result = filter_tts_content(input);
        // Ensure content is largely preserved and whitespace normalized
        assert!(result.contains("```code block```"));
        assert!(result.contains("inline code"));
    }

    #[test]
    fn test_whitespace_normalization() {
        let input = "Multiple    spaces   and\n\nnewlines\t\tand\ttabs.";
        let expected = "Multiple spaces and newlines and tabs.";
        let result = filter_tts_content(input);
        assert_eq!(result, expected);
    }

    #[test]
    fn test_empty_input() {
        let input = "";
        let result = filter_tts_content(input);
        assert_eq!(result, "");
    }

    #[test]
    fn test_variable_assignments() {
        let input = "Set myVariable = 42 and config: value to proceed.";
        let result = filter_tts_content(input);
        assert!(result.contains("myVariable = 42"));
        assert!(result.contains("config: value"));
    }
    #[test]
    fn queue_speaks_chunks_in_the_order_they_arrived() {
        let mut queue = SpeechQueue::new();
        assert!(
            queue.push("one".to_string()),
            "first push starts the worker"
        );
        assert!(!queue.push("two".to_string()), "worker already running");
        assert!(!queue.push("three".to_string()));
        assert_eq!(queue.pop_or_finish().as_deref(), Some("one"));
        assert_eq!(queue.pop_or_finish().as_deref(), Some("two"));
        assert_eq!(queue.pop_or_finish().as_deref(), Some("three"));
        assert!(
            queue.is_busy(),
            "worker is still in its run until it finds the queue empty"
        );
        assert_eq!(queue.pop_or_finish(), None);
        assert!(!queue.is_busy());
    }

    #[test]
    fn a_chunk_after_the_worker_left_starts_a_new_worker() {
        let mut queue = SpeechQueue::new();
        assert!(queue.push("a".to_string()));
        assert_eq!(queue.pop_or_finish().as_deref(), Some("a"));
        assert_eq!(queue.pop_or_finish(), None);
        assert!(queue.push("b".to_string()));
        assert_eq!(queue.pop_or_finish().as_deref(), Some("b"));
    }

    #[test]
    fn clear_drops_pending_chunks_but_keeps_the_worker_slot() {
        let mut queue = SpeechQueue::new();
        queue.push("playing".to_string());
        queue.push("pending one".to_string());
        queue.push("pending two".to_string());
        assert_eq!(queue.pop_or_finish().as_deref(), Some("playing"));
        queue.stop();
        assert!(
            queue.is_busy(),
            "the worker is still finishing the chunk in flight"
        );
        assert!(!queue.push("next turn".to_string()), "no second worker");
        assert_eq!(queue.pop_or_finish().as_deref(), Some("next turn"));
        assert_eq!(queue.pop_or_finish(), None);
    }

    #[test]
    fn abandon_empties_the_queue_and_frees_the_slot() {
        let mut queue = SpeechQueue::new();
        queue.push("x".to_string());
        queue.push("y".to_string());
        queue.abandon();
        assert!(!queue.is_busy());
        assert_eq!(queue.try_pop(), None);
        assert!(
            queue.push("z".to_string()),
            "a new worker starts for the next chunk"
        );
    }

    #[test]
    fn try_pop_takes_the_next_chunk_without_ending_the_run() {
        let mut queue = SpeechQueue::new();
        queue.push("a".to_string());
        queue.push("b".to_string());
        assert_eq!(queue.pop_or_finish().as_deref(), Some("a"));
        assert_eq!(queue.try_pop().as_deref(), Some("b"));
        assert_eq!(queue.try_pop(), None);
        assert!(queue.is_busy(), "only pop_or_finish ends the run");
    }

    /// Kokoro standing in for a Mac voice that is not Siri hands back audio
    /// while the setting still says "system", so only the result can decide.
    #[test]
    fn only_audio_is_rendered_ahead_of() {
        assert!(renders_ahead(&Ok(
            "UklGRiQAAABXQVZFZm10IBAAAAABAAEA+/8=".to_string()
        )));
        assert!(!renders_ahead(&Ok("TTS_COMPLETED".to_string())));
        assert!(!renders_ahead(&Ok(NO_VOICE.to_string())));
        assert!(!renders_ahead(&Err("engine failed".to_string())));
    }

    #[test]
    fn statuses_are_told_apart_from_audio() {
        for status in [
            "TTS_COMPLETED",
            "TTS_STOPPED_BY_USER",
            "TTS_DISABLED_BY_SETTING",
            "TTS_CONTENT_FILTERED",
            "TTS_SOUND_DISABLED",
        ] {
            assert!(is_status_result(status));
        }
        assert!(!is_status_result("UklGRiQAAABXQVZFZm10IBAAAAABAAEA+/8="));
    }
    #[test]
    fn chunks_from_a_stopped_turn_are_dropped() {
        let mut queue = SpeechQueue::new();
        assert_eq!(queue.push_turn("first".to_string()), Some(true));
        queue.stop();
        assert_eq!(queue.try_pop(), None, "stop cleared what was queued");
        assert_eq!(
            queue.push_turn("still streaming from the cancelled turn".to_string()),
            None
        );
        assert_eq!(queue.try_pop(), None);
    }

    #[test]
    fn a_new_turn_speaks_after_a_stop() {
        let mut queue = SpeechQueue::new();
        queue.stop();
        assert_eq!(queue.push_turn("old".to_string()), None);
        let before = queue.generation;
        queue.begin_turn();
        assert!(queue.generation > before);
        assert_eq!(queue.push_turn("new".to_string()), Some(true));
        assert_eq!(queue.pop_or_finish().as_deref(), Some("new"));
    }

    #[test]
    fn begin_turn_drops_the_previous_turns_pending_speech() {
        let mut queue = SpeechQueue::new();
        queue.push_turn("old one".to_string());
        queue.push_turn("old two".to_string());
        queue.begin_turn();
        assert_eq!(queue.push_turn("new".to_string()), Some(false));
        assert_eq!(queue.try_pop().as_deref(), Some("new"));
        assert_eq!(queue.try_pop(), None);
    }

    #[test]
    fn speech_outside_a_turn_ignores_the_stop_latch() {
        let mut queue = SpeechQueue::new();
        queue.stop();
        assert!(queue.push("timer done".to_string()));
        assert_eq!(queue.pop_or_finish().as_deref(), Some("timer done"));
    }
}
