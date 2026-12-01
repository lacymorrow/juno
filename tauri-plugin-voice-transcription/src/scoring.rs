//! How a dictation transcript is scored against what was really said.
//!
//! Used by the `dictation_score` example, which runs fixed clips through the
//! real dictation path (see `docs/dictation-accuracy.md`). Pure and
//! dependency-free on purpose, so the arithmetic the CI gate rests on is
//! tested without a model.

use crate::streaming_commit::CommitOutcome;

/// The words of `text` as they are compared: lowercase, punctuation gone,
/// hyphens split, and the few titles the references spell out ("MISTER")
/// matched to how the models write them ("Mr.").
pub fn normalize(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace('\u{2019}', "'")
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .map(|word| word.trim_matches('\''))
        .filter(|word| !word.is_empty())
        .map(|word| spoken_title(word).unwrap_or(word).to_string())
        .collect()
}

/// The spoken form of a title a model writes as an abbreviation.
fn spoken_title(word: &str) -> Option<&'static str> {
    match word {
        "mr" => Some("mister"),
        "mrs" => Some("missus"),
        "dr" => Some("doctor"),
        _ => None,
    }
}

/// Word-level edit errors of one transcript, or of many added together.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WordErrors {
    pub substitutions: usize,
    pub insertions: usize,
    pub deletions: usize,
    pub reference_words: usize,
}

impl WordErrors {
    pub fn errors(&self) -> usize {
        self.substitutions + self.insertions + self.deletions
    }

    /// Word error rate in percent. `None` with nothing to compare against.
    pub fn wer_percent(&self) -> Option<f64> {
        (self.reference_words > 0)
            .then(|| self.errors() as f64 * 100.0 / self.reference_words as f64)
    }

    pub fn add(&mut self, other: WordErrors) {
        self.substitutions += other.substitutions;
        self.insertions += other.insertions;
        self.deletions += other.deletions;
        self.reference_words += other.reference_words;
    }
}

/// Errors of `hypothesis` against `reference`, both as raw text.
pub fn word_errors(reference: &str, hypothesis: &str) -> WordErrors {
    let reference = normalize(reference);
    let hypothesis = normalize(hypothesis);
    // Edit distance over words, one row at a time, carrying how each best
    // path got its errors so they can be reported by kind.
    let mut row: Vec<WordErrors> = (0..=hypothesis.len())
        .map(|insertions| WordErrors {
            insertions,
            ..Default::default()
        })
        .collect();
    for (i, expected) in reference.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = WordErrors {
            deletions: i + 1,
            ..Default::default()
        };
        for (j, heard) in hypothesis.iter().enumerate() {
            let above = row[j + 1];
            let mut best = diagonal;
            if expected != heard {
                best.substitutions += 1;
            }
            let mut deleted = above;
            deleted.deletions += 1;
            if deleted.errors() < best.errors() {
                best = deleted;
            }
            let mut inserted = row[j];
            inserted.insertions += 1;
            if inserted.errors() < best.errors() {
                best = inserted;
            }
            diagonal = above;
            row[j + 1] = best;
        }
    }
    let mut errors = row[hypothesis.len()];
    errors.reference_words = reference.len();
    errors
}

/// How many times `text` ends a sentence and then carries on. The last full
/// stop of a transcript is not counted, so one sentence scores zero.
pub fn sentence_breaks(text: &str) -> usize {
    let words: Vec<&str> = text.split_whitespace().collect();
    let Some((_, carried_on)) = words.split_last() else {
        return 0;
    };
    carried_on.iter().filter(|word| ends_sentence(word)).count()
}

/// Whether a word closes a sentence. A title ("Mr.") does not, and neither
/// does a dot inside a number, which is never at the end of a word.
fn ends_sentence(word: &str) -> bool {
    let word = word.trim_end_matches(['"', '\'', ')', '\u{201d}', '\u{2019}']);
    if !word.ends_with(['.', '!', '?', '\u{2026}']) {
        return false;
    }
    let bare = word.trim_end_matches('.').to_lowercase();
    spoken_title(&bare).is_none()
}

/// One model's results over the whole clip set.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RowScore {
    /// Word error rate with cuts at pauses, which is what dictation does.
    pub cut_wer: f64,
    /// Word error rate decoding each whole utterance at once.
    pub whole_wer: f64,
    /// Sentence breaks that cutting added over whole-utterance decoding.
    pub extra_breaks: usize,
    pub reference_words: usize,
}

/// How much worse a row may get before the check fails.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Margins {
    pub wer_points: f64,
    pub extra_breaks: usize,
}

/// Why one clip's two runs cannot be scored; empty when they can.
///
/// When a segment decode fails, dictation decodes the whole recording instead.
/// The cut transcript then equals the whole one, so the error rate improves and
/// no sentence break is added: a broken path would pass as a better one.
/// `has_pause` marks a clip built with a pause long enough to be cut at.
pub fn cut_path_problems(
    row: &str,
    clip: &str,
    has_pause: bool,
    cut: Option<CommitOutcome>,
    whole: Option<CommitOutcome>,
) -> Vec<String> {
    let mut found = Vec::new();
    let mut fail = |why: &str| found.push(format!("{row} on {clip}: {why}"));
    match cut {
        None => fail("the cut run never reached a final decode"),
        Some(CommitOutcome::FellBack) => {
            fail("a segment decode failed and the whole recording was decoded instead")
        }
        Some(CommitOutcome::Committed(segments)) if segments > 0 => {}
        Some(_) if has_pause => fail("the clip has a pause but no segment was committed at it"),
        Some(_) => {}
    }
    if whole != Some(CommitOutcome::Whole) {
        fail("the whole-utterance run did not decode the recording in one pass");
    }
    found
}

/// Why `current` is a failure against `baseline`; empty when it is not.
pub fn regressions(
    row: &str,
    baseline: Option<&RowScore>,
    current: &RowScore,
    margins: Margins,
) -> Vec<String> {
    let Some(baseline) = baseline else {
        return vec![format!(
            "{row}: no recorded baseline, so nothing says whether this is worse"
        )];
    };
    if baseline.reference_words != current.reference_words {
        return vec![format!(
            "{row}: baseline was measured on {} reference words and this run on {}; record it again",
            baseline.reference_words, current.reference_words
        )];
    }
    let mut found = Vec::new();
    for (label, before, now) in [
        ("cut at pauses", baseline.cut_wer, current.cut_wer),
        ("whole utterance", baseline.whole_wer, current.whole_wer),
    ] {
        // Written so that a NaN on either side fails instead of passing.
        let within = now - before <= margins.wer_points + 1e-9;
        if !within {
            found.push(format!(
                "{row}: word error rate ({label}) went from {before:.2}% to {now:.2}%, more than {} points worse",
                margins.wer_points
            ));
        }
    }
    if current.extra_breaks > baseline.extra_breaks + margins.extra_breaks {
        found.push(format!(
            "{row}: cutting at pauses now adds {} sentence breaks, up from {} (margin {})",
            current.extra_breaks, baseline.extra_breaks, margins.extra_breaks
        ));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(String::from).collect()
    }

    #[test]
    fn case_and_punctuation_are_not_errors() {
        assert_eq!(
            normalize("Hello, World! \"Yes\" -- (no)."),
            words("hello world yes no")
        );
    }

    #[test]
    fn apostrophes_inside_words_survive_and_curly_ones_match_straight() {
        assert_eq!(
            normalize("She\u{2019}s 'quoted' HUGH'S"),
            words("she's quoted hugh's")
        );
    }

    #[test]
    fn hyphenated_words_are_two_words() {
        assert_eq!(
            normalize("ex-bank clerk\u{2014}drawing"),
            words("ex bank clerk drawing")
        );
    }

    #[test]
    fn written_titles_match_spoken_ones() {
        assert_eq!(
            normalize("Mr. Quilter, Mrs. Hall, Dr. Who"),
            words("mister quilter missus hall doctor who")
        );
    }

    #[test]
    fn empty_text_has_no_words() {
        assert!(normalize(" ... ").is_empty());
    }

    #[test]
    fn a_perfect_transcript_has_no_errors() {
        let e = word_errors("THE CAT SAT", "The cat sat.");
        assert_eq!((e.errors(), e.reference_words), (0, 3));
    }

    #[test]
    fn each_kind_of_error_is_counted() {
        let sub = word_errors("the cat sat", "the hat sat");
        assert_eq!(
            (sub.substitutions, sub.insertions, sub.deletions),
            (1, 0, 0)
        );
        let ins = word_errors("the cat sat", "the cat sat down");
        assert_eq!(
            (ins.substitutions, ins.insertions, ins.deletions),
            (0, 1, 0)
        );
        let del = word_errors("the cat sat", "the sat");
        assert_eq!(
            (del.substitutions, del.insertions, del.deletions),
            (0, 0, 1)
        );
    }

    #[test]
    fn nothing_heard_is_every_word_deleted() {
        let e = word_errors("the cat sat", "");
        assert_eq!(e.deletions, 3);
        assert_eq!(e.wer_percent(), Some(100.0));
    }

    #[test]
    fn words_invented_for_silence_are_insertions_with_no_rate() {
        let e = word_errors("", "thank you");
        assert_eq!(e.insertions, 2);
        assert_eq!(e.wer_percent(), None);
    }

    #[test]
    fn totals_are_weighted_by_words_not_by_clip() {
        let mut total = word_errors("a", "b");
        total.add(word_errors(
            "one two three four five six seven eight nine",
            "one two three four five six seven eight nine",
        ));
        assert_eq!(total.wer_percent(), Some(10.0));
    }

    #[test]
    fn one_sentence_has_no_breaks() {
        assert_eq!(
            sentence_breaks("You have complete control of my agenda."),
            0
        );
    }

    #[test]
    fn a_full_stop_at_a_pause_is_a_break() {
        assert_eq!(
            sentence_breaks("You've got complete control. Of my agenda. Engineering."),
            2
        );
    }

    #[test]
    fn titles_decimals_and_runs_of_marks_are_not_extra_breaks() {
        assert_eq!(sentence_breaks("Mr. Quilter paid 3.5 pounds."), 0);
        assert_eq!(sentence_breaks("Really?! Yes... fine"), 2);
    }

    const MARGINS: Margins = Margins {
        wer_points: 0.5,
        extra_breaks: 2,
    };

    fn score(cut_wer: f64, whole_wer: f64, extra_breaks: usize) -> RowScore {
        RowScore {
            cut_wer,
            whole_wer,
            extra_breaks,
            reference_words: 800,
        }
    }

    #[test]
    fn the_same_numbers_pass() {
        let base = score(5.0, 4.0, 3);
        assert!(regressions("tiny-en", Some(&base), &base, MARGINS).is_empty());
    }

    #[test]
    fn worse_by_exactly_the_margin_passes_and_beyond_it_fails() {
        let base = score(5.0, 4.0, 3);
        assert!(regressions("r", Some(&base), &score(5.5, 4.5, 5), MARGINS).is_empty());
        for worse in [score(5.51, 4.0, 3), score(5.0, 4.51, 3), score(5.0, 4.0, 6)] {
            assert_eq!(
                regressions("r", Some(&base), &worse, MARGINS).len(),
                1,
                "{worse:?}"
            );
        }
    }

    #[test]
    fn getting_better_passes() {
        let base = score(5.0, 4.0, 3);
        assert!(regressions("r", Some(&base), &score(1.0, 1.0, 0), MARGINS).is_empty());
    }

    #[test]
    fn a_row_with_no_baseline_fails() {
        let found = regressions("large-v3", None, &score(1.0, 1.0, 0), MARGINS);
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("large-v3"));
    }

    #[test]
    fn a_baseline_measured_on_other_clips_fails() {
        let base = score(5.0, 4.0, 3);
        let mut now = base;
        now.reference_words = 700;
        assert_eq!(regressions("r", Some(&base), &now, MARGINS).len(), 1);
    }

    fn path(has_pause: bool, cut: Option<CommitOutcome>) -> Vec<String> {
        cut_path_problems("row", "clip", has_pause, cut, Some(CommitOutcome::Whole))
    }

    #[test]
    fn a_pause_clip_must_commit_a_segment() {
        assert!(path(true, Some(CommitOutcome::Committed(1))).is_empty());
        for cut in [
            CommitOutcome::Whole,
            CommitOutcome::Committed(0),
            CommitOutcome::FellBack,
        ] {
            assert_eq!(path(true, Some(cut)).len(), 1, "{cut:?}");
        }
    }

    #[test]
    fn a_clip_with_no_pause_may_be_decoded_whole_but_not_fall_back() {
        assert!(path(false, Some(CommitOutcome::Whole)).is_empty());
        assert!(path(false, Some(CommitOutcome::Committed(2))).is_empty());
        assert_eq!(path(false, Some(CommitOutcome::FellBack)).len(), 1);
        assert_eq!(path(false, None).len(), 1);
    }

    #[test]
    fn the_whole_run_must_not_be_cut() {
        let cut = Some(CommitOutcome::Committed(1));
        for whole in [None, cut, Some(CommitOutcome::FellBack)] {
            let found = cut_path_problems("row", "clip", true, cut, whole);
            assert_eq!(found.len(), 1, "{whole:?}");
        }
    }

    #[test]
    fn a_rate_that_is_not_a_number_fails() {
        let base = score(5.0, 4.0, 3);
        assert!(!regressions("r", Some(&base), &score(f64::NAN, 4.0, 3), MARGINS).is_empty());
    }
}
