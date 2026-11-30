//! How a dictation transcript is scored against what was really said.
//!
//! Used by the `dictation_score` example, which runs fixed clips through the
//! real dictation path (see `docs/dictation-accuracy.md`). Pure and
//! dependency-free on purpose, so the arithmetic the CI gate rests on is
//! tested without a model.

/// The words of `text` as they are compared: lowercase, punctuation gone,
/// hyphens split, and the few titles the references spell out ("MISTER")
/// matched to how the models write them ("Mr.").
pub fn normalize(text: &str) -> Vec<String> {
    let _ = text;
    Vec::new()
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
        None
    }

    pub fn add(&mut self, other: WordErrors) {
        let _ = other;
    }
}

/// Errors of `hypothesis` against `reference`, both as raw text.
pub fn word_errors(reference: &str, hypothesis: &str) -> WordErrors {
    let _ = (reference, hypothesis);
    WordErrors::default()
}

/// How many times `text` ends a sentence and then carries on. The last full
/// stop of a transcript is not counted, so one sentence scores zero.
pub fn sentence_breaks(text: &str) -> usize {
    let _ = text;
    0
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

/// Why `current` is a failure against `baseline`; empty when it is not.
pub fn regressions(
    row: &str,
    baseline: Option<&RowScore>,
    current: &RowScore,
    margins: Margins,
) -> Vec<String> {
    let _ = (row, baseline, current, margins);
    Vec::new()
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
        assert_eq!(normalize("ex-bank clerk\u{2014}drawing"), words("ex bank clerk drawing"));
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
        assert_eq!((sub.substitutions, sub.insertions, sub.deletions), (1, 0, 0));
        let ins = word_errors("the cat sat", "the cat sat down");
        assert_eq!((ins.substitutions, ins.insertions, ins.deletions), (0, 1, 0));
        let del = word_errors("the cat sat", "the sat");
        assert_eq!((del.substitutions, del.insertions, del.deletions), (0, 0, 1));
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
        total.add(word_errors("one two three four five six seven eight nine", "one two three four five six seven eight nine"));
        assert_eq!(total.wer_percent(), Some(10.0));
    }

    #[test]
    fn one_sentence_has_no_breaks() {
        assert_eq!(sentence_breaks("You have complete control of my agenda."), 0);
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

    #[test]
    fn a_rate_that_is_not_a_number_fails() {
        let base = score(5.0, 4.0, 3);
        assert!(!regressions("r", Some(&base), &score(f64::NAN, 4.0, 3), MARGINS).is_empty());
    }
}
