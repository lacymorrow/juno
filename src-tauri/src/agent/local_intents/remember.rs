//! "Remember that I use bun, not npm": the only way a line gets into Juno's memory.
//!
//! The promise on the Memory pane is "Juno only adds to this list when you ask
//! it to." This module is the whole of that. It is a local intent, so no model
//! reads the sentence and no model can be talked into writing a line:
//!
//! - It reads only the message the person just typed or said. Never the system
//!   prompt, history, tool output, a web page or model text.
//! - [`super::QueryOrigin`] must be `Person`. Scheduled automations, timers,
//!   cloud commands and rendered-component buttons fall through to the agent.
//! - A message with pictures falls through.
//! - There is no `remember` tool for any model.
//!
//! The line is saved in the person's own words (courtesy trimmed, nothing
//! rewritten). It is never written to a log: only its length is.
//!
//! # Whole utterance, or the agent
//!
//! "remember to call mom at 5" is a reminder, "remember when ..." and
//! "do you remember ..." are questions, and anything ending in "?" is a
//! question. All of them go to the agent.

use tauri::AppHandle;

use super::Reply;
use crate::persistent_memory::{PersistentMemoryStore, RememberOutcome, MAX_LINE_CHARS};

/// Words that may open the request without changing it.
const LEADING_COURTESY: &[&str] = &[
    "hey", "hi", "hello", "ok", "okay", "yo", "juno", "please", "can", "could", "would", "will",
    "you", "just", "kindly",
];

/// First words that make "remember <rest>" a statement about the person.
const STATEMENT_OPENERS: &[&str] = &["i", "i'm", "im", "i've", "i'd", "i'll", "my", "we", "our"];

pub const USAGE: &str = "Say what to remember, for example: Remember that I use bun, not npm.";
pub const ALREADY: &str = "I already remember that.";
pub const TOO_LONG: &str = "That's too long to remember. Say it in a sentence or two.";
pub const FULL: &str = "Memory is full. Delete a line in Settings > Memory.";
pub const FAILED: &str = "I couldn't save that.";
pub const SPOKEN_SAVED: &str = "Okay, I'll remember that.";

/// What the person asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RememberRequest {
    /// "remember this" with nothing after it.
    Usage,
    /// The line to keep, in the person's words.
    Line(String),
}

/// Parse a whole utterance. Pure: no I/O.
pub fn parse(query: &str) -> Option<RememberRequest> {
    let text = query.trim();
    if text.ends_with('?') || text.ends_with('？') {
        return None;
    }

    let mut rest = text;
    loop {
        let (word, tail) = split_word(rest);
        let bare = word.trim_end_matches(',').to_lowercase();
        if LEADING_COURTESY.contains(&bare.as_str()) && !tail.is_empty() {
            rest = tail;
        } else {
            break;
        }
    }

    let (word, tail) = split_word(rest);
    let word_lower = word.to_lowercase();
    let after = match word_lower.as_str() {
        "remember" => tail,
        "remember:" => {
            let body = tail.trim();
            return Some(line_or_usage(body));
        }
        _ => return None,
    };

    if let Some(body) = after.strip_prefix(':') {
        return Some(line_or_usage(body.trim()));
    }

    let (first, remainder) = split_word(after);
    let first_lower = first.to_lowercase();
    let first_bare = first_lower.trim_end_matches(['.', '!']);
    match first_bare {
        "this" | "that" if remainder.is_empty() => Some(RememberRequest::Usage),
        "that" => {
            // "remember that time we ..." is a story, not a line to keep.
            let (next, _) = split_word(remainder);
            if next.eq_ignore_ascii_case("time") {
                return None;
            }
            Some(line_or_usage(remainder.trim()))
        }
        opener if STATEMENT_OPENERS.contains(&opener) => Some(line_or_usage(after.trim())),
        _ => None,
    }
}

fn line_or_usage(body: &str) -> RememberRequest {
    let body = trim_trailing_please(body);
    if body.is_empty() {
        RememberRequest::Usage
    } else {
        RememberRequest::Line(body.to_string())
    }
}

/// "..., please" closes the request. Nothing else is trimmed from the end.
fn trim_trailing_please(body: &str) -> &str {
    let body = body.trim();
    let bare = body.trim_end_matches(['.', '!']);
    let split = bare.len().saturating_sub("please".len());
    if bare.len() >= "please".len()
        && bare.is_char_boundary(split)
        && bare[split..].eq_ignore_ascii_case("please")
    {
        let before = &bare[..split];
        if before.is_empty() || before.ends_with(char::is_whitespace) || before.ends_with(',') {
            return before.trim_end_matches(|c: char| c.is_whitespace() || c == ',');
        }
    }
    body
}

fn split_word(text: &str) -> (&str, &str) {
    let text = text.trim_start();
    match text.split_once(char::is_whitespace) {
        Some((word, tail)) => (word, tail.trim_start()),
        None => (text, ""),
    }
}

/// Newlines and runs of whitespace become single spaces. A Shift+Enter line
/// break would otherwise split the memory block injected into the prompt, so a
/// saved line is always one line. Runs before the length check and the save.
pub fn collapse_whitespace(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Backslash-escape markdown so a saved line shows as typed, never as a link,
/// emphasis or HTML. The stored line is untouched; only the echo is escaped.
fn escape_markdown(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for c in line.chars() {
        if matches!(
            c,
            '\\' | '`' | '*' | '_' | '[' | ']' | '(' | ')' | '<' | '>' | '#' | '!' | '|' | '~'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The reply for a save that finished (or did not). Pure.
pub fn reply_for(line: &str, outcome: Result<RememberOutcome, String>) -> Reply {
    match outcome {
        Ok(RememberOutcome::Saved) => Reply::card(
            format!(
                "Remembered: {}\n\n[Memory settings](juno://settings/memory)",
                escape_markdown(line)
            ),
            SPOKEN_SAVED,
        ),
        Ok(RememberOutcome::AlreadyThere) => Reply::text(ALREADY),
        Ok(RememberOutcome::Full) => Reply::text(FULL),
        Err(_) => Reply::failure(FAILED),
    }
}

/// Save the request and build the reply. Logs ids and lengths, never the line.
pub fn handle(app_handle: &AppHandle, request: RememberRequest) -> Reply {
    let line = match request {
        RememberRequest::Usage => return Reply::text(USAGE),
        RememberRequest::Line(line) => collapse_whitespace(&line),
    };
    if line.chars().count() > MAX_LINE_CHARS {
        return Reply::text(TOO_LONG);
    }
    let outcome = PersistentMemoryStore::new(app_handle.clone()).remember(&line);
    if let Err(e) = &outcome {
        // The error text never quotes the line (it comes from the store layer).
        tracing::warn!(
            "Remember: could not save a line ({} chars): {}",
            line.chars().count(),
            e
        );
    }
    reply_for(&line, outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(s: &str) -> Option<RememberRequest> {
        Some(RememberRequest::Line(s.to_string()))
    }

    #[test]
    fn the_documented_phrasings_save_the_persons_own_words() {
        assert_eq!(
            parse("Remember that I use bun, not npm"),
            line("I use bun, not npm")
        );
        assert_eq!(
            parse("please remember that I use bun, not npm"),
            line("I use bun, not npm")
        );
        assert_eq!(parse("remember: I use bun"), line("I use bun"));
        assert_eq!(parse("Remember I use bun"), line("I use bun"));
        assert_eq!(parse("remember my dog is Pixel"), line("my dog is Pixel"));
        assert_eq!(
            parse("Hey Juno, could you remember that I like mint, please."),
            line("I like mint")
        );
    }

    #[test]
    fn no_rewrite_case_and_punctuation_survive() {
        assert_eq!(
            parse("remember that My Mac is named Zero."),
            line("My Mac is named Zero.")
        );
    }

    #[test]
    fn nothing_after_it_asks_what_to_remember() {
        for q in [
            "remember this",
            "remember that",
            "Remember that.",
            "remember:",
            "please remember this",
        ] {
            assert_eq!(parse(q), Some(RememberRequest::Usage), "{q:?}");
        }
    }

    #[test]
    fn requests_meant_for_the_agent_never_parse() {
        for q in [
            "remember to call mom at 5",
            "remember when we shipped the bar",
            "remember that time we lost the build?",
            "remember that time we lost the build",
            "do you remember what I said about bun",
            "do you remember my dog's name?",
            "remember that I use bun, not npm?",
            "I remember that I use bun",
            "what should I remember",
            "remember",
            "remember bun",
        ] {
            assert_eq!(parse(q), None, "{q:?} should reach the agent");
        }
    }

    #[test]
    fn a_saved_line_is_always_one_line() {
        assert_eq!(
            collapse_whitespace("I use bun,\nnot npm\r\n\n  ever\t again"),
            "I use bun, not npm ever again"
        );
        // A line break typed mid-sentence still parses, then collapses.
        match parse("remember that I use bun,\nnot npm") {
            Some(RememberRequest::Line(l)) => {
                assert_eq!(collapse_whitespace(&l), "I use bun, not npm")
            }
            other => panic!("expected a line, got {other:?}"),
        }
    }

    #[test]
    fn space_before_the_colon_still_parses() {
        // Decision (LAC-9726): "remember : x" is accepted, same as "remember: x".
        assert_eq!(parse("remember : I use bun"), line("I use bun"));
        assert_eq!(parse("remember :"), Some(RememberRequest::Usage));
    }

    #[test]
    fn reply_shows_markdown_as_typed() {
        let r = reply_for("see [x](https://e.com) *now*", Ok(RememberOutcome::Saved));
        assert!(r
            .display
            .starts_with("Remembered: see \\[x\\]\\(https://e.com\\) \\*now\\*\n\n"));
        // The link to settings is ours and stays live.
        assert!(r
            .display
            .ends_with("[Memory settings](juno://settings/memory)"));
    }

    #[test]
    fn replies_match_the_spec() {
        let saved = reply_for("I use bun", Ok(RememberOutcome::Saved));
        assert_eq!(
            saved.display,
            "Remembered: I use bun\n\n[Memory settings](juno://settings/memory)"
        );
        assert_eq!(saved.spoken, SPOKEN_SAVED);
        assert!(!saved.failed);

        assert_eq!(
            reply_for("x", Ok(RememberOutcome::AlreadyThere)).display,
            ALREADY
        );
        assert_eq!(reply_for("x", Ok(RememberOutcome::Full)).display, FULL);
        let failed = reply_for("x", Err("disk".into()));
        assert!(failed.failed);
        assert_eq!(failed.display, FAILED);
    }
}
