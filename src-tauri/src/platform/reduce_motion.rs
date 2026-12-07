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
//!
//! A change made in System Settings while Juno runs reaches the cache through
//! [`watch`]: AppKit posts `NSWorkspaceAccessibilityDisplayOptionsDidChange`
//! on the workspace's notification center, the observer is told to run on the
//! main queue, and it re-reads there. Nothing off the main thread ever touches
//! `NSWorkspace`, and nothing waits on the main thread to make a read safe
//! (a `dispatch_sync` there deadlocks when the main thread is waiting on the
//! caller). The atomic stays the only state.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

const UNRESOLVED: u8 = 0;
const NOT_REDUCED: u8 = 1;
const REDUCED: u8 = 2;

static CACHED: AtomicU8 = AtomicU8::new(UNRESOLVED);

/// Set once the change observer is registered. A block observer retains its
/// block, so a second registration would leak one and run the read twice.
static WATCHING: AtomicBool = AtomicBool::new(false);

/// Write a read into the cache. The one place [`CACHED`] is set from a real
/// answer, shared by the launch read, a main-thread call and the observer.
fn record(reduced: bool) {
    CACHED.store(
        if reduced { REDUCED } else { NOT_REDUCED },
        Ordering::Relaxed,
    );
}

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
        record(reduced);
        tracing::debug!("[ReduceMotion] Reduce motion is {}", reduced);
    }
}

/// Keep the cache current for the rest of the session. **Main thread only**;
/// called once from `apply_macos_setup`, right after [`prime`]. The observer
/// is delivered on the main queue and calls [`prime`], so a person who turns
/// Reduce Motion on or off in System Settings changes the next reveal without
/// relaunching. A second call, or one off the main thread, does nothing.
pub fn watch() {
    #[cfg(target_os = "macos")]
    {
        if !native::is_main_thread() {
            tracing::warn!("[ReduceMotion] watch called off the main thread; ignoring");
            return;
        }
        if WATCHING.swap(true, Ordering::Relaxed) {
            return;
        }
        if !native::observe_changes(|| {
            prime();
            tracing::info!(
                "[ReduceMotion] Reduce motion changed; now {}",
                CACHED.load(Ordering::Relaxed) == REDUCED
            );
        }) {
            // Let a later call try again; the launch read still stands.
            WATCHING.store(false, Ordering::Relaxed);
            tracing::warn!("[ReduceMotion] Could not watch for changes");
        }
    }
}

/// Has the person asked for less movement?
///
/// Off the main thread (the launch reveal and every other reveal run on a
/// spawned task) this is the cache: read at launch by [`prime`], and kept
/// current for the rest of the session by the observer [`watch`] registers,
/// so a change made in System Settings mid-session is seen here. On the main
/// thread it reads the preference directly and refreshes the cache.
///
/// False when nothing has resolved it, which is the behaviour Juno always had.
pub fn reduce_motion() -> bool {
    #[cfg(target_os = "macos")]
    {
        if native::is_main_thread() {
            let reduced = native::read();
            record(reduced);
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
    use cocoa::base::{id, nil, BOOL, NO};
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

    #[link(name = "AppKit", kind = "framework")]
    extern "C" {
        // AppKit's own constant, so the name cannot be misspelt.
        static NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification: id;
    }

    /// Run `on_change` on the main queue whenever the accessibility display
    /// options change. Main thread only. False if AppKit gave nothing back.
    ///
    /// The observer token is retained and never released, and the block is
    /// copied and forgotten: both live for the process, which is the lifetime
    /// the registration is meant to have.
    pub fn observe_changes(on_change: fn()) -> bool {
        use block::ConcreteBlock;
        use std::ffi::c_void;

        let block = ConcreteBlock::new(move |_note: id| on_change()).copy();
        // SAFETY: main thread (checked by the caller). `queue: mainQueue`
        // means AppKit delivers on the main thread whichever thread posts,
        // which is what makes the `NSWorkspace` read in `on_change` safe.
        let registered = unsafe {
            let workspace: id = msg_send![class!(NSWorkspace), sharedWorkspace];
            if workspace.is_null() {
                return false;
            }
            let center: id = msg_send![workspace, notificationCenter];
            let main_queue: id = msg_send![class!(NSOperationQueue), mainQueue];
            if center.is_null() || main_queue.is_null() {
                return false;
            }
            let observer: id = msg_send![
                center,
                addObserverForName: NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification
                object: nil
                queue: main_queue
                usingBlock: &*block as *const _ as *const c_void
            ];
            if observer.is_null() {
                false
            } else {
                // Held for the process lifetime.
                let _: id = msg_send![observer, retain];
                true
            }
        };
        std::mem::forget(block);
        registered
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

        // The observer's refresh is `prime`, which reads `NSWorkspace`, so it
        // cannot run here: this harness is off the main thread, and a read
        // from here would trap the process. What it writes goes through
        // `record`, and that is tested in both directions: a change made
        // mid-session turns the smoke off, and turning it back off restores it.
        record(true);
        assert!(reduce_motion());
        record(false);
        assert!(!reduce_motion());

        // Watching off the main thread registers nothing and does not claim
        // the one registration, so the main-thread call from setup still can.
        WATCHING.store(false, Ordering::Relaxed);
        watch();
        assert!(!WATCHING.load(Ordering::Relaxed));

        CACHED.store(UNRESOLVED, Ordering::Relaxed);
    }
}
