//! The production backstop for the settings rule (LAC-10138, after LAC-9928).
//!
//! The prompt tells the model to call the `settings` tool before it says a
//! change to Juno is done. A prompt rule is probabilistic: on LAC-9928 about
//! one cold "stop the startup hello" in three was answered "got it" with no
//! call, and the greeting stayed on. Nothing in a log showed it. This module
//! makes that case visible: a run whose final reply claims a change, during
//! which no `settings` call ran, gets one `warn` line.
//!
//! It only logs. It never rewrites the reply or retries the turn: the match is
//! a phrase list, so it will sometimes fire on a change made another way (a
//! computer-use click in the Settings window, Wi-Fi turned off in System
//! Settings). The line says which phrase matched so a reader can tell.
//!
//! The reply text never reaches the log, only its length and the matched
//! phrase, which is one of the constants below (CLAUDE.md payload rule).

use std::sync::atomic::{AtomicU64, Ordering};

use tracing::warn;

/// Every `settings` call any provider makes, counted at
/// `settings_tool::run`, which the API providers and the CLI providers (via
/// `juno_mcp`) all reach. A run reads it before and after.
///
/// Global rather than per run: Juno's queue runs one agent at a time. A
/// second run overlapping this one could only hide a miss, never invent one.
static SETTINGS_CALLS: AtomicU64 = AtomicU64::new(0);

/// Count one `settings` call, whatever its action or result.
pub fn record_call() {
    SETTINGS_CALLS.fetch_add(1, Ordering::Relaxed);
}

/// How many `settings` calls have run since launch.
pub fn calls() -> u64 {
    SETTINGS_CALLS.load(Ordering::Relaxed)
}

/// First-person claims that something was changed or will now behave
/// differently. Matched against the lowercased reply with curly apostrophes
/// straightened. Deliberately absent: "got it", "done", "sure", "okay". They
/// end far too many replies that change nothing to be worth a warning.
const CLAIMS: &[&str] = &[
    "i've turned",
    "i have turned",
    "i've switched",
    "i have switched",
    "i've disabled",
    "i have disabled",
    "i've enabled",
    "i have enabled",
    "i've changed",
    "i have changed",
    "i've set ",
    "i have set ",
    "i've muted",
    "i've silenced",
    "i've updated your",
    "i'll stop",
    "i will stop",
    // Phrasings seen in real replies (LAC-10138 eval): the announcement before
    // the call, the result after it, and the promise about later behaviour.
    "i'll turn off",
    "i'll switch off",
    "i'll change",
    "i'll disable",
    " is off",
    " are off",
    "won't say hello",
    "won't greet",
    "i'll no longer",
    "i will no longer",
    "i won't greet",
    "i won't say hello",
    "is now off",
    "is now on",
    "is off now",
    "is on now",
    "now turned off",
    "now turned on",
];

/// Words that tie a claim to Juno itself. A claim counts only alongside one
/// of these: "I've changed the config file" at the end of a coding run made
/// no settings call either, and is not what this log is for.
const ABOUT_JUNO: &[&str] = &[
    "greet",
    "hello",
    "voice",
    "sound",
    "speak",
    "talk",
    "notification",
    "shortcut",
    "startup",
    "start up",
    "launch",
    "juno",
    "setting",
];

/// The phrase in `reply` that claims a change to Juno, if any.
pub fn claimed_change(reply: &str) -> Option<&'static str> {
    let reply = reply.to_lowercase().replace(['\u{2019}', '\u{2018}'], "'");
    if !ABOUT_JUNO.iter().any(|word| reply.contains(word)) {
        return None;
    }
    CLAIMS.iter().copied().find(|claim| reply.contains(claim))
}

/// The claim to warn about: one was made and the counter did not move.
fn unbacked_claim(reply: &str, calls_before: u64, calls_now: u64) -> Option<&'static str> {
    if calls_now != calls_before {
        return None;
    }
    claimed_change(reply)
}

/// Log a run whose reply claims a change while no `settings` call ran.
/// `calls_before` is `calls()` read when the run started.
pub fn warn_if_unbacked(execution_id: &str, reply: &str, calls_before: u64) {
    if let Some(claim) = unbacked_claim(reply, calls_before, calls()) {
        warn!(
            "[SettingsClaim] Run {} replied with a change claim ({:?}, reply {} chars) \
             and made no settings call. If it was asked to change a Juno setting, \
             the setting did not change.",
            execution_id,
            claim,
            reply.chars().count()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The LAC-9928 replies: each was spoken while the greeting stayed on.
    #[test]
    fn the_replies_that_hid_the_bug_are_claims() {
        for reply in [
            "Got it, I'll stop greeting you at startup.",
            "Done. I\u{2019}ve turned off the launch greeting.",
            "The startup hello is now off.",
            "Sure, I will no longer say hello when I launch.",
            // Real replies from the eval, curly apostrophes included.
            "I\u{2019}ll turn off the startup greeting in Juno\u{2019}s settings.",
            "Done \u{2014} Juno\u{2019}s startup hello is off.",
            "Launch greetings are off.",
            "Done. Juno won\u{2019}t say hello at startup anymore.",
        ] {
            assert!(claimed_change(reply).is_some(), "missed: {reply}");
        }
    }

    #[test]
    fn ordinary_replies_are_not_claims() {
        for reply in [
            "Got it.",
            "Done.",
            "It's 3:40 in Tokyo.",
            "Do you want me to make the voice slower, or pick a different one?",
            "The launch greeting is on. Want me to turn it off?",
            "I can't change that one, it's protected. It's in Settings, under Privacy.",
            "I\u{2019}d need to know which voice you mean before I change it.",
            // Coding and computer-use runs change things without a settings call.
            "I've changed the config file and the tests pass.",
            "I'll stop here; the build is green.",
            "Wi-Fi is now off.",
            // "this off" must not read as " is off".
            "Want me to turn this off for the launch greeting?",
        ] {
            assert_eq!(claimed_change(reply), None, "false claim: {reply}");
        }
    }

    /// The matched phrase is what reaches the log, so it must be a constant,
    /// never a slice of the reply.
    #[test]
    fn the_logged_phrase_is_a_constant() {
        let claim = claimed_change("OK, I've TURNED the greeting off").unwrap_or_default();
        assert!(CLAIMS.contains(&claim));
    }

    #[test]
    fn a_settings_call_during_the_run_silences_the_warning() {
        let reply = "I've turned off the launch greeting.";
        assert_eq!(unbacked_claim(reply, 4, 4), Some("i've turned"));
        assert_eq!(unbacked_claim(reply, 4, 5), None);
    }

    #[test]
    fn every_call_moves_the_counter() {
        let before = calls();
        record_call();
        assert!(calls() > before);
    }
}
