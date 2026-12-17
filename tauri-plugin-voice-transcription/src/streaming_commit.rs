//! Streaming commit: decode the finished part of a dictation while the
//! person is still holding the key, so the release only waits for the tail.
//!
//! The final transcript used to be one high-quality decode of the whole
//! utterance, started on release. Its cost grows with the utterance, and all
//! of it sat between "I let go" and "the words appear". Here the audio is cut
//! into segments at pauses as it arrives; each committed segment is decoded
//! with the same final-quality settings on a background worker while the
//! person keeps talking. On release only the audio after the last cut is
//! decoded, and the texts are joined.
//!
//! Accuracy rules, in the order they matter:
//!
//! 1. A cut only lands inside a real pause: at least [`MIN_PAUSE_MS`] of
//!    audio well below the segment's speech level, with at least half of it
//!    on each side of the cut. Words are never split.
//! 2. A segment is at least [`MIN_SEGMENT_MS`] long, so the decoder always
//!    has a sentence's worth of context, and Whisper is additionally prompted
//!    with the tail of the text already committed.
//! 3. No pause, no cut. Someone who talks straight through gets exactly the
//!    old whole-utterance decode. A failed segment decode does the same.
//! 4. A segment holds speech. Quiet before the first word is never committed
//!    on its own; it stays with the words that follow it.
//!
//! Everything here except [`SegmentCommitter`] is pure, so the cut and join
//! rules are tested without a microphone or a model.

use crate::engine::{TranscriptionEngine, TranscriptionSession};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use tracing::{info, warn};

/// Analysis frame for pause detection.
pub const FRAME_MS: u32 = 20;
/// Shortest segment worth committing. Shorter ones give the decoder too
/// little context to be as accurate as the whole-utterance pass.
pub const MIN_SEGMENT_MS: u32 = 3_000;
/// Shortest pause a cut may land in. Gaps inside words (stop consonants,
/// a breath between syllables) are well under this.
pub const MIN_PAUSE_MS: u32 = 400;
/// A frame counts as pause when it is this far below the segment's speech
/// level (the 90th-percentile frame): -20 dB.
pub const PAUSE_RATIO: f32 = 0.1;
/// Bounds on the pause threshold, so a near-silent segment cannot make the
/// threshold vanish and a loud one cannot make soft speech count as pause.
pub const PAUSE_FLOOR_RMS: f32 = 0.001;
pub const PAUSE_CEIL_RMS: f32 = 0.02;
/// RMS gate before a final-quality decode: audio whose loudest frame is under
/// this (about -50 dBFS) holds no speech and is not decoded at all. Whisper
/// invents stock phrases ("Thank you.") for silence, and decoding nothing
/// costs time on the release path. Deliberately low: typical dictation peaks
/// at 0.02 to 0.1, and a quiet speaker must never be gated out.
pub const NEAR_SILENT_RMS: f32 = 0.003;
/// How much already-committed text Whisper is prompted with, in characters.
pub const PROMPT_TAIL_CHARS: usize = 200;
/// Re-evaluate for a cut at most once per this many new frames (100 ms).
const EVAL_EVERY_FRAMES: usize = 5;

fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

fn frame_len(sample_rate: u32) -> usize {
    ((sample_rate as u64 * FRAME_MS as u64) / 1000).max(1) as usize
}

/// True when `audio` holds nothing louder than [`NEAR_SILENT_RMS`] in any
/// [`FRAME_MS`] frame. Empty audio is silent.
pub fn is_near_silent(audio: &[f32], sample_rate: u32) -> bool {
    audio
        .chunks(frame_len(sample_rate))
        .all(|frame| rms(frame) < NEAR_SILENT_RMS)
}

/// True when every [`FRAME_MS`] frame of `audio` is below `pause_threshold`:
/// the audio after a cut is nothing but the rest of the pause that cut was
/// made in. Empty audio is.
///
/// This is what stops a release from decoding the breath and room tone after
/// the last word. The cut lands 200 ms into the pause, so what is left is
/// pause-level audio, often loud enough to pass [`is_near_silent`] and short
/// enough that whisper.cpp used to refuse it as under one second. Since
/// LAC-10093 pads short Whisper decodes past that floor, Whisper would
/// decode it, and it writes "Thank you." or a made-up continuation of the
/// committed text for audio like that. A word said after the pause is at
/// speech level, ten times the threshold or more, and is decoded as before.
/// The release path applies this only to a tail under that floor; a longer
/// one was always decoded and still is. A final word whispered below the
/// threshold is skipped too; a tail that short was never decoded before
/// LAC-10093, so that is no regression.
pub fn is_rest_of_pause(audio: &[f32], sample_rate: u32, pause_threshold: f32) -> bool {
    audio
        .chunks(frame_len(sample_rate))
        .all(|frame| rms(frame) < pause_threshold)
}

/// Finds safe cut points in a growing recording.
///
/// Fed the raw capture as it arrives (any chunk size, any rate). Keeps one
/// RMS value per [`FRAME_MS`] frame, so a check costs a scan over the
/// uncommitted frames only, never over samples.
pub struct CommitPlanner {
    frame_len: usize,
    frame_rms: Vec<f32>,
    partial: Vec<f32>,
    committed_frame: usize,
    evaluated_at: usize,
    min_segment_frames: usize,
    half_pause_frames: usize,
    last_cut_threshold: Option<f32>,
}

impl CommitPlanner {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            frame_len: frame_len(sample_rate),
            frame_rms: Vec::new(),
            partial: Vec::new(),
            committed_frame: 0,
            evaluated_at: 0,
            min_segment_frames: (MIN_SEGMENT_MS / FRAME_MS) as usize,
            half_pause_frames: (MIN_PAUSE_MS / FRAME_MS / 2) as usize,
            last_cut_threshold: None,
        }
    }

    /// A planner that never finds a cut, so the whole recording is decoded
    /// at once. What the accuracy score compares the cuts against.
    pub fn disabled(sample_rate: u32) -> Self {
        Self {
            // Longer than any recording; halved so adding a pause to it
            // cannot overflow.
            min_segment_frames: usize::MAX / 2,
            ..Self::new(sample_rate)
        }
    }

    pub fn push(&mut self, samples: &[f32]) {
        let mut rest = samples;
        if !self.partial.is_empty() {
            let need = self.frame_len - self.partial.len();
            let take = need.min(rest.len());
            self.partial.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if self.partial.len() < self.frame_len {
                return;
            }
            self.frame_rms.push(rms(&self.partial));
            self.partial.clear();
        }
        let mut frames = rest.chunks_exact(self.frame_len);
        for frame in &mut frames {
            self.frame_rms.push(rms(frame));
        }
        self.partial.extend_from_slice(frames.remainder());
    }

    /// Sample offset everything before which has been committed.
    pub fn committed_samples(&self) -> usize {
        self.committed_frame * self.frame_len
    }

    /// The pause threshold the latest cut was found with, in the raw capture's
    /// RMS, or `None` before the first cut. See [`is_rest_of_pause`].
    pub fn last_cut_threshold(&self) -> Option<f32> {
        self.last_cut_threshold
    }

    /// The next segment to commit, as a sample range of the recording, or
    /// `None` when there is no safe cut yet. Each range starts where the
    /// previous one ended.
    pub fn next_commit(&mut self) -> Option<Range<usize>> {
        if self.frame_rms.len() < self.evaluated_at + EVAL_EVERY_FRAMES {
            return None;
        }
        self.evaluated_at = self.frame_rms.len();

        let frames = &self.frame_rms[self.committed_frame..];
        let half = self.half_pause_frames;
        if frames.len() < self.min_segment_frames + half {
            return None;
        }

        let threshold = pause_threshold(frames);
        let mut run_start: Option<usize> = None;
        let mut first_speech: Option<usize> = None;
        let mut cut = None;
        for (i, &level) in frames.iter().enumerate() {
            if first_speech.is_none() && level >= NEAR_SILENT_RMS {
                first_speech = Some(i);
            }
            if level >= threshold {
                run_start = None;
                continue;
            }
            let start = *run_start.get_or_insert(i);
            // Earliest cut in this pause that leaves half a pause on its left
            // and makes the segment long enough; it also needs half a pause
            // of already-heard quiet on its right.
            let candidate = (start + half).max(self.min_segment_frames);
            // The segment must hold speech: one the decode gate would skip as
            // near-silent buys nothing, and it leaves the decoder a tail of
            // only what followed it. Quiet held before the first word is not a
            // pause in what was said; it belongs with that word. Cut there and
            // a short quiet word after a long lead-in is all the tail holds,
            // under the 1 s whisper.cpp decodes nothing for (LAC-10091).
            let has_speech = first_speech.is_some_and(|s| s < candidate);
            if has_speech && candidate + half <= i + 1 {
                cut = Some(candidate);
                break;
            }
        }

        let cut = cut?;
        self.last_cut_threshold = Some(threshold);
        let from = self.committed_samples();
        self.committed_frame += cut;
        Some(from..self.committed_samples())
    }
}

/// The level under which a frame counts as pause, relative to this
/// segment's own speech level so it adapts to the microphone and the room.
fn pause_threshold(frames: &[f32]) -> f32 {
    let mut sorted = frames.to_vec();
    let idx = (sorted.len() * 9 / 10).min(sorted.len().saturating_sub(1));
    let (_, p90, _) = sorted.select_nth_unstable_by(idx, |a, b| a.total_cmp(b));
    (*p90 * PAUSE_RATIO).clamp(PAUSE_FLOOR_RMS, PAUSE_CEIL_RMS)
}

fn is_attaching_punctuation(c: char) -> bool {
    matches!(c, ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']' | '%')
}

fn strip_trailing_ellipsis(s: &mut String) {
    loop {
        let trimmed = s.trim_end();
        if let Some(rest) = trimmed.strip_suffix("...") {
            let len = rest.len();
            s.truncate(len);
        } else if let Some(rest) = trimmed.strip_suffix('\u{2026}') {
            let len = rest.len();
            s.truncate(len);
        } else {
            let len = trimmed.len();
            s.truncate(len);
            return;
        }
    }
}

/// Words a segment may open with that cannot open an English sentence.
///
/// A cut lands in any pause over [`MIN_PAUSE_MS`], so most seams are a
/// hesitation, not a sentence end. The decoder cannot tell: it sees each
/// segment alone and punctuates it as a whole utterance, so it writes a
/// leading capital and a closing full stop either way. Whisper does it even
/// when prompted with the text before the segment, and Parakeet TDT writes
/// its own capitals and punctuation with no way to be prompted at all (see
/// `TranscriptionSession::transcribe_final_segment`, whose default drops the
/// context). So at a seam the capital carries no information and the full
/// stop before it is an artefact, and the repair has to be here, in text.
///
/// Only this class is repaired, and the reason is narrow: these words bind
/// syntactically to the phrase before them, so joining needs no punctuation
/// of its own. `control.` + `Of my agenda.` is "control of my agenda", never
/// "control, of my agenda". A seam whose truth might be a comma (a dropped
/// list item, an appositive) is left exactly as the decoder wrote it,
/// because a run-on reads worse than a stray full stop.
const BINDING_WORDS: &[&str] = &["of", "into", "than", "unto", "atop", "versus", "vs"];

/// Fixed phrases that open with a [binding word](BINDING_WORDS) and are a
/// sentence of their own. `Of course.` is one of the commonest things anyone
/// dictates, and binding it would turn `He is coming. Of course.` into
/// `He is coming of course.`, which says something else.
const NON_BINDING_PHRASES: &[(&str, &str)] = &[("of", "course"), ("of", "late"), ("of", "all")];

/// Auxiliaries that bind only as the head of a subjectless passive: `Should
/// be filed.` has no subject, so it continues the segment before it.
///
/// The auxiliary alone is not enough. `Should be fine.`, `Would love to.`,
/// `Was great.` and `Could be.` are whole fragments, and binding one says
/// something else (`Let's deploy. Should be fine.` -> `Let's deploy should be
/// fine.`). So [a participle](is_participle) has to follow.
///
/// Known limits, both ways: an irregular participle (`was sent`) keeps its
/// stop, and a fragment that is itself a participle (`Was tired.`) still
/// binds. Text cannot settle the second; it needs the audio.
const PASSIVE_AUXILIARIES: &[&str] = &[
    "should", "would", "shall", "ought", "is", "are", "was", "were", "has",
];

/// Words that may sit between the auxiliary and its participle.
const PASSIVE_LINKS: &[&str] = &["to", "be", "been", "being", "have"];

/// The words of `text`, in order, as written.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty())
}

/// Whether the first word of `text` is entirely lowercase.
///
/// A mixed-case opener is a brand or an identifier the decoder wrote
/// deliberately (`iPhone`, `eBay`, `macOS`), not a carry-on, so the full stop
/// before it is the speaker's and stays.
fn opens_with_an_all_lowercase_word(text: &str) -> bool {
    words(text)
        .next()
        .is_some_and(|w| !w.chars().any(char::is_uppercase))
}

/// The `index`-th word of `text`, lowercased, or `""` past the end.
fn word_at(text: &str, index: usize) -> String {
    words(text).nth(index).unwrap_or("").to_lowercase()
}

/// Whether `text` opens with a word that binds to whatever came before it,
/// making the seam's full stop and capital the decoder's invention.
fn binds_to_previous(text: &str) -> bool {
    // Anything not starting on a letter is punctuation the caller already
    // handles, never a binding word.
    if !matches!(text.chars().next(), Some(c) if c.is_alphabetic()) {
        return false;
    }
    let first = word_at(text, 0);
    let second = word_at(text, 1);
    if NON_BINDING_PHRASES.contains(&(first.as_str(), second.as_str())) {
        return false;
    }
    if BINDING_WORDS.contains(&first.as_str()) {
        return true;
    }
    PASSIVE_AUXILIARIES.contains(&first.as_str())
        && !ends_a_question_or_exclamation(text)
        && words(text)
            .skip(1)
            .find(|w| !PASSIVE_LINKS.contains(w))
            .is_some_and(is_participle)
}

/// Whether `word` reads as a regular past participle (`filed`, `used`).
///
/// It must be all lowercase, so a name (`Fred`) is not one.
fn is_participle(word: &str) -> bool {
    word.len() >= 4 && word.ends_with("ed") && !word.chars().any(char::is_uppercase)
}

/// `s` with any closing quotes and brackets at its end looked past.
fn without_closers(s: &str) -> &str {
    s.trim_end_matches(['"', '\'', ')', ']', '\u{201d}', '\u{2019}'])
}

/// A question mark or an exclamation ends the sentence for real, whatever
/// opens the next segment. Closing quotes and brackets are looked past, so
/// `he asked, "why?"` and `(stop!)` count.
fn ends_a_question_or_exclamation(s: &str) -> bool {
    let end = without_closers(s);
    matches!(end.trim_end().chars().last(), Some('?') | Some('!'))
}

/// Whether the text already joined ends in a way no seam repair may touch.
///
/// A bare full stop is not one: that is the artefact this repair is about. A
/// question mark, an exclamation, a colon or a semicolon are, and none of the
/// three decoders writes them to end a mid-sentence pause. So is any full
/// stop the repair will not drop, inside a closing quote or bracket
/// (`"stop."`) or [part of its word](trailing_full_stop_is_part_of_the_word)
/// (`Dr.`): lowercasing the word after a stop that stays would be worse than
/// leaving the seam alone. An ellipsis is not such a stop; the seam strips
/// it.
fn ends_the_sentence_outright(s: &str) -> bool {
    if ends_a_question_or_exclamation(s) {
        return true;
    }
    let end = without_closers(s);
    let enclosed = end.len() < s.len();
    match end.trim_end().chars().last() {
        Some(':') | Some(';') => true,
        Some('.') => {
            enclosed || (!s.trim_end().ends_with("..") && trailing_full_stop_is_part_of_the_word(s))
        }
        _ => false,
    }
}

/// Abbreviations whose full stop is part of the word. Dictation produces
/// these often enough to matter, and the old join never touched their period.
const ABBREVIATIONS: &[&str] = &[
    "al", "approx", "dept", "dr", "est", "etc", "fig", "inc", "jr", "ltd", "max", "min", "mr",
    "mrs", "ms", "prof", "sr", "st", "vol", "vs",
];

/// Whether the full stop ending `s` belongs to the word in front of it rather
/// than to the sentence.
///
/// Three shapes: a dotted abbreviation, where the dots are the word's own
/// (`U.S.`, `e.g.`, `Ph.D.`); a single letter, which is an initial (`J.`);
/// and the plain [abbreviations](ABBREVIATIONS) (`etc.`, `Dr.`). Dropping any
/// of these damages the word -- `See Dr.` + `smith said` must not become
/// `See Dr smith said` -- and a kept full stop is the conservative error
/// everywhere else in this module, so an unknown abbreviation costs nothing
/// worse than the artefact this repair exists to remove.
fn trailing_full_stop_is_part_of_the_word(s: &str) -> bool {
    let Some(before) = s.trim_end().strip_suffix('.') else {
        return false;
    };
    let token = before.split_whitespace().next_back().unwrap_or("");
    if token.is_empty() {
        return false;
    }
    if token.contains('.') {
        return true;
    }
    let mut chars = token.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_alphabetic() {
            return true;
        }
    }
    ABBREVIATIONS.contains(&token.to_lowercase().as_str())
}

/// Drops one trailing full stop, leaving an ellipsis (handled separately),
/// an [abbreviation's own period](trailing_full_stop_is_part_of_the_word) and
/// every other mark alone.
fn drop_trailing_full_stop(s: &mut String) {
    if trailing_full_stop_is_part_of_the_word(s) {
        return;
    }
    let trimmed = s.trim_end();
    let keep = match trimmed.strip_suffix('.') {
        Some(rest) if !rest.ends_with('.') => rest.len(),
        _ => trimmed.len(),
    };
    s.truncate(keep);
}

/// Joins segment texts into one transcript.
///
/// Each part is trimmed and empty parts are skipped. Parts are separated by
/// one space, except that leading punctuation attaches to the previous word.
/// Whisper marks a segment that "trails off" with an ellipsis; when the next
/// segment carries on mid-sentence (starts lowercase, with an ellipsis of its
/// own, or with a [binding word](BINDING_WORDS)), those seam ellipses are
/// dropped, along with the full stop the decoder wrote before the seam.
///
/// Case is changed in exactly one place: the leading word of a binding seam
/// is lowercased. Every word in [`BINDING_WORDS`] and
/// [`PASSIVE_AUXILIARIES`] is a closed-class function word, never a
/// proper noun, so that is safe by construction.
///
/// The word lists assume English, which is all either engine writes here:
/// Whisper is never told a language and defaults to `en`, and Parakeet TDT v2
/// is English only. A language setting has to gate the binding repair (`was`
/// and `of` are ordinary sentence openers in German and Dutch).
pub fn join_segments<S: AsRef<str>>(parts: &[S]) -> String {
    let mut out = String::new();
    for part in parts {
        let mut text = part.as_ref().trim();
        if text.is_empty() {
            continue;
        }
        if out.is_empty() {
            out.push_str(text);
            continue;
        }

        let mut continues = false;
        loop {
            if let Some(rest) = text.strip_prefix("...") {
                text = rest.trim_start();
                continues = true;
            } else if let Some(rest) = text.strip_prefix('\u{2026}') {
                text = rest.trim_start();
                continues = true;
            } else {
                break;
            }
        }
        if text.is_empty() {
            continue;
        }
        let first = text.chars().next().unwrap_or(' ');
        let binds = !ends_the_sentence_outright(&out) && binds_to_previous(text);
        let carries_on = continues || first.is_lowercase() || binds;
        if carries_on {
            strip_trailing_ellipsis(&mut out);
        }
        // A full stop before a seam the speaker did not end is the decoder's,
        // not theirs. An all-lowercase carry-on says so as plainly as a
        // binding word does: no decoder writes a lowercase word after a real
        // stop. A mixed-case one does (`iPhone`, `eBay`, `macOS`), so that
        // full stop is the speaker's and stays.
        if binds || (first.is_lowercase() && opens_with_an_all_lowercase_word(text)) {
            drop_trailing_full_stop(&mut out);
        }
        if !out.is_empty() && !is_attaching_punctuation(first) {
            out.push(' ');
        }
        if binds {
            let mut chars = text.chars();
            if let Some(c) = chars.next() {
                out.extend(c.to_lowercase());
                out.push_str(chars.as_str());
            }
        } else {
            out.push_str(text);
        }
    }
    out
}

/// The last [`PROMPT_TAIL_CHARS`] or so of `text`, starting on a word
/// boundary, with NUL bytes removed (whisper-rs panics on them).
pub fn prompt_tail(text: &str) -> String {
    let text = text.trim();
    let chars = text.chars().count();
    let tail = if chars <= PROMPT_TAIL_CHARS {
        text
    } else {
        let skip = text
            .char_indices()
            .nth(chars - PROMPT_TAIL_CHARS)
            .map(|(i, _)| i)
            .unwrap_or(0);
        let rest = &text[skip..];
        match rest.find(char::is_whitespace) {
            Some(ws) => rest[ws..].trim_start(),
            None => rest,
        }
    };
    tail.replace('\0', "")
}

/// Decodes one committed segment, or the tail, at final quality.
///
/// Near-silent audio is not decoded. Text committed so far is passed as
/// context. Shared by the background worker and the release path so both
/// apply the same gate.
pub fn decode_segment(
    session: &mut dyn TranscriptionSession,
    audio_16k: &[f32],
    committed_so_far: &[String],
) -> Result<String, String> {
    if is_near_silent(audio_16k, 16_000) {
        return Ok(String::new());
    }
    let text = if committed_so_far.iter().all(|t| t.trim().is_empty()) {
        session.transcribe_final(audio_16k)?
    } else {
        let context = prompt_tail(&join_segments(committed_so_far));
        session.transcribe_final_segment(audio_16k, &context)?
    };
    Ok(if has_words(&text) {
        text
    } else {
        String::new()
    })
}

/// False for text with no letter or digit in it. Whisper answers a burst of
/// noise with a lone "." (large-v3-turbo on the `noise-tap` clip, once
/// LAC-10093 padded short decodes), and that is nothing anyone said.
fn has_words(text: &str) -> bool {
    text.chars().any(char::is_alphanumeric)
}

/// Converts captured audio to the 16 kHz the engines take.
pub type Resample = fn(&[f32], u32) -> Result<Vec<f32>, String>;

/// Which path produced a finished recording's transcript.
///
/// A fallback reads exactly like a whole-utterance decode, so the text alone
/// cannot show that the cut path broke. The accuracy score asks for this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitOutcome {
    /// Nothing was cut: the whole recording was decoded at once.
    Whole,
    /// This many segments were decoded at pauses, then the tail.
    Committed(usize),
    /// A cut was made but a segment could not be decoded, so the whole
    /// recording was decoded instead.
    FellBack,
}

/// Background worker that decodes committed segments while recording goes on.
///
/// One thread, one session, segments decoded strictly in order, so each one
/// can be prompted with the text before it and no two segment decodes ever
/// overlap. The release path calls [`finish`](Self::finish), which waits for
/// every outstanding segment before the tail is decoded; dropping it instead
/// (a cancel) skips segments not yet started and still waits for the one in
/// flight, so no decode outlives its recording.
pub struct SegmentCommitter {
    jobs: Option<Sender<Vec<f32>>>,
    cancel: Arc<AtomicBool>,
    handle: Option<JoinHandle<Option<Vec<String>>>>,
}

impl SegmentCommitter {
    /// `sample_rate` is the capture rate of the raw segments it will be given.
    /// The worker's session is created on its first segment, so a dictation
    /// that never pauses never pays for one.
    pub fn spawn(
        engine: Arc<dyn TranscriptionEngine>,
        sample_rate: u32,
        resample: Resample,
    ) -> Self {
        let (tx, rx) = channel::<Vec<f32>>();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_for_worker = Arc::clone(&cancel);
        let handle = thread::spawn(move || {
            let mut session: Option<Box<dyn TranscriptionSession>> = None;
            let mut texts: Vec<String> = Vec::new();
            while let Ok(raw) = rx.recv() {
                if cancel_for_worker.load(Ordering::SeqCst) {
                    return None;
                }
                if session.is_none() {
                    match engine.create_session() {
                        Ok(s) => session = Some(s),
                        Err(e) => {
                            warn!("[StreamingCommit] No session for segment decodes: {e}");
                            return None;
                        }
                    }
                }
                let session = session.as_mut()?;
                let started = std::time::Instant::now();
                let decoded = resample(&raw, sample_rate)
                    .and_then(|audio| decode_segment(&mut **session, &audio, &texts));
                match decoded {
                    Ok(text) => {
                        info!(
                            "[StreamingCommit] Segment {} ({:.2}s) decoded in {} ms",
                            texts.len(),
                            raw.len() as f32 / sample_rate.max(1) as f32,
                            started.elapsed().as_millis()
                        );
                        texts.push(text);
                    }
                    Err(e) => {
                        // One bad segment poisons the join; the release path
                        // falls back to decoding the whole recording.
                        warn!("[StreamingCommit] Segment decode failed: {e}");
                        return None;
                    }
                }
            }
            Some(texts)
        });
        Self {
            jobs: Some(tx),
            cancel,
            handle: Some(handle),
        }
    }

    /// Queue a committed raw segment. Returns immediately.
    pub fn submit(&self, raw_segment: Vec<f32>) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(raw_segment);
        }
    }

    /// Wait for every submitted segment and return their texts in order, or
    /// `None` if any of them could not be decoded.
    pub fn finish(mut self) -> Option<Vec<String>> {
        self.jobs.take();
        self.handle.take()?.join().ok().flatten()
    }
}

impl Drop for SegmentCommitter {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            self.cancel.store(true, Ordering::SeqCst);
            self.jobs.take();
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    pub(crate) const RATE: u32 = 16_000;

    pub(crate) fn speech(ms: u32, rate: u32) -> Vec<f32> {
        let n = (rate as u64 * ms as u64 / 1000) as usize;
        (0..n)
            .map(|i| 0.1 * (i as f32 * 2.0 * std::f32::consts::PI * 220.0 / rate as f32).sin())
            .collect()
    }

    fn quiet(ms: u32, rate: u32) -> Vec<f32> {
        let n = (rate as u64 * ms as u64 / 1000) as usize;
        // Room noise, not digital zero.
        (0..n)
            .map(|i| 0.0005 * (i as f32 * std::f32::consts::PI).cos())
            .collect()
    }

    pub(crate) fn cat(parts: &[Vec<f32>]) -> Vec<f32> {
        parts.concat()
    }

    /// Breath and room tone after the last word: louder than the
    /// near-silence gate, well under a pause threshold set by speech.
    pub(crate) fn breath(ms: u32, rate: u32) -> Vec<f32> {
        let n = (rate as u64 * ms as u64 / 1000) as usize;
        (0..n)
            .map(|i| 0.005 * (i as f32 * 2.0 * std::f32::consts::PI * 90.0 / rate as f32).sin())
            .collect()
    }

    #[test]
    fn the_breath_after_the_last_cut_is_the_rest_of_the_pause() {
        let audio = cat(&[speech(4_000, RATE), breath(800, RATE)]);
        let mut p = CommitPlanner::new(RATE);
        assert_eq!(p.last_cut_threshold(), None);
        let commits = feed(&mut p, &audio, 160);
        assert_eq!(commits.len(), 1, "{commits:?}");
        let threshold = p.last_cut_threshold().expect("a cut sets its threshold");
        let tail = &audio[p.committed_samples()..];
        // The shape of LAC-10093: too loud to be gated as silence, so only
        // this check keeps it from being decoded.
        assert!(!is_near_silent(tail, RATE));
        assert!(is_rest_of_pause(tail, RATE, threshold));
    }

    #[test]
    fn a_short_word_after_the_pause_is_not_the_rest_of_it() {
        let audio = cat(&[
            speech(4_000, RATE),
            breath(500, RATE),
            speech(300, RATE),
            breath(250, RATE),
        ]);
        let mut p = CommitPlanner::new(RATE);
        feed(&mut p, &audio, 160);
        let threshold = p.last_cut_threshold().expect("the pause was cut");
        let tail = &audio[p.committed_samples()..];
        assert!(
            tail.len() < ms_to_samples(1_000, RATE),
            "the tail is under whisper.cpp's floor"
        );
        assert!(!is_rest_of_pause(tail, RATE, threshold));
    }

    #[test]
    fn empty_audio_is_the_rest_of_a_pause() {
        assert!(is_rest_of_pause(&[], RATE, 0.01));
    }

    #[test]
    fn a_disabled_planner_never_cuts_where_a_normal_one_does() {
        let audio = cat(&[speech(4_000, RATE), quiet(1_000, RATE), speech(4_000, RATE)]);
        assert!(!feed(&mut CommitPlanner::new(RATE), &audio, 160).is_empty());
        let mut off = CommitPlanner::disabled(RATE);
        assert!(feed(&mut off, &audio, 160).is_empty());
        assert_eq!(off.committed_samples(), 0);
    }

    /// Feeds `audio` in `chunk`-sized pieces, collecting every commit.
    pub(crate) fn feed(
        planner: &mut CommitPlanner,
        audio: &[f32],
        chunk: usize,
    ) -> Vec<Range<usize>> {
        let mut commits = Vec::new();
        for piece in audio.chunks(chunk) {
            planner.push(piece);
            while let Some(r) = planner.next_commit() {
                commits.push(r);
            }
        }
        commits
    }

    fn ms_to_samples(ms: u32, rate: u32) -> usize {
        (rate as u64 * ms as u64 / 1000) as usize
    }

    #[test]
    fn a_pause_after_enough_speech_is_cut_inside_the_pause() {
        let audio = cat(&[speech(4_000, RATE), quiet(600, RATE), speech(2_000, RATE)]);
        let mut p = CommitPlanner::new(RATE);
        let commits = feed(&mut p, &audio, 160);
        assert_eq!(commits.len(), 1, "{commits:?}");
        let cut = commits[0].end;
        let pause_start = ms_to_samples(4_000, RATE);
        let pause_end = ms_to_samples(4_600, RATE);
        let half = ms_to_samples(MIN_PAUSE_MS / 2, RATE);
        assert_eq!(commits[0].start, 0);
        assert!(cut >= pause_start + half, "cut {cut} too close to speech");
        assert!(cut + half <= pause_end, "cut {cut} too close to speech");
    }

    #[test]
    fn a_short_pause_is_never_cut() {
        let audio = cat(&[speech(4_000, RATE), quiet(250, RATE), speech(4_000, RATE)]);
        let mut p = CommitPlanner::new(RATE);
        assert!(feed(&mut p, &audio, 160).is_empty());
    }

    #[test]
    fn a_pause_too_early_in_the_segment_is_not_cut() {
        let audio = cat(&[speech(1_000, RATE), quiet(600, RATE), speech(1_000, RATE)]);
        let mut p = CommitPlanner::new(RATE);
        assert!(feed(&mut p, &audio, 160).is_empty());
    }

    #[test]
    fn talking_straight_through_commits_nothing_so_the_whole_decode_runs() {
        let audio = speech(20_000, RATE);
        let mut p = CommitPlanner::new(RATE);
        assert!(feed(&mut p, &audio, 160).is_empty());
        assert_eq!(p.committed_samples(), 0);
    }

    #[test]
    fn a_pause_still_going_at_the_end_is_cut_once_long_enough() {
        let audio = cat(&[speech(3_500, RATE), quiet(450, RATE)]);
        let mut p = CommitPlanner::new(RATE);
        let commits = feed(&mut p, &audio, 160);
        assert_eq!(commits.len(), 1);
        assert!(commits[0].end >= ms_to_samples(3_500 + MIN_PAUSE_MS / 2, RATE));
    }

    #[test]
    fn segments_are_contiguous_and_each_long_enough() {
        let mut parts = Vec::new();
        for _ in 0..4 {
            parts.push(speech(3_200, RATE));
            parts.push(quiet(500, RATE));
        }
        parts.push(speech(1_000, RATE));
        let audio = cat(&parts);
        let mut p = CommitPlanner::new(RATE);
        let commits = feed(&mut p, &audio, 333);
        assert_eq!(commits.len(), 4, "{commits:?}");
        for pair in commits.windows(2) {
            assert_eq!(pair[0].end, pair[1].start);
        }
        for c in &commits {
            assert!(c.len() >= ms_to_samples(MIN_SEGMENT_MS, RATE));
        }
        assert_eq!(p.committed_samples(), commits.last().unwrap().end);
    }

    #[test]
    fn the_cut_does_not_depend_on_how_the_audio_was_chunked() {
        let audio = cat(&[speech(4_000, RATE), quiet(700, RATE), speech(2_000, RATE)]);
        let a = feed(&mut CommitPlanner::new(RATE), &audio, 160);
        let b = feed(&mut CommitPlanner::new(RATE), &audio, 1);
        let c = feed(&mut CommitPlanner::new(RATE), &audio, 4_801);
        // Evaluation cadence can shift a cut by a few frames; it must stay in
        // the pause regardless.
        for commits in [&a, &b, &c] {
            assert_eq!(commits.len(), 1);
            let cut = commits[0].end;
            assert!(cut >= ms_to_samples(4_200, RATE) && cut <= ms_to_samples(4_500, RATE));
        }
    }

    #[test]
    fn works_at_a_microphone_rate_that_is_not_16k() {
        for rate in [44_100, 48_000] {
            let audio = cat(&[speech(4_000, rate), quiet(600, rate), speech(2_000, rate)]);
            let commits = feed(&mut CommitPlanner::new(rate), &audio, 480);
            assert_eq!(commits.len(), 1, "rate {rate}");
            let cut = commits[0].end;
            assert!(cut >= ms_to_samples(4_200, rate) && cut <= ms_to_samples(4_400, rate));
        }
    }

    /// `quiet-2` in the accuracy fixtures: 3.2 s of quiet, then one short
    /// quiet "thank you". Cutting at 3.0 s committed a segment of room noise
    /// and left Whisper about a second of tail, so all three Whisper models
    /// returned nothing on the cut path (LAC-10091).
    #[test]
    fn quiet_before_the_first_word_is_never_committed_alone() {
        let soft: Vec<f32> = speech(500, RATE).iter().map(|s| s * 0.1).collect();
        let audio = cat(&[quiet(3_200, RATE), soft, quiet(300, RATE)]);
        for chunk in [1, 160, 480, 4_801] {
            let mut p = CommitPlanner::new(RATE);
            assert!(feed(&mut p, &audio, chunk).is_empty(), "chunk {chunk}");
            assert_eq!(p.committed_samples(), 0);
        }
    }

    /// The lead-in is not lost to the rule above: it goes out with the first
    /// words, and the cut still lands in the first real pause after them.
    #[test]
    fn a_long_lead_in_rides_with_the_first_words_to_the_first_pause() {
        let audio = cat(&[
            quiet(5_000, RATE),
            speech(2_000, RATE),
            quiet(600, RATE),
            speech(2_000, RATE),
        ]);
        let commits = feed(&mut CommitPlanner::new(RATE), &audio, 160);
        assert_eq!(commits.len(), 1, "{commits:?}");
        assert_eq!(commits[0].start, 0);
        let cut = commits[0].end;
        let half = ms_to_samples(MIN_PAUSE_MS / 2, RATE);
        assert!(cut >= ms_to_samples(7_000, RATE) + half, "cut {cut}");
        assert!(cut + half <= ms_to_samples(7_600, RATE), "cut {cut}");
    }

    #[test]
    fn quiet_speech_is_not_mistaken_for_a_pause() {
        // A stretch spoken 10 dB softer than the rest, longer than a pause.
        // Only frames 20 dB under the speech level count as pause, so no cut
        // lands inside it.
        let soft: Vec<f32> = speech(800, RATE).iter().map(|s| s * 0.3).collect();
        let audio = cat(&[speech(4_000, RATE), soft, speech(2_000, RATE)]);
        assert!(feed(&mut CommitPlanner::new(RATE), &audio, 160).is_empty());
    }

    #[test]
    fn the_rms_gate_skips_silence_and_keeps_quiet_speech() {
        assert!(is_near_silent(&[], RATE));
        assert!(is_near_silent(&quiet(2_000, RATE), RATE));
        let whisper_quiet: Vec<f32> = speech(500, RATE).iter().map(|s| s * 0.1).collect();
        assert!(!is_near_silent(&whisper_quiet, RATE), "0.007 RMS is speech");
        let mut mostly_silent = quiet(3_000, RATE);
        mostly_silent.extend(speech(100, RATE));
        assert!(!is_near_silent(&mostly_silent, RATE), "one word is enough");
    }

    #[test]
    fn join_puts_one_space_between_segments_and_skips_empty_ones() {
        assert_eq!(
            join_segments(&[" Hello there.", "", "  ", " How are you? "]),
            "Hello there. How are you?"
        );
        assert_eq!(join_segments::<&str>(&[]), "");
        assert_eq!(join_segments(&["", "Only"]), "Only");
    }

    #[test]
    fn join_attaches_leading_punctuation() {
        assert_eq!(
            join_segments(&["I said yes", ", then left."]),
            "I said yes, then left."
        );
        assert_eq!(join_segments(&["Done", "."]), "Done.");
    }

    #[test]
    fn join_drops_seam_ellipses_when_the_sentence_carries_on() {
        assert_eq!(
            join_segments(&["I went to the store...", "and bought milk."]),
            "I went to the store and bought milk."
        );
        assert_eq!(
            join_segments(&["I went to the store\u{2026}", "\u{2026}and bought milk."]),
            "I went to the store and bought milk."
        );
        assert_eq!(join_segments(&["Wait...", "...what?"]), "Wait what?");
    }

    #[test]
    fn join_keeps_an_ellipsis_and_the_case_before_a_new_sentence() {
        assert_eq!(
            join_segments(&["Let me think...", "Okay, yes."]),
            "Let me think... Okay, yes."
        );
        assert_eq!(join_segments(&["Hello.", "World."]), "Hello. World.");
    }

    #[test]
    fn join_binds_a_segment_that_opens_with_a_word_that_cannot_open_a_sentence() {
        assert_eq!(
            join_segments(&["you've got complete control.", "Of my agenda."]),
            "you've got complete control of my agenda."
        );
        assert_eq!(
            join_segments(&["It should be filed.", "Into the Juno."]),
            "It should be filed into the Juno."
        );
        assert_eq!(
            join_segments(&["It cost more.", "Than I expected."]),
            "It cost more than I expected."
        );
    }

    #[test]
    fn join_binds_a_subjectless_auxiliary_that_is_not_a_question() {
        assert_eq!(
            join_segments(&["the issues with dictation.", "Should be filed."]),
            "the issues with dictation should be filed."
        );
        assert_eq!(
            join_segments(&["The report.", "Was filed late."]),
            "The report was filed late."
        );
    }

    #[test]
    fn join_drops_a_full_stop_the_decoder_wrote_before_a_lowercase_carry_on() {
        assert_eq!(
            join_segments(&["I went to the store.", "and bought milk."]),
            "I went to the store and bought milk."
        );
    }

    #[test]
    fn join_keeps_the_full_stop_at_a_real_sentence_boundary() {
        assert_eq!(join_segments(&["Hello.", "World."]), "Hello. World.");
        // A question or an exclamation before the seam ended the sentence,
        // whatever opens the next segment.
        assert_eq!(
            join_segments(&["Did you see it?", "Of course."]),
            "Did you see it? Of course."
        );
        assert_eq!(
            join_segments(&["Stop that!", "Of course."]),
            "Stop that! Of course."
        );
        // An auxiliary that opens a real question keeps its own sentence.
        assert_eq!(
            join_segments(&["I filed it.", "Should I close it?"]),
            "I filed it. Should I close it?"
        );
        // An inversion is a sentence, not a subjectless carry-on: no
        // participle follows the auxiliary.
        assert_eq!(
            join_segments(&["I never asked.", "Were I to guess, I would say yes."]),
            "I never asked. Were I to guess, I would say yes."
        );
        assert_eq!(
            join_segments(&["I never asked.", "Had I known, I would have."]),
            "I never asked. Had I known, I would have."
        );
        // The mark still ends the sentence behind a closing quote, curly or
        // straight.
        assert_eq!(
            join_segments(&["She asked, \u{201c}why?\u{201d}", "Of my agenda."]),
            "She asked, \u{201c}why?\u{201d} Of my agenda."
        );
        assert_eq!(
            join_segments(&["He asked, \"why?\"", "Of my agenda."]),
            "He asked, \"why?\" Of my agenda."
        );
    }

    #[test]
    fn join_leaves_a_seam_whose_full_stop_is_inside_a_quote_or_bracket() {
        // That stop cannot be dropped without reaching into the quote, so
        // the next word must not be lowercased behind it either.
        assert_eq!(
            join_segments(&["He said \"stop.\"", "Of the two, pick one."]),
            "He said \"stop.\" Of the two, pick one."
        );
        assert_eq!(
            join_segments(&["(See above.)", "Should be filed."]),
            "(See above.) Should be filed."
        );
    }

    #[test]
    fn join_treats_a_number_before_a_lowercase_carry_on_as_mid_sentence() {
        // A digit is not an initial: the carry-on outweighs it.
        assert_eq!(
            join_segments(&["I have 3.", "and a spare."]),
            "I have 3 and a spare."
        );
    }

    #[test]
    fn join_leaves_a_sentence_that_merely_opens_like_a_binding_word() {
        // "Of course." is one of the commonest things anyone dictates.
        // Binding it would say something else.
        assert_eq!(
            join_segments(&["He is coming.", "Of course."]),
            "He is coming. Of course."
        );
        assert_eq!(
            join_segments(&["It is rare.", "Of late, anyway."]),
            "It is rare. Of late, anyway."
        );
        // The word on its own still binds.
        assert_eq!(
            join_segments(&["He is coming.", "Of his own accord."]),
            "He is coming of his own accord."
        );
    }

    #[test]
    fn join_keeps_a_full_stop_before_a_mixed_case_word() {
        // A decoder writes `iPhone` lowercase-first on purpose, so the stop
        // before it is the speaker's. An all-lowercase word is a carry-on.
        assert_eq!(
            join_segments(&["Use it.", "iPhone is great."]),
            "Use it. iPhone is great."
        );
        assert_eq!(
            join_segments(&["I went to the store.", "and bought milk."]),
            "I went to the store and bought milk."
        );
    }

    #[test]
    fn join_keeps_an_abbreviations_own_full_stop() {
        // The period is part of the word, so the carry-on repair must not
        // take it. The join before this change never touched these.
        assert_eq!(
            join_segments(&["See Dr.", "smith said so."]),
            "See Dr. smith said so."
        );
        assert_eq!(
            join_segments(&["I bought milk, eggs, etc.", "and then left."]),
            "I bought milk, eggs, etc. and then left."
        );
        // A dotted abbreviation: the dots are its own.
        assert_eq!(
            join_segments(&["He lives in the U.S.", "and visits often."]),
            "He lives in the U.S. and visits often."
        );
        // A single letter is an initial.
        assert_eq!(
            join_segments(&["The memo from J.", "smith arrived."]),
            "The memo from J. smith arrived."
        );
        // A plain word still loses the decoder's full stop.
        assert_eq!(
            join_segments(&["I went to the store.", "and bought milk."]),
            "I went to the store and bought milk."
        );
    }

    #[test]
    fn join_never_lowercases_a_word_after_a_full_stop_that_stays() {
        for (before, after) in [
            ("I asked Dr.", "Of the clinic."),
            ("She takes vitamin C.", "Of course not daily."),
            ("She takes vitamin C.", "Of my diet."),
            ("So do I.", "Than you."),
            ("I upgraded to 2.0.", "Into the beta."),
            // The same, with plural and indefinite subjects.
            ("He left.", "Is everything fine."),
            ("Look here.", "Are those ready."),
        ] {
            assert_eq!(join_segments(&[before, after]), format!("{before} {after}"));
        }
    }

    #[test]
    fn join_binds_an_auxiliary_only_when_a_participle_follows() {
        // `Should be filed.` needs the subject before the seam. These are
        // whole fragments, and joining them says something else.
        for (before, fragment) in [
            ("Let's deploy.", "Should be fine."),
            ("Thanks for the invite.", "Would love to."),
            ("It works.", "Is what it is."),
            ("We shipped.", "Was great."),
            ("Hello again.", "Has been a while."),
            ("He asked.", "Whose turn."),
            ("I looked.", "Was Fred."),
            ("Check it.", "Is red."),
        ] {
            assert_eq!(
                join_segments(&[before, fragment]),
                format!("{before} {fragment}")
            );
        }
        assert_eq!(
            join_segments(&["The report.", "Has been filed late."]),
            "The report has been filed late."
        );
        assert_eq!(
            join_segments(&["The form.", "Ought to be used."]),
            "The form ought to be used."
        );
    }

    #[test]
    fn join_leaves_an_auxiliary_fragment_that_is_its_own_sentence() {
        // No participle follows, so none of these continues the segment
        // before it. Same class as `Of course.`
        assert_eq!(
            join_segments(&["I tried.", "Had enough."]),
            "I tried. Had enough."
        );
        assert_eq!(
            join_segments(&["He asked for help.", "Did nothing."]),
            "He asked for help. Did nothing."
        );
        assert_eq!(
            join_segments(&["It is broken.", "Does nothing."]),
            "It is broken. Does nothing."
        );
        // A subjectless passive still binds.
        assert_eq!(
            join_segments(&["the issues with dictation.", "Should be filed."]),
            "the issues with dictation should be filed."
        );
    }

    #[test]
    fn join_leaves_a_hedge_or_a_that_question_as_its_own_sentence() {
        for (before, fragment) in [
            ("It is the router.", "Could be."),
            ("He may call.", "Might be."),
            ("I got a raise.", "Must be nice."),
            // The decoder dropped the question mark.
            ("He quit.", "Is that so."),
            ("Look here.", "Was this it."),
        ] {
            assert_eq!(
                join_segments(&[before, fragment]),
                format!("{before} {fragment}")
            );
        }
    }

    #[test]
    fn join_keeps_a_sentence_the_speaker_ended_with_a_colon_or_semicolon() {
        // A colon is as deliberate an ending as a question mark. No decoder
        // writes one to end a mid-sentence pause.
        assert_eq!(
            join_segments(&["The list was:", "Of the three options."]),
            "The list was: Of the three options."
        );
        assert_eq!(
            join_segments(&["He paid the price;", "Of his own accord."]),
            "He paid the price; Of his own accord."
        );
    }

    #[test]
    fn join_leaves_a_first_segment_that_opens_with_a_binding_word() {
        // Nothing precedes it, so there is no seam and nothing to repair.
        assert_eq!(join_segments(&["Of my agenda."]), "Of my agenda.");
        assert_eq!(
            join_segments(&["", "   ", "Of my agenda."]),
            "Of my agenda."
        );
    }

    #[test]
    fn join_binds_across_a_seam_ellipsis() {
        assert_eq!(
            join_segments(&["Let me think...", "Of the options."]),
            "Let me think of the options."
        );
    }

    #[test]
    fn join_leaves_a_seam_alone_when_the_repair_would_need_its_own_punctuation() {
        // "Engineering" may be a list item or a new sentence. Either way the
        // join would need a comma this function cannot know about, and a
        // run-on reads worse than the stray full stop. Left as the decoder
        // wrote it, on purpose.
        //
        // This pins today's output, not a contract: a later rule that settles
        // these seams correctly is an improvement, not a regression.
        assert_eq!(
            join_segments(&["Of my agenda.", "Engineering."]),
            "Of my agenda. Engineering."
        );
        assert_eq!(
            join_segments(&["for better helping.", "Apps to have access."]),
            "for better helping. Apps to have access."
        );
    }

    // The two transcripts from Lacy's 2026-11-02 log (LAC-6492), as the
    // segments the decoder produced. Every seam repaired below is one where
    // the next segment opens with a word that binds to the text before it;
    // the seams left standing are the ones no text-only rule can settle.
    #[test]
    fn the_logged_transcript_loses_its_stray_full_stops_at_binding_seams() {
        assert_eq!(
            join_segments(&[
                "Alright Commander, you've got complete control.",
                "Of my agenda.",
                "Engineering.",
                "Job.",
                "I want to be clear, professional.",
                "And sing.",
            ]),
            "Alright Commander, you've got complete control of my agenda. \
             Engineering. Job. I want to be clear, professional. And sing."
        );

        assert_eq!(
            join_segments(&[
                "the issues with dictation.",
                "Should be filed.",
                "Into the Juno.",
                "Project as they are related so that we can create a process for better helping.",
                "Apps to have access moving forward.",
            ]),
            "the issues with dictation should be filed into the Juno. \
             Project as they are related so that we can create a process for better helping. \
             Apps to have access moving forward."
        );
    }

    #[test]
    fn prompt_tail_is_short_starts_on_a_word_and_has_no_nul() {
        let long = "word ".repeat(100);
        let tail = prompt_tail(&long);
        assert!(tail.chars().count() <= PROMPT_TAIL_CHARS);
        assert!(tail.starts_with("word"));
        assert_eq!(prompt_tail("short\0 text"), "short text");
        // Multi-byte text is cut on a character boundary, not a byte.
        let accents = "\u{e9}t\u{e9} ".repeat(80);
        assert!(prompt_tail(&accents).starts_with('\u{e9}'));
    }

    // ── The worker ──

    #[derive(Default)]
    pub(crate) struct Log {
        pub(crate) calls: Mutex<Vec<(usize, Option<String>)>>,
        fail_on: Option<usize>,
    }

    pub(crate) struct FakeEngine(pub(crate) Arc<Log>);
    pub(crate) struct FakeSession(pub(crate) Arc<Log>);

    impl FakeSession {
        fn record(&self, audio: &[f32], ctx: Option<&str>) -> Result<String, String> {
            let mut calls = self.0.calls.lock().unwrap();
            let n = calls.len();
            calls.push((audio.len(), ctx.map(str::to_string)));
            if self.0.fail_on == Some(n) {
                return Err("boom".into());
            }
            Ok(format!("seg{n}."))
        }
    }

    impl TranscriptionSession for FakeSession {
        fn transcribe_partial(&mut self, _audio: &[f32]) -> Result<Option<String>, String> {
            Ok(None)
        }
        fn transcribe_final(&mut self, audio: &[f32]) -> Result<String, String> {
            self.record(audio, None)
        }
        fn transcribe_final_segment(
            &mut self,
            audio: &[f32],
            context: &str,
        ) -> Result<String, String> {
            self.record(audio, Some(context))
        }
    }

    impl TranscriptionEngine for FakeEngine {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn supports_streaming(&self) -> bool {
            false
        }
        fn is_initialized(&self) -> bool {
            true
        }
        fn create_session(&self) -> Result<Box<dyn TranscriptionSession>, String> {
            Ok(Box::new(FakeSession(Arc::clone(&self.0))))
        }
    }

    pub(crate) fn identity(audio: &[f32], _rate: u32) -> Result<Vec<f32>, String> {
        Ok(audio.to_vec())
    }

    #[test]
    fn segments_are_decoded_in_order_with_the_text_before_them_as_context() {
        let log = Arc::new(Log::default());
        let c = SegmentCommitter::spawn(Arc::new(FakeEngine(Arc::clone(&log))), RATE, identity);
        c.submit(speech(3_000, RATE));
        c.submit(speech(3_100, RATE));
        c.submit(quiet(3_000, RATE));
        c.submit(speech(3_200, RATE));
        let texts = c.finish().expect("all decoded");
        assert_eq!(texts, vec!["seg0.", "seg1.", "", "seg2."]);
        let calls = log.calls.lock().unwrap();
        assert_eq!(calls.len(), 3, "the silent segment was never decoded");
        assert_eq!(calls[0], (48_000, None));
        assert_eq!(calls[1], (49_600, Some("seg0.".to_string())));
        // The context is the joined transcript, seam repair included: `seg1.`
        // opens lowercase, so the full stop before it is dropped.
        assert_eq!(calls[2], (51_200, Some("seg0 seg1.".to_string())));
    }

    #[test]
    fn a_failed_segment_makes_finish_report_failure_for_a_full_decode() {
        let log = Arc::new(Log {
            fail_on: Some(1),
            ..Default::default()
        });
        let c = SegmentCommitter::spawn(Arc::new(FakeEngine(Arc::clone(&log))), RATE, identity);
        c.submit(speech(3_000, RATE));
        c.submit(speech(3_000, RATE));
        c.submit(speech(3_000, RATE));
        assert!(c.finish().is_none());
    }

    #[test]
    fn finish_with_nothing_submitted_never_creates_a_session() {
        let log = Arc::new(Log::default());
        let c = SegmentCommitter::spawn(Arc::new(FakeEngine(Arc::clone(&log))), RATE, identity);
        assert_eq!(c.finish(), Some(Vec::new()));
        assert!(log.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn dropping_the_committer_waits_for_the_worker() {
        let log = Arc::new(Log::default());
        let c = SegmentCommitter::spawn(Arc::new(FakeEngine(Arc::clone(&log))), RATE, identity);
        for _ in 0..5 {
            c.submit(speech(3_000, RATE));
        }
        drop(c);
        // Joined: the count can no longer change.
        let n = log.calls.lock().unwrap().len();
        thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(log.calls.lock().unwrap().len(), n);
        assert!(n <= 5);
    }

    struct Says(&'static str);

    impl TranscriptionSession for Says {
        fn transcribe_partial(&mut self, _audio: &[f32]) -> Result<Option<String>, String> {
            Ok(None)
        }
        fn transcribe_final(&mut self, _audio: &[f32]) -> Result<String, String> {
            Ok(self.0.to_string())
        }
        fn transcribe_final_segment(
            &mut self,
            _audio: &[f32],
            _context: &str,
        ) -> Result<String, String> {
            Ok(self.0.to_string())
        }
    }

    #[test]
    fn a_decode_with_no_words_in_it_is_no_text() {
        let audio = speech(1_000, RATE);
        for said in [".", " . ", "...", "?!", "\u{2026}"] {
            assert_eq!(decode_segment(&mut Says(said), &audio, &[]).unwrap(), "");
            let committed = ["One.".to_string()];
            assert_eq!(
                decode_segment(&mut Says(said), &audio, &committed).unwrap(),
                ""
            );
        }
        for said in ["Mode.", "4.", "\u{e9}t\u{e9}"] {
            assert_eq!(decode_segment(&mut Says(said), &audio, &[]).unwrap(), said);
        }
    }

    #[test]
    fn the_tail_is_gated_and_prompted_like_a_segment() {
        let log = Arc::new(Log::default());
        let mut s = FakeSession(Arc::clone(&log));
        assert_eq!(
            decode_segment(&mut s, &quiet(1_000, RATE), &["a".into()]).unwrap(),
            ""
        );
        assert!(
            log.calls.lock().unwrap().is_empty(),
            "silent tail not decoded"
        );
        decode_segment(&mut s, &speech(1_000, RATE), &[]).unwrap();
        decode_segment(&mut s, &speech(1_000, RATE), &["".into(), "".into()]).unwrap();
        decode_segment(
            &mut s,
            &speech(1_000, RATE),
            &["One.".into(), "Two.".into()],
        )
        .unwrap();
        let calls = log.calls.lock().unwrap();
        assert_eq!(calls[0].1, None, "no committed text: plain final decode");
        assert_eq!(calls[1].1, None, "only silent segments: plain final decode");
        assert_eq!(calls[2].1.as_deref(), Some("One. Two."));
    }
}
