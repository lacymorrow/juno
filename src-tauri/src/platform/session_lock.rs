//! # A locked screen is not a missing permission
//!
//! Behind the lock screen macOS answers `AXIsProcessTrusted` with "no" and hides
//! other apps' windows, so a Juno that asks the OS about Accessibility or Screen
//! Recording at that moment reads a grant that is still there as gone, and puts
//! up a card (or opens System Settings) for nothing.
//!
//! The session dictionary carries `CGSSessionScreenIsLocked`. It is read fresh
//! on every question, because a cached answer is wrong the moment the person
//! locks or unlocks. When it says locked, the agent is told to try again once
//! the screen is unlocked and nothing is shown. When the session comes back
//! (`com.apple.screenIsUnlocked`) the permission state is read again, from the
//! notification and not from a timer.
//!
//! The idea and the key come from Orca's `SessionLockProbe.swift` (MIT, see
//! THIRD_PARTY_NOTICES.md); this is a Rust re-implementation.

#[cfg(target_os = "macos")]
use tauri::AppHandle;

/// What the agent is told while the screen is locked.
pub const LOCKED_MESSAGE: &str = "The screen is locked. Try again once it is unlocked.";

/// What a permission read means once the lock screen is taken into account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The permission is there.
    Granted,
    /// The screen is locked, so the OS answer says nothing. Wait; do not ask.
    Locked,
    /// Unlocked and still not trusted: this one is a real missing permission.
    Missing,
}

/// The one decision. A locked session outranks the permission answer in both
/// directions, because behind the lock a "no" is not evidence.
pub fn decide(locked: bool, granted: bool) -> Verdict {
    if locked {
        Verdict::Locked
    } else if granted {
        Verdict::Granted
    } else {
        Verdict::Missing
    }
}

/// Whether the login session's screen is locked right now. Fresh on every call.
/// Anything unreadable counts as unlocked, so a failed probe can never hide a
/// real missing permission.
#[cfg(target_os = "macos")]
pub fn is_locked() -> bool {
    use cocoa::base::{id, nil};
    use cocoa::foundation::NSString;
    use objc::{msg_send, sel, sel_impl};
    use std::ffi::c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGSessionCopyCurrentDictionary() -> id;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: *const c_void);
    }

    // SAFETY: the dictionary is a +1 CFDictionary (toll-free NSDictionary) that
    // is released below; the key string is ours and released after use. Only
    // `objectForKey:` and `boolValue` are sent, both safe on nil.
    unsafe {
        let dict = CGSessionCopyCurrentDictionary();
        if dict == nil {
            return false;
        }
        let key = NSString::alloc(nil).init_str("CGSSessionScreenIsLocked");
        let value: id = msg_send![dict, objectForKey: key];
        let locked = if value == nil {
            false
        } else {
            let flag: objc::runtime::BOOL = msg_send![value, boolValue];
            flag != objc::runtime::NO
        };
        let _: () = msg_send![key, release];
        CFRelease(dict as *const c_void);
        locked
    }
}

#[cfg(not(target_os = "macos"))]
pub fn is_locked() -> bool {
    false
}

/// The session came back: forget what was read behind the lock and what was
/// asked on the strength of it.
#[cfg(target_os = "macos")]
fn on_unlocked() {
    tracing::info!("[SessionLock] Screen unlocked; permission state will be read again");
    crate::commands::permissions::invalidate_permissions_cache();
    crate::permission_gate::forget_standing_ask();
}

/// Start listening for the screen unlocking. Once, from setup.
#[cfg(target_os = "macos")]
pub fn watch(app: &AppHandle) {
    use block::ConcreteBlock;
    use cocoa::base::{id, nil};
    use cocoa::foundation::NSString;
    use objc::{class, msg_send, sel, sel_impl};
    use std::ffi::c_void;

    let dispatched = app.run_on_main_thread(move || {
        let block = ConcreteBlock::new(move |_note: id| on_unlocked()).copy();
        // SAFETY: main thread. The center copies the block and keeps the
        // observer for the life of the app; ours is never removed.
        unsafe {
            let center: id = msg_send![class!(NSDistributedNotificationCenter), defaultCenter];
            let name = NSString::alloc(nil).init_str("com.apple.screenIsUnlocked");
            let _observer: id = msg_send![
                center,
                addObserverForName: name
                object: nil
                queue: nil
                usingBlock: &*block as *const _ as *const c_void
            ];
        }
        std::mem::forget(block);
    });
    if let Err(e) = dispatched {
        tracing::warn!("[SessionLock] Could not start watching for unlock: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::{decide, Verdict};

    #[test]
    fn locked_is_never_a_missing_permission() {
        // Behind the lock screen the OS says "not trusted" for a grant that
        // is still there, and "trusted" is not to be believed either.
        assert_eq!(decide(true, false), Verdict::Locked);
        assert_eq!(decide(true, true), Verdict::Locked);
    }

    #[test]
    fn unlocked_without_trust_is_missing() {
        assert_eq!(decide(false, false), Verdict::Missing);
    }

    #[test]
    fn unlocked_with_trust_is_granted() {
        assert_eq!(decide(false, true), Verdict::Granted);
    }
}
