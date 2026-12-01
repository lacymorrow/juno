//! Is the word the model wrote an ordinary English word?
//!
//! The personal dictionary repairs a heard word toward one of the person's own
//! terms when the two sound alike (see [`crate::dictionary`]). Sounding alike
//! is not enough on its own: "Lacy" and "lazy" sound identical, so an entry
//! for a name was rewriting a word the person actually said. The missing test
//! is the one this module answers. A repair is only ever made toward a term
//! when the word heard **is not a word**, which is the state a name the model
//! does not know comes back in ("Lacey", "joono", "Versal").
//!
//! With that test in place the sound matcher can be looser than the wake word
//! dares to be, which is what the dictionary needs and the wake word must not
//! have: a wake phrase that fires on a conversation is worse than one that
//! misses, while a dictionary that misses a name types the wrong name.
//!
//! ## The word list
//!
//! macOS ships one: `/usr/share/dict/words`, the BSD `web2` list, about
//! 235,000 entries from a dictionary old enough to be in the public domain.
//! Only its lowercase `a`-`z` entries are read (about 211,000), and that is
//! deliberate: the capitalised ones are proper nouns ("John", "Marcy"), which
//! are exactly the class of term a personal dictionary holds. Counting them as
//! ordinary words would block the repairs this exists to allow.
//!
//! The list is not read into a set of strings, which would cost megabytes of
//! them for the life of the app. It is hashed into a Bloom filter of about 12
//! bits a word, 316 KB, built once on first use. A Bloom filter can answer
//! "yes" for a word it does not hold (about 1 in 300 here) and can never
//! answer "no" for one it does, and that is the right way round: a wrong "yes"
//! leaves a word alone, which is what dictation did before any of this.
//!
//! ## When there is no list
//!
//! Then this answers [`None`], and the dictionary falls back to exactly the
//! behaviour it shipped with: a sound-alike of the same key is still repaired,
//! and the looser tier is switched off. Never the other way round. A missing
//! word list must not be able to turn the guard off and the loosening on at
//! the same time, which is the one combination that types the wrong word.
//!
//! The Bloom construction (double hashing over two FNV-1a variants) is ported
//! from Orca's `dictation-word-filter.ts` (MIT). See THIRD_PARTY_NOTICES.md.

use once_cell::sync::Lazy;
use std::path::Path;

/// Where macOS keeps its word list. A symlink to `web2` on every stock
/// install.
const SYSTEM_WORD_LISTS: &[&str] = &["/usr/share/dict/words", "/usr/dict/words"];

/// Bits of filter per word. Twelve puts the false "yes" rate near 0.3%, for
/// 316 KB on the system list; eight would be 2%, which is 2% of names left
/// unrepaired to save 100 KB.
const BITS_PER_WORD: usize = 12;

/// Hash functions per word: `BITS_PER_WORD * ln 2`, rounded.
const HASHES: u32 = 8;

/// No filter is built from fewer entries than this. A word list truncated to
/// nothing would otherwise answer "not a word" for everything, which is the
/// answer that lets a repair through: a broken list has to read as no list.
const MIN_PLAUSIBLE_WORDS: usize = 10_000;

/// Refuse a word list larger than this. Nothing legitimate at these paths is,
/// and the file is read into memory whole.
const MAX_LIST_BYTES: u64 = 32 * 1024 * 1024;

/// A Bloom filter over lowercase `a`-`z` words.
pub(crate) struct WordFilter {
    bits: Vec<u8>,
    bit_len: u64,
    hashes: u32,
}

impl WordFilter {
    /// An empty filter sized for `word_count` words.
    fn with_capacity(word_count: usize) -> Self {
        // A small filter is mostly used by tests; below this the false "yes"
        // rate stops meaning anything.
        let bit_len = (word_count.max(1) * BITS_PER_WORD).max(1024) as u64;
        Self {
            bits: vec![0u8; ((bit_len + 7) / 8) as usize],
            bit_len,
            hashes: HASHES,
        }
    }

    /// Build a filter holding every word in `words`.
    pub(crate) fn from_words(words: &[&str]) -> Self {
        let mut filter = Self::with_capacity(words.len());
        for word in words {
            filter.insert(word);
        }
        filter
    }

    fn insert(&mut self, word: &str) {
        for slot in Self::slots(word, self.bit_len, self.hashes) {
            let byte = (slot >> 3) as usize;
            if let Some(b) = self.bits.get_mut(byte) {
                *b |= 1 << (slot & 7);
            }
        }
    }

    /// Whether `word` may be in the filter. `false` is certain; `true` is
    /// right about 997 times in 1000 on the system list.
    pub(crate) fn contains(&self, word: &str) -> bool {
        Self::slots(word, self.bit_len, self.hashes).all(|slot| {
            self.bits
                .get((slot >> 3) as usize)
                .is_some_and(|b| b & (1 << (slot & 7)) != 0)
        })
    }

    /// The bits a word sets, by double hashing over two FNV-1a variants.
    ///
    /// The sum is taken in 64 bits before the modulo, the way the JavaScript
    /// this is ported from does it (where the arithmetic is on doubles), so
    /// the two implementations index the same slots.
    fn slots(word: &str, bit_len: u64, hashes: u32) -> impl Iterator<Item = u64> {
        let mut first: u32 = 0x811c_9dc5;
        let mut second: u32 = 0x0100_0193;
        for byte in word.bytes() {
            let code = u32::from(byte);
            first = (first ^ code).wrapping_mul(0x0100_0193);
            second = ((second ^ code).wrapping_mul(0x5bd1_e995)) ^ (second >> 15);
        }
        let step = u64::from(second | 1);
        let base = u64::from(first);
        (0..u64::from(hashes)).map(move |i| (base + i * step) % bit_len)
    }
}

/// Read a word list into a filter: its lowercase `a`-`z` entries only.
pub(crate) fn filter_from_list(contents: &str) -> Option<WordFilter> {
    let words: Vec<&str> = contents
        .lines()
        .map(str::trim)
        .filter(|word| !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase()))
        .collect();
    if words.len() < MIN_PLAUSIBLE_WORDS {
        tracing::warn!(
            "[EnglishWords] Word list holds only {} usable entries; leaving the dictionary strict",
            words.len()
        );
        return None;
    }
    Some(WordFilter::from_words(&words))
}

/// The system word list, read once. [`None`] when this machine has none.
fn system_filter() -> Option<&'static WordFilter> {
    static FILTER: Lazy<Option<WordFilter>> = Lazy::new(|| {
        for path in SYSTEM_WORD_LISTS {
            let path = Path::new(path);
            let size = match std::fs::metadata(path) {
                Ok(meta) => meta.len(),
                Err(_) => continue,
            };
            if size > MAX_LIST_BYTES {
                tracing::warn!(
                    "[EnglishWords] {} is {} bytes; skipped",
                    path.display(),
                    size
                );
                continue;
            }
            let contents = match std::fs::read_to_string(path) {
                Ok(contents) => contents,
                Err(e) => {
                    tracing::debug!("[EnglishWords] Could not read {}: {}", path.display(), e);
                    continue;
                }
            };
            if let Some(filter) = filter_from_list(&contents) {
                tracing::info!("[EnglishWords] Loaded the word list at {}", path.display());
                return Some(filter);
            }
        }
        tracing::info!("[EnglishWords] No system word list; the personal dictionary stays strict");
        None
    });
    FILTER.as_ref()
}

/// Whether `word` is an inflection of a word the filter holds.
///
/// `web2` is a dictionary of base forms. It has "mark", "vote", "walk" and
/// "computer" and **not** "marks", "votes", "walked" or "computers". Without
/// this, every plural and past tense would read as "not a word", which is the
/// answer that lets a repair through: an entry for "Computer" would still
/// have eaten a spoken "computers", because the six-plus tier allows a key
/// one symbol short. Found in review of LAC-9301.
///
/// Every rule here can only make the guard stricter, which is the safe
/// direction. The cost of a wrong "yes" is a name left spelled as the model
/// spelled it; the cost of a wrong "no" is the person's own word replaced.
fn is_inflection_of_a_word(filter: &WordFilter, word: &str) -> bool {
    // "copies" -> "copy"
    if let Some(stem) = word.strip_suffix("ies") {
        if stem.len() >= 2 && filter.contains(&format!("{stem}y")) {
            return true;
        }
    }
    for suffix in ["s", "es", "ed", "d", "ing"] {
        let Some(stem) = word.strip_suffix(suffix) else {
            continue;
        };
        // Below three letters a "stem" is a coincidence, not a word.
        if stem.len() < 3 {
            continue;
        }
        if filter.contains(stem) {
            return true;
        }
        // "stopped" -> "stop", "running" -> "run": English doubles the
        // consonant before these endings.
        if matches!(suffix, "ed" | "ing") {
            let mut tail = stem.chars().rev();
            if let (Some(last), Some(before)) = (tail.next(), tail.next()) {
                if last == before
                    && stem
                        .strip_suffix(last)
                        .is_some_and(|shorter| filter.contains(shorter))
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Whether `word` is an ordinary English word, or [`None`] when this machine
/// has no word list to ask.
///
/// **English only, deliberately.** The word is expected lowercase. Anything
/// holding a character outside `a`-`z` answers [`None`], not
/// [`Some(false)`]: "not in the list" and "not a word this list can rule on"
/// are different answers, and only the first of them should let a repair
/// through. An accented word is usually a real word in a language this has no
/// list for, so it falls back to the same-sound-only tier along with the
/// no-word-list case. Raised in review of LAC-9301. Giving another language
/// its own list is separate work; today Juno transcribes English only (see
/// [`crate::fillers`] for why).
pub fn is_ordinary_english_word(word: &str) -> Option<bool> {
    let filter = system_filter()?;
    if word.is_empty() || !word.bytes().all(|b| b.is_ascii_lowercase()) {
        return None;
    }
    Some(filter.contains(word) || is_inflection_of_a_word(filter, word))
}

/// Read the word list now, on whatever thread calls this, so the first
/// dictation does not pay for it.
///
/// A 2.4 MB read and 211,000 words hashed: **24 ms** measured on an M1, once
/// per app run. Cheap, and still wrong to spend on the path between someone
/// letting go of the hotkey and seeing text. A lookup afterwards is 25 ns.
pub fn prime() {
    let _ = system_filter();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_list() -> String {
        // Enough entries to size a filter whose false-yes rate means
        // something. The padding is spelled in letters, not digits, because
        // `filter_from_list` reads only lowercase `a`-`z` entries and a
        // fixture full of "qqz1" would leave the filter empty.
        let mut list = String::new();
        for word in [
            "vote", "lazy", "judo", "mark", "sooner", "commuter", "lacy", "honey",
        ] {
            list.push_str(word);
            list.push('\n');
        }
        for i in 0..20_000u32 {
            list.push_str("zzq");
            for digit in i.to_string().bytes() {
                list.push(char::from(b'a' + (digit - b'0')));
            }
            list.push('\n');
        }
        list
    }

    #[test]
    fn the_sample_list_is_actually_read() {
        // The fixture above is only a fixture if its padding survives the
        // lowercase filter; 20,008 entries in, fewer than 10,000 out would
        // make every test built on it vacuous.
        let list = sample_list();
        assert!(
            filter_from_list(&list).is_some(),
            "the sample list must build a filter"
        );
    }

    #[test]
    fn a_filter_holds_what_it_was_built_from() {
        let filter = WordFilter::from_words(&["vote", "lazy", "judo"]);
        for word in ["vote", "lazy", "judo"] {
            assert!(filter.contains(word), "{word}");
        }
    }

    /// A filter the size of the real one answers "no" for words it does not
    /// hold. The rate, not any one word, is the contract; these are checked
    /// so a change to the hash cannot pass unnoticed.
    #[test]
    fn a_filter_answers_no_for_words_it_does_not_hold() {
        let filter = filter_from_list(&sample_list()).expect("the sample list is big enough");
        for word in [
            "lacey", "juneau", "joono", "juneou", "zoe", "vite", "hono", "vercel",
        ] {
            assert!(!filter.contains(word), "{word} should not be in the filter");
        }
    }

    /// A list too short to be a word list reads as no list at all, so the
    /// dictionary stays strict rather than loosening with nothing to check
    /// against.
    #[test]
    fn a_truncated_list_is_no_list() {
        assert!(filter_from_list("vote\nlazy\n").is_none());
        assert!(filter_from_list("").is_none());
    }

    /// Only the lowercase entries are read: the capitalised ones are the
    /// proper nouns a personal dictionary is made of.
    #[test]
    fn capitalised_entries_are_not_ordinary_words() {
        let mut list = sample_list();
        list.push_str("Juneau\nLacey\n");
        let filter = filter_from_list(&list).expect("the sample list is big enough");
        assert!(!filter.contains("juneau"));
        assert!(!filter.contains("lacey"));
    }

    /// macOS has a word list, so this is not a test that passes by finding
    /// nothing. Both directions are asserted, because only the pair of them
    /// says the guard will fire where it should and hold where it should not.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_system_list_tells_ordinary_words_from_names() {
        assert!(
            system_filter().is_some(),
            "macOS ships /usr/share/dict/words; without it this test proves nothing"
        );
        for word in [
            "vote", "lazy", "judo", "mark", "sooner", "commuter", "racy", "june",
        ] {
            assert_eq!(is_ordinary_english_word(word), Some(true), "{word}");
        }
        for word in [
            "lacey", "juneau", "joono", "juneou", "zoe", "hono", "vercel",
        ] {
            assert_eq!(is_ordinary_english_word(word), Some(false), "{word}");
        }
    }

    /// A plural or a past tense is a word the person said, and `web2` holds
    /// base forms only. Without this the guard had a hole exactly where the
    /// loosest tier is: an entry for "Computer" over a spoken "computers".
    #[cfg(target_os = "macos")]
    #[test]
    fn a_plural_or_a_past_tense_is_still_a_word() {
        for word in [
            "marks",
            "votes",
            "walked",
            "computers",
            "bones",
            "shipped",
            "shipping",
            "running",
            "stopped",
            "copies",
            "houses",
            "named",
        ] {
            assert_eq!(is_ordinary_english_word(word), Some(true), "{word}");
        }
    }

    /// And the inflection rules must not reach the names the dictionary is
    /// for, which is the whole reason the guard can be trusted to be strict.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_inflection_rules_do_not_swallow_a_name() {
        for word in [
            "lacey", "juneau", "joono", "juneou", "zoe", "hono", "vercel", "lacie",
        ] {
            assert_eq!(is_ordinary_english_word(word), Some(false), "{word}");
        }
    }

    /// A word outside `a`-`z` is one this list cannot rule on, which is not
    /// the same as a word it does not hold: the first must not let a repair
    /// through.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_word_this_list_cannot_judge_answers_neither_way() {
        for word in ["", "Vote", "vote-ish", "v\u{f6}te", "123", "caf\u{e9}"] {
            assert_eq!(is_ordinary_english_word(word), None, "{word:?}");
        }
    }
}
