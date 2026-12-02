//! What the log says when Juno dies.
//!
//! Two things, both written for whoever reads `~/Library/Logs/Juno`; nothing is
//! shown to the person.
//!
//! 1. A panic hook puts the message, location and backtrace in the log. A panic
//!    used to reach stdout only, which a Dock launch does not have.
//! 2. A marker file beside the logs holds the last breadcrumb of the running
//!    process. A clean exit empties it. If the next launch finds it filled in,
//!    the run before it ended without quitting, and the log says so.
//!
//! A panic alone is not a death: tool calls and the speech engine catch their own.
//! So the hook only leaves a breadcrumb, and the missing clean exit is what
//! counts.
//!
//! The running process holds an OS lock on the marker. The kernel releases it
//! however the process dies, so a filled-in marker that can be locked belongs to
//! a dead run, and one that cannot belongs to a Juno that is still running.
//!
//! Every failure here is silent: crash records must never be why Juno stops.

use chrono::Local;
use serde::{Deserialize, Serialize};
use std::backtrace::Backtrace;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Mutex, TryLockError};

/// A debug build killed by `tauri dev` on every rebuild must not be reported by
/// the installed app, which shares the log folder.
const MARKER_NAME: &str = if cfg!(debug_assertions) {
    "running-debug.json"
} else {
    "running.json"
};

/// The most of a panic message kept. A message can quote the string that caused it.
const MAX_MESSAGE_CHARS: usize = 500;

/// The running process's marker. `None` before [`start`], after [`clean_exit`],
/// and whenever the marker could not be claimed.
static CURRENT: Mutex<Option<Marker>> = Mutex::new(None);

/// What the marker file holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Record {
    pid: u32,
    version: String,
    started_at: String,
    breadcrumb: String,
    breadcrumb_at: String,
}

/// How the run before this one ended, when it did not quit.
#[derive(Debug, PartialEq)]
enum Unclean {
    Known(Record),
    /// The marker was filled in but cannot be read: death during a write.
    Unreadable,
}

impl Unclean {
    fn describe(&self) -> String {
        match self {
            Self::Known(r) => format!(
                "the previous run ended unexpectedly (version {}, pid {}, started {}). \
                 Last breadcrumb at {}: {}",
                r.version, r.pid, r.started_at, r.breadcrumb_at, r.breadcrumb
            ),
            Self::Unreadable => "the previous run ended unexpectedly. Its last breadcrumb \
                                 could not be read"
                .to_string(),
        }
    }
}

/// A claimed marker file. Dropping it releases the lock.
struct Marker {
    file: File,
    record: Record,
}

impl Marker {
    /// Claim the marker at `path`, returning what the last owner left in it.
    /// `Ok(None)` means another live process owns it.
    fn claim(path: &Path, version: &str) -> io::Result<Option<(Self, Option<Unclean>)>> {
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Ok(None),
            Err(fs::TryLockError::Error(e)) => return Err(e),
        }

        let mut left = Vec::new();
        file.read_to_end(&mut left)?;
        let previous = (!left.is_empty())
            .then(|| serde_json::from_slice(&left).map_or(Unclean::Unreadable, Unclean::Known));

        let now = Local::now().to_rfc3339();
        let mut marker = Self {
            file,
            record: Record {
                pid: std::process::id(),
                version: version.to_string(),
                started_at: now.clone(),
                breadcrumb: "launched".to_string(),
                breadcrumb_at: now,
            },
        };
        marker.save()?;
        Ok(Some((marker, previous)))
    }

    fn leave(&mut self, breadcrumb: &str) -> io::Result<()> {
        self.record.breadcrumb = breadcrumb.to_string();
        self.record.breadcrumb_at = Local::now().to_rfc3339();
        self.save()
    }

    /// Overwrite, then trim. Emptying first would leave a moment where dying
    /// reads as a clean exit. No `fsync`: the kernel keeps a written page when
    /// the process dies, which is the failure this records.
    fn save(&mut self) -> io::Result<()> {
        let bytes = serde_json::to_vec(&self.record)?;
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&bytes)?;
        self.file.set_len(bytes.len() as u64)
    }

    /// Empty the marker. The file stays, so there is only ever one to lock.
    fn clear(self) -> io::Result<()> {
        self.file.set_len(0)
    }
}

/// Mark this run as started, and log it if the previous one never quit.
pub fn start(version: &str) {
    let Some(dir) = crate::file_log::log_dir() else {
        return;
    };
    if let Err(e) = fs::create_dir_all(&dir) {
        tracing::debug!("[Crash] no folder for the run marker: {e}");
        return;
    }
    match Marker::claim(&dir.join(MARKER_NAME), version) {
        Ok(Some((marker, previous))) => {
            *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(marker);
            if let Some(previous) = previous {
                tracing::warn!("[Crash] {}", previous.describe());
            }
        }
        Ok(None) => tracing::debug!("[Crash] another Juno holds the run marker"),
        Err(e) => tracing::debug!("[Crash] could not write the run marker: {e}"),
    }
}

/// Record the latest thing worth knowing if this run dies.
///
/// Never waits: the panic hook calls this, and a thread that panicked while
/// holding the lock would otherwise hang instead of dying.
pub fn breadcrumb(what: &str) {
    let mut current = match CURRENT.try_lock() {
        Ok(guard) => guard,
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Err(TryLockError::WouldBlock) => return,
    };
    if let Some(marker) = current.as_mut() {
        if let Err(e) = marker.leave(what) {
            tracing::debug!("[Crash] could not write a breadcrumb: {e}");
        }
    }
}

/// Juno is quitting as intended. Releases the lock too, so the process a restart
/// spawns can claim the marker while this one is still going.
pub fn clean_exit() {
    let marker = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(Err(e)) = marker.map(Marker::clear) {
        tracing::debug!("[Crash] could not clear the run marker: {e}");
    }
}

fn panic_summary(thread: &str, location: &str, message: &str) -> String {
    let message: String = message.chars().take(MAX_MESSAGE_CHARS).collect();
    format!("panic in thread '{thread}' at {location}: {message}")
}

/// Send every panic to the log, then on to the hook that was there before.
/// Call once, after logging is up.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("(no message)");
        let location = info
            .location()
            .map_or_else(|| "an unknown location".to_string(), ToString::to_string);
        let thread = std::thread::current();
        let summary = panic_summary(thread.name().unwrap_or("unnamed"), &location, message);

        // The marker first: it is the shorter write.
        breadcrumb(&summary);
        tracing::error!("[Crash] {summary}\n{}", Backtrace::force_capture());
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim(path: &Path) -> (Marker, Option<Unclean>) {
        Marker::claim(path, "1.2.3").unwrap().unwrap()
    }

    #[test]
    fn a_started_run_is_marked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("running.json");
        let (marker, previous) = claim(&path);
        assert_eq!(previous, None, "a first launch has nothing to report");
        drop(marker);
        let record: Record = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(record.version, "1.2.3");
        assert_eq!(record.breadcrumb, "launched");
    }

    #[test]
    fn a_clean_exit_clears_the_marker() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("running.json");
        claim(&path).0.clear().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"");
        assert_eq!(claim(&path).1, None);
    }

    #[test]
    fn the_next_launch_finds_a_dead_run_and_its_last_breadcrumb() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("running.json");
        let (mut marker, _) = claim(&path);
        marker
            .leave("a long breadcrumb that the next one is shorter than")
            .unwrap();
        marker.leave("ready").unwrap();
        // Dying releases the lock and leaves the contents.
        drop(marker);

        let (marker, previous) = claim(&path);
        let Some(Unclean::Known(record)) = &previous else {
            panic!("expected the dead run, got {previous:?}");
        };
        assert_eq!(record.breadcrumb, "ready");
        assert!(previous
            .as_ref()
            .is_some_and(|p| p.describe().ends_with(": ready")));

        // Reported once: this run quits cleanly, so the third finds nothing.
        marker.clear().unwrap();
        assert_eq!(claim(&path).1, None);
    }

    #[test]
    fn a_half_written_marker_still_counts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("running.json");
        fs::write(&path, "{\"pid\":4").unwrap();
        assert_eq!(claim(&path).1, Some(Unclean::Unreadable));
    }

    #[test]
    fn a_running_juno_is_neither_reported_nor_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("running.json");
        let (running, _) = claim(&path);
        assert!(Marker::claim(&path, "9.9.9").unwrap().is_none());
        drop(running);
        let Some(Unclean::Known(record)) = claim(&path).1 else {
            panic!("the first run's record should have survived");
        };
        assert_eq!(record.version, "1.2.3");
    }

    #[test]
    fn a_panic_message_is_bounded_on_a_character_boundary() {
        let long = "é".repeat(MAX_MESSAGE_CHARS + 50);
        let summary = panic_summary("main", "src/x.rs:1:2", &long);
        assert!(summary.starts_with("panic in thread 'main' at src/x.rs:1:2: é"));
        assert_eq!(summary.matches('é').count(), MAX_MESSAGE_CHARS);
    }

    /// `restart()` skips `RunEvent::Exit` when called on the main thread, which
    /// would skip exit cleanup and leave the run marker behind, so the next
    /// launch reports a crash. `request_restart()` always delivers the event.
    #[test]
    fn restart_commands_use_request_restart() {
        for (name, src) in [
            ("commands/updates.rs", include_str!("commands/updates.rs")),
            (
                "commands/permissions.rs",
                include_str!("commands/permissions.rs"),
            ),
        ] {
            let production = src.split("#[cfg(test)]").next().unwrap_or(src);
            let code: String = production
                .lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                !code.contains(".restart()") && !code.contains(".restart(\n"),
                "{name} calls restart(), which skips RunEvent::Exit on the main thread; use request_restart()"
            );
            assert!(
                code.contains("request_restart()"),
                "{name} must relaunch through request_restart()"
            );
        }
    }

    /// `strip = true` or `"symbols"` drops function names, and every frame of the
    /// backtrace the panic hook logs then reads `<unknown>`. No other test sees it.
    #[test]
    fn release_profile_keeps_function_names() {
        let manifest = include_str!("../../Cargo.toml");
        let release = manifest
            .split_once("[profile.release]")
            .map(|(_, rest)| rest)
            .expect("workspace Cargo.toml has [profile.release]");
        let release = release.split("\n[").next().unwrap_or(release);
        let strip = release
            .lines()
            .map(|l| l.split('#').next().unwrap_or("").trim())
            .find(|l| l.starts_with("strip"))
            .expect("[profile.release] sets strip explicitly");
        let value = strip.split_once('=').map(|(_, v)| v.trim()).unwrap_or("");
        assert!(
            value != "true" && value != "\"symbols\"",
            "[profile.release] strip = {value} drops function names from panic backtraces; use \"debuginfo\""
        );
    }
}
