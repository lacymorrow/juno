// Juno patch. Std only on purpose: Juno's own test suite compiles this file
// directly (`src-tauri/src/drafts.rs`, `#[path]`), because this crate is
// excluded from the workspace and its tests never run in CI.

use std::fs;
use std::path::Path;

/// Temp file counter shared by both writers below, so two saves in flight can
/// never pick the same temp name.
static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Juno patch: replace `path` so that it holds either its old bytes or `bytes`,
/// never a mix and never a truncated file.
///
/// Write a temp file next to it, fsync the temp file, rename it over the
/// original (atomic on one filesystem) and fsync the folder so the rename
/// itself survives a power cut. The temp file is removed on any failure.
/// Kept identical to `atomic_write` in Juno's `src-tauri/src/settings/persist.rs`,
/// which is where it is tested.
pub fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::sync::atomic::Ordering;

    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = dir.join(format!(
        ".{}.{}-{}.tmp",
        name,
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));

    let result = replace_with_temp(&tmp, path, dir, bytes);
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn replace_with_temp(tmp: &Path, path: &Path, dir: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(tmp, path)?;
    if let Ok(dir) = fs::File::open(dir) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Juno patch: [`write_atomically`] without the two flushes to disk.
///
/// Same temp file and rename, so the file is still the old bytes or the new
/// ones, never a mix. What is skipped is the wait for the disk: a full flush
/// costs about 40 ms on an Intel Mac, twice per save. Without it the bytes are
/// already with the kernel when this returns, so they survive the app being
/// killed or crashing; only a power cut or kernel panic before the OS writes
/// them out can lose them (the file may then be empty). For data typed one key
/// at a time and flushed with [`Store::save`] on quit.
pub fn write_atomically_unsynced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::sync::atomic::Ordering;

    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = dir.join(format!(
        ".{}.{}-{}.tmp",
        name,
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let result = write_then_rename(&tmp, path, bytes);
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn write_then_rename(tmp: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(tmp)?;
    file.write_all(bytes)?;
    drop(file);
    fs::rename(tmp, path)
}
