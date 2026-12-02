//! Juno's in-process player for audio that is already rendered.
//!
//! The launch greeting is rendered before it is needed (`prerender.rs`) and
//! played from here the moment the bar appears. Replies from engines that hand
//! back audio play from here when a speaker is chosen (`rendered.rs`). This
//! module only plays samples; it never synthesises speech. The Mac's own voice
//! is always `say` with no `-v` (see `system.rs`), because that is the only way
//! a third-party app can speak with a Siri voice: AVFoundation lists no Siri
//! voices to apps.
//!
//! # How a line plays
//!
//! 1. The samples go into a [`Session`]'s [`PlaybackBuffer`], and a cpal output
//!    stream on the speaker chosen in Settings pulls them out, resampled to the
//!    device's rate. That is how the Speaker setting applies to it.
//! 2. A stop marks the session stopped, and the next audio callback is silence.
//! 3. A speaker that disappears mid-line is replaced by the system output at
//!    once, and the samples it had not taken play there ([`watch`]).
//!
//! # What a `say` pid would give, and where it comes from here
//!
//! - "audio started" ([`crate::turn_timing::Stage::FirstAudio`]): the first
//!   frame the device actually plays;
//! - the echo hold (#720): the audio callback plays silence and does not
//!   advance while [`crate::tts::is_held_silent`] is true, so Juno picks up
//!   mid-word when the microphone closes, as `SIGCONT` does for `say`;
//! - Escape: [`stop_all`], reached from the one place every stop goes through
//!   (`kill_audio_processes`).
//!
//! The playback buffer, the session that stop and start race on, and the loop
//! that watches a line are plain Rust, tested without a speaker.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex as StdMutex, MutexGuard};
use std::time::{Duration, Instant};
use tauri_plugin_voice_transcription::DeviceChoice;

/// A device that takes no samples for this long, while Juno is not held
/// silent, has gone quiet without saying so, or never started. A device macOS
/// reports as gone is replaced without waiting.
pub const DEVICE_STALL: Duration = Duration::from_secs(5);

/// A render that stopped sending samples without its end marker is treated
/// as finished once everything it sent has played and this long has passed.
pub const RENDER_STALL: Duration = Duration::from_millis(1_500);

// ---------------------------------------------------------------------------
// The playback buffer
// ---------------------------------------------------------------------------

/// Where a sentence's playback is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackState {
    /// Nothing has been rendered yet.
    Waiting,
    /// Samples are arriving or playing.
    Playing,
    /// Everything rendered has played, or the sentence was stopped.
    Done,
}

/// The samples of one line, between the renderer and the device.
///
/// Stores mono samples at the rendered rate and resamples linearly as the
/// device pulls, so nothing needs the device's rate before it is open.
#[derive(Debug)]
pub struct PlaybackBuffer {
    samples: VecDeque<f32>,
    source_rate: f64,
    /// Fractional read position into `samples`.
    position: f64,
    rendered: bool,
    stopped: bool,
    received_any: bool,
    played_any: bool,
    last_push: Option<Instant>,
}

impl Default for PlaybackBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl PlaybackBuffer {
    pub fn new() -> Self {
        Self {
            samples: VecDeque::new(),
            source_rate: 22_050.0,
            position: 0.0,
            rendered: false,
            stopped: false,
            received_any: false,
            played_any: false,
            last_push: None,
        }
    }

    /// Samples from the render. Ignored once stopped.
    pub fn push(&mut self, samples: &[f32], source_rate: f64, now: Instant) {
        if self.stopped || samples.is_empty() {
            return;
        }
        if source_rate.is_finite() && source_rate > 0.0 {
            self.source_rate = source_rate;
        }
        self.samples.extend(samples.iter().copied());
        self.received_any = true;
        self.last_push = Some(now);
    }

    /// Nothing more is coming.
    pub fn finish_render(&mut self) {
        self.rendered = true;
    }

    /// Escape, a new turn, or a failure: silence from the next callback on.
    pub fn stop(&mut self) {
        self.stopped = true;
        self.samples.clear();
        self.position = 0.0;
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    /// Give the samples' memory back once a line is over. cpal 0.15 never
    /// frees a stream opened on a chosen device (its disconnect listener holds
    /// the stream), so that stream's callback keeps this buffer alive.
    pub fn release(&mut self) {
        self.samples = VecDeque::new();
        self.position = 0.0;
    }

    /// The end marker arrived.
    pub fn is_rendered(&self) -> bool {
        self.rendered
    }

    /// Everything rendered, at its own rate, for a render nobody
    /// plays. `None` when nothing was rendered.
    pub fn take_all(&mut self) -> Option<(Vec<f32>, f64)> {
        if self.samples.is_empty() {
            return None;
        }
        self.position = 0.0;
        Some((self.samples.drain(..).collect(), self.source_rate))
    }

    /// Samples the device has not taken yet.
    pub fn remaining(&self) -> usize {
        self.samples.len()
    }

    pub fn received_any(&self) -> bool {
        self.received_any
    }

    pub fn played_any(&self) -> bool {
        self.played_any
    }

    /// Fill `out` (mono frames at `out_rate`). While `held` the output is
    /// silence and the position does not move, so the sentence resumes from
    /// the same sample. Returns how many frames carried speech.
    pub fn fill(&mut self, out: &mut [f32], out_rate: f64, held: bool) -> usize {
        out.fill(0.0);
        if self.stopped || held || !(out_rate.is_finite() && out_rate > 0.0) {
            return 0;
        }
        let step = self.source_rate / out_rate;
        let mut written = 0;
        for slot in out.iter_mut() {
            let index = self.position.floor() as usize;
            let Some(&current) = self.samples.get(index) else {
                break;
            };
            let next = match self.samples.get(index + 1) {
                Some(&next) => next,
                // The last sample of a finished render fades to zero. One
                // still rendering waits for the next buffer instead.
                None if self.rendered => 0.0,
                None => break,
            };
            let fraction = (self.position - index as f64) as f32;
            *slot = current + (next - current) * fraction;
            self.position += step;
            written += 1;
        }
        let consumed = (self.position.floor() as usize).min(self.samples.len());
        self.samples.drain(..consumed);
        self.position -= consumed as f64;
        if written > 0 {
            self.played_any = true;
        }
        written
    }

    /// Where playback is. A render that went quiet without its end marker
    /// counts as finished after [`RENDER_STALL`], once its samples have played.
    pub fn state(&self, now: Instant) -> PlaybackState {
        if self.stopped {
            return PlaybackState::Done;
        }
        if !self.received_any {
            return if self.rendered {
                PlaybackState::Done
            } else {
                PlaybackState::Waiting
            };
        }
        let stalled = self
            .last_push
            .is_some_and(|at| now.saturating_duration_since(at) >= RENDER_STALL);
        // Without the end marker the last sample waits for a neighbour that
        // is never coming, so a stalled render ends with at most that one left.
        let drained = self.samples.is_empty() && self.rendered;
        let stalled_out = stalled && self.samples.len() <= 1;
        if drained || stalled_out {
            PlaybackState::Done
        } else {
            PlaybackState::Playing
        }
    }
}

/// Whether the device is still pulling samples. Without this, a speaker that
/// vanishes leaves its line "playing" for ever and nothing after it speaks.
#[derive(Debug)]
pub struct DeviceProgress {
    remaining: usize,
    since: Instant,
}

impl DeviceProgress {
    pub fn new(now: Instant) -> Self {
        Self {
            remaining: usize::MAX,
            since: now,
        }
    }

    /// True once the same `remaining` samples have waited [`DEVICE_STALL`].
    /// Time spent held silent does not count.
    pub fn stuck(&mut self, remaining: usize, held: bool, now: Instant) -> bool {
        if held || remaining != self.remaining {
            self.remaining = remaining;
            self.since = now;
            return false;
        }
        now.saturating_duration_since(self.since) >= DEVICE_STALL
    }
}

// ---------------------------------------------------------------------------
// The session, and what starts and stops one
// ---------------------------------------------------------------------------

/// One line in flight. Shared by whoever fills it, the audio callback (which
/// pulls) and whoever stops it.
#[derive(Debug)]
pub struct Session {
    buffer: StdMutex<PlaybackBuffer>,
}

impl Session {
    fn new() -> Self {
        Self {
            buffer: StdMutex::new(PlaybackBuffer::new()),
        }
    }

    /// The buffer. A poisoned lock still holds a usable buffer, and the audio
    /// callback must never panic.
    pub fn buffer(&self) -> MutexGuard<'_, PlaybackBuffer> {
        self.buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn push(&self, samples: &[f32], source_rate: f64) {
        self.buffer().push(samples, source_rate, Instant::now());
    }

    pub fn finish_render(&self) {
        self.buffer().finish_render();
    }

    pub fn stop(&self) {
        self.buffer().stop();
    }

    pub fn is_stopped(&self) -> bool {
        self.buffer().is_stopped()
    }
}

// ---------------------------------------------------------------------------
// What is playing now
// ---------------------------------------------------------------------------

/// The one line playing now.
///
/// Start and stop race: Escape can land between the caller's stop check and
/// the session becoming current. `stop_speech` sets the stop flag and then
/// takes the current session under this lock; [`Speaker::adopt`] makes its
/// session current under the same lock and then reads the flag. Either the
/// stop sees the session or the session sees the flag.
#[derive(Debug, Default)]
pub struct Speaker {
    current: StdMutex<Option<Arc<Session>>>,
}

impl Speaker {
    pub const fn new() -> Self {
        Self {
            current: StdMutex::new(None),
        }
    }

    fn current(&self) -> MutexGuard<'_, Option<Arc<Session>>> {
        self.current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Make a filled session current, stopping whatever was playing: only
    /// one thing plays at a time. False when a stop was requested first, and
    /// then nothing plays.
    pub fn adopt(&self, session: Arc<Session>, stop_requested: impl Fn() -> bool) -> bool {
        let previous = self.current().replace(session.clone());
        if let Some(previous) = previous {
            previous.stop();
        }
        if stop_requested() {
            self.end(&session);
            session.stop();
            return false;
        }
        true
    }

    /// Stop whatever is playing. True when something was.
    pub fn stop_all(&self) -> bool {
        match self.current().take() {
            Some(session) => {
                session.stop();
                true
            }
            None => false,
        }
    }

    /// Give up on a line that could not reach the speaker.
    pub fn abandon(&self, session: &Arc<Session>) {
        session.stop();
        self.end(session);
    }

    /// The line is over. Only clears it if it is still the current one.
    pub fn end(&self, session: &Arc<Session>) {
        let mut current = self.current();
        if current
            .as_ref()
            .is_some_and(|now| Arc::ptr_eq(now, session))
        {
            *current = None;
        }
    }

    #[cfg(test)]
    pub fn is_current(&self, session: &Arc<Session>) -> bool {
        self.current()
            .as_ref()
            .is_some_and(|now| Arc::ptr_eq(now, session))
    }
}

/// What [`play_pcm`] did with a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Spoken {
    /// Played or stopped: a `TTS_*` status for the caller.
    Status(&'static str),
    /// Could not be played. The reason is for the log only.
    Unplayable(String),
}

// ---------------------------------------------------------------------------
// Watching a line play
// ---------------------------------------------------------------------------

/// The speaker a line is actually playing on, which is not always the one
/// asked for. Displays as the log names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedOn {
    pub name: String,
    pub uid: String,
    /// The speaker asked for, when another one is standing in for it.
    pub fallback_from: Option<String>,
}

impl std::fmt::Display for OpenedOn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.fallback_from {
            Some(asked) => write!(f, "{} (fallback from {asked})", self.name),
            None => f.write_str(&self.name),
        }
    }
}

/// A stream taking a session's samples. Dropping it closes it.
pub trait Output {
    fn opened_on(&self) -> &OpenedOn;
    /// The system said this device no longer exists.
    fn is_gone(&self) -> bool;
}

/// What the player thread reports.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PlayerEvent {
    /// The first samples are in the buffer.
    Rendering,
    /// The device played the first frame.
    Audible {
        device_open_ms: u128,
        opened_on: OpenedOn,
    },
    /// Done or stopped.
    Finished,
    Failed(String),
}

/// Play `session` to its end, reporting as it goes.
///
/// `open(None)` opens the speaker for the line. `open(Some(lost))` opens a
/// replacement for one that disappeared; the session keeps its position, so
/// the replacement carries on from the first sample nobody took.
fn watch<O: Output>(
    session: &Session,
    mut open: impl FnMut(Option<&OpenedOn>) -> Result<O, String>,
    held: impl Fn() -> bool,
    mut report: impl FnMut(PlayerEvent),
) {
    let opening = Instant::now();
    let mut output = match open(None) {
        Ok(output) => output,
        Err(e) => return report(PlayerEvent::Failed(e)),
    };
    let device_open_ms = opening.elapsed().as_millis();

    let mut told_rendering = false;
    let mut told_audible = false;
    let mut progress = DeviceProgress::new(Instant::now());
    loop {
        let (state, received, played, remaining) = {
            let buffer = session.buffer();
            (
                buffer.state(Instant::now()),
                buffer.received_any(),
                buffer.played_any(),
                buffer.remaining(),
            )
        };
        if received && !told_rendering {
            told_rendering = true;
            report(PlayerEvent::Rendering);
        }
        if played && !told_audible {
            told_audible = true;
            report(PlayerEvent::Audible {
                device_open_ms,
                opened_on: output.opened_on().clone(),
            });
        }
        if state == PlaybackState::Done {
            break;
        }
        if output.is_gone() {
            let lost = output.opened_on().clone();
            // Close the dead stream before its replacement can pull samples.
            drop(output);
            output = match open(Some(&lost)) {
                Ok(output) => output,
                // A stop that landed while looking for one is not a failure.
                Err(_) if session.is_stopped() => return report(PlayerEvent::Finished),
                Err(e) => return report(PlayerEvent::Failed(e)),
            };
            progress = DeviceProgress::new(Instant::now());
            continue;
        }
        if progress.stuck(remaining, held(), Instant::now()) {
            return report(PlayerEvent::Failed(
                "the speaker stopped taking audio".to_string(),
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    // Let the last callback's samples leave the device before closing.
    let heard_to_the_end = {
        let buffer = session.buffer();
        buffer.played_any() && !buffer.is_stopped()
    };
    if heard_to_the_end {
        std::thread::sleep(Duration::from_millis(40));
    }
    drop(output);
    report(PlayerEvent::Finished);
}

// ---------------------------------------------------------------------------
// macOS
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use std::sync::atomic::{AtomicBool, Ordering};
    use tauri_plugin_voice_transcription::{device_uid, find_device};
    use tracing::{info, warn};

    static SPEAKER: Speaker = Speaker::new();

    /// How often, and how many times, to ask for a system output after a
    /// speaker disappears. macOS can name the dead one as default for a moment.
    const REPLACEMENT_RETRY: Duration = Duration::from_millis(25);
    const REPLACEMENT_ATTEMPTS: u32 = 40;

    pub fn stop_all() {
        if SPEAKER.stop_all() {
            info!("[Player] Stopped playing");
        }
    }

    /// The speaker chosen in Settings, found by its UID, or the system output
    /// when none was chosen or the chosen one is not connected.
    /// The second value is the chosen speaker's name when the system output is
    /// standing in for it.
    fn output_device(choice: Option<&DeviceChoice>) -> Option<(cpal::Device, Option<String>)> {
        let host = cpal::default_host();
        if let Some(choice) = choice {
            if let Ok(devices) = host.output_devices() {
                if let Some(device) = find_device(devices, choice) {
                    return Some((device, None));
                }
            }
            warn!(
                "[Player] Speaker {} is not connected; using the system output",
                choice.label()
            );
        }
        let device = host.default_output_device()?;
        Some((device, choice.map(DeviceChoice::label)))
    }

    fn build_stream<T>(
        device: &cpal::Device,
        config: &cpal::StreamConfig,
        session: Arc<Session>,
        gone: Arc<AtomicBool>,
    ) -> Result<cpal::Stream, String>
    where
        T: cpal::SizedSample + cpal::FromSample<f32>,
    {
        let channels = (config.channels as usize).max(1);
        let out_rate = config.sample_rate.0 as f64;
        let mut mono: Vec<f32> = Vec::new();
        device
            .build_output_stream(
                config,
                move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                    let frames = data.len() / channels;
                    if mono.len() < frames {
                        mono.resize(frames, 0.0);
                    }
                    let held = crate::tts::is_held_silent();
                    session.buffer().fill(&mut mono[..frames], out_rate, held);
                    for (frame, &sample) in data.chunks_mut(channels).zip(mono.iter()) {
                        for out in frame {
                            *out = T::from_sample_(sample);
                        }
                    }
                },
                move |e| {
                    // cpal reports this for a device that was picked by
                    // identity, not for one opened as the system default.
                    if matches!(e, cpal::StreamError::DeviceNotAvailable) {
                        gone.store(true, Ordering::SeqCst);
                    }
                    warn!("[Player] Output stream error: {e}");
                },
                None,
            )
            .map_err(|e| format!("could not open the speaker: {e}"))
    }

    /// A running cpal stream on one device.
    struct SpeakerStream {
        stream: cpal::Stream,
        gone: Arc<AtomicBool>,
        opened_on: OpenedOn,
    }

    impl Output for SpeakerStream {
        fn opened_on(&self) -> &OpenedOn {
            &self.opened_on
        }

        fn is_gone(&self) -> bool {
            self.gone.load(Ordering::SeqCst)
        }
    }

    impl Drop for SpeakerStream {
        fn drop(&mut self) {
            // Pause before dropping: a CoreAudio stream on a non-default
            // device has been seen to keep running after drop (#708).
            let _ = self.stream.pause();
        }
    }

    fn open_stream(
        device: cpal::Device,
        fallback_from: Option<String>,
        session: Arc<Session>,
    ) -> Result<SpeakerStream, String> {
        let supported = device
            .default_output_config()
            .map_err(|e| format!("no output format: {e}"))?;
        let config = supported.config();
        let gone = Arc::new(AtomicBool::new(false));
        let flag = gone.clone();
        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => build_stream::<f32>(&device, &config, session, flag),
            cpal::SampleFormat::I16 => build_stream::<i16>(&device, &config, session, flag),
            cpal::SampleFormat::U16 => build_stream::<u16>(&device, &config, session, flag),
            cpal::SampleFormat::I32 => build_stream::<i32>(&device, &config, session, flag),
            other => Err(format!("unsupported output format {other:?}")),
        }?;
        stream
            .play()
            .map_err(|e| format!("could not start the speaker: {e}"))?;
        let opened_on = OpenedOn {
            name: device.name().unwrap_or_else(|_| "unnamed".to_string()),
            uid: device_uid(&device),
            fallback_from,
        };
        Ok(SpeakerStream {
            stream,
            gone,
            opened_on,
        })
    }

    /// The system output, to finish a line whose speaker disappeared.
    fn open_replacement(lost: &OpenedOn, session: &Arc<Session>) -> Result<SpeakerStream, String> {
        let asked = lost.fallback_from.as_ref().unwrap_or(&lost.name);
        let mut reason = "no other output device".to_string();
        for _ in 0..REPLACEMENT_ATTEMPTS {
            if session.is_stopped() {
                // Escape: nothing is left to hand over.
                break;
            }
            let device = cpal::default_host()
                .default_output_device()
                .filter(|device| device_uid(device) != lost.uid);
            if let Some(device) = device {
                match open_stream(device, Some(asked.clone()), session.clone()) {
                    Ok(output) => {
                        warn!(
                            "[Player] Speaker {} disappeared mid-line; continuing on {} with {} samples left",
                            lost.name,
                            output.opened_on.name,
                            session.buffer().remaining()
                        );
                        return Ok(output);
                    }
                    Err(e) => reason = e,
                }
            }
            std::thread::sleep(REPLACEMENT_RETRY);
        }
        Err(format!(
            "speaker {} disappeared and the system output could not take over: {reason}",
            lost.name
        ))
    }

    /// One sentence's playback, on its own thread: a cpal stream is not
    /// `Send`, so it is opened, watched and closed here.
    fn run_player(
        session: Arc<Session>,
        choice: Option<DeviceChoice>,
        events: tokio::sync::mpsc::UnboundedSender<PlayerEvent>,
    ) {
        watch(
            &session,
            |lost| match lost {
                Some(lost) => open_replacement(lost, &session),
                None => {
                    let (device, fallback_from) =
                        output_device(choice.as_ref()).ok_or("no output device")?;
                    open_stream(device, fallback_from, session.clone())
                }
            },
            crate::tts::is_held_silent,
            |event| {
                let _ = events.send(event);
            },
        );
    }

    /// Everything after the first buffer: mark first audio when the device
    /// plays it, drive the mouth, and wait until the sentence ends or stops.
    async fn play_out(
        session: &Arc<Session>,
        mut rx: tokio::sync::mpsc::UnboundedReceiver<PlayerEvent>,
        started: Instant,
        engine: &str,
        detail: &str,
        level_source: crate::tts::speech_level::LevelSource,
    ) -> Spoken {
        crate::tts::release_stale_hold();
        let mut level: Option<crate::tts::speech_level::SpeechLevelSession> = None;
        let mut failure: Option<String> = None;
        while let Some(event) = rx.recv().await {
            match event {
                PlayerEvent::Rendering => {}
                PlayerEvent::Audible {
                    device_open_ms,
                    opened_on,
                } => {
                    crate::turn_timing::mark(crate::turn_timing::Stage::FirstAudio);
                    level = Some(crate::tts::speech_level::begin(
                        level_source.clone(),
                        Duration::ZERO,
                    ));
                    info!(
                        "[SpeechTiming] engine={} first_audio_ms={} device_open_ms={} {} device={}",
                        engine,
                        started.elapsed().as_millis(),
                        device_open_ms,
                        detail,
                        opened_on,
                    );
                }
                PlayerEvent::Finished => break,
                PlayerEvent::Failed(e) => {
                    warn!("[Player] Playback failed: {e}");
                    failure = Some(e);
                    break;
                }
            }
        }
        drop(level);
        let stopped = session.is_stopped();
        let heard = session.buffer().played_any();
        session.buffer().release();
        SPEAKER.end(session);
        if stopped || crate::tts::is_tts_stop_requested() {
            Spoken::Status("TTS_STOPPED_BY_USER")
        } else {
            match failure {
                // Nothing was heard, so the caller can say it another way.
                // A line cut off part way is not said twice.
                Some(reason) if !heard => Spoken::Unplayable(reason),
                _ => Spoken::Status("TTS_COMPLETED"),
            }
        }
    }

    /// Spawn the player thread for a session.
    fn start_player(
        session: &Arc<Session>,
        device: Option<&DeviceChoice>,
    ) -> Result<tokio::sync::mpsc::UnboundedReceiver<PlayerEvent>, String> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let player_session = session.clone();
        let choice = device.cloned();
        std::thread::Builder::new()
            .name("juno-voice-out".to_string())
            .spawn(move || run_player(player_session, choice, tx))
            .map(|_| rx)
            .map_err(|e| format!("could not start the player: {e}"))
    }

    /// Play a complete clip on `device`, with the same stop, hold and
    /// first-audio handling as live speech.
    pub async fn play_clip(
        samples: &[f32],
        sample_rate: f64,
        device: Option<&DeviceChoice>,
        engine: &str,
        level_source: crate::tts::speech_level::LevelSource,
        stop_requested: impl Fn() -> bool,
    ) -> Spoken {
        let started = Instant::now();
        let session = Arc::new(Session::new());
        {
            let mut buffer = session.buffer();
            buffer.push(samples, sample_rate, Instant::now());
            buffer.finish_render();
        }
        if !SPEAKER.adopt(session.clone(), stop_requested) {
            return Spoken::Status("TTS_STOPPED_BY_USER");
        }
        let rx = match start_player(&session, device) {
            Ok(rx) => rx,
            Err(e) => {
                SPEAKER.abandon(&session);
                return Spoken::Unplayable(e);
            }
        };
        let detail = format!("frames={}", samples.len());
        play_out(&session, rx, started, engine, &detail, level_source).await
    }
}

/// Stop the line playing now. Every stop path reaches this through
/// `kill_audio_processes`.
#[cfg(target_os = "macos")]
pub fn stop_all() {
    mac::stop_all();
}

#[cfg(not(target_os = "macos"))]
pub fn stop_all() {}

/// Play samples rendered ahead on the chosen speaker and wait for them.
#[cfg(target_os = "macos")]
pub async fn play_pcm(samples: &[f32], sample_rate: f64, device: Option<&DeviceChoice>) -> Spoken {
    mac::play_clip(
        samples,
        sample_rate,
        device,
        "prerendered",
        crate::tts::speech_level::LevelSource::Synthetic,
        crate::tts::is_tts_stop_requested,
    )
    .await
}

/// Play a clip an engine handed back on the speaker chosen in Settings.
/// `stop_requested` is asked once the clip is current, so a stop that landed
/// while it was being decoded still silences it.
#[cfg(target_os = "macos")]
pub async fn play_rendered_clip(
    samples: &[f32],
    sample_rate: f64,
    level_source: crate::tts::speech_level::LevelSource,
    device: &DeviceChoice,
    stop_requested: impl Fn() -> bool,
) -> Spoken {
    mac::play_clip(
        samples,
        sample_rate,
        Some(device),
        "rendered",
        level_source,
        stop_requested,
    )
    .await
}

#[cfg(not(target_os = "macos"))]
pub async fn play_pcm(
    _samples: &[f32],
    _sample_rate: f64,
    _device: Option<&DeviceChoice>,
) -> Spoken {
    Spoken::Unplayable("not macOS".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- playback buffer ---

    fn now() -> Instant {
        Instant::now()
    }

    #[test]
    fn nothing_rendered_is_waiting_and_silent() {
        let mut buffer = PlaybackBuffer::new();
        let mut out = [1.0f32; 8];
        assert_eq!(buffer.fill(&mut out, 22_050.0, false), 0);
        assert!(out.iter().all(|&s| s == 0.0));
        assert_eq!(buffer.state(now()), PlaybackState::Waiting);
    }

    #[test]
    fn samples_play_in_order_at_the_same_rate() {
        let mut buffer = PlaybackBuffer::new();
        buffer.push(&[0.1, 0.2, 0.3, 0.4], 22_050.0, now());
        buffer.finish_render();
        let mut out = [0.0f32; 4];
        assert_eq!(buffer.fill(&mut out, 22_050.0, false), 4);
        assert_eq!(out, [0.1, 0.2, 0.3, 0.4]);
        assert_eq!(buffer.state(now()), PlaybackState::Done);
    }

    #[test]
    fn a_faster_device_gets_more_frames() {
        let mut buffer = PlaybackBuffer::new();
        buffer.push(&vec![0.5; 2_205], 22_050.0, now());
        buffer.finish_render();
        let mut out = vec![0.0f32; 10_000];
        let written = buffer.fill(&mut out, 48_000.0, false);
        // 0.1 s of speech is 4,800 frames at 48 kHz.
        assert!((4_799..=4_801).contains(&written), "{written}");
    }

    #[test]
    fn held_is_silent_and_resumes_from_the_same_sample() {
        let mut buffer = PlaybackBuffer::new();
        buffer.push(&[0.1, 0.2, 0.3, 0.4], 22_050.0, now());
        buffer.finish_render();
        let mut out = [0.0f32; 2];
        buffer.fill(&mut out, 22_050.0, false);
        assert_eq!(out, [0.1, 0.2]);

        let mut held = [1.0f32; 2];
        assert_eq!(buffer.fill(&mut held, 22_050.0, true), 0);
        assert_eq!(held, [0.0, 0.0]);
        assert_eq!(buffer.state(now()), PlaybackState::Playing);

        buffer.fill(&mut out, 22_050.0, false);
        assert_eq!(out, [0.3, 0.4]);
    }

    #[test]
    fn a_stop_silences_the_next_callback_and_ends_playback() {
        let mut buffer = PlaybackBuffer::new();
        buffer.push(&[0.5; 100], 22_050.0, now());
        buffer.stop();
        let mut out = [1.0f32; 10];
        assert_eq!(buffer.fill(&mut out, 22_050.0, false), 0);
        assert!(out.iter().all(|&s| s == 0.0));
        assert_eq!(buffer.state(now()), PlaybackState::Done);
        // A late buffer from the cancelled render is not played.
        buffer.push(&[0.5; 10], 22_050.0, now());
        assert_eq!(buffer.fill(&mut out, 22_050.0, false), 0);
    }

    #[test]
    fn a_render_still_running_waits_rather_than_ending() {
        let mut buffer = PlaybackBuffer::new();
        buffer.push(&[0.1, 0.2], 22_050.0, now());
        let mut out = [0.0f32; 8];
        buffer.fill(&mut out, 22_050.0, false);
        assert_eq!(buffer.state(now()), PlaybackState::Playing);
        buffer.push(&[0.3], 22_050.0, now());
        buffer.finish_render();
        buffer.fill(&mut out, 22_050.0, false);
        assert_eq!(buffer.state(now()), PlaybackState::Done);
    }

    #[test]
    fn a_render_that_goes_quiet_without_its_end_marker_still_ends() {
        let mut buffer = PlaybackBuffer::new();
        let pushed = now();
        buffer.push(&[0.1], 22_050.0, pushed);
        let mut out = [0.0f32; 4];
        buffer.fill(&mut out, 22_050.0, false);
        assert_eq!(buffer.state(pushed), PlaybackState::Playing);
        assert_eq!(buffer.state(pushed + RENDER_STALL), PlaybackState::Done);
    }

    #[test]
    fn a_speaker_that_stops_taking_audio_is_given_up_on() {
        let start = now();
        let mut progress = DeviceProgress::new(start);
        assert!(!progress.stuck(100, false, start));
        assert!(!progress.stuck(100, false, start + DEVICE_STALL / 2));
        assert!(progress.stuck(100, false, start + DEVICE_STALL));
    }

    #[test]
    fn a_speaker_that_is_playing_or_held_is_not_stuck() {
        let start = now();
        let mut progress = DeviceProgress::new(start);
        assert!(!progress.stuck(100, false, start));
        // Samples are leaving.
        assert!(!progress.stuck(50, false, start + DEVICE_STALL));
        // Held for a long dictation, then released: the clock starts again.
        assert!(!progress.stuck(50, true, start + DEVICE_STALL * 10));
        assert!(!progress.stuck(50, false, start + DEVICE_STALL * 10));
        assert!(progress.stuck(50, false, start + DEVICE_STALL * 11));
    }

    // --- sessions ---

    fn filled() -> Arc<Session> {
        let session = Arc::new(Session::new());
        session.push(&[0.5; 32], 22_050.0);
        session.finish_render();
        session
    }

    #[test]
    fn a_line_is_adopted_and_stopped_like_live_speech() {
        let speaker = Speaker::new();
        let line = filled();
        assert!(speaker.adopt(line.clone(), || false));
        assert!(speaker.is_current(&line));
        assert!(speaker.stop_all());
        assert!(line.is_stopped());
        assert_eq!(line.buffer().state(Instant::now()), PlaybackState::Done);
        assert!(!speaker.stop_all(), "nothing left to stop");
    }

    #[test]
    fn a_new_line_stops_the_one_before() {
        let speaker = Speaker::new();
        let first = filled();
        let second = filled();
        assert!(speaker.adopt(first.clone(), || false));
        assert!(speaker.adopt(second.clone(), || false));
        assert!(first.is_stopped(), "only one thing plays at a time");
        assert!(!second.is_stopped());
        // The first one ending late must not clear the second.
        speaker.end(&first);
        assert!(speaker.is_current(&second));
    }

    #[test]
    fn adopting_after_a_stop_request_plays_nothing() {
        let speaker = Speaker::new();
        let line = filled();
        assert!(!speaker.adopt(line.clone(), || true));
        assert!(line.is_stopped());
        assert!(!speaker.stop_all());
    }

    #[test]
    fn abandoning_silences_the_line() {
        let speaker = Speaker::new();
        let line = filled();
        assert!(speaker.adopt(line.clone(), || false));
        speaker.abandon(&line);
        assert!(line.is_stopped());
        assert!(!speaker.is_current(&line));
        let mut out = [1.0f32; 4];
        assert_eq!(line.buffer().fill(&mut out, 22_050.0, false), 0);
    }

    // --- watching a line ---

    /// A speaker that takes `per_tick` samples each time it is looked at, and
    /// disappears once it has taken `lasts` of them.
    struct FakeOutput {
        opened_on: OpenedOn,
        session: Arc<Session>,
        heard: Arc<StdMutex<Vec<f32>>>,
        per_tick: usize,
        lasts: usize,
    }

    impl Output for FakeOutput {
        fn opened_on(&self) -> &OpenedOn {
            &self.opened_on
        }

        /// Also stands in for the audio callback: `watch` asks once per
        /// pass, so each ask is when this fake takes its samples.
        fn is_gone(&self) -> bool {
            let mut heard = self.heard.lock().unwrap();
            if heard.len() >= self.lasts {
                return true;
            }
            let mut out = vec![0.0f32; self.per_tick];
            let written = self.session.buffer().fill(&mut out, 22_050.0, false);
            heard.extend_from_slice(&out[..written]);
            false
        }
    }

    fn speaker_named(name: &str, fallback_from: Option<&str>) -> OpenedOn {
        OpenedOn {
            name: name.to_string(),
            uid: format!("uid-{name}"),
            fallback_from: fallback_from.map(str::to_string),
        }
    }

    fn line_of(count: u16) -> (Arc<Session>, Vec<f32>) {
        let samples: Vec<f32> = (1..=count).map(|n| f32::from(n) / 1_000.0).collect();
        let session = Arc::new(Session::new());
        session.push(&samples, 22_050.0);
        session.finish_render();
        (session, samples)
    }

    #[test]
    fn the_log_names_the_speaker_that_was_opened() {
        assert_eq!(speaker_named("Desk", None).to_string(), "Desk");
        assert_eq!(
            speaker_named("MacBook Pro Speakers", Some("Desk")).to_string(),
            "MacBook Pro Speakers (fallback from Desk)"
        );
    }

    #[test]
    fn first_audio_reports_the_stand_in_not_the_speaker_asked_for() {
        let (session, _) = line_of(20);
        let stand_in = speaker_named("Laptop", Some("Desk"));
        let mut events = Vec::new();
        watch(
            &session,
            |_| {
                Ok(FakeOutput {
                    opened_on: stand_in.clone(),
                    session: session.clone(),
                    heard: Arc::default(),
                    per_tick: 10,
                    lasts: usize::MAX,
                })
            },
            || false,
            |event| events.push(event),
        );
        let named = events.iter().find_map(|event| match event {
            PlayerEvent::Audible { opened_on, .. } => Some(opened_on.clone()),
            _ => None,
        });
        assert_eq!(named, Some(stand_in));
        assert_eq!(events.last(), Some(&PlayerEvent::Finished));
    }

    #[test]
    fn a_speaker_that_disappears_hands_the_rest_to_another_at_once() {
        let (session, samples) = line_of(100);
        let desk = Arc::new(StdMutex::new(Vec::new()));
        let laptop = Arc::new(StdMutex::new(Vec::new()));
        let mut asked = Vec::new();
        let mut events = Vec::new();
        let started = Instant::now();
        watch(
            &session,
            |lost| {
                asked.push(lost.cloned());
                let (opened_on, heard, lasts) = match lost {
                    None => (speaker_named("Desk", None), desk.clone(), 30),
                    Some(_) => (
                        speaker_named("Laptop", Some("Desk")),
                        laptop.clone(),
                        usize::MAX,
                    ),
                };
                Ok(FakeOutput {
                    opened_on,
                    session: session.clone(),
                    heard,
                    per_tick: 10,
                    lasts,
                })
            },
            || false,
            |event| events.push(event),
        );
        assert!(started.elapsed() < DEVICE_STALL, "no stall wait");
        assert_eq!(asked, vec![None, Some(speaker_named("Desk", None))]);
        assert_eq!(*desk.lock().unwrap(), samples[..30]);
        assert_eq!(*laptop.lock().unwrap(), samples[30..]);
        assert_eq!(events.last(), Some(&PlayerEvent::Finished));
    }

    #[test]
    fn a_line_with_nowhere_left_to_play_reports_failure_not_finished() {
        let (session, _) = line_of(100);
        let mut events = Vec::new();
        watch(
            &session,
            |lost| match lost {
                Some(_) => Err("no other output device".to_string()),
                None => Ok(FakeOutput {
                    opened_on: speaker_named("Desk", None),
                    session: session.clone(),
                    heard: Arc::default(),
                    per_tick: 10,
                    lasts: 30,
                }),
            },
            || false,
            |event| events.push(event),
        );
        assert_eq!(
            events.last(),
            Some(&PlayerEvent::Failed("no other output device".to_string()))
        );
        assert!(!events.contains(&PlayerEvent::Finished));
    }

    #[test]
    fn a_stop_during_the_handover_is_not_a_failure() {
        let (session, _) = line_of(100);
        let mut events = Vec::new();
        watch(
            &session,
            |lost| match lost {
                Some(_) => {
                    session.stop();
                    Err("stopped".to_string())
                }
                None => Ok(FakeOutput {
                    opened_on: speaker_named("Desk", None),
                    session: session.clone(),
                    heard: Arc::default(),
                    per_tick: 10,
                    lasts: 30,
                }),
            },
            || false,
            |event| events.push(event),
        );
        assert_eq!(events.last(), Some(&PlayerEvent::Finished));
    }

    #[test]
    fn a_finished_line_gives_its_memory_back() {
        let mut buffer = PlaybackBuffer::new();
        buffer.push(&[0.5; 4_096], 22_050.0, now());
        buffer.finish_render();
        buffer.fill(&mut [0.0f32; 5_000], 22_050.0, false);
        assert!(buffer.samples.capacity() >= 4_096, "draining keeps it");
        buffer.release();
        assert_eq!(buffer.samples.capacity(), 0);
        assert!(buffer.played_any());
    }

    #[test]
    fn a_whole_render_can_be_taken_for_the_cache() {
        let mut buffer = PlaybackBuffer::new();
        assert_eq!(buffer.take_all(), None);
        buffer.push(&[0.1, 0.2], 22_050.0, now());
        buffer.push(&[0.3], 22_050.0, now());
        buffer.finish_render();
        assert!(buffer.is_rendered());
        assert_eq!(buffer.take_all(), Some((vec![0.1, 0.2, 0.3], 22_050.0)));
    }
}
