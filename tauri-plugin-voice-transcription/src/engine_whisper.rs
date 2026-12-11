use crate::caption_boilerplate::{self, TimedSegment};
use crate::engine::{TranscriptionEngine, TranscriptionSession};
use crate::utils::filter_transcription_text;
use std::borrow::Cow;
use std::sync::Arc;
use std::time::Instant;
use whisper_rs::{FullParams, WhisperContext};

/// STT engine backed by whisper-rs (ggml). Wraps a shared `Arc<WhisperContext>`
/// so two controllers share the same loaded model weights without a second allocation.
pub struct WhisperEngine {
    ctx: Arc<WhisperContext>,
}

// WhisperContext is immutable model weights accessed through an opaque C pointer.
// The library guarantees it is safe to use from multiple threads simultaneously.
unsafe impl Send for WhisperEngine {}
unsafe impl Sync for WhisperEngine {}

impl WhisperEngine {
    pub fn new(ctx: Arc<WhisperContext>) -> Self {
        Self { ctx }
    }
}

impl TranscriptionEngine for WhisperEngine {
    fn name(&self) -> &'static str {
        "whisper"
    }

    fn supports_streaming(&self) -> bool {
        false
    }

    fn is_initialized(&self) -> bool {
        true
    }

    fn create_session(&self) -> Result<Box<dyn TranscriptionSession>, String> {
        Ok(Box::new(WhisperSession {
            ctx: self.ctx.clone(),
        }))
    }
}

/// Per-recording Whisper session. Holds `Arc<WhisperContext>` and creates a fresh
/// `WhisperState` per transcription call — avoids the `WhisperState<'a>` lifetime
/// constraint that would prevent storing it in `Box<dyn TranscriptionSession>`.
pub struct WhisperSession {
    ctx: Arc<WhisperContext>,
}

// WhisperContext is Send+Sync (immutable model weights behind a C pointer).
unsafe impl Send for WhisperSession {}

/// Decoder threads: whisper.cpp defaults to 4 regardless of the machine.
fn decode_threads() -> i32 {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, 8) as i32
}

/// Shortest buffer a final decode is given: 1.05 s at 16 kHz.
///
/// whisper.cpp decodes nothing unless the audio is more than 100 mel frames
/// long, whatever the model: `whisper_full_with_state` returns early under
/// 100, and its loop stops with "only 1 second left" at exactly 100. It
/// counts `1 + (samples + 200 - 400) / 160` frames, so it needs 16,200
/// samples; 1.0 s of audio is 99 frames. A short word said after a pause cut,
/// or a sub-second hold, came back empty (LAC-10093). 16,800 is 104 frames.
pub(crate) const MIN_FINAL_SAMPLES: usize = 16_800;

/// `audio`, with trailing digital silence added up to [`MIN_FINAL_SAMPLES`].
///
/// whisper.cpp already pads every window with zeros out to 30 s, so a few
/// hundred more milliseconds of them change nothing it decodes; they only get
/// the buffer past the length check. Padding goes after the speech so
/// segment times still count from the start of what was recorded.
fn padded_to_decoder_floor(audio: &[f32]) -> Cow<'_, [f32]> {
    if audio.len() >= MIN_FINAL_SAMPLES {
        return Cow::Borrowed(audio);
    }
    let mut padded = Vec::with_capacity(MIN_FINAL_SAMPLES);
    padded.extend_from_slice(audio);
    padded.resize(MIN_FINAL_SAMPLES, 0.0);
    Cow::Owned(padded)
}

/// Settings shared by partial and final decodes.
fn apply_common_params(params: &mut FullParams) {
    params.set_n_threads(decode_threads());
    params.set_temperature(0.0);
    params.set_suppress_blank(true);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    // Fallback-decode triggers. whisper.cpp's defaults (2.4 / -1.0) re-decode at higher
    // temperatures on ordinary dictation; these looser values (field-tested by OpenWhispr
    // across thousands of dictations) keep the retry for genuine garbage only.
    params.set_entropy_thold(2.8);
    params.set_logprob_thold(-1.25);
}

impl WhisperSession {
    fn run_params(
        ctx: &WhisperContext,
        params: FullParams,
        audio: &[f32],
        final_pass: bool,
    ) -> Result<String, String> {
        let started = Instant::now();
        let mut state = ctx
            .create_state()
            .map_err(|e| format!("Failed to create WhisperState: {:?}", e))?;
        let state_ready = started.elapsed();

        state
            .full(params, audio)
            .map_err(|e| format!("Whisper transcription failed: {:?}", e))?;

        // Splits a slow release into state setup and the decode itself, so it is
        // clear which one to fix.
        let line = format!(
            "[Whisper] {} decode of {:.2}s: state {} ms, decode {} ms",
            if final_pass { "final" } else { "partial" },
            audio.len() as f32 / 16_000.0,
            state_ready.as_millis(),
            (started.elapsed() - state_ready).as_millis()
        );
        if final_pass {
            tracing::info!("{line}");
        } else {
            tracing::debug!("{line}");
        }

        let n = state.full_n_segments().unwrap_or(0);
        // The final pass keeps each segment's own span so the captioned-video
        // boilerplate Whisper invents for speechless audio can be told apart
        // from the same words actually spoken. A partial is a single
        // no-context segment shown live and overwritten a moment later, so it
        // is concatenated as before.
        if !final_pass {
            let mut text = String::new();
            for i in 0..n {
                if let Ok(seg) = state.full_get_segment_text(i) {
                    text.push_str(&seg);
                }
            }
            return Ok(text);
        }

        let mut segments = Vec::with_capacity(n.max(0) as usize);
        for i in 0..n {
            if let Ok(seg) = state.full_get_segment_text(i) {
                // A segment with no readable span gets a zero-length one,
                // which `caption_boilerplate` keeps rather than judges. The
                // conversion and fallbacks live in `from_whisper`, where they
                // are unit tested: this file needs a loaded model to run.
                // `audio` is the exact buffer `.full(params, audio)` decoded above
                // (same binding, padding included), so t0/t1 index it with no
                // offset.
                segments.push(TimedSegment::from_whisper(
                    seg,
                    state.full_get_segment_t0(i).ok(),
                    state.full_get_segment_t1(i).ok(),
                    audio,
                ));
            }
        }
        Ok(caption_boilerplate::keep_spoken(&segments))
    }
}

impl TranscriptionSession for WhisperSession {
    fn transcribe_partial(&mut self, audio: &[f32]) -> Result<Option<String>, String> {
        if audio.is_empty() {
            return Ok(None);
        }

        // Partials are short isolated chunks shown live in the UI; keep them cheap.
        let mut params = FullParams::new(whisper_rs::SamplingStrategy::Greedy { best_of: 1 });
        apply_common_params(&mut params);
        params.set_single_segment(true);
        params.set_no_context(true);

        let text = Self::run_params(&self.ctx, params, audio, false)?;
        if text.is_empty() {
            Ok(None)
        } else {
            Ok(Some(text))
        }
    }

    fn transcribe_final(&mut self, audio: &[f32]) -> Result<String, String> {
        self.transcribe_final_segment(audio, "")
    }

    fn transcribe_final_segment(&mut self, audio: &[f32], context: &str) -> Result<String, String> {
        if audio.is_empty() {
            return Ok(String::new());
        }

        // The final pass sits directly on the hotkey-to-text latency. Beam 2 keeps most of
        // the accuracy of beam 5 at a fraction of the decoder cost.
        let mut params = FullParams::new(whisper_rs::SamplingStrategy::BeamSearch {
            beam_size: 2,
            patience: 1.0,
        });
        apply_common_params(&mut params);
        // A segment cut from a longer utterance is conditioned on the text before it, the
        // way whisper.cpp conditions each 30 s window on the previous one, so casing and
        // punctuation carry across the seam. whisper-rs leaks the prompt's CString (a few
        // hundred bytes per segment); it also panics on NUL, which `prompt_tail` strips.
        let context = context.replace('\0', "");
        if !context.trim().is_empty() {
            params.set_initial_prompt(context.trim());
        }

        let was_padded = audio.len() < MIN_FINAL_SAMPLES;
        let audio = padded_to_decoder_floor(audio);
        let text = Self::run_params(&self.ctx, params, &audio, true)?;
        Ok(kept_after_padding(
            filter_transcription_text(&text),
            was_padded,
        ))
    }
}

/// `text`, unless the audio was only decoded because it was padded and the
/// whole of `text` is a captioned-video sign-off.
///
/// Before LAC-10093 audio this short was never decoded at all, so dropping a
/// stock phrase here can only ever return what Juno typed before. It stops
/// large-v3 writing "you" for a 0.4 s noise burst (the `noise-tap` clip),
/// which `caption_boilerplate` keeps because its span is under
/// [`caption_boilerplate::MIN_DROP_SECONDS`]. Any other short word, the point
/// of the padding, is kept.
fn kept_after_padding(text: String, was_padded: bool) -> String {
    if was_padded && caption_boilerplate::is_stock_phrase(&text) {
        String::new()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The frame count whisper.cpp's `log_mel_spectrogram` gives `n_len_org`.
    fn whisper_frames(samples: usize) -> usize {
        1 + (samples + 200 - 400) / 160
    }

    #[test]
    fn the_floor_clears_whisper_cpp_length_checks() {
        // Exactly one second is under it: the bug.
        assert_eq!(whisper_frames(16_000), 99);
        // Both checks need more than 100 frames.
        assert!(whisper_frames(MIN_FINAL_SAMPLES) > 100);
    }

    #[test]
    fn short_audio_is_padded_after_the_speech_with_digital_silence() {
        let audio = vec![0.25_f32; 9_000];
        let padded = padded_to_decoder_floor(&audio);
        assert_eq!(padded.len(), MIN_FINAL_SAMPLES);
        assert_eq!(&padded[..9_000], &audio[..]);
        assert!(padded[9_000..].iter().all(|&x| x == 0.0));
    }

    #[test]
    fn a_stock_phrase_from_padded_audio_is_dropped_and_a_short_word_is_kept() {
        for invented in ["you", "You.", "Thank you.", "Thanks for watching!"] {
            assert_eq!(kept_after_padding(invented.to_string(), true), "");
            // Audio long enough to decode unpadded was always decoded, and
            // `caption_boilerplate` judges it there.
            assert_eq!(kept_after_padding(invented.to_string(), false), invented);
        }
        for said in ["Mode", "Yes.", "Thank you, Sam."] {
            assert_eq!(kept_after_padding(said.to_string(), true), said);
        }
    }

    #[test]
    fn audio_at_or_over_the_floor_is_passed_through_untouched() {
        for len in [MIN_FINAL_SAMPLES, MIN_FINAL_SAMPLES + 1, 160_000] {
            let audio = vec![0.1_f32; len];
            assert!(matches!(padded_to_decoder_floor(&audio), Cow::Borrowed(_)));
        }
    }
}
