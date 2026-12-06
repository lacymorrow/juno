//! The personal dictionary: words a speech model keeps misspelling, and how
//! the person wants them written.
//!
//! A speech model knows the words in its training data. A name it has never
//! seen comes out as a guess at the spelling: "Juno" is typed as "Juneau",
//! "joono" or "Juneou", and no amount of model quality fixes that, because
//! there is nothing to be more accurate about. Superwhisper and Wispr Flow
//! solve it the same way: the person keeps a short list of their own words.
//!
//! This is that list, applied to a transcript. Each heard word is compared to
//! each entry by how it sounds, with the matcher the wake phrase already uses
//! ([`crate::wake_word`]), and a match is replaced by the entry as the person
//! spelled it, capitals included. Everything around the word (spacing,
//! punctuation, the possessive "s" that got split off) is left exactly as it
//! was. An entry may be more than one word ("Build and Serve"); it then has
//! to be heard as adjacent words.
//!
//! What this cannot do, deliberately: a name misheard as a different phrase
//! ("do you know" for "Juno") stays as heard. Those words are real English
//! the person might have meant, and a dictionary that rewrites them would be
//! wrong more often than right.
//!
//! ## Why a heard word has to not be a word
//!
//! The same reasoning applies to single words, and used not to be applied at
//! all. "Lacy" and "lazy" have the same phonetic key, so an entry for the
//! name was rewriting a word the person said; so was an entry for "Marc"
//! over every spoken "mark". The missing test is
//! [`crate::english_words::is_ordinary_english_word`]: a repair toward an
//! entry is made only when the word heard is **not** an ordinary English
//! word, which is the state a name the model has never seen comes back in.
//!
//! The exception is a word already spelled like the entry, differing only in
//! capitals ("juno" for "Juno", "bones" for "Bones"). That is not a repair
//! toward a different word, so the word list is not consulted: the person
//! wrote the capitals they want.
//!
//! ## What the guard buys: a looser ear
//!
//! The wake phrase's matcher ([`crate::wake_word`]) spends an edit only on a
//! key of six symbols or more, because a wake word that fires on a passing
//! conversation is worse than one that misses. A dictionary is the opposite
//! trade, and with the real-word guard in front of it it can afford more:
//!
//! - a key of four or five symbols may now differ in its **last** sound, and
//!   only when both sounds there are vowels ("Lacey" for "Lacy": `lAsA` for
//!   `lAsI`). That is how a model respells one name. A change anywhere else,
//!   or a change of length, is a different word or a different person:
//!   "june" is not "Juno", "Devin" is not "Kevin", "Lucia" is not "Lacy".
//!   The word list cannot make that call, because it holds no proper nouns;
//! - a key of three or fewer is left alone entirely. There is not enough of
//!   it to be sure of ("Vite" is `fIt` and "vote" is `fOt`), which is the
//!   ticket's "very short entries are exempt";
//! - a key of six or more keeps the one edit it always had, now guarded, so
//!   an entry for "computer" no longer eats "commuter".
//!
//! With no word list to consult (a machine without `/usr/share/dict/words`)
//! none of the loosening happens and only an exact sound match is repaired.
//! The guard and the loosening are switched on by the same thing on purpose:
//! a loose ear with nothing to check against is the one state that types the
//! wrong word.

use crate::wake_word::{edit_distance, phonetic_key, tokenize};

/// One entry as the person wrote it, with the per-word keys the matcher
/// compares against.
struct Entry<'a> {
    text: &'a str,
    words: Vec<String>,
    keys: Vec<String>,
}

/// A word in the transcript: its byte span and its lowercase form.
struct Heard {
    start: usize,
    end: usize,
    lower: String,
    key: String,
}

/// What dictation does to a transcript before typing it, short of the
/// optional grammar pass: pause ellipses removed, then the thinking sounds,
/// then the personal dictionary. The app and the accuracy score both call
/// this.
///
/// The order is the order the text was spoken in. Ellipses go first because
/// they are what a pause looks like once written, which is where a thinking
/// sound sits; the dictionary goes last so it reads the words that will
/// actually be typed, and so a removed "um" cannot stand between the two
/// halves of a multi-word entry.
pub fn prepare_transcript(text: &str, entries: &[String]) -> String {
    let without_pauses = crate::utils::strip_pause_ellipses(text);
    let spoken = crate::fillers::strip_fillers(without_pauses.trim());
    apply_dictionary(&spoken, entries)
}

/// Rewrite every sound-alike of a dictionary entry in `text` to the entry's
/// own spelling. Returns the text unchanged when there is nothing to do.
pub fn apply_dictionary(text: &str, entries: &[String]) -> String {
    let mut parsed: Vec<Entry> = entries
        .iter()
        .map(|e| e.trim())
        .filter(|e| !e.is_empty())
        .filter_map(|e| {
            let words = tokenize(e);
            if words.is_empty() {
                return None;
            }
            let keys = words.iter().map(|w| phonetic_key(w.as_str())).collect();
            Some(Entry {
                text: e,
                words,
                keys,
            })
        })
        .collect();
    if parsed.is_empty() {
        return text.to_string();
    }
    // Longer entries first, so "Juno Bar" wins over "Juno" where both fit.
    parsed.sort_by_key(|e| std::cmp::Reverse(e.words.len()));

    let heard = words_of(text);
    let mut out = String::with_capacity(text.len());
    let mut copied_to = 0;
    let mut i = 0;
    while i < heard.len() {
        let Some((entry, span_end)) = parsed
            .iter()
            .find_map(|entry| matches_at(text, &heard, i, entry).map(|end| (entry, end)))
        else {
            i += 1;
            continue;
        };
        let start = heard[i].start;
        if &text[start..span_end] != entry.text {
            out.push_str(&text[copied_to..start]);
            out.push_str(entry.text);
            copied_to = span_end;
        }
        i += entry.words.len();
    }
    out.push_str(&text[copied_to..]);
    out
}

/// If `entry` is heard starting at word `i`, the byte offset where its last
/// word ends.
fn matches_at(text: &str, heard: &[Heard], i: usize, entry: &Entry) -> Option<usize> {
    let n = entry.words.len();
    if i + n > heard.len() {
        return None;
    }
    for (offset, (word, key)) in entry.words.iter().zip(&entry.keys).enumerate() {
        let h = &heard[i + offset];
        if !repairs_to(h, word, key) {
            return None;
        }
        // The words of a phrase are adjacent in speech, so anything but
        // whitespace between them (a full stop, a comma) is a different
        // sentence, not the phrase.
        if offset > 0 {
            let gap = &text[heard[i + offset - 1].end..h.start];
            if !gap.chars().all(char::is_whitespace) {
                return None;
            }
        }
    }
    Some(heard[i + n - 1].end)
}

/// The shortest entry key the looser tier will touch. Below this there is not
/// enough sound to be sure of: "Vite" is `fIt` and "vote" is `fOt`, one
/// symbol apart and unrelated.
const MIN_LOOSE_KEY_SYMBOLS: usize = 4;

/// The key length that may be a sound short as well as a sound wrong, where
/// the wake word's own rule already allowed it: a swallowed syllable or a
/// plural on a word long enough to stay recognisable through it.
const FORGIVING_KEY_SYMBOLS: usize = 6;

/// Whether the heard word should be rewritten to this word of an entry.
///
/// Three ways in, in order of how sure they are: the same spelling, the same
/// sound, or a sound near enough for a key with symbols to spare. The last
/// two are repairs toward a different word, so both ask whether the word
/// heard was an ordinary English word first; the first is only a question of
/// capitals.
fn repairs_to(heard: &Heard, word: &str, key: &str) -> bool {
    if heard.lower == word {
        return true;
    }
    if heard.key.is_empty() || key.is_empty() {
        return false;
    }
    let same_sound = heard.key == key;
    if !same_sound && !near_enough(&heard.key, key) {
        return false;
    }
    match crate::english_words::is_ordinary_english_word(&heard.lower) {
        // The person said a word. It is not a misheard name.
        Some(true) => false,
        Some(false) => true,
        // No word list on this machine: repair only what sounds exactly
        // alike, which is the tier that does not guess.
        None => same_sound,
    }
}

/// Whether two keys are one sound apart, under the dictionary's own rule
/// rather than the wake phrase's stricter one.
fn near_enough(heard_key: &str, key: &str) -> bool {
    let key_len = key.chars().count();
    if key_len < MIN_LOOSE_KEY_SYMBOLS {
        return false;
    }
    let heard_len = heard_key.chars().count();
    // At four or five symbols only the final vowel may differ. Anything else
    // reaches other people's names, which the word list does not hold
    // ("Devin" for "Kevin", "Mario" for "Marc"). Longer keys keep the wake
    // word's old allowance.
    if key_len < FORGIVING_KEY_SYMBOLS {
        return heard_len == key_len && only_the_final_vowel_differs(heard_key, key);
    }
    heard_len.abs_diff(key_len) <= 1 && edit_distance(heard_key, key) <= 1
}

/// Whether two keys of one length are alike up to their last symbol, and end
/// in vowel sounds.
fn only_the_final_vowel_differs(a: &str, b: &str) -> bool {
    // The vowel classes [`phonetic_key`] writes.
    let is_vowel = |c: char| matches!(c, 'A' | 'E' | 'I' | 'O' | 'U');
    let (mut a, mut b) = (a.chars(), b.chars());
    match (a.next_back(), b.next_back()) {
        (Some(x), Some(y)) => is_vowel(x) && is_vowel(y) && a.eq(b),
        _ => false,
    }
}

/// Split the text into words the same way the matcher does (runs of letters
/// and digits), keeping where each one sits so the rest of the text can be
/// copied through untouched.
fn words_of(text: &str) -> Vec<Heard> {
    let mut words = Vec::new();
    let mut start: Option<usize> = None;
    for (idx, c) in text.char_indices() {
        match (c.is_alphanumeric(), start) {
            (true, None) => start = Some(idx),
            (false, Some(s)) => {
                words.push(heard(text, s, idx));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        words.push(heard(text, s, text.len()));
    }
    words
}

fn heard(text: &str, start: usize, end: usize) -> Heard {
    let lower = text[start..end].to_lowercase();
    let key = phonetic_key(&lower);
    Heard {
        start,
        end,
        lower,
        key,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn juno() -> Vec<String> {
        vec!["Juno".to_string()]
    }

    #[test]
    fn the_spellings_whisper_invents_for_juno_become_juno() {
        for heard in ["Juneau", "juneau", "joono", "Juneou", "JUNO", "juno"] {
            assert_eq!(
                apply_dictionary(&format!("ask {heard} about it"), &juno()),
                "ask Juno about it",
                "{heard}"
            );
        }
    }

    #[test]
    fn punctuation_spacing_and_possessives_are_kept() {
        assert_eq!(
            apply_dictionary("Hey, Juneau. Is that Juneau's bar?  yes", &juno()),
            "Hey, Juno. Is that Juno's bar?  yes"
        );
        assert_eq!(apply_dictionary("juneau", &juno()), "Juno");
        assert_eq!(apply_dictionary("", &juno()), "");
    }

    /// The wake word's own rule, inherited: similar words are not the word.
    #[test]
    fn different_words_are_left_alone() {
        let text = "judo in june with john and jane, you know";
        assert_eq!(apply_dictionary(text, &juno()), text);
    }

    #[test]
    fn a_text_that_already_matches_comes_back_unchanged() {
        let text = "Juno, open Safari.";
        assert_eq!(apply_dictionary(text, &juno()), text);
    }

    #[test]
    fn multi_word_entries_need_adjacent_words_and_beat_shorter_ones() {
        let entries = vec!["Juno".to_string(), "Juno Bar".to_string()];
        assert_eq!(
            apply_dictionary("open the juneau bar now", &entries),
            "open the Juno Bar now"
        );
        // Across a sentence boundary the phrase is two sentences.
        assert_eq!(
            apply_dictionary("call juneau. bar the door", &entries),
            "call Juno. bar the door"
        );
    }

    /// The whole dictation pass in the order the words were spoken: the
    /// pauses a model writes as ellipses, then the thinking sounds, then the
    /// person's own spellings.
    #[test]
    fn prepare_transcript_strips_pauses_then_sounds_then_repairs_names() {
        let entries = vec!["Lacy".to_string(), "Juno".to_string()];
        assert_eq!(
            prepare_transcript("um... so, uh, ask Lacey about juneau", &entries),
            "so ask Lacy about Juno"
        );
        assert_eq!(
            prepare_transcript("Um, I think so.", &entries),
            "I think so."
        );
        // Nothing to do leaves the text exactly as it was.
        assert_eq!(
            prepare_transcript("Open Safari and search for flights.", &entries),
            "Open Safari and search for flights."
        );
    }

    #[test]
    fn empty_and_blank_entries_do_nothing() {
        let text = "nothing to see";
        assert_eq!(apply_dictionary(text, &[]), text);
        assert_eq!(
            apply_dictionary(
                text,
                &["".to_string(), "   ".to_string(), "...".to_string()]
            ),
            text
        );
    }

    /// V-37. The sound matcher can be loose because this stops it reaching a
    /// word the person actually said. Every line here was a wrong
    /// replacement before the guard existed: "Lacy" and "lazy" key
    /// identically, and so do "Marc" and "mark".
    #[test]
    fn an_entry_never_replaces_an_ordinary_word() {
        for (entry, text) in [
            ("Lacy", "I was being lazy about it"),
            ("Marc", "mark it down for friday"),
            ("Hono", "pass me the honey"),
            ("Sonner", "we should ship it sooner"),
            ("Computer", "I took the commuter train"),
            // Too little sound to be sure of, guard or no guard.
            ("Vite", "cast your vote today"),
        ] {
            assert_eq!(
                apply_dictionary(text, &[entry.to_string()]),
                text,
                "{entry} should not have eaten a word in {text:?}"
            );
        }
    }

    /// V-37's other half, and [LAC-6320]: the name the model spelled its own
    /// way is repaired, because no spelling of it is an English word.
    #[test]
    fn a_name_the_model_spelled_its_own_way_is_repaired() {
        let lacy = vec!["Lacy".to_string()];
        assert_eq!(
            apply_dictionary("ask Lacey about it", &lacy),
            "ask Lacy about it"
        );
        assert_eq!(
            apply_dictionary("tell lacey i said hi", &lacy),
            "tell Lacy i said hi"
        );
        assert_eq!(apply_dictionary("Lacie", &lacy), "Lacy");
        // The entry's own spelling, and the word it is a near miss of, in one
        // sentence: one is repaired and the other is not touched.
        assert_eq!(
            apply_dictionary("Lacey was being lazy", &lacy),
            "Lacy was being lazy"
        );
    }

    /// Names are not in the word list, so the guard lets every one of them
    /// through and the matcher alone has to leave them be. Each of these was
    /// typed as the entry when any one sound could differ.
    #[test]
    fn an_entry_never_replaces_someone_elses_name() {
        for (entry, text) in [
            ("Marc", "ask Mario about it"),
            ("Marc", "ask Marie about it"),
            ("Kevin", "ask Devin about it"),
            ("Lacy", "ask Lucia about it"),
        ] {
            assert_eq!(
                apply_dictionary(text, &[entry.to_string()]),
                text,
                "{entry} should not have eaten a name in {text:?}"
            );
        }
    }

    /// A word already spelled like the entry is a question of capitals, not a
    /// repair toward a different word, so the word list is never asked. "Bar"
    /// and "Juno" are both in the system word list; neither can be allowed to
    /// stop the person's own capitals being typed.
    #[test]
    fn the_entrys_own_spelling_is_always_the_entrys_capitals() {
        assert_eq!(
            apply_dictionary("juno, open safari", &juno()),
            "Juno, open safari"
        );
        assert_eq!(
            apply_dictionary("the bar is open", &["Bar".to_string()]),
            "the Bar is open"
        );
    }

    /// A plural or a past tense of a word is still a word. The system list
    /// holds base forms only, so without the inflection rules in
    /// [`crate::english_words`] the loosest tier would have eaten these.
    #[test]
    fn an_entry_never_replaces_an_inflected_word() {
        for (entry, text) in [
            ("Computer", "I counted the computers"),
            ("Marc", "he marks the papers"),
            ("Vote", "she votes early"),
        ] {
            assert_eq!(
                apply_dictionary(text, &[entry.to_string()]),
                text,
                "{entry} should not have eaten an inflected word in {text:?}"
            );
        }
    }

    /// Why the thinking sounds go before the dictionary: a removed "um"
    /// cannot stand between the two halves of a multi-word entry.
    #[test]
    fn a_sound_between_the_words_of_an_entry_does_not_break_it() {
        let entries = vec!["Juno Bar".to_string()];
        assert_eq!(
            prepare_transcript("open the juneau um bar now", &entries),
            "open the Juno Bar now"
        );
    }

    /// Entries are the person's spelling, so their case is what gets typed,
    /// and a non-ASCII entry does not split a character.
    #[test]
    fn entries_keep_their_own_case_and_survive_unicode() {
        let entries = vec!["Zoë".to_string(), "Juno".to_string()];
        assert_eq!(
            apply_dictionary("zoe and JUNO went out — très bien", &entries),
            "Zoë and Juno went out — très bien"
        );
    }
}
