//! # Reduce Motion
//!
//! Whether the person has asked macOS for less movement (System Settings >
//! Accessibility > Display > Reduce motion). Juno reads it in one place and
//! only the launch reveal asks today: the smoke is skipped when Reduce Motion
//! is on, whatever the "Animate her arrival" switch says, because the system
//! preference is the person saying it about every app at once.
//!
//! The answer is **cached, resolved on the main thread**, which is the pattern
//! the backend guide prescribes for an AppKit read: `NSWorkspace` is primed
//! from `apply_macos_setup` and every later caller reads an atomic. The reveal
//! runs on a spawned task, so it is never on the main thread, and a framework
//! call from the wrong queue is a `SIGTRAP` with no log line rather than an
//! error anyone can handle. Caching also means the launch reveal reads the
//! value the launch was started with.
//!
//! Unresolved degrades to "not reduced", which keeps the behaviour every
//! install had before there was a check. The switch still works in that case;
//! only the system preference's override is lost.

use std::sync::atomic::{AtomicU8, Ordering};

const UNRESOLVED: u8 = 0;
const NOT_REDUCED: u8 = 1;
const REDUCED: u8 = 2;

static CACHED: AtomicU8 = AtomicU8::new(UNRESOLVED);

/// Read the system preference and remember it. **Main thread only**; called
/// from `apply_macos_setup`. Calling it off the main thread does nothing but
/// warn, so the cache keeps whatever it had.
pub fn prime() {
    #[cfg(target_os = "macos")]
    {
        if !native::is_main_thread() {
            tracing::warn!("[ReduceMotion] prime called off the main thread; ignoring");
            return;
        }
        let reduced = native::read();
        CACHED.store(
            if reduced { REDUCED } else { NOT_REDUCED },
            Ordering::Relaxed,
        );
        tracing::debug!("[ReduceMotion] Reduce motion is {}", reduced);
    }
}

/// Has the person asked for less movement?
///
/// **In practice this is the value read at launch.** The only caller today is
/// the launch reveal, which runs on a spawned task, so it takes the cached
/// branch every time; a change made mid-session is not seen here. The
/// main-thread branch below refreshes the cache for a caller that does run
/// there, which is the shape LAC-10068 needs and the pattern the backend
/// guide prescribes — it is not a claim that this function is live-updating.
///
/// False when nothing has resolved it, which is the behaviour Juno always had.
pub fn reduce_motion() -> bool {
    #[cfg(target_os = "macos")]
    {
        if native::is_main_thread() {
            let reduced = native::read();
            CACHED.store(
                if reduced { REDUCED } else { NOT_REDUCED },
                Ordering::Relaxed,
            );
            return reduced;
        }
    }
    // `==`, not `matches!`: a bare path in a pattern is a constant comparison
    // only while a constant of that name is in scope. Rename `REDUCED` and the
    // pattern form becomes an irrefutable binding that matches everything, so
    // this would answer "reduced" for everyone. `==` cannot do that.
    CACHED.load(Ordering::Relaxed) == REDUCED
}

/// `NSWorkspace`'s accessibility display options, and the thread check that
/// decides whether it is safe to ask.
#[cfg(target_os = "macos")]
mod native {
    use cocoa::base::{id, BOOL, NO};
    use objc::{class, msg_send, sel, sel_impl};

    /// `[NSThread isMainThread]`. `dispatch::Queue::main().is_current()` does
    /// not exist in our bindings (see the backend guide).
    pub fn is_main_thread() -> bool {
        unsafe {
            let is_main: BOOL = msg_send![class!(NSThread), isMainThread];
            is_main != NO
        }
    }

    /// `[[NSWorkspace sharedWorkspace] accessibilityDisplayShouldReduceMotion]`.
    pub fn read() -> bool {
        unsafe {
            let workspace: id = msg_send![class!(NSWorkspace), sharedWorkspace];
            if workspace.is_null() {
                return false;
            }
            let reduced: BOOL = msg_send![workspace, accessibilityDisplayShouldReduceMotion];
            reduced != NO
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test, because [`CACHED`] is process-wide and Rust runs tests in
    /// parallel threads: separate tests would race on it and flake.
    ///
    /// Rust's harness runs every test on a spawned thread, so all of this is
    /// the off-main path, which is the one the reveal takes.
    #[test]
    fn off_main_reads_the_cache_and_degrades_to_not_reduced() {
        // Nothing resolved: the answer Juno always gave, not a trap.
        CACHED.store(UNRESOLVED, Ordering::Relaxed);
        assert!(!reduce_motion());

        // A resolved answer is what later callers read.
        CACHED.store(REDUCED, Ordering::Relaxed);
        assert!(reduce_motion());
        CACHED.store(NOT_REDUCED, Ordering::Relaxed);
        assert!(!reduce_motion());

        // Priming off the main thread warns and leaves the cache alone, so a
        // stray call cannot throw away what the main thread resolved.
        CACHED.store(REDUCED, Ordering::Relaxed);
        prime();
        assert_eq!(CACHED.load(Ordering::Relaxed), REDUCED);

        CACHED.store(UNRESOLVED, Ordering::Relaxed);
    }
}
