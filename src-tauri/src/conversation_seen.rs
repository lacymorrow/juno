//! # What you have already seen in a conversation
//!
//! Coming back to a chat after the window was hidden or unfocused, a person
//! cannot tell which messages arrived while they were gone. The UI draws a
//! "New" line above the first one. This module owns the answer to "which is
//! the first message not seen yet"; the UI only reports how the conversation
//! looks (message count, characters in the newest message) and draws the line
//! where it is told.
//!
//! The watermark belongs to the conversation, not to a window: the chat pane
//! and the bar's chat show the same current conversation and share it. Either
//! window hiding records what was on screen, and either coming back is told
//! what is new since. The id is read from `current_conversation_id` when the
//! command runs. A conversation switch landing between the window event and
//! that read costs one missing or one spurious line, and the next blur or focus
//! corrects it, so the id is not threaded through from the page.
//!
//! One watermark per conversation, kept in memory for the life of the app. A
//! watermark that is lost (a restart) just means no line is drawn once, never a
//! wrong one.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// Conversations remembered. Past this the map is cleared rather than grown:
/// the cost of forgetting is one missing line.
const MAX_REMEMBERED: usize = 256;

/// How much of a conversation was on screen when the person last had it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    /// Messages in the conversation.
    pub count: usize,
    /// Characters in the newest message, so a reply that kept streaming while
    /// the window was hidden counts as new.
    pub tail_chars: usize,
}

/// Index of the first message not seen yet, or `None` when nothing is new.
///
/// `None` also covers a conversation with no watermark: a first visit has
/// nothing to compare against, and marking all of it "new" would be noise.
pub fn first_unseen(seen: Option<Seen>, now: Seen) -> Option<usize> {
    let seen = seen?;
    if now.count > seen.count {
        return Some(seen.count);
    }
    if now.count == seen.count && now.count > 0 && now.tail_chars > seen.tail_chars {
        return Some(now.count - 1);
    }
    None
}

fn watermarks() -> &'static Mutex<HashMap<String, Seen>> {
    static MARKS: OnceLock<Mutex<HashMap<String, Seen>>> = OnceLock::new();
    MARKS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Record that the person has now seen `now` of conversation `id`.
///
/// The mark only moves forward. The chat pane and the bar both commit on blur,
/// so one of them can hold a stale view; letting it overwrite the other would
/// lower the watermark and draw a "New" line over messages already seen. A
/// higher `count` wins; at an equal `count` the longer tail wins; a lower
/// `count` is ignored.
pub fn commit(id: &str, now: Seen) {
    if id.is_empty() {
        return;
    }
    // An empty conversation is committed too: a person who leaves a new chat
    // right after sending, before the message reached the view, still has a
    // baseline, and everything that arrives after it is new (LAC-9642).
    let Ok(mut marks) = watermarks().lock() else {
        return;
    };
    if marks.len() >= MAX_REMEMBERED && !marks.contains_key(id) {
        marks.clear();
    }
    let kept = match marks.get(id).copied() {
        Some(prev) if prev.count > now.count => prev,
        Some(prev) if prev.count == now.count => Seen {
            count: now.count,
            tail_chars: prev.tail_chars.max(now.tail_chars),
        },
        _ => now,
    };
    marks.insert(id.to_string(), kept);
}

/// The first message of conversation `id` the person has not seen, if any.
pub fn unseen_since(id: &str, now: Seen) -> Option<usize> {
    let marks = watermarks().lock().ok()?;
    first_unseen(marks.get(id).copied(), now)
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn seen(count: usize, tail_chars: usize) -> Seen {
        Seen { count, tail_chars }
    }

    #[test]
    fn first_visit_has_no_line() {
        assert_eq!(first_unseen(None, seen(5, 10)), None);
    }

    #[test]
    fn nothing_changed_has_no_line() {
        assert_eq!(first_unseen(Some(seen(4, 20)), seen(4, 20)), None);
    }

    #[test]
    fn new_messages_put_the_line_above_the_first_of_them() {
        assert_eq!(first_unseen(Some(seen(4, 20)), seen(7, 3)), Some(4));
    }

    #[test]
    fn a_reply_that_kept_growing_is_new() {
        assert_eq!(first_unseen(Some(seen(4, 20)), seen(4, 90)), Some(3));
    }

    #[test]
    fn a_shorter_conversation_has_no_line() {
        assert_eq!(first_unseen(Some(seen(6, 20)), seen(2, 5)), None);
    }

    #[test]
    fn commit_then_ask_round_trips_per_conversation() {
        commit("seen-test-a", seen(3, 10));
        assert_eq!(unseen_since("seen-test-a", seen(5, 1)), Some(3));
        assert_eq!(unseen_since("seen-test-b", seen(5, 1)), None);
    }

    #[test]
    fn a_stale_window_cannot_lower_the_mark() {
        commit("seen-test-stale", seen(8, 40));
        commit("seen-test-stale", seen(5, 90));
        // Still 8 messages seen, so 8 is not new, 9 is.
        assert_eq!(unseen_since("seen-test-stale", seen(8, 40)), None);
        assert_eq!(unseen_since("seen-test-stale", seen(9, 1)), Some(8));
    }

    #[test]
    fn an_equal_count_keeps_the_longer_tail() {
        commit("seen-test-tail", seen(4, 90));
        commit("seen-test-tail", seen(4, 20));
        assert_eq!(unseen_since("seen-test-tail", seen(4, 90)), None);
        commit("seen-test-tail", seen(6, 3));
        assert_eq!(unseen_since("seen-test-tail", seen(6, 3)), None);
    }

    #[test]
    fn an_empty_id_is_never_committed() {
        commit("", seen(3, 10));
        assert_eq!(unseen_since("", seen(5, 1)), None);
    }

    #[test]
    fn a_conversation_left_while_empty_marks_the_first_exchange_new() {
        // Brand-new chat, message sent, window blurred before it was counted.
        commit("seen-test-empty", seen(0, 0));
        assert_eq!(unseen_since("seen-test-empty", seen(2, 400)), Some(0));
    }
}
