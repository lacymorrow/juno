//! A recorded clip standing in for the dictation microphone.
//!
//! The clip is handed to the same audio thread a real device feeds, in the
//! same kind of chunks, so everything after the device runs as it does for a
//! person: pause cuts, the segment worker, resampling, decoding and the text
//! filters. Two things use it:
//!
//! - the `dictation_score` example, which delivers a clip all at once;
//! - a built app started with [`AUDIO_FILE_ENV`] pointing at a WAV file,
//!   which plays it in real time on each dictation press, so a fix can be
//!   checked without anyone at a microphone.
//!
//! The environment variable is a test tool, not a setting. A release build
//! ignores it: Juno holds permission to type and click for the person, and a
//! shipped app must not take its words from a file another process chose.

use crate::capture_failure::CaptureStartFailure;
use crate::controller::{sinc_resample, CaptureOpen};
use crate::utils::{downmix_f32_to_mono, downmix_i16_to_mono};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Path of the WAV file to dictate from instead of the microphone.
pub const AUDIO_FILE_ENV: &str = "JUNO_DICTATION_AUDIO_FILE";

/// How much audio one delivered chunk holds, about what a device callback does.
const CHUNK_MS: u32 = 10;

/// Peak level of the noise standing in for a quiet room.
const ROOM_NOISE_LEVEL: f32 = 0.0005;

/// Mono audio at a known rate.
#[derive(Debug, Clone, PartialEq)]
pub struct Clip {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

impl Clip {
    /// Read a WAV file (16-bit integer or 32-bit float), mixed down to mono.
    pub fn read_wav(path: &Path) -> Result<Self, String> {
        let fail = |e: &dyn std::fmt::Display| format!("Could not read {}: {e}", path.display());
        let mut reader = hound::WavReader::open(path).map_err(|e| fail(&e))?;
        let spec = reader.spec();
        let channels = usize::from(spec.channels);
        let samples = match (spec.sample_format, spec.bits_per_sample) {
            (hound::SampleFormat::Int, 16) => {
                let raw = reader
                    .samples::<i16>()
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| fail(&e))?;
                downmix_i16_to_mono(&raw, channels)
            }
            (hound::SampleFormat::Float, 32) => {
                let raw = reader
                    .samples::<f32>()
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| fail(&e))?;
                downmix_f32_to_mono(&raw, channels)
            }
            (format, bits) => {
                return Err(fail(&format!(
                    "{bits}-bit {format:?} audio; use 16-bit or 32-bit float WAV"
                )))
            }
        };
        if spec.sample_rate == 0 || samples.is_empty() {
            return Err(fail(&"it holds no audio"));
        }
        Ok(Self {
            samples,
            sample_rate: spec.sample_rate,
        })
    }

    /// The same audio as a microphone running at `rate` would deliver it.
    pub fn resampled(&self, rate: u32) -> Result<Self, String> {
        Ok(Self {
            samples: sinc_resample(&self.samples, self.sample_rate, rate)?,
            sample_rate: rate,
        })
    }

    /// The samples between two times. `to_ms` of `None` runs to the end;
    /// times past the end are clamped to it.
    pub fn slice_ms(&self, from_ms: u32, to_ms: Option<u32>) -> &[f32] {
        let at = |ms: u32| {
            let n = u64::from(ms) * u64::from(self.sample_rate) / 1000;
            (n as usize).min(self.samples.len())
        };
        let from = at(from_ms);
        let to = to_ms.map_or(self.samples.len(), at).max(from);
        &self.samples[from..to]
    }
}

/// A quiet room for `ms` milliseconds: faint noise, never digital zero, the
/// same every time.
pub fn room_noise(ms: u32, sample_rate: u32) -> Vec<f32> {
    let n = (u64::from(ms) * u64::from(sample_rate) / 1000) as usize;
    let mut state = 0x2545_f491_u32;
    (0..n)
        .map(|_| {
            // xorshift32: repeatable without a random number dependency.
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state as f32 / u32::MAX as f32 * 2.0 - 1.0) * ROOM_NOISE_LEVEL
        })
        .collect()
}

/// `samples` scaled so their loudest 100 ms window has an RMS of `dbfs`.
///
/// This puts a recorded word at a known speaking level in dBFS, the units the
/// app's meter uses. Windows start at the first sample, as the burst check in
/// [`crate::caption_boilerplate`] lays them, and a ragged tail shorter than a
/// window is not counted. Audio with no full window, or none above zero, is
/// returned unchanged.
pub fn at_peak_dbfs(samples: &[f32], sample_rate: u32, dbfs: f32) -> Vec<f32> {
    let window = (sample_rate / 10).max(1) as usize;
    let peak = samples
        .chunks_exact(window)
        .map(|w| (w.iter().map(|x| x * x).sum::<f32>() / window as f32).sqrt())
        .fold(0.0_f32, f32::max);
    if peak <= 0.0 {
        return samples.to_vec();
    }
    let gain = 10_f32.powf(dbfs / 20.0) / peak;
    samples.iter().map(|s| s * gain).collect()
}

/// How fast a clip is delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pacing {
    /// All at once, for scoring. The pause cuts depend only on the audio, so
    /// they land where they would have in real time.
    ///
    /// Wait for the dictation-started event before stopping. A stop that gets
    /// there first ends the session before the clip is opened, and the result
    /// is empty.
    Instant,
    /// At the speed it was recorded, then a quiet room until dictation ends,
    /// as a microphone would.
    RealTime,
}

/// Whether this build may take dictation audio from a file named in the
/// environment: development builds and branch builds made for testing.
fn stand_in_allowed(debug: bool, build_kind: Option<&str>) -> bool {
    debug || build_kind == Some("branch")
}

/// The file to dictate from, when one was asked for and this build allows it.
pub fn env_clip_path() -> Option<PathBuf> {
    if !stand_in_allowed(cfg!(debug_assertions), option_env!("JUNO_BUILD_KIND")) {
        return None;
    }
    std::env::var_os(AUDIO_FILE_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// A running playback. Dropping it stops the audio, like closing a device.
struct Playback {
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Playback {
    fn drop(&mut self) {
        // Closing the channel wakes the thread at once.
        self.stop.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The "open the microphone" step for a clip.
pub(crate) fn open(clip: Clip, pacing: Pacing) -> CaptureOpen {
    Box::new(move |audio: Sender<Vec<f32>>| {
        let chunk = ((u64::from(clip.sample_rate) * u64::from(CHUNK_MS) / 1000) as usize).max(1);
        match pacing {
            Pacing::Instant => {
                for part in clip.samples.chunks(chunk) {
                    let _ = audio.send(part.to_vec());
                }
                Ok(Box::new(audio) as Box<dyn std::any::Any>)
            }
            Pacing::RealTime => {
                let (stop, stopped) = channel::<()>();
                let thread = thread::Builder::new()
                    .name("juno-clip-microphone".into())
                    .spawn(move || {
                        let silence = room_noise(CHUNK_MS, clip.sample_rate);
                        let mut parts = clip.samples.chunks(chunk);
                        let mut due = Instant::now();
                        loop {
                            let part = parts.next().unwrap_or(&silence);
                            due += Duration::from_millis(u64::from(CHUNK_MS));
                            let wait = due.saturating_duration_since(Instant::now());
                            match stopped.recv_timeout(wait) {
                                Err(RecvTimeoutError::Timeout) => {}
                                _ => break,
                            }
                            if audio.send(part.to_vec()).is_err() {
                                break;
                            }
                        }
                    })
                    .map_err(|e| CaptureStartFailure::EngineUnavailable {
                        detail: format!("could not play the clip: {e}"),
                    })?;
                Ok(Box::new(Playback {
                    stop: Some(stop),
                    thread: Some(thread),
                }) as Box<dyn std::any::Any>)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::Receiver;

    fn temp_wav(name: &str, spec: hound::WavSpec, samples: &[i16]) -> PathBuf {
        let path = std::env::temp_dir().join(format!("juno-clip-{}-{name}", std::process::id()));
        let mut writer = hound::WavWriter::create(&path, spec).expect("create wav");
        for &s in samples {
            writer.write_sample(s).expect("write sample");
        }
        writer.finalize().expect("finalize wav");
        path
    }

    fn spec(channels: u16, bits: u16) -> hound::WavSpec {
        hound::WavSpec {
            channels,
            sample_rate: 16_000,
            bits_per_sample: bits,
            sample_format: hound::SampleFormat::Int,
        }
    }

    fn ramp(n: usize) -> Clip {
        Clip {
            samples: (0..n).map(|i| i as f32 / n as f32).collect(),
            sample_rate: 16_000,
        }
    }

    fn drain(rx: &Receiver<Vec<f32>>) -> Vec<f32> {
        rx.try_iter().flatten().collect()
    }

    #[test]
    fn a_stereo_file_is_read_as_mono() {
        let path = temp_wav("stereo.wav", spec(2, 16), &[16_384, 0, 16_384, 0]);
        let clip = Clip::read_wav(&path).expect("reads");
        let _ = std::fs::remove_file(&path);
        assert_eq!(clip.sample_rate, 16_000);
        assert_eq!(clip.samples.len(), 2);
        assert!((clip.samples[0] - 0.25).abs() < 0.001, "{:?}", clip.samples);
    }

    #[test]
    fn a_missing_empty_or_unsupported_file_says_why() {
        let missing = Clip::read_wav(Path::new("/nonexistent/clip.wav"));
        assert!(missing.is_err_and(|e| e.contains("clip.wav")));

        let empty = temp_wav("empty.wav", spec(1, 16), &[]);
        assert!(Clip::read_wav(&empty).is_err_and(|e| e.contains("no audio")));
        let _ = std::fs::remove_file(&empty);

        let eight_bit = temp_wav("eight.wav", spec(1, 8), &[1, 2, 3]);
        assert!(Clip::read_wav(&eight_bit).is_err_and(|e| e.contains("8-bit")));
        let _ = std::fs::remove_file(&eight_bit);
    }

    #[test]
    fn slices_are_by_time_and_stay_in_range() {
        let clip = ramp(16_000);
        assert_eq!(clip.slice_ms(0, Some(250)).len(), 4_000);
        assert_eq!(clip.slice_ms(750, None).len(), 4_000);
        assert!(clip.slice_ms(2_000, None).is_empty());
        assert!(clip.slice_ms(500, Some(100)).is_empty());
    }

    #[test]
    fn room_noise_is_quiet_repeatable_and_not_zero() {
        let noise = room_noise(100, 48_000);
        assert_eq!(noise.len(), 4_800);
        assert_eq!(noise, room_noise(100, 48_000));
        assert!(noise.iter().any(|s| *s != 0.0));
        assert!(noise.iter().all(|s| s.abs() <= ROOM_NOISE_LEVEL));
    }

    #[test]
    fn a_clip_is_scaled_to_the_level_of_its_loudest_window() {
        // 100 ms windows at 1 kHz are 100 samples: one quiet, one loud.
        let mut samples = vec![0.01; 100];
        samples.extend(vec![0.5; 100]);
        let scaled = at_peak_dbfs(&samples, 1_000, -20.0);
        assert!((scaled[150] - 0.1).abs() < 1e-6, "{}", scaled[150]);
        assert!((scaled[50] - 0.002).abs() < 1e-6, "{}", scaled[50]);
        // Nothing to scale by: returned as it was.
        assert_eq!(at_peak_dbfs(&[0.0; 300], 1_000, -20.0), vec![0.0; 300]);
        assert_eq!(at_peak_dbfs(&[0.3; 50], 1_000, -20.0), vec![0.3; 50]);
    }

    #[test]
    fn a_clip_at_a_microphone_rate_keeps_its_length_in_time() {
        let clip = ramp(16_000).resampled(48_000).expect("resamples");
        assert_eq!(clip.sample_rate, 48_000);
        assert!(
            (47_000..=49_000).contains(&clip.samples.len()),
            "{}",
            clip.samples.len()
        );
    }

    #[test]
    fn only_development_and_branch_builds_take_a_file_for_a_microphone() {
        assert!(stand_in_allowed(true, None));
        assert!(stand_in_allowed(false, Some("branch")));
        assert!(!stand_in_allowed(false, None));
        assert!(!stand_in_allowed(false, Some("release")));
        assert!(!stand_in_allowed(false, Some("")));
    }

    #[test]
    fn instant_delivery_hands_over_every_sample_in_order() {
        let clip = ramp(1_000);
        let (tx, rx) = channel();
        let _open = open(clip.clone(), Pacing::Instant)(tx).expect("opens");
        assert_eq!(drain(&rx), clip.samples);
    }

    #[test]
    fn real_time_delivery_plays_the_clip_then_silence_until_closed() {
        let clip = ramp(480);
        let (tx, rx) = channel();
        let started = Instant::now();
        let device = open(clip.clone(), Pacing::RealTime)(tx).expect("opens");
        let mut heard = Vec::new();
        while heard.len() < clip.samples.len() + 320 {
            heard.extend(rx.recv_timeout(Duration::from_secs(5)).expect("audio"));
        }
        assert!(started.elapsed() >= Duration::from_millis(40), "paced");
        assert_eq!(heard[..480], clip.samples[..]);
        assert!(heard[480..].iter().all(|s| s.abs() <= ROOM_NOISE_LEVEL));

        drop(device);
        let _ = drain(&rx);
        assert!(
            matches!(
                rx.recv_timeout(Duration::from_millis(100)),
                Err(RecvTimeoutError::Disconnected)
            ),
            "closing stops the audio"
        );
    }
}
