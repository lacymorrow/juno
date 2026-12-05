//! Thinking sounds, removed from dictated text.
//!
//! People say "um" while they decide what to say next. A speech model writes
//! it down, because it is a sound and the model's job is to write down the
//! sounds. Nobody wants it typed, and the comma the model puts after it is
//! not punctuation the person asked for either.
//!
//! ## Only sounds, never words
//!
//! The one thing this must never do is drop a word that carries meaning.
//! "Like", "so", "well" and "right" are filler in the sense a writing coach
//! means, and every one of them is also a word a sentence can turn on ("so I
//! shipped it", "like for like"). A pass that removed those would be
//! rewriting what the person said. So the test here is not a list of words
//! people overuse; it is the shape of a sound that is not a word at all:
//!
//! | shape | heard as |
//! |---|---|
//! | `u+m+` | um, umm, uum |
//! | `u+h+m*` | uh, uhh, uhm |
//! | `er` | er |
//! | `e+r+m+` | erm, errm |
//! | `h+m+` | hm, hmm |
//! | `m{3,}` | mmm |
//!
//! Note what the shapes deliberately exclude. `er` is matched literally and
//! not as `e+r+`, because "err" is a verb. Bare "m" needs three of them,
//! because "mm" is millimetres. "uh-huh" is one word to the scanner below and
//! no shape matches it, which is right: it means yes.
//!
//! ## What else goes with the sound
//!
//! - **The pause after it.** "So, um, I think" has commas that exist only to
//!   set the sound off; both go, leaving "So I think".
//! - **Nothing, when it is a question or a call.** "Hm?" and "Eh!" are things
//!   a person said on purpose.
//! - **Nothing, when it is shouted in mixed-case text.** A lone "UM" among
//!   normal sentences is an acronym or a name; in text that is all capitals
//!   (some models write that way) it is a sound again.
//! - **Nothing, when it is part of a word or a filename.** "um.txt" and
//!   "uh-huh" keep their "um" and "uh".
//!
//! A sentence that began with the sound hands its capital to the next word:
//! "Um, yes" becomes "Yes", not "yes".
//!
//! ## Why an English table is safe to run for everyone
//!
//! Because Juno only transcribes English, and not by assumption: whisper.cpp's
//! `whisper_full_default_params` sets `language = "en"` with `detect_language`
//! false, Juno never calls `set_language` or `set_detect_language`, and the
//! other engine is Parakeet TDT 0.6B v2, which is English only. So the English
//! table is the right table for every decode Juno makes.
//!
//! That matters because these sounds are words elsewhere: "um" is Portuguese
//! for "a", "er" is German for "he". Orca, which can be told the language,
//! keeps a set per language and a deliberately narrower one for "unknown"
//! (it drops bare "um" and bare "er", keeping only "umm" and "uhm"). The day
//! Juno detects the language is the day this pass needs the same, and
//! `juno_transcribes_english_so_this_table_is_the_right_one` below is here to
//! make that day noisy rather than quiet.
//!
//! Ported from Orca's `dictation-filler-words.ts` (MIT); the shape table and
//! the punctuation rules are theirs. Rewritten as a scanner rather than a
//! regex because Rust's `regex` crate has no lookbehind, which is what the
//! original uses to decide a sound stands alone. See THIRD_PARTY_NOTICES.md.

/// Characters that join a word together. A sound that touches one of these is
/// part of something longer, not a sound on its own.
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '\'' | '\u{2019}' | '-' | '/')
}

fn is_sentence_end(c: char) -> bool {
    matches!(c, '.' | '!' | '?')
}

/// Punctuation that is the pause after a sound rather than the person's own,
/// and that was setting the sound off on both sides when it is a comma.
fn is_pause(c: char) -> bool {
    matches!(c, ',' | '\u{2026}')
}

/// A dash is a pause too, but only the one *after* the sound belongs to it.
///
/// "Well\u{2014}um\u{2014}I think" has a dash on each side; taking both would run two
/// words together, and taking neither leaves "Well\u{2014}\u{2014}I think". Taking the
/// trailing one leaves "Well\u{2014}I think", which is the sentence without the
/// sound in it. Found in review of LAC-9301.
fn is_dash(c: char) -> bool {
    matches!(c, '\u{2014}' | '\u{2013}')
}

/// A word as runs of the same letter: "uhhm" is `[(u,1), (h,2), (m,1)]`.
/// Every shape in the table above is a statement about these runs, so this is
/// the whole of the pattern matching.
fn runs(word: &str) -> Vec<(char, usize)> {
    let mut out: Vec<(char, usize)> = Vec::new();
    for c in word.chars() {
        match out.last_mut() {
            Some((last, n)) if *last == c => *n += 1,
            _ => out.push((c, 1)),
        }
    }
    out
}

/// Whether a lowercase word is a thinking sound and not a word.
fn is_thinking_sound(word: &str) -> bool {
    let r = runs(word);
    match r.as_slice() {
        // "um", "umm"; "uh", "uhh"; "hm", "hmm"
        [('u', _), ('m', _)] | [('u', _), ('h', _)] | [('h', _), ('m', _)] => true,
        // "uhm", "erm"
        [('u', _), ('h', _), ('m', _)] | [('e', _), ('r', _), ('m', _)] => true,
        // "er" exactly: "err" is a verb and "eer" is not a sound.
        [('e', 1), ('r', 1)] => true,
        // Bare humming needs three, because "mm" is millimetres.
        [('m', n)] => *n >= 3,
        _ => false,
    }
}

/// A word shouted in text that is not: an acronym or a name, not a sound.
fn is_all_caps(word: &str) -> bool {
    word.chars().count() > 1
        && word.chars().any(char::is_alphabetic)
        && word == word.to_uppercase()
        && word != word.to_lowercase()
}

/// Drop trailing whitespace and the commas a removed sound left behind.
fn trim_trailing_soft(out: &mut String) {
    while out
        .chars()
        .next_back()
        .is_some_and(|c| c.is_whitespace() || is_pause(c) || is_dash(c))
    {
        out.pop();
    }
}

/// "So, um, I think": the comma before the sound was setting it off too, so it
/// goes while the space after it stays.
fn drop_comma_before(out: &mut String) {
    let trailing_spaces = out.chars().rev().take_while(|c| c.is_whitespace()).count();
    let before_spaces: String = out.chars().rev().skip(trailing_spaces).take(1).collect();
    if before_spaces.chars().next().is_some_and(is_pause) {
        let spaces: String = out
            .chars()
            .skip(out.chars().count() - trailing_spaces)
            .collect();
        for _ in 0..=trailing_spaces {
            out.pop();
        }
        out.push_str(&spaces);
    }
}

/// Give the next word the capital the removed sound was holding.
fn capitalize_first_word(text: &str) -> String {
    let word: String = text.chars().take_while(|c| c.is_alphabetic()).collect();
    if word.is_empty() || word != word.to_lowercase() {
        return text.to_string();
    }
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => text.to_string(),
    }
}

/// Remove the thinking sounds from `text`, and the pause punctuation that
/// belonged to them. Text with none comes back unchanged.
pub fn strip_fillers(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    // Some models write everything in capitals, where "UM" is a sound again.
    let shouted = text == text.to_uppercase();

    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize; // first char not yet copied or dropped
    let mut capitalize_next = false;
    let mut removed_any = false;
    let mut i = 0usize;

    while i < chars.len() {
        if !is_word_char(chars[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && is_word_char(chars[i]) {
            i += 1;
        }
        let end = i;
        let word: String = chars[start..end].iter().collect();
        let lower = word.to_lowercase();

        if !is_thinking_sound(&lower) || (!shouted && is_all_caps(&word)) {
            continue;
        }
        // Part of a filename: "um.txt", "a.um".
        let dot_joined_before =
            start >= 2 && chars[start - 1] == '.' && is_word_char(chars[start - 2]);
        let dot_joined_after =
            end + 1 < chars.len() && chars[end] == '.' && is_word_char(chars[end + 1]);
        if dot_joined_before || dot_joined_after {
            continue;
        }
        // "Hm?" and "Eh!" were said on purpose.
        let mut look = end;
        while look < chars.len() && chars[look].is_whitespace() {
            look += 1;
        }
        if chars
            .get(look)
            .is_some_and(|c| matches!(c, '?' | '!' | '\u{FF1F}' | '\u{FF01}'))
        {
            continue;
        }

        // Everything before the sound is kept, with the capital it may owe.
        let kept: String = chars[cursor..start].iter().collect();
        if !kept.is_empty() {
            if capitalize_next {
                out.push_str(&capitalize_first_word(&kept));
            } else {
                out.push_str(&kept);
            }
            capitalize_next = false;
        }
        removed_any = true;

        // The pause that belonged to the sound: ", " or "..." or "…".
        let mut after = end;
        while after < chars.len() && chars[after].is_whitespace() {
            after += 1;
        }
        let mut had_pause = false;
        if chars.get(after).copied().is_some_and(is_pause) {
            after += 1;
            had_pause = true;
        } else if chars[after..].starts_with(&['.', '.', '.']) {
            after += 3;
            had_pause = true;
        } else if chars.get(after).copied().is_some_and(is_dash) {
            // Consumed, but it does not mean a dash before the sound goes
            // too: that one is still holding two words apart.
            after += 1;
        }
        while after < chars.len() && chars[after].is_whitespace() {
            after += 1;
        }
        cursor = after;

        let at_sentence_start = {
            let trimmed = out.trim_end();
            trimmed.is_empty() || trimmed.chars().next_back().is_some_and(is_sentence_end)
        };
        let stops: usize = chars[cursor..]
            .iter()
            .take_while(|c| is_sentence_end(**c))
            .count();
        if stops > 0 && at_sentence_start {
            // "Um. Yes" -> "Yes": the sound was the whole sentence.
            cursor += stops;
            while cursor < chars.len() && chars[cursor].is_whitespace() {
                cursor += 1;
            }
        } else if stops > 0 {
            // "we should, um." -> "we should.": the full stop is the
            // sentence's, the comma was the sound's.
            trim_trailing_soft(&mut out);
        } else if had_pause {
            drop_comma_before(&mut out);
        }

        capitalize_next = capitalize_next
            || (at_sentence_start && word.chars().next().is_some_and(|c| c.is_uppercase()));
        i = cursor;
    }

    if !removed_any {
        return text.to_string();
    }
    if cursor >= chars.len() {
        // A sound at the very end left the comma before it dangling.
        trim_trailing_soft(&mut out);
    } else {
        let tail: String = chars[cursor..].iter().collect();
        if capitalize_next {
            out.push_str(&capitalize_first_word(&tail));
        } else {
            out.push_str(&tail);
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thinking_sounds_and_their_stretched_forms_go() {
        for heard in [
            "um", "umm", "ummm", "uum", "uh", "uhh", "uhhh", "uhm", "uhhmm", "er", "erm", "errm",
            "hm", "hmm", "hmmm", "mmm", "mmmm",
        ] {
            assert_eq!(
                strip_fillers(&format!("i think {heard} we should go")),
                "i think we should go",
                "{heard}"
            );
        }
    }

    /// The whole point of the shape table: a word that carries meaning is
    /// never a thinking sound, however much a writing coach dislikes it.
    #[test]
    fn words_with_meaning_are_never_removed() {
        for text in [
            "so I think we should go",
            "it was like a parade",
            "well, that settles it",
            "right, let us ship",
            "you know what I mean",
            "I mean it actually basically works",
            // "err" is a verb, "mm" is millimetres, "eh" is a call.
            "do not err on the side of caution",
            "the gap is 4 mm wide",
            "uh-huh, that is the one",
            "write it to um.txt please",
        ] {
            assert_eq!(strip_fillers(text), text, "{text}");
        }
    }

    #[test]
    fn the_comma_that_set_the_sound_off_goes_with_it() {
        assert_eq!(strip_fillers("So, um, I think"), "So I think");
        assert_eq!(strip_fillers("so, uh, ship it"), "so ship it");
        assert_eq!(strip_fillers("um, i think"), "i think");
        assert_eq!(strip_fillers("I think so, um"), "I think so");
        assert_eq!(strip_fillers("um\u{2026} yes"), "yes");
        assert_eq!(strip_fillers("um... yes"), "yes");
    }

    /// The person's own full stop stays; the sound's comma does not.
    #[test]
    fn sentence_punctuation_survives() {
        assert_eq!(strip_fillers("we should, um."), "we should.");
        assert_eq!(strip_fillers("Um. Yes."), "Yes.");
        assert_eq!(strip_fillers("Um, yes."), "Yes.");
        assert_eq!(
            strip_fillers("I shipped it. Um. It works."),
            "I shipped it. It works."
        );
    }

    /// A sentence that opened with the sound hands its capital on.
    #[test]
    fn the_capital_moves_to_the_next_word() {
        assert_eq!(strip_fillers("Um, yes"), "Yes");
        assert_eq!(strip_fillers("Uh, ship it"), "Ship it");
        // A lowercase sound was never holding a capital.
        assert_eq!(strip_fillers("um, yes"), "yes");
        // A word that already has its own capital keeps it.
        assert_eq!(strip_fillers("Um, I agree"), "I agree");
    }

    #[test]
    fn a_question_or_a_call_was_said_on_purpose() {
        for text in ["Hm?", "hmm?", "Um?", "uh!", "Hm ?"] {
            assert_eq!(strip_fillers(text), text, "{text}");
        }
    }

    /// In mixed-case text a shouted "UM" is an acronym or a name. In text that
    /// is all capitals, which some models write, it is a sound again.
    #[test]
    fn a_shouted_sound_depends_on_the_text_around_it() {
        assert_eq!(
            strip_fillers("The UM is a unit of measure"),
            "The UM is a unit of measure"
        );
        assert_eq!(strip_fillers("UM, I SHIPPED IT"), "I SHIPPED IT");
    }

    #[test]
    fn a_sound_inside_a_word_is_part_of_the_word() {
        for text in [
            "um.txt",
            "the file a.um is here",
            "uh-huh",
            "umbrella",
            "summer",
            "hmmm.txt",
        ] {
            assert_eq!(strip_fillers(text), text, "{text}");
        }
    }

    #[test]
    fn text_without_a_sound_comes_back_exactly_as_it_was() {
        for text in [
            "",
            "   ",
            "Open Safari and search for flights.",
            "tr\u{e8}s bien, merci",
        ] {
            assert_eq!(strip_fillers(text), text, "{text:?}");
        }
    }

    #[test]
    fn non_ascii_text_is_never_split_mid_character() {
        assert_eq!(
            strip_fillers("tr\u{e8}s bien, um, merci"),
            "tr\u{e8}s bien merci"
        );
        assert_eq!(strip_fillers("um, Zo\u{eb} went out"), "Zo\u{eb} went out");
    }

    #[test]
    fn several_sounds_in_one_sentence() {
        assert_eq!(
            strip_fillers("um so i think we should uh ship it friday"),
            "so i think we should ship it friday"
        );
        assert_eq!(strip_fillers("um, uh, hmm, yes"), "yes");
    }

    /// The accuracy bench measures the word-error rate against these
    /// sentences. Not one of them holds a thinking sound, so this pass cannot
    /// add a word error to that score. A clip added later that does hold one
    /// would fail here, rather than show up as an unexplained drop in the
    /// bench.
    #[test]
    fn the_accuracy_bench_references_are_left_alone() {
        let clips: serde_json::Value =
            serde_json::from_str(include_str!("../tests/dictation/clips.json"))
                .expect("the bench fixtures parse");
        let clips = clips.as_array().expect("the fixtures are a list");
        // A tripwire, because a loop over a list that shrank to nothing
        // passes just as quietly as one that checked every line.
        assert!(
            clips.len() >= 20,
            "{} clips: the bench fixture file shrank",
            clips.len()
        );
        let mut checked = 0;
        for clip in clips {
            let text = clip
                .get("text")
                .and_then(serde_json::Value::as_str)
                .expect("every clip has a reference text");
            assert_eq!(strip_fillers(text), text, "clip {:?}", clip.get("id"));
            checked += 1;
        }
        assert_eq!(checked, clips.len());
    }

    /// A model writes an interruption with dashes. The sound goes and the
    /// sentence keeps the dash that was holding its two halves apart.
    /// The table above is English, and it may run for everyone only while
    /// Juno's transcription is English. whisper.cpp defaults `language` to
    /// "en" with `detect_language` false and Juno overrides neither, so if
    /// that ever changes this fails and sends whoever changed it to the
    /// module docs above. Raised in review of LAC-9301.
    #[test]
    fn juno_transcribes_english_so_this_table_is_the_right_one() {
        let engine = include_str!("engine_whisper.rs");
        // A tripwire: a scan of the wrong file, or of a file that moved,
        // would otherwise pass by finding nothing.
        assert!(
            engine.contains("fn apply_common_params"),
            "scanned the wrong file: the whisper parameters moved"
        );
        assert!(
            !engine.contains("set_detect_language"),
            "Juno now detects the transcription language, so the thinking \
             sounds need a table per language: see this module's docs"
        );
        assert!(
            !engine.contains("set_language"),
            "Juno now sets the transcription language, so the thinking \
             sounds need a table per language: see this module's docs"
        );
    }

    #[test]
    fn a_dash_around_the_sound_does_not_leave_a_gap() {
        assert_eq!(
            strip_fillers("Well\u{2014}um\u{2014}I think"),
            "Well\u{2014}I think"
        );
        assert_eq!(
            strip_fillers("Well \u{2013} uh \u{2013} I think"),
            "Well \u{2013} I think"
        );
        assert_eq!(strip_fillers("um\u{2014}I think"), "I think");
        assert_eq!(strip_fillers("I think\u{2014}um"), "I think");
    }

    #[test]
    fn a_sound_on_its_own_leaves_nothing() {
        assert_eq!(strip_fillers("um"), "");
        assert_eq!(strip_fillers("Um."), "");
        assert_eq!(strip_fillers("um, uh"), "");
    }
}
