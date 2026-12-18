//! Why did the microphone not answer? (LAC-9434)
//!
//! A preflight timeout has more than one cause, and they call for opposite
//! actions. The probe used to say it was "almost always" a missing permission
//! and to tick a box for the responsible process. Measured on 2026-12-01 that
//! was wrong: the grant was already recorded as allowed, and acting on the
//! advice meant widening microphone access for nothing. So the probe asks macOS
//! for the verdict and says only what that verdict and the device state support.

use std::ffi::{c_char, c_void};

/// What macOS has recorded about microphone access for this process, resolved
/// against its TCC responsible process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicAccess {
    NotDetermined,
    Restricted,
    Denied,
    Allowed,
    Unknown(isize),
}

impl MicAccess {
    /// `AVAuthorizationStatus` raw values.
    fn from_raw(raw: isize) -> Self {
        match raw {
            0 => Self::NotDetermined,
            1 => Self::Restricted,
            2 => Self::Denied,
            3 => Self::Allowed,
            other => Self::Unknown(other),
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::NotDetermined => "no recorded decision".to_string(),
            Self::Restricted => "restricted by policy".to_string(),
            Self::Denied => "denied".to_string(),
            Self::Allowed => "allowed".to_string(),
            Self::Unknown(raw) => format!("unrecognised status {raw}"),
        }
    }
}

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
}

#[link(name = "AVFoundation", kind = "framework")]
extern "C" {
    static AVMediaTypeAudio: *const c_void;
}

/// `+[AVCaptureDevice authorizationStatusForMediaType:]`. Reading the status
/// never raises a prompt and never opens the device.
pub fn status() -> Result<MicAccess, String> {
    type StatusFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void) -> isize;
    // SAFETY: both names are NUL-terminated literals, the class is checked for
    // null, and `objc_msgSend` is called through the exact signature of the
    // method: (Class, SEL, NSString *) -> NSInteger.
    unsafe {
        let class = objc_getClass(c"AVCaptureDevice".as_ptr());
        if class.is_null() {
            return Err("AVCaptureDevice is not available".to_string());
        }
        let selector = sel_registerName(c"authorizationStatusForMediaType:".as_ptr());
        let send = std::mem::transmute::<unsafe extern "C" fn(), StatusFn>(objc_msgSend);
        Ok(MicAccess::from_raw(send(class, selector, AVMediaTypeAudio)))
    }
}

/// How to see which identity macOS judged, and what it answered.
const LOG_COMMAND: &str = r#"    log show --last 5m --info --debug --predicate 'process == "tccd" OR process == "coreaudiod"' \
      --style compact | grep -E 'TCCAccessRequest|AUTHREQ_(ATTRIBUTION|PROMPTING|RESULT)'"#;

/// The explanation printed under a preflight timeout.
///
/// `running` is `kAudioDevicePropertyDeviceIsRunningSomewhere` for the default
/// input, or `None` if it could not be read.
pub fn unreachable_note(access: Option<MicAccess>, running: Option<bool>) -> String {
    let cause = match access {
        Some(MicAccess::Allowed) => {
            "Microphone access is ALLOWED, so this is not a missing permission and there is\n\
             nothing to tick in System Settings. CoreAudio did not finish setting up the\n\
             input stream."
        }
        Some(MicAccess::NotDetermined) => {
            "There is NO RECORDED DECISION for this process's responsible process. macOS\n\
             raises a prompt in that case, and coreaudiod stops answering until somebody\n\
             answers it. The identity asking is often NOT this binary: launched from an\n\
             agent or a daemon it is the parent that spawned the session, so allowing it is\n\
             a security decision for whoever owns the machine."
        }
        Some(MicAccess::Denied) => {
            "Microphone access is DENIED for this process's responsible process. Changing\n\
             that is a security decision for whoever owns the machine."
        }
        Some(MicAccess::Restricted) => {
            "Microphone access is RESTRICTED by a policy on this Mac (parental controls or\n\
             device management). This process cannot change it."
        }
        Some(MicAccess::Unknown(_)) | None => {
            "The permission status could not be established, so neither permission nor\n\
             CoreAudio is ruled out."
        }
    };
    let device = match running {
        Some(true) => {
            "The default input is RUNNING for some client on this Mac, possibly this probe's\n\
             own stalled attempt. Compare with the value in the header, read before any\n\
             stream was opened."
        }
        Some(false) => {
            "The default input is NOT running for any client, so the stall is not another\n\
             app recording from it. A client holding a stopped stream does not show here."
        }
        None => "Whether another client is running the default input could not be read.",
    };
    format!(
        "{cause}\n\n{device}\n\nTo see what macOS was asked and what it answered:\n\n\
         {LOG_COMMAND}\n\nThe control row needs no microphone grant:\n\n    \
         audio-start-probe --only output-baseline\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bug: an allowed grant was reported as "almost always TCC", with
    /// instructions to tick Microphone for the responsible process.
    #[test]
    fn allowed_access_never_sends_the_reader_to_grant_it() {
        let note = unreachable_note(Some(MicAccess::Allowed), Some(false));
        assert!(note.contains("ALLOWED"));
        assert!(note.contains("not a missing permission"));
        assert!(!note.contains("almost always"));
        assert!(!note.contains("security decision"));
    }

    #[test]
    fn no_recorded_decision_is_named_as_its_own_case() {
        let note = unreachable_note(Some(MicAccess::NotDetermined), Some(false));
        assert!(note.contains("NO RECORDED DECISION"));
        assert!(note.contains("security decision"));
        assert!(!note.contains("ALLOWED"));
    }

    #[test]
    fn an_unreadable_status_rules_nothing_out() {
        for access in [None, Some(MicAccess::Unknown(9))] {
            let note = unreachable_note(access, None);
            assert!(note.contains("neither permission nor"));
            assert!(note.contains("could not be read"));
        }
    }

    #[test]
    fn device_state_is_reported_as_read() {
        let busy = unreachable_note(Some(MicAccess::Allowed), Some(true));
        assert!(busy.contains("is RUNNING for some client"));
        let idle = unreachable_note(Some(MicAccess::Allowed), Some(false));
        assert!(idle.contains("is NOT running for any client"));
    }

    #[test]
    fn raw_values_match_avauthorizationstatus() {
        assert_eq!(MicAccess::from_raw(0), MicAccess::NotDetermined);
        assert_eq!(MicAccess::from_raw(1), MicAccess::Restricted);
        assert_eq!(MicAccess::from_raw(2), MicAccess::Denied);
        assert_eq!(MicAccess::from_raw(3), MicAccess::Allowed);
        assert_eq!(MicAccess::from_raw(4), MicAccess::Unknown(4));
    }
}
