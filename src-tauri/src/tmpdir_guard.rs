//! Repair an inherited `TMPDIR` before anything reads it (LAC-9916).
//!
//! A Juno launched from a scoped shell (an agent run, a QA script) inherits
//! that shell's `TMPDIR` and outlives it. The updater stages its swap under
//! `std::env::temp_dir()`, so a pending update found the directory gone at
//! quit and was lost. macOS also keeps a per-user temp dir that is always
//! valid; fall back to it.

use std::path::{Path, PathBuf};

/// True when `tmpdir` should not be trusted for the life of this process.
fn is_unusable(tmpdir: Option<&str>, exists: impl Fn(&Path) -> bool) -> bool {
    match tmpdir {
        None => true,
        Some(t) if t.trim().is_empty() => true,
        Some(t) => {
            let p = Path::new(t);
            let scoped = p.components().any(|c| {
                c.as_os_str()
                    .to_str()
                    .is_some_and(|s| s.starts_with("paperclip-run-"))
            });
            scoped || !exists(p)
        }
    }
}

/// The replacement to export, or `None` to leave `TMPDIR` alone.
fn replacement(
    tmpdir: Option<&str>,
    exists: impl Fn(&Path) -> bool,
    user_dir: Option<PathBuf>,
) -> Option<PathBuf> {
    if !is_unusable(tmpdir, &exists) {
        return None;
    }
    user_dir.filter(|d| exists(d))
}

#[cfg(target_os = "macos")]
fn darwin_user_temp_dir() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut buf = [0u8; 1024];
    // SAFETY: buf is valid for buf.len() bytes; confstr NUL-terminates within it.
    let n = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_TEMP_DIR,
            buf.as_mut_ptr().cast(),
            buf.len(),
        )
    };
    if n == 0 || n > buf.len() {
        return None;
    }
    let bytes = &buf[..n - 1];
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
}

#[cfg(not(target_os = "macos"))]
fn darwin_user_temp_dir() -> Option<PathBuf> {
    None
}

/// Call first thing in `main`/`run`, before any thread starts: `set_var` is
/// unsound once there are other threads.
pub fn repair() {
    let current = std::env::var("TMPDIR").ok();
    let user_dir = darwin_user_temp_dir();
    let no_fallback = user_dir.is_none();
    match replacement(current.as_deref(), |p| p.is_dir(), user_dir) {
        Some(dir) => {
            // Exception to the "never set_var" rule: this is the first call in
            // `run()`, before any thread exists, so it cannot race a reader.
            // Logging is not up yet, hence eprintln.
            eprintln!("[tmpdir_guard] TMPDIR {current:?} unusable, using {dir:?}");
            std::env::set_var("TMPDIR", &dir);
        }
        None if no_fallback && current.as_deref().map_or(true, |c| !Path::new(c).is_dir()) => {
            eprintln!("[tmpdir_guard] TMPDIR {current:?} unusable, no per-user temp dir");
        }
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user() -> Option<PathBuf> {
        Some(PathBuf::from("/var/folders/ab/T/"))
    }

    #[test]
    fn deleted_scoped_dir_is_replaced() {
        let r = replacement(
            Some("/var/folders/x/T/paperclip-run-lac-9802-1"),
            |p| p == Path::new("/var/folders/ab/T/"),
            user(),
        );
        assert_eq!(r, user());
    }

    #[test]
    fn scoped_dir_replaced_even_if_it_still_exists() {
        let r = replacement(Some("/var/folders/x/T/paperclip-run-a/tmp"), |_| true, user());
        assert_eq!(r, user());
    }

    #[test]
    fn missing_dir_is_replaced() {
        let exists = |p: &Path| p == Path::new("/var/folders/ab/T/");
        assert_eq!(replacement(Some("/nope"), exists, user()), user());
        assert_eq!(replacement(None, |_| true, user()), user());
        assert_eq!(replacement(Some(""), |_| true, user()), user());
    }

    #[test]
    fn healthy_tmpdir_untouched() {
        assert_eq!(replacement(Some("/var/folders/ab/T/"), |_| true, user()), None);
    }

    #[test]
    fn no_replacement_when_user_dir_unavailable() {
        assert_eq!(replacement(Some("/nope"), |_| false, user()), None);
        assert_eq!(replacement(Some("/nope"), |_| true, None), None);
    }
}
