//! Drops the subtitle boilerplate Whisper invents when it hears no speech.
//!
//! Hold the dictation key, say nothing, let go, and Juno would type "Thank
//! you." or "Thanks for watching!" into whatever app was in front. Whisper was
//! trained on captioned video, so a stretch of audio with no words in it is
//! decoded as the thing captioned video ends with. The RMS gate in
//! [`crate::streaming_commit`] already refuses to decode near-silence, but a
//! fan, a breath or a keyboard are comfortably above it, and that audio still
//! reaches the decoder.
//!
//! A phrase list on its own cannot fix this, because every phrase on it is
//! also a thing a person says: dropping every "Thank you." would be a worse
//! bug than the one being fixed. So the text is only half of the test. The
//! other half is the span Whisper itself claims the phrase occupies:
//!
//! 1. The segment's **whole** text, punctuation and case aside, is one of
//!    [`STOCK_PHRASES`]. A stock phrase inside a sentence is speech.
//! 2. The segment covers at least [`MIN_DROP_SECONDS`] of audio.
//! 3. Spread over that span, the phrase is slower than
//!    [`MIN_WORDS_PER_SECOND`], slower than anyone talks. Boilerplate
//!    invented for eight seconds of room noise is stamped across all eight
//!    seconds; "thank you" actually spoken takes about a second.
//!
//! 4. The audio under the span holds no **sustained** burst of speech-level
//!    sound: [`span_has_voiced_burst`] is false. whisper.cpp starts its first
//!    segment at zero, so "hold 3 s of quiet, then say Thank you." is one
//!    0..3.5 s segment, two words over 3.5 s, 0.57 w/s, which rules 1 to 3
//!    alone would drop. The `no_speech_prob` that would answer this directly
//!    is not exposed by whisper-rs 0.11 (whisper.cpp 1.5), so this rule looks
//!    at the audio instead. A burst counts only if [`MIN_VOICED_WINDOWS`] of
//!    any [`BURST_FRAME`] consecutive 100 ms windows each stand
//!    [`VOICED_OVER_MEDIAN`] times over the span's median, and the loudest of
//!    them reaches [`VOICED_MIN_RMS`]. One keystroke is shorter than that, and
//!    a slow drift of fan noise never stands out, so neither can protect a
//!    hallucination from the drop. A cough, a sigh or a breath can, and is
//!    typed.
//!
//! Two widenings of rule 1 (LAC-10467), both from large-v3 clips of a sigh,
//! typing and a keyboard. A segment with no letter or digit (`.`) is folded
//! into the next one by [`TimedSegment::from_whisper_all`], so ". Thank you."
//! split in two is judged whole. And [`LEADING_INTERJECTIONS`] in front of a
//! stock phrase ("Whew. Thank you.") count as part of it; there rule 4 is
//! skipped, because the burst is the sigh and `noise-sigh.wav` reads voiced.
//!
//! A segment is dropped only when rules 1 to 3 hold **and** rule 4 finds no
//! burst, so a quiet speaker saying "Thank you." keeps it (their segment is
//! short, or their audio has a burst) and so does someone reading a list of
//! thanks (their text is longer than the phrase). Anything this module cannot
//! judge, such as no timestamps or a zero-length span, falls under the floor
//! and is kept. Only the final pass runs through here; a live partial has no
//! trustworthy timestamps and is overwritten a moment later anyway.
//!
//! The two ways to be wrong are not equal. A hallucination typed is a nuisance;
//! a real word eaten is the worse bug (juno#868), and rule 4 is the only rule
//! that can eat one through a wrong threshold. So it was tuned on recordings,
//! leaning toward keeping.
//!
//! **Tuned on real clips (LAC-10034).** The recordings are in
//! `tests/dictation/clips/`, credited in the README there, and the tests in
//! `real_clips` below pin each result:
//!
//! - `speech-flame-thank-you-very-much.wav`, `speech-sapaa-im-fine-thank-you.wav`
//!   (from 630 ms, the "thank you"), `speech-wodencafe-you.wav`,
//!   `speech-grendelkhan-you.wav`: four people saying stock phrases, each set
//!   so its loudest 100 ms is at a chosen level and placed after 2 to 3 s of
//!   quiet, tried at 20 grid offsets.
//! - `noise-heavy-breathing.wav`, `noise-laptop-keyboard.wav`: steady noise.
//!   `noise-cough.wav`, `noise-sigh.wav`, `noise-breath.wav`,
//!   `noise-typing.wav`: one-off sounds. All 3.5 s holds.
//!
//! The first version of rule 4 required all three windows to clear a 0.01
//! floor. Real words do not hold their level for 300 ms: "you" and "thank
//! you" put most of their energy in one or two windows, and the third sits at
//! 0.18 to 0.29 of the peak. At -30 dBFS, which the bar meter calls a
//! normal voice, it kept the two "you" recordings at 42 and 30 of 60 tries,
//! and at -35 dBFS it kept only "thank you very much". So now only the
//! loudest of the three must clear the floor, and the floor is 0.005: every
//! speaker is kept at every try down to -40 dBFS, and 42 to 57 of 60 at -45
//! dBFS. Below that a quiet speaker's lone stock phrase can still be dropped.
//! The other two windows need only stand out from the median, and reach
//! [`SUPPORT_MIN_RMS`], so that digital silence (median zero) cannot make every
//! window stand out.
//!
//! What it still drops, at every gain tried (a quarter to four times the
//! recording): steady noise, whose loudest window is at most 2.0 times its
//! median, so [`VOICED_OVER_MEDIAN`] at 4.0 holds; and typing, voiced at 1 of
//! 20 offsets (the test allows 2). What it keeps, and so types Whisper's
//! "Thank you." over: a cough, a sigh, and a breath at the level it was
//! recorded. Level and contrast cannot tell those from a word. The fixed-clip
//! score carries all six holds with an empty reference, so whatever leaks is
//! counted.
//!
//! This is a small sample: four speakers saying isolated phrases, not running
//! dictation, two steady-noise recordings, and the scorer's synthetic room
//! noise as the quiet before each word. A louder real room lowers the contrast
//! a quiet word has against it. Add a recording before trusting a margin it
//! does not cover.
//!
//! **Long end.** The median is taken over the whole span, so once speech fills
//! more than half of it the median is speech level, nothing is four times that,
//! and the span reads as not voiced. A four-word stock phrase actually said in
//! 2.3 s inside a 4.1 s stamp is therefore dropped; at 2.0 s of speech it is
//! kept. Reaching it needs a span over 4 s, since no stock phrase is longer than
//! five words, so it is rare. Pinned by test, not fixed.

use tracing::{debug, info};

/// Words per second below which a stock phrase is not something anyone said.
///
/// Ordinary speech runs 2 to 4 words per second, so this leaves better than a
/// 2x margin under the slowest real talker.
pub const MIN_WORDS_PER_SECOND: f32 = 1.0;

/// No segment shorter than this is ever dropped, whatever its rate.
///
/// The rate on its own is not enough, because a one-word phrase fails it at
/// any span over a second. whisper.cpp routinely starts its first segment at
/// zero and runs its last one to the end of the audio, so a segment covers the
/// thinking pause as well as the word: hold the key, pause a beat, say
/// "Thanks." and the segment is 0..1.5 s for a 0.5 s word, which is 0.67 w/s
/// and would be dropped. That is the exact harm this module exists to avoid.
///
/// With this floor, a drop needs **both** two seconds of audio and a sub-1
/// w/s rate, for every entry on the list regardless of its length. A test
/// asserts that invariant per entry rather than leaving it to this comment,
/// because the comment is what was wrong (LAC-3738, code review of PR #873).
pub const MIN_DROP_SECONDS: f32 = 2.0;

/// The captioned-video sign-offs Whisper reaches for when there is no speech.
///
/// English only: these are the sign-offs of English-captioned video, so a
/// speaker of another language is never touched by this list (their
/// hallucinations, if any, pass through unchanged). Entries are in
/// [`normalized`] form so the comparison is one string equality (a test
/// enforces that).
///
/// Sources, by group. These come from the widely reported silence
/// hallucinations of OpenAI's Whisper (openai/whisper discussion #928 and
/// #1455, and whisper.cpp issue #1724 collect them), not from a vendor
/// document, so none is guaranteed to appear on every model:
/// - `you`, `thank you`, `thank you very much`: the commonest on every English
///   model, `tiny.en` through `large-v3`, and the multilingual models run in
///   English.
/// - the `thanks for watching` / `thank you for watching` / `thanks for
///   listening` family, `please subscribe`, `like and subscribe`,
///   `dont forget to subscribe`: reported on `base`, `small`, `medium` and
///   `large-v2`/`v3`, the YouTube-trained long tail.
/// - `subscribe to my channel`, `please subscribe to my channel`: rarer
///   variants of the same, reported on the smaller models (`tiny`, `base`).
/// - `subtitles by the amaraorg community`: Amara.org volunteer captions, seen
///   on `medium` and `large-v2`.
/// - `transcription by eso`, `translation by eso`: an ESO subtitling credit,
///   seen mostly on `large-v2`/`v3`. The least attested entries; kept because
///   a person dictating exactly that, alone, over 2 s of slow audio is
///   implausible.
///
/// Kept deliberately short: every entry is a real thing someone could say, so
/// each one is a small risk paid for by the two rules above, and a long list is
/// a long list of risks.
///
/// `thanks`, `bye`, `goodbye` and `bye bye` were on this list and were taken
/// off. Each is a plausible whole dictation on its own ("Thanks" in a chat
/// reply), and none of them is a dominant Whisper hallucination the way `you`
/// and `thank you` are, so they were costing more than they returned. `you`
/// stays: it is the commonest silence hallucination of all and essentially
/// never a dictation someone meant to send.
pub const STOCK_PHRASES: &[&str] = &[
    "you",
    "thank you",
    "thank you very much",
    "thanks for watching",
    "thanks for watching this video",
    "thank you for watching",
    "thanks for listening",
    "thank you for listening",
    "please subscribe",
    "subscribe to my channel",
    "please subscribe to my channel",
    "dont forget to subscribe",
    "like and subscribe",
    "subtitles by the amaraorg community",
    "transcription by eso",
    "translation by eso",
    // Whisper's caption-credit hallucination over keyboard noise. Three words,
    // so it needs a span over 3 s to fall under 1 w/s.
    "captions by gettranscribedcom",
];

/// Non-speech sounds Whisper writes as a word before a stock phrase ("Whew.
/// Thank you." over a sigh). A run of these in front of a stock phrase is part
/// of the same invention: the burst that would protect it is the sigh itself.
const LEADING_INTERJECTIONS: &[&str] = &["whew", "phew", "sigh", "hmm", "hm"];

/// One decoded Whisper segment and the span of the recording it claims.
///
/// `start_ms` and `end_ms` come from `full_get_segment_t0`/`t1`, which
/// whisper.cpp reports in hundredths of a second.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimedSegment {
    pub text: String,
    pub start_ms: i64,
    pub end_ms: i64,
    /// The audio under this segment holds a sustained burst of speech-level
    /// sound, so whatever the text says, someone spoke. Private on purpose:
    /// `false` is the stricter, drop-prone value, so only [`Self::from_whisper`]
    /// (which measures the audio) may set it. A segment built from
    /// [`Self::from_centiseconds`] has no audio to judge and is treated as not
    /// voiced.
    voiced: bool,
}

impl TimedSegment {
    /// From whisper.cpp's native centisecond timestamps.
    pub fn from_centiseconds(text: impl Into<String>, t0: i64, t1: i64) -> Self {
        Self {
            text: text.into(),
            start_ms: t0 * 10,
            end_ms: t1 * 10,
            voiced: false,
        }
    }

    /// Builds a segment from whisper's raw answers, which can each fail.
    ///
    /// A missing start reads as 0 and a missing end as the start, a
    /// zero-length span that [`is_invented`] keeps. `audio` is the 16 kHz mono
    /// buffer that was decoded, used to tell a voiced span from room noise.
    pub fn from_whisper(
        text: impl Into<String>,
        t0: Option<i64>,
        t1: Option<i64>,
        audio: &[f32],
    ) -> Self {
        let t0 = t0.unwrap_or(0);
        let t1 = t1.unwrap_or(t0);
        let mut segment = Self::from_centiseconds(text, t0, t1);
        segment.voiced = span_has_voiced_burst(
            audio,
            segment.start_ms,
            segment.end_ms.saturating_add(VOICED_END_SLACK_MS),
        );
        segment
    }

    /// Builds the segments of one decode from `(text, t0, t1)` as whisper
    /// reported them. A segment with no letter or digit in it (`.`) is folded
    /// into the one after it, text and span, so ". Thank you." split as `.`
    /// then ` Thank you.` is judged as one stock phrase over its whole span,
    /// with the burst check run over that whole span. Kept text is unchanged.
    pub fn from_whisper_all(
        raw: Vec<(String, Option<i64>, Option<i64>)>,
        audio: &[f32],
    ) -> Vec<Self> {
        let mut out = Vec::with_capacity(raw.len());
        let mut carry: Option<(String, Option<i64>)> = None;
        for (text, t0, t1) in raw {
            if is_blank_or_interjection(&text) {
                let (mut held, start) = carry.take().unwrap_or((String::new(), t0));
                held.push_str(&text);
                carry = Some((held, start));
                continue;
            }
            let (text, t0) = match carry.take() {
                Some((mut held, start)) => {
                    held.push_str(&text);
                    (held, start.or(t0))
                }
                None => (text, t0),
            };
            out.push(Self::from_whisper(text, t0, t1, audio));
        }
        if let Some((held, start)) = carry {
            out.push(Self::from_whisper(held, start, start, audio));
        }
        out
    }

    /// An `i64` millisecond difference cast to `f32` is exact at these sizes.
    /// The 1.0 w/s boundary test (200 vs 201 cs) depends on that exactness.
    fn duration_secs(&self) -> f32 {
        (self.end_ms - self.start_ms).max(0) as f32 / 1000.0
    }
}

/// How far past the end whisper.cpp gives a segment the burst check listens.
///
/// whisper.cpp's end time is not where the speech ends. It moves by 20 ms or
/// more when the buffer changes by a few samples, and it can land inside the
/// last word. A short quiet "thank you" fills only three 100 ms windows, all
/// of which rule 4 needs, so an end 20 ms early decided whether a real word
/// was typed or dropped: quiet-2 on tiny-en was stamped 0..3.48 s on one
/// buffer and 0..3.50 s on a near-identical one, with the words at 3.2..3.5 s,
/// and only the second was kept (LAC-10128). Only the end gets slack. The
/// boilerplate whisper invents after real speech starts where that speech
/// stops, so slack at the start would let the speech protect it; slack at the
/// end of the last segment runs off the buffer and changes nothing. Only the
/// burst check sees it: the span the rate is judged on is whisper's own.
///
/// Ten times the observed jitter and no more: every extra millisecond lets real
/// speech that follows an invented segment vouch for it.
const VOICED_END_SLACK_MS: i64 = 200;
/// Sample rate of the buffer whisper decodes.
const SAMPLE_RATE: i64 = 16_000;
/// Analysis window for the burst check: 100 ms.
const WINDOW: usize = 1_600;
/// The loudest window of a burst must reach this (-46 dBFS). Set on real
/// clips; see the module docs. It was 0.01, which dropped real short words.
const VOICED_MIN_RMS: f32 = 0.005;
/// Every window counted toward a burst stands this many times over the span's
/// median window RMS. Steady noise on the real clips peaks at 2.0.
const VOICED_OVER_MEDIAN: f32 = 4.0;
/// A window under this (-60 dBFS) never counts toward a burst. Without it, a
/// span of digital silence, whose median is zero, would count every window as
/// standing out.
const SUPPORT_MIN_RMS: f32 = 0.001;
/// Voiced windows needed inside any [`BURST_FRAME`] consecutive ones. A
/// transient of 100 ms touches at most two windows, so it can never reach this.
/// Three of four, not three in a row, because speech has a dip in it: the gap
/// between two syllables ("thank you") is one quiet window, and a strict run
/// would read it as two bursts of two.
const MIN_VOICED_WINDOWS: usize = 3;
/// How many consecutive windows the voiced count is taken over: 400 ms.
const BURST_FRAME: usize = 4;

/// Does the audio in `start_ms..end_ms` contain a sustained burst of speech?
///
/// True when [`MIN_VOICED_WINDOWS`] of any [`BURST_FRAME`] consecutive 100 ms
/// windows stand well over the span's median window level, and the loudest of
/// them is loud in absolute terms. Speech after a pause has that shape (quiet,
/// then loud for a while); a steady or drifting fan or a keystroke does not. A
/// span too short for a frame of four windows, or outside the buffer, is not
/// judged voiced.
pub fn span_has_voiced_burst(audio: &[f32], start_ms: i64, end_ms: i64) -> bool {
    let lo = (start_ms.max(0) * SAMPLE_RATE / 1000) as usize;
    let hi = ((end_ms.max(0) * SAMPLE_RATE / 1000) as usize).min(audio.len());
    if hi <= lo || hi - lo < WINDOW * BURST_FRAME {
        return false;
    }
    let levels: Vec<f32> = audio[lo..hi]
        .chunks_exact(WINDOW)
        .map(|w| (w.iter().map(|x| x * x).sum::<f32>() / WINDOW as f32).sqrt())
        .collect();
    let mut sorted = levels.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median = sorted[sorted.len() / 2];
    let stands_out = |l: f32| l >= SUPPORT_MIN_RMS && l >= VOICED_OVER_MEDIAN * median;
    levels.windows(BURST_FRAME).any(|frame| {
        let (count, loudest) = frame
            .iter()
            .copied()
            .filter(|&l| stands_out(l))
            .fold((0, 0.0_f32), |(n, max), l| (n + 1, max.max(l)));
        count >= MIN_VOICED_WINDOWS && loudest >= VOICED_MIN_RMS
    })
}

/// Lowercased, with everything that is not a letter, a digit or a space
/// removed and runs of whitespace collapsed to one.
///
/// Folds away the things that vary between two decodes of the same phrase and
/// nothing else: "Thank you!", "thank you.", "Thank  you" are one phrase.
/// Apostrophes go too, so the curly one Whisper writes in "don't" matches the
/// straight one on the list.
pub fn normalized(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_alphanumeric() {
            kept.extend(c.to_lowercase());
        } else if c.is_whitespace() {
            kept.push(' ');
        }
    }
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Openers of a caption credit. Whisper stamped one over 2.9 s of keyboard
/// noise, which is 1.03 w/s for three words and slipped under the rate rule.
const CREDIT_PREFIXES: &[&str] = &[
    "captions by ",
    "subtitles by ",
    "transcription by ",
    "translation by ",
];

/// A stock phrase found in a segment's text.
struct StockMatch {
    /// Words in the whole text, interjections included, for the rate rule.
    words: usize,
    /// The phrase was preceded by [`LEADING_INTERJECTIONS`].
    after_interjection: bool,
    /// A caption credit ("captions by ..."): a line nobody dictates, so the
    /// 1 w/s rate does not apply, only the span floor and the burst check.
    credit: bool,
}

/// No letter or digit, or nothing but [`LEADING_INTERJECTIONS`] ("Whew."):
/// text that cannot stand as a segment of its own.
fn is_blank_or_interjection(text: &str) -> bool {
    normalized(text)
        .split_whitespace()
        .all(|w| LEADING_INTERJECTIONS.contains(&w))
}

/// What the whole of `text` is, when it is a captioned-video sign-off, alone or
/// behind leading interjections, and nothing else. Empty text never matches.
fn stock_phrase(text: &str) -> Option<StockMatch> {
    let phrase = normalized(text);
    let words: Vec<&str> = phrase.split_whitespace().collect();
    let lead = words
        .iter()
        .take_while(|w| LEADING_INTERJECTIONS.contains(w))
        .count();
    let rest = words[lead..].join(" ");
    STOCK_PHRASES
        .contains(&rest.as_str())
        .then_some(StockMatch {
            words: words.len(),
            after_interjection: lead > 0,
            credit: CREDIT_PREFIXES.iter().any(|p| rest.starts_with(p)),
        })
}

/// Is this the entire text of a segment, and nothing but a captioned-video
/// sign-off?
pub fn is_stock_phrase(text: &str) -> bool {
    STOCK_PHRASES.contains(&normalized(text).as_str())
}

/// Is this segment boilerplate invented for audio with no speech in it?
///
/// All four rules from the module docs have to hold: whole-text stock phrase,
/// the span floor, the sub-1 w/s rate, and no sustained voiced burst in the
/// audio. A segment whose span is missing, empty or backwards reads as zero
/// seconds, which is under the floor, so it is kept: an unjudgeable segment is
/// not a hallucination.
pub fn is_invented(segment: &TimedSegment) -> bool {
    match judge(segment) {
        Some(after_interjection) => after_interjection || !segment.voiced,
        None => false,
    }
}

/// Rules 1 to 3 alone: what the text and the span say, before the audio has its
/// say in rule 4.
/// `Some(after_interjection)` when rules 1 to 3 hold.
fn judge(segment: &TimedSegment) -> Option<bool> {
    let found = stock_phrase(&segment.text)?;
    let seconds = segment.duration_secs();
    if seconds < MIN_DROP_SECONDS {
        return None;
    }
    let slow = (found.words as f32 / seconds) < MIN_WORDS_PER_SECOND;
    (slow || found.credit).then_some(found.after_interjection)
}

/// Joins the segments of a final decode, leaving out the invented ones.
///
/// The kept segments are concatenated exactly as whisper.cpp wrote them,
/// leading space and all, so a transcript with nothing to drop comes out
/// byte-for-byte what it was before this module existed.
pub fn keep_spoken(segments: &[TimedSegment]) -> String {
    let mut out = String::new();
    for segment in segments {
        if let Some(after_interjection) = judge(segment) {
            // Behind a sigh the burst is the sigh, so it cannot vouch for the
            // phrase (`noise-sigh.wav` reads voiced).
            if after_interjection || !segment.voiced {
                info!(
                    "[CaptionBoilerplate] Dropping {:?} stamped across {:.1}s of audio: nobody talks that slowly",
                    segment.text.trim(),
                    segment.duration_secs()
                );
                continue;
            }
            // Numbers only: this is a segment that gets typed.
            debug!(
                "[CaptionBoilerplate] Kept a segment on the burst check: {}..{} ms, {} words",
                segment.start_ms,
                segment.end_ms,
                segment.text.split_whitespace().count()
            );
        }
        out.push_str(&segment.text);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Centiseconds, the way whisper.cpp reports them.
    fn seg(text: &str, t0: i64, t1: i64) -> TimedSegment {
        TimedSegment::from_centiseconds(text, t0, t1)
    }

    #[test]
    fn every_listed_phrase_is_already_in_normal_form() {
        // Otherwise it can never match, and the list would silently do nothing.
        for phrase in STOCK_PHRASES {
            assert_eq!(&normalized(phrase), phrase, "{phrase:?} is not normalized");
        }
    }

    #[test]
    fn the_list_has_no_duplicates() {
        let mut seen = STOCK_PHRASES.to_vec();
        seen.sort_unstable();
        let before = seen.len();
        seen.dedup();
        assert_eq!(seen.len(), before);
    }

    #[test]
    fn normalizing_folds_case_punctuation_and_spacing() {
        assert_eq!(normalized(" Thank you! "), "thank you");
        assert_eq!(normalized("thank  you."), "thank you");
        assert_eq!(
            normalized("Don\u{2019}t forget to subscribe"),
            "dont forget to subscribe"
        );
        assert_eq!(
            normalized("Don't forget to subscribe"),
            "dont forget to subscribe"
        );
        assert_eq!(normalized("Amara.org"), "amaraorg");
        assert_eq!(normalized("   "), "");
    }

    #[test]
    fn a_stock_phrase_is_the_whole_segment_or_it_is_speech() {
        assert!(is_stock_phrase(" Thanks for watching! "));
        assert!(is_stock_phrase("Thank you."));
        // The same words inside a sentence someone said.
        assert!(!is_stock_phrase(
            "Thank you for the quick turnaround on this"
        ));
        assert!(!is_stock_phrase("thanks for watching the kids on Friday"));
        assert!(!is_stock_phrase(""));
        assert!(!is_stock_phrase("   "));
    }

    #[test]
    fn boilerplate_stretched_over_a_long_hold_is_dropped() {
        // Eight seconds of room noise, three words.
        assert!(is_invented(&seg(" Thanks for watching!", 0, 800)));
        // Five seconds, two words.
        assert!(is_invented(&seg(" Thank you.", 0, 500)));
        // The one-word case, which is the commonest of all.
        assert!(is_invented(&seg(" you", 120, 400)));
    }

    #[test]
    fn a_phrase_someone_actually_said_is_kept() {
        // "Thanks for watching" spoken takes about 1.2s: 2.5 words/second.
        assert!(!is_invented(&seg(" Thanks for watching!", 0, 120)));
        // A quiet, unhurried "thank you" in under two seconds.
        assert!(!is_invented(&seg(" Thank you.", 300, 480)));
        // Said at the end of a long hold, not stamped across it.
        assert!(!is_invented(&seg(" Thank you.", 740, 820)));
    }

    #[test]
    fn no_entry_can_be_dropped_before_the_floor() {
        // The invariant the module docs claim, asserted per entry instead of
        // described. Before the floor existed the one-word entries broke it:
        // "you" over 1.1s is 0.9 w/s, which dropped a word someone said.
        let just_under = (MIN_DROP_SECONDS * 100.0) as i64 - 1;
        for phrase in STOCK_PHRASES {
            assert!(
                !is_invented(&seg(phrase, 0, just_under)),
                "{phrase:?} dropped at {:.2}s, under the {MIN_DROP_SECONDS}s floor",
                just_under as f32 / 100.0
            );
        }
    }

    #[test]
    fn a_one_word_reply_someone_meant_to_send_is_kept() {
        // Hold the key, pause a beat to think, say it. whisper.cpp starts the
        // first segment at zero, so the segment covers the pause as well as
        // the word: 1.5s for a 0.5s word is 0.67 w/s, which the rate alone
        // would drop.
        assert!(!is_invented(&seg(" you", 0, 150)));
        // Past the floor it is boilerplate again.
        assert!(is_invented(&seg(" you", 0, 300)));
    }

    #[test]
    fn the_words_people_actually_say_alone_are_not_on_the_list() {
        // Taken off deliberately: each is a plausible whole dictation and
        // none is a dominant hallucination.
        for word in ["thanks", "Thanks.", "bye", "Bye!", "goodbye", "bye bye"] {
            assert!(!is_stock_phrase(word), "{word:?} is back on the list");
            assert!(!is_invented(&seg(word, 0, 900)), "{word:?} was dropped");
        }
    }

    /// 16 kHz audio: `quiet_s` seconds of constant noise at `noise`, then
    /// `loud_s` seconds at `loud`.
    fn audio(quiet_s: f32, noise: f32, loud_s: f32, loud: f32) -> Vec<f32> {
        let mut a = vec![noise; (quiet_s * 16_000.0) as usize];
        a.extend(vec![loud; (loud_s * 16_000.0) as usize]);
        a
    }

    /// 16 kHz audio from (milliseconds, level) runs, in whole samples so no
    /// run lands a sample off a window edge.
    fn runs(parts: &[(usize, f32)]) -> Vec<f32> {
        parts
            .iter()
            .flat_map(|&(ms, level)| vec![level; ms * 16])
            .collect()
    }

    #[test]
    fn a_word_whisper_ends_the_segment_inside_is_still_heard() {
        // quiet-2's shape (LAC-10128): a 300 ms word at 3.2..3.5 s fills three
        // windows, and tiny-en ended the segment at 3.48 s on one buffer.
        let clip = runs(&[(3_200, 0.001), (300, 0.1), (500, 0.001)]);
        // Without the slack the span holds two of the word's three windows.
        assert!(!span_has_voiced_burst(&clip, 0, 3_480));
        let s = TimedSegment::from_whisper(" Thank you.", Some(0), Some(348), &clip);
        assert!(s.voiced);
        assert!(!is_invented(&s));
        // The rate is still judged on whisper's own span.
        assert_eq!(s.end_ms, 3_480);
    }

    #[test]
    fn speech_before_a_trailing_stock_phrase_does_not_protect_it() {
        // Whisper's usual invention: real words, then "Thank you." stamped
        // over the quiet after them from where they stop. The slack is at the
        // end only, so the words before cannot vouch for it.
        let clip = runs(&[(1_000, 0.1), (3_000, 0.001)]);
        let s = TimedSegment::from_whisper(" Thank you.", Some(100), Some(400), &clip);
        assert!(!s.voiced);
        assert!(is_invented(&s));
    }

    #[test]
    fn speech_shortly_after_a_stock_phrase_does_not_protect_it() {
        // Invented over the quiet between two utterances, ending 200 ms before
        // the second one starts.
        let clip = runs(&[(1_000, 0.1), (2_400, 0.001), (1_000, 0.1)]);
        // A 500 ms slack would have reached into the next utterance.
        assert!(span_has_voiced_burst(&clip, 1_000, 3_700));
        let s = TimedSegment::from_whisper(" Thank you.", Some(100), Some(320), &clip);
        assert!(!s.voiced);
        assert!(is_invented(&s));
    }

    #[test]
    fn thank_you_after_three_seconds_of_quiet_is_kept() {
        // The review's case: whisper.cpp stamps the segment 0..3.5s, two words,
        // 0.57 w/s, which the rate alone drops.
        let clip = audio(3.0, 0.001, 0.5, 0.1);
        let s = TimedSegment::from_whisper(" Thank you.", Some(0), Some(350), &clip);
        assert!(s.voiced);
        assert!(!is_invented(&s));
        assert_eq!(keep_spoken(&[s]), " Thank you.");
    }

    #[test]
    fn thank_you_stamped_across_steady_noise_is_still_dropped() {
        let clip = audio(3.5, 0.03, 0.0, 0.0);
        let s = TimedSegment::from_whisper(" Thank you.", Some(0), Some(350), &clip);
        assert!(!s.voiced);
        assert!(is_invented(&s));
    }

    /// Deterministic pseudo-noise at a given RMS, so a window's level is
    /// stable without a rand dependency.
    fn noise(len: usize, rms: f32, seed: u32) -> Vec<f32> {
        let mut x = seed;
        (0..len)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                // Uniform in [-1, 1) has RMS 1/sqrt(3).
                ((x >> 8) as f32 / 8_388_608.0 - 1.0) * rms * 3.0_f32.sqrt()
            })
            .collect()
    }

    /// Quiet floor of `secs` seconds with `burst` laid over it from `at_ms`.
    fn floor_with(secs: f32, floor_rms: f32, at_ms: usize, burst: &[f32]) -> Vec<f32> {
        let mut a = noise((secs * 16_000.0) as usize, floor_rms, 7);
        let at = at_ms * 16;
        for (i, b) in burst.iter().enumerate() {
            a[at + i] += b;
        }
        a
    }

    fn five_second_thank_you(clip: &[f32]) -> TimedSegment {
        TimedSegment::from_whisper(" Thank you.", Some(0), Some(500), clip)
    }

    #[test]
    fn one_hundred_ms_click_in_a_silent_hold_is_still_dropped() {
        // The ticket's failure: one keystroke, whisper stamps the whole 5 s.
        let click = noise(1_600, 0.2, 3);
        let clip = floor_with(5.0, 0.002, 2_000, &click);
        let s = five_second_thank_you(&clip);
        assert!(!s.voiced, "a 100 ms transient set voiced");
        assert!(is_invented(&s));
        assert_eq!(keep_spoken(&[s]), "");
    }

    #[test]
    fn a_click_straddling_two_windows_is_still_dropped() {
        // Offset 50 ms puts half the click in each window: the most a 100 ms
        // transient can touch is two, one short of MIN_VOICED_WINDOWS.
        let click = noise(1_600, 0.4, 3);
        let clip = floor_with(5.0, 0.002, 2_050, &click);
        assert!(!five_second_thank_you(&clip).voiced);
    }

    #[test]
    fn a_breath_shaped_envelope_in_a_silent_hold_is_still_dropped() {
        // 400 ms raised-cosine swell peaking at 0.015 over a 0.002 floor: only
        // its crest stands 4x over the median, for less than 300 ms.
        let n = 6_400;
        let breath: Vec<f32> = noise(n, 0.015, 5)
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let phase = i as f32 / n as f32 * std::f32::consts::PI;
                v * phase.sin().powi(2) * 1.6
            })
            .collect();
        let clip = floor_with(5.0, 0.002, 2_000, &breath);
        let s = five_second_thank_you(&clip);
        assert!(!s.voiced, "a breath set voiced");
        assert!(is_invented(&s));
    }

    #[test]
    fn slowly_drifting_fan_noise_is_still_dropped() {
        // Real fans are not constant: 0.02 climbing to 0.06 over the hold.
        // The loudest windows are never 4x the median, whatever their level.
        let n = 5 * 16_000;
        let clip: Vec<f32> = noise(n, 1.0, 11)
            .iter()
            .enumerate()
            .map(|(i, v)| v * (0.02 + 0.04 * i as f32 / n as f32))
            .collect();
        let s = five_second_thank_you(&clip);
        assert!(!s.voiced, "drift set voiced");
        assert!(is_invented(&s));
    }

    #[test]
    fn a_quiet_speaker_saying_one_short_word_after_a_pause_is_kept() {
        // RMS 0.014, 400 ms, three seconds into the hold.
        // This is the false-drop direction: eating this word is the worse bug.
        let word = noise(6_400, 0.014, 9);
        let clip = floor_with(3.4, 0.001, 3_000, &word);
        let s = TimedSegment::from_whisper(" Thank you.", Some(0), Some(340), &clip);
        assert!(s.voiced, "a quiet real word was not voiced");
        assert!(!is_invented(&s));
        assert_eq!(keep_spoken(&[s]), " Thank you.");
    }

    #[test]
    fn a_sustained_sound_under_the_speech_floor_is_still_dropped() {
        // 8x the floor and 400 ms long, but RMS 0.004, under VOICED_MIN_RMS.
        // Only the absolute level separates it from speech.
        let soft = noise(6_400, 0.004, 13);
        let clip = floor_with(5.0, 0.0005, 2_000, &soft);
        let s = five_second_thank_you(&clip);
        assert!(!s.voiced);
        assert!(is_invented(&s));
    }

    #[test]
    fn a_click_in_digital_silence_is_not_a_burst() {
        // Median zero would make every window stand out next to the click,
        // which is what SUPPORT_MIN_RMS is for.
        let mut clip = vec![0.0; 5 * 16_000];
        clip[32_000..33_600].copy_from_slice(&noise(1_600, 0.3, 3));
        assert!(!span_has_voiced_burst(&clip, 0, 5_000));
    }

    #[test]
    fn a_word_shifted_off_the_window_grid_is_still_kept() {
        // 400 ms at 0.014 starting 50 ms off a window edge: two half windows
        // and three full ones.
        let word = noise(6_400, 0.014, 9);
        let clip = floor_with(3.6, 0.001, 3_050, &word);
        assert!(span_has_voiced_burst(&clip, 0, 3_600));
    }

    #[test]
    fn two_separate_clicks_are_not_a_burst() {
        // Two 100 ms clicks, each straddling two windows (50 ms off the grid),
        // with two quiet windows between them. No four consecutive windows hold
        // three voiced ones, so this is two bursts of two, not one of three.
        let mut clip = noise(5 * 16_000, 0.001, 1);
        for start in [2_050usize, 2_450] {
            let w = noise(1_600, 0.4, start as u32);
            clip[start * 16..start * 16 + 1_600].copy_from_slice(&w);
        }
        assert!(!span_has_voiced_burst(&clip, 0, 5_000));
    }

    #[test]
    fn a_frame_needs_a_third_window_but_only_the_loudest_must_reach_the_floor() {
        // One constant level per 100 ms window, over a quiet median.
        let voiced = |frame: &[f32]| {
            let quiet = [0.0005_f32; 4];
            let clip: Vec<f32> = [&quiet[..], frame, &quiet[..]]
                .concat()
                .into_iter()
                .flat_map(|level| [level; WINDOW])
                .collect();
            span_has_voiced_burst(&clip, 0, (clip.len() / 16) as i64)
        };
        let (loud, mid, quiet) = (0.1, 0.004, 0.0005);
        assert!(mid < VOICED_MIN_RMS);

        // Two loud windows with a gap between them are not a burst.
        assert!(!voiced(&[loud, quiet, quiet, loud]));
        // A third window that only stands out completes it, adjacent or not.
        assert!(voiced(&[loud, mid, quiet, loud]));
        // It has to be inside the same four windows.
        assert!(!voiced(&[loud, quiet, quiet, loud, mid]));
    }

    /// A word of `envelope` (one amplitude per 10 ms, 0..=1) at `crest` RMS,
    /// laid over a 0.001 floor with its start `offset_ms` past a window edge.
    fn modulated_word(envelope: &[f32], crest: f32, offset_ms: usize) -> Vec<f32> {
        let mut word = noise(envelope.len() * 160, crest, 9);
        for (i, v) in word.iter_mut().enumerate() {
            *v *= envelope[i / 160];
        }
        floor_with(4.5, 0.001, 3_000 + offset_ms, &word)
    }

    /// Raised-cosine bump of `ms` milliseconds, as 10 ms steps. Reaches zero at
    /// both ends, so it is harsher than a real syllable.
    fn bump(ms: usize) -> Vec<f32> {
        (0..ms / 10)
            .map(|i| {
                (std::f32::consts::PI * (i as f32 + 0.5) / (ms / 10) as f32)
                    .sin()
                    .powi(2)
            })
            .collect()
    }

    /// How many of the ten 10 ms offsets across one 100 ms window keep the word.
    fn offsets_kept(envelope: &[f32], crest: f32) -> usize {
        (0..10)
            .filter(|k| span_has_voiced_burst(&modulated_word(envelope, crest, k * 10), 0, 4_500))
            .count()
    }

    fn one_word() -> Vec<f32> {
        bump(400)
    }

    /// "Thank you": two 250 ms syllables with a 50 ms dip between.
    fn two_syllables() -> Vec<f32> {
        let mut e = bump(250);
        e.extend([0.0; 5]);
        e.extend(bump(250));
        e
    }

    #[test]
    fn a_modulated_word_is_kept_at_and_above_the_measured_floor() {
        // The flat-envelope test above hides the quiet end: real words swell and
        // fall, so only their crest is at the stated level. The quietest crest
        // RMS (to 0.01) that keeps the word at every one of the ten grid
        // offsets, for a raised-cosine envelope that reaches zero at both ends.
        // It was 0.05 and 0.04 when every counted window had to clear the
        // floor (LAC-9952); the real clips below are why that changed.
        assert_eq!(offsets_kept(&one_word(), 0.02), 10);
        assert_eq!(offsets_kept(&two_syllables(), 0.02), 10);
        // Everything louder keeps it too.
        for crest in [0.03, 0.05, 0.1, 0.3] {
            assert_eq!(offsets_kept(&one_word(), crest), 10, "{crest}");
            assert_eq!(offsets_kept(&two_syllables(), crest), 10, "{crest}");
        }
    }

    #[test]
    fn a_modulated_word_below_the_floor_can_be_dropped() {
        // The honest other half, and why the docs state a floor instead of
        // claiming the rule always keeps a word. At crest 0.01 (modelled at 5
        // and 7 of 10 offsets) a quiet word can still be dropped.
        assert!(offsets_kept(&one_word(), 0.01) < 10);
        assert!(offsets_kept(&two_syllables(), 0.01) < 10);
    }

    /// Four-word boilerplate stamped over 4.1 s (0.98 w/s) of `speech_s` seconds
    /// of speech at 0.1 RMS and the rest at a 0.001 floor, speech first.
    fn long_span_with(speech_s: f32) -> TimedSegment {
        let clip = audio(4.1 - speech_s, 0.001, speech_s, 0.1);
        TimedSegment::from_whisper(" Thank you for watching.", Some(0), Some(410), &clip)
    }

    #[test]
    fn at_the_long_end_speech_over_half_the_span_reads_as_not_voiced() {
        // The median is span-wide, so once speech fills more than half the span
        // the median is speech and nothing is 4x it. A real "thank you for
        // watching" would need the whole span to be 0.98 w/s or slower, so this
        // is a four-word phrase said in 2.3 s inside a 4.1 s stamp. Pre-existing
        // and rare; pinned so a change to it is a decision (LAC-9952).
        let s = long_span_with(2.3);
        assert!(!s.voiced);
        assert!(is_invented(&s));
        // Under half the span the median is quiet and the speech is found.
        let s = long_span_with(2.0);
        assert!(s.voiced);
        assert!(!is_invented(&s));
    }

    #[test]
    fn the_burst_check_ignores_short_or_out_of_range_spans() {
        let clip = audio(0.2, 0.001, 0.2, 0.2);
        assert!(!span_has_voiced_burst(&clip, 0, 400));
        assert!(!span_has_voiced_burst(&clip, 5_000, 9_000));
        assert!(!span_has_voiced_burst(&[], 0, 3_000));
    }

    #[test]
    fn whisper_wiring_converts_centiseconds_and_falls_back() {
        // engine_whisper.rs cannot be unit tested without a loaded model
        // (WhisperState has no constructor outside a real ggml file), so its
        // only logic lives here and the engine just calls `from_whisper`.
        let s = TimedSegment::from_whisper("x", Some(12), Some(345), &[]);
        assert_eq!((s.start_ms, s.end_ms), (120, 3_450));
        // t0 unreadable: starts at 0.
        let s = TimedSegment::from_whisper("x", None, Some(50), &[]);
        assert_eq!((s.start_ms, s.end_ms), (0, 500));
        // t1 unreadable: zero-length at t0, which is kept.
        let s = TimedSegment::from_whisper(" Thank you.", Some(40), None, &[]);
        assert_eq!((s.start_ms, s.end_ms), (400, 400));
        assert!(!is_invented(&s));
        // Neither readable.
        let s = TimedSegment::from_whisper(" Thank you.", None, None, &[]);
        assert_eq!((s.start_ms, s.end_ms), (0, 0));
        assert!(!is_invented(&s));
    }

    #[test]
    fn a_segment_with_no_usable_span_is_kept() {
        assert!(!is_invented(&seg(" Thank you.", 0, 0)));
        assert!(!is_invented(&seg(" Thank you.", 500, 100)));
    }

    #[test]
    fn exactly_the_minimum_rate_is_kept() {
        // Two words over two seconds is 1.0 w/s: not *below* the floor.
        assert!(!is_invented(&seg("thank you", 0, 200)));
        // A hair slower is.
        assert!(is_invented(&seg("thank you", 0, 201)));
    }

    #[test]
    fn a_transcript_with_nothing_to_drop_is_returned_unchanged() {
        let segments = vec![
            seg(" Ship the fix on Friday.", 0, 180),
            seg(" Tell the team in the standup.", 180, 340),
        ];
        assert_eq!(
            keep_spoken(&segments),
            " Ship the fix on Friday. Tell the team in the standup."
        );
        assert_eq!(keep_spoken(&[]), "");
    }

    #[test]
    fn real_speech_survives_boilerplate_appended_to_it() {
        // The case that matters most: a dictation that ended with the person
        // going quiet, so Whisper signed off for them.
        let segments = vec![
            seg(" Let's move the review to Thursday.", 0, 210),
            seg(" Thanks for watching!", 210, 900),
        ];
        assert_eq!(
            keep_spoken(&segments),
            " Let's move the review to Thursday."
        );
    }

    #[test]
    fn a_hold_with_nothing_but_boilerplate_in_it_comes_out_empty() {
        // Callers treat an empty final transcript as "nothing was said": no
        // typing, no clipboard, no query.
        assert_eq!(keep_spoken(&[seg(" Thank you.", 0, 600)]), "");
    }

    #[test]
    fn gettranscribed_credit_over_a_long_hold_is_dropped() {
        assert_eq!(
            keep_spoken(&[seg("Captions by GetTranscribed.com", 0, 350)]),
            ""
        );
    }

    #[test]
    fn a_leading_interjection_does_not_hide_a_stock_phrase() {
        assert_eq!(keep_spoken(&[seg("Whew. Thank you.", 0, 350)]), "");
        assert_eq!(keep_spoken(&[seg("Hmm, thank you.", 0, 350)]), "");
    }

    #[test]
    fn an_interjection_phrase_said_quickly_or_in_a_sentence_is_kept() {
        assert_eq!(
            keep_spoken(&[seg("Whew. Thank you.", 0, 120)]),
            "Whew. Thank you."
        );
        assert_eq!(
            keep_spoken(&[seg("Whew, thank you for the ride.", 0, 350)]),
            "Whew, thank you for the ride."
        );
    }

    #[test]
    fn a_bare_interjection_is_not_a_stock_phrase() {
        assert_eq!(keep_spoken(&[seg(" Whew.", 0, 350)]), " Whew.");
    }

    #[test]
    fn a_voiced_burst_does_not_save_a_phrase_behind_an_interjection() {
        let mut s = seg("Whew. Thank you.", 0, 350);
        s.voiced = true;
        assert!(is_invented(&s));
        let mut plain = seg(" Thank you.", 0, 350);
        plain.voiced = true;
        assert!(!is_invented(&plain));
    }

    #[test]
    fn a_blank_segment_folds_into_the_next_so_the_phrase_is_judged_whole() {
        let silent = vec![0.0_f32; 16_000 * 4];
        let raw = vec![
            (".".to_string(), Some(0), Some(300)),
            (" Thank you.".to_string(), Some(300), Some(350)),
        ];
        let segs = TimedSegment::from_whisper_all(raw, &silent);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].text, ". Thank you.");
        assert_eq!((segs[0].start_ms, segs[0].end_ms), (0, 3500));
        assert_eq!(keep_spoken(&segs), "");
    }

    #[test]
    fn a_caption_credit_is_dropped_even_when_the_span_is_just_under_three_seconds() {
        assert_eq!(
            keep_spoken(&[seg(" Captions by GetTranscribed.com", 0, 292)]),
            ""
        );
        // The floor still protects it.
        assert!(!is_invented(&seg(
            " Captions by GetTranscribed.com",
            0,
            199
        )));
        // Ordinary phrases keep the rate rule.
        assert!(!is_invented(&seg(" Thank you very much.", 0, 292)));
    }

    #[test]
    fn an_interjection_segment_folds_into_the_phrase_after_it() {
        let silent = vec![0.0_f32; 16_000 * 4];
        let raw = vec![
            ("Whew.".to_string(), Some(0), Some(100)),
            (" Thank you.".to_string(), Some(100), Some(350)),
        ];
        let segs = TimedSegment::from_whisper_all(raw, &silent);
        assert_eq!(segs.len(), 1);
        assert_eq!(keep_spoken(&segs), "");
    }

    #[test]
    fn folding_blanks_keeps_other_text_byte_for_byte() {
        let silent = vec![0.0_f32; 16_000];
        let raw = vec![
            (" Hello".to_string(), Some(0), Some(50)),
            (".".to_string(), Some(50), Some(60)),
            (" World".to_string(), Some(60), Some(90)),
            (" ...".to_string(), Some(90), Some(95)),
        ];
        let segs = TimedSegment::from_whisper_all(raw, &silent);
        assert_eq!(keep_spoken(&segs), " Hello. World ...");
    }

    #[test]
    fn a_dictation_that_is_only_thank_you_still_types_thank_you() {
        assert_eq!(keep_spoken(&[seg(" Thank you.", 20, 110)]), " Thank you.");
    }

    /// The recordings rule 4 was tuned on, listed in the module docs and
    /// credited in `tests/dictation/README.md`.
    mod real_clips {
        use super::*;
        use crate::clip_source::{at_peak_dbfs, room_noise, Clip};
        use std::path::Path;

        fn read(name: &str) -> Vec<f32> {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/dictation/clips")
                .join(name);
            let clip = Clip::read_wav(&path).expect("the clip reads");
            assert_eq!(clip.sample_rate, 16_000, "{name}");
            clip.samples
        }

        fn ms_of(samples: usize) -> i64 {
            samples as i64 * 1000 / SAMPLE_RATE
        }

        /// Segment starts 5 ms apart across one 100 ms window, so the
        /// analysis grid lands at every alignment with the audio.
        fn starts() -> impl Iterator<Item = i64> {
            (0..100).step_by(5)
        }

        fn voiced_starts(audio: &[f32]) -> usize {
            let end = ms_of(audio.len());
            starts()
                .filter(|&start| span_has_voiced_burst(audio, start, end))
                .count()
        }

        #[test]
        fn a_quiet_speaker_after_a_pause_is_kept_at_every_offset() {
            // -40 dBFS at the loudest 100 ms. The old rule kept none of these
            // at -35 dBFS but "thank you very much".
            let words = [
                (
                    "speech-flame-thank-you-very-much.wav",
                    0,
                    " Thank you very much.",
                ),
                ("speech-sapaa-im-fine-thank-you.wav", 630, " Thank you."),
                ("speech-wodencafe-you.wav", 0, " You."),
                ("speech-grendelkhan-you.wav", 0, " You."),
            ];
            for (name, from_ms, text) in words {
                let word = &read(name)[from_ms * 16..];
                let word = at_peak_dbfs(word, 16_000, -40.0);
                for lead_ms in [2_000, 2_500, 3_000] {
                    let mut audio = room_noise(lead_ms, 16_000);
                    audio.extend(&word);
                    audio.extend(room_noise(300, 16_000));
                    assert_eq!(voiced_starts(&audio), 20, "{name} after {lead_ms} ms");
                    // One segment over all of it, the way whisper.cpp stamps
                    // a phrase after a pause.
                    let end = ms_of(audio.len());
                    let s = TimedSegment::from_whisper(text, Some(0), Some(end / 10), &audio);
                    assert!(!is_invented(&s), "{name} after {lead_ms} ms");
                    if lead_ms == 3_000 {
                        // Slower than anyone talks, so the burst is the only
                        // thing keeping it.
                        let unheard = TimedSegment {
                            voiced: false,
                            ..s.clone()
                        };
                        assert!(is_invented(&unheard), "{name}");
                    }
                }
            }
        }

        #[test]
        fn steady_noise_is_dropped_at_any_offset_and_gain() {
            for name in ["noise-heavy-breathing.wav", "noise-laptop-keyboard.wav"] {
                let clip = read(name);
                for gain in [0.25_f32, 1.0, 4.0] {
                    let audio: Vec<f32> = clip.iter().map(|s| s * gain).collect();
                    assert_eq!(voiced_starts(&audio), 0, "{name} x{gain}");
                    let end = ms_of(audio.len());
                    let s =
                        TimedSegment::from_whisper(" Thank you.", Some(0), Some(end / 10), &audio);
                    assert!(is_invented(&s), "{name} x{gain}");
                }
            }
        }

        #[test]
        fn typing_is_almost_always_dropped() {
            // Measured at 1 of 20 offsets: keys close together can put a click
            // in three windows of four. One offset of slack, since a single
            // offset flipping is not a regression worth failing CI over.
            assert!(voiced_starts(&read("noise-typing.wav")) <= 2);
        }

        #[test]
        fn a_cough_a_sigh_or_a_breath_reads_as_voiced() {
            // The known limit, pinned so a change that claims otherwise has to
            // show it: level and contrast cannot tell these from a word, so the
            // "Thank you." Whisper writes over them is kept.
            for name in ["noise-cough.wav", "noise-sigh.wav", "noise-breath.wav"] {
                assert_eq!(voiced_starts(&read(name)), 20, "{name}");
            }
        }
    }
}
