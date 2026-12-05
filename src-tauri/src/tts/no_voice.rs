//! Saying why nothing was said.
//!
//! `tts::NO_VOICE` means no engine was allowed to speak a sentence: the Mac's
//! own voice is positively not a Siri voice, so Juno will not use it, and
//! nothing else could stand in. It used to be returned, swallowed with a
//! comment and dropped (LAC-8231): nothing emitted, nothing at the person's
//! level in the log, no consumer anywhere in the frontend.
//!
//! That was survivable while Kokoro was the default engine, because its chain
//! is non-empty even with the Mac disallowed, so reaching the silence took
//! picking the Mac's voice by hand and reading the picker row while doing it.
//! LAC-7987 made the Mac's voice the default on macOS, so anyone whose Read &
//! Speak voice is Alex, Samantha or any Vocalizer voice, with no Kokoro model
//! on disk, now gets there having chosen nothing. Juno is a voice tool. Total
//! mute with no signal reads as a broken install.
//!
//! **The notification is the surface, and it is not an arbitrary choice.**
//! Every window in `tauri.conf.json` is declared `visible: false`, so a toast
//! in the main window is drawn into a window that is usually not on screen;
//! the bar window is on screen but is transparent with Rust-owned hit regions,
//! so a card outside the bar's own footprint is clipped and clicks through.
//! A macOS notification needs no window, and is the channel the scheduler, the
//! timers and a finished turn already use.
//!
//! The durable half already existed and is left alone: the Mac's row in
//! Settings > Voice reads "Pick a Siri voice in Read & Speak and Juno will use
//! it", draws itself as a row that does not speak, and carries the link that
//! opens the pane (`voices::READ_AND_SPEAK_LINK`).

use crate::commands::notifications;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use tauri::AppHandle;
use tracing::{debug, warn};

/// What the notification says happened, in the person's terms: they noticed
/// silence, not a status string. The cause lives here so the body can be the
/// thing to do about it.
pub const NO_VOICE_TITLE: &str = "Juno has no voice to speak with";

/// What to change, and where. One sentence, one action.
///
/// It is **one** action on purpose. The other way out (choose an engine that
/// is not the Mac's) already has a home in Settings > Voice, and someone who
/// never picked an engine is not the person to send engine shopping from a
/// banner. It is also the action rather than the cause because macOS gives a
/// banner body about two lines: a cause-first sentence truncates away the
/// only part that helps.
///
/// The wording is the picker's, not a second dialect of it: the Mac's row in
/// Settings > Voice reads "Pick a Siri voice in Read & Speak and Juno will
/// use it". The path is spelled out because the pane is two levels into
/// System Settings and nothing in Juno names it anywhere else.
///
/// **The pane name is a macOS name, so it can be renamed under us** (Spoken
/// Content became Read & Speak). `the_notice_agrees_with_the_picker` catches
/// the two surfaces drifting apart, but nothing here can notice both drifting
/// together: re-read it on a macOS major, alongside
/// [`crate::tts::voices::READ_AND_SPEAK_URLS`], whose anchor is already a
/// guess.
pub const NO_VOICE_BODY: &str =
    "Pick a Siri voice in System Settings > Accessibility > Read & Speak.";

/// Said once per run. A reply is spoken a sentence at a time, so the silence
/// happens once per sentence; a notification per sentence is its own defect.
///
/// Two things this deliberately does not promise:
///
/// - **It is spent on the posting, not on the delivery.** It is not spent
///   when there is nobody to post through (see `report_silence`), but nothing
///   is retried once the banner is handed to macOS and does not arrive:
///   notifications switched off, authorization denied, or a dev build, which
///   posts nothing at all because `notifications::running_from_app_bundle` is
///   false. Latching on arrival would mean `notify` reporting back, and it
///   cannot: it is fire-and-forget on its own thread precisely so the first
///   notification of a run can sit on the macOS permission prompt without
///   blocking a turn. A person who switched notifications off has said what
///   they want, and the `warn!` line is still there for the ones who did not.
/// - **It is per run, not per cause.** Fix the System Voice, break it again
///   in the same session, and there is no second banner. That is what "once
///   per run" means rather than an oversight.
static TOLD: AtomicBool = AtomicBool::new(false);

/// Bound at launch. The playback path holds an `AppState` and no `AppHandle`,
/// and a notification needs one.
static APP: OnceLock<AppHandle> = OnceLock::new();

/// Remember the handle the silence will be reported through.
pub fn remember_app(app: &AppHandle) {
    let _ = APP.set(app.clone());
}

/// Whether this silence is the one the person hears about. Pure, so the
/// once-per-run rule is testable without a window or a notification.
fn is_first_silence(told: &AtomicBool) -> bool {
    !told.swap(true, Ordering::SeqCst)
}

/// Tell the person that nothing could speak, once per run.
///
/// Called from the one arm that turns `NO_VOICE` into an `Ok`, so a fourth
/// way to reach the silence is covered by construction.
pub fn report_silence() {
    // The handle is checked *before* the latch, so an unbound handle cannot
    // eat the run's one notice. Today `remember_app` runs before anything can
    // speak, but that is the order of two lines in `lib.rs` rather than a
    // guarantee, and this way the ordering stops mattering. Headless and the
    // test paths never bind one at all, and there the log is the whole signal,
    // at `debug` because it is per sentence.
    let Some(app) = APP.get() else {
        debug!("[TTS] Nothing could speak, and there is no window to say so in");
        return;
    };
    if !is_first_silence(&TOLD) {
        return;
    }
    warn!("[TTS] {NO_VOICE_TITLE}: {NO_VOICE_BODY}");
    // "Tell me when Juno has no voice" is read here, after the latch, so an
    // off switch costs the run its one notice and nothing else. An unreadable
    // store counts as on: the notice is the only signal that she is mute.
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let on = match crate::settings::manager::SettingsManager::new(app.clone()) {
            Ok(manager) => manager
                .get_audio_settings()
                .await
                .map(|audio| audio.no_voice_notice)
                .unwrap_or(true),
            Err(_) => true,
        };
        if !on {
            debug!("[TTS] No-voice notice is switched off; staying quiet");
            return;
        }
        // The body names System Settings > Accessibility > Read & Speak, so the
        // click goes there. Naming a place without being able to take someone
        // there is what LAC-8588 closed.
        notifications::notify_action(
            &app,
            NO_VOICE_TITLE,
            NO_VOICE_BODY,
            notifications::ClickAction::OpenReadAndSpeak,
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_silence_is_reported_once_per_run() {
        let told = AtomicBool::new(false);
        assert!(
            is_first_silence(&told),
            "the first sentence nothing could speak is the one that tells the person"
        );
        assert!(
            !is_first_silence(&told),
            "a notification per sentence is its own defect"
        );
        assert!(!is_first_silence(&told));
    }

    #[test]
    fn the_notice_names_the_setting_and_what_to_change() {
        assert!(
            NO_VOICE_BODY.contains("Read & Speak"),
            "the pane the System Voice is chosen in, by the name it has there"
        );
        assert!(
            NO_VOICE_BODY.contains("Siri"),
            "what the voice has to be for Juno to use it"
        );
        assert!(
            NO_VOICE_BODY.contains("System Settings > Accessibility"),
            "the pane is two levels in and nothing else in Juno names the path"
        );
    }

    /// macOS gives a banner body about two lines. Past that it truncates, and
    /// what truncates is the end, which is why the body is the action and not
    /// the cause. The ceiling is deliberately loose: it catches a paragraph
    /// growing back in here, not a word.
    #[test]
    fn the_notice_fits_in_a_banner() {
        assert!(
            NO_VOICE_BODY.chars().count() <= 100,
            "{} chars is past what a banner shows: {NO_VOICE_BODY}",
            NO_VOICE_BODY.chars().count()
        );
        assert!(
            NO_VOICE_TITLE.chars().count() <= 40,
            "a title that long is cut mid-word: {NO_VOICE_TITLE}"
        );
    }

    /// Both surfaces have to call the pane the same thing. The picker's link
    /// label ("Open Read & Speak") carries the name, so the name is checked
    /// against it rather than typed twice: whichever file is edited, a rename
    /// that reaches only one of them fails here.
    ///
    /// They are not a single constant because they are different sentences on
    /// different surfaces (a link label and an instruction), and the shared
    /// part is one noun. Joining them would need runtime formatting, which
    /// would cost both of them being `const` to save nothing.
    #[test]
    fn the_notice_agrees_with_the_picker() {
        let pane = crate::tts::voices::READ_AND_SPEAK_LINK
            .strip_prefix("Open ")
            .unwrap_or(crate::tts::voices::READ_AND_SPEAK_LINK);
        assert!(
            NO_VOICE_BODY.contains(pane),
            "the picker calls the pane {pane:?}; the notice has to agree: {NO_VOICE_BODY}"
        );
    }

    /// The notice is worth nothing if the arm it hangs off stops calling it,
    /// and that arm cannot be reached from a unit test: `play_rendered` wants
    /// an `AppState`, and the three ways to produce `NO_VOICE` want a Mac with
    /// a non-Siri System Voice. So the wiring is pinned in the source.
    ///
    /// The `expect` is the tripwire: if the arm is renamed or removed this
    /// test fails rather than scanning nothing and passing.
    #[test]
    fn the_no_voice_arm_reports_the_silence() {
        let source = include_str!("mod.rs");
        // The scan reads the FIRST match, so a second one anywhere in the file
        // would silently move the window to the wrong arm. Pin it: a new
        // comparison is a change to this test, not a quiet weakening of it.
        assert_eq!(
            source.matches("result == NO_VOICE").count(),
            1,
            "the scan below reads the first match, so it has to be the only one"
        );
        let (_, after) = source
            .split_once("result == NO_VOICE")
            .expect("play_rendered still has the arm that turns NO_VOICE into an Ok");
        // The window ends at the next arm's own comparison, not at a brace:
        // `} else if` is formatting, and rustfmt is free to move it, which
        // would quietly shorten or lengthen what is scanned.
        let end = after
            .find("\"TTS_COMPLETED\"")
            .expect("the TTS_COMPLETED arm still follows the NO_VOICE one");
        let arm = &after[..end];
        assert!(
            arm.contains("no_voice::report_silence()"),
            "the NO_VOICE arm has to tell the person, not just return Ok: {arm}"
        );
    }
}
