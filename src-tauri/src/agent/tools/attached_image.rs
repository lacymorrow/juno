//! Where an image tool gets its bytes: the photo a person pasted, or a file
//! on disk (LAC-4184, LAC-10299). The `image` argument comes from the model,
//! so every tool reads it through [`read_source`] and no other way.
//!
//! An attachment reaches the model as base64 and is never written to disk, so
//! it has no path the model could pass to `dominant_colors` or `edit_image`.
//! Those tools accept [`ATTACHED`] instead: the newest picture the person
//! attached in this conversation. Reading it from conversation memory means a
//! later text-only turn (a swatch press) still finds the photo, and a new
//! conversation forgets it.

use crate::agent::core::{Message, Role};
use crate::agent::tools::path_security::{canonicalize_lenient, sensitive_path_reason};
use crate::agent::traits::MemoryManager;
use crate::state::AppState;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

/// The `image` argument that means "the photo they attached".
pub const ATTACHED: &str = "attached";

/// Generous for any photo, small enough to hold in memory.
const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;

/// Decode the newest image the person attached, if there is one.
pub fn latest_attached(messages: &[Message]) -> Result<Vec<u8>, String> {
    let url = messages
        .iter()
        .rev()
        .filter(|message| matches!(message.role, Role::User))
        .find_map(|message| message.images.as_ref()?.last())
        .ok_or_else(|| {
            "no photo is attached in this conversation; ask them to paste it".to_string()
        })?;
    let data = url
        .strip_prefix("data:image/")
        .and_then(|rest| rest.split_once(";base64,"))
        .map(|(_, data)| data)
        .ok_or_else(|| "the attached item is not a base64 image".to_string())?;
    B64.decode(data)
        .map_err(|e| format!("decode attached image: {e}"))
}

/// [`latest_attached`] over the live conversation.
pub async fn read_attached(app: &AppHandle) -> Result<Vec<u8>, String> {
    let memory = app.state::<AppState>().get_memory_manager().await;
    let messages = memory
        .lock()
        .await
        .get_messages()
        .await
        .map_err(|e| format!("read conversation: {e}"))?;
    latest_attached(&messages)
}

/// The bytes behind a tool's `image` argument.
pub async fn read_source(app: &AppHandle, image_arg: &str) -> Result<Vec<u8>, String> {
    if image_arg == ATTACHED {
        read_attached(app).await
    } else {
        read_image_file(image_arg).await
    }
}

fn expand_tilde(input: &str) -> PathBuf {
    match (input.strip_prefix("~/"), dirs::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ if input == "~" => dirs::home_dir().unwrap_or_else(|| PathBuf::from(input)),
        _ => PathBuf::from(input),
    }
}

/// Read an image from disk, refusing anything a photo would never be.
///
/// No error here names the path or the file: tool errors are written to the
/// log.
async fn read_image_file(image_arg: &str) -> Result<Vec<u8>, String> {
    let written = expand_tilde(image_arg);
    let path = canonicalize_lenient(&written);
    // The deny list every file tool uses, on the path as written (a link
    // *named* like a key) and as resolved (a link *to* one).
    let denied = |p: &Path| sensitive_path_reason(p).is_some();
    if denied(&written) || denied(&path) {
        return Err("refusing to read that image: it is a credential or key file".to_string());
    }
    let meta = tokio::fs::metadata(&path)
        .await
        .map_err(|e| format!("read image: {e}"))?;
    // A device or FIFO reports length 0 and then reads forever.
    if !meta.is_file() {
        return Err("the image path is not a regular file".to_string());
    }
    let size = meta.len();
    if size > MAX_FILE_BYTES {
        return Err(format!(
            "image is {size} bytes, over the {MAX_FILE_BYTES} byte limit"
        ));
    }
    // `take` also bounds a file that grew between the check and the read.
    let mut bytes = Vec::new();
    {
        use tokio::io::AsyncReadExt as _;
        tokio::fs::File::open(&path)
            .await
            .map_err(|e| format!("read image: {e}"))?
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|e| format!("read image: {e}"))?;
    }
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(format!("image is over the {MAX_FILE_BYTES} byte limit"));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(role: Role, images: Option<Vec<&str>>) -> Message {
        Message {
            role,
            content: String::new(),
            tool_calls: None,
            tool_call_id: None,
            name: None,
            images: images.map(|list| list.into_iter().map(str::to_string).collect()),
            success: None,
            stopped: None,
        }
    }

    #[test]
    fn a_later_text_only_turn_still_finds_the_photo() {
        let messages = [
            message(Role::User, Some(vec!["data:image/png;base64,AQID"])),
            message(Role::Assistant, None),
            message(Role::User, None),
        ];
        assert_eq!(latest_attached(&messages), Ok(vec![1, 2, 3]));
    }

    #[test]
    fn the_newest_photo_wins() {
        let messages = [
            message(Role::User, Some(vec!["data:image/png;base64,AQID"])),
            message(
                Role::User,
                Some(vec![
                    "data:image/png;base64,BAUG",
                    "data:image/jpeg;base64,BwgJ",
                ]),
            ),
        ];
        assert_eq!(latest_attached(&messages), Ok(vec![7, 8, 9]));
    }

    #[test]
    fn no_photo_and_a_non_image_are_errors() {
        assert!(latest_attached(&[message(Role::User, None)]).is_err());
        let text = [message(
            Role::User,
            Some(vec!["data:text/plain;base64,AQID"]),
        )];
        assert!(latest_attached(&text).is_err());
    }

    async fn read(path: &Path) -> Result<Vec<u8>, String> {
        read_image_file(&path.to_string_lossy()).await
    }

    fn assert_refused_without_naming_it(result: Result<Vec<u8>, String>, name: &str) {
        let error = result.expect_err("must be refused");
        assert!(error.contains("credential or key file"), "{error}");
        assert!(!error.contains(name), "{error}");
    }

    #[tokio::test]
    async fn an_ordinary_file_is_read() {
        let dir = tempfile::tempdir().expect("tempdir");
        let photo = dir.path().join("room.png");
        std::fs::write(&photo, b"pixels").expect("write");
        assert_eq!(read(&photo).await, Ok(b"pixels".to_vec()));
    }

    #[tokio::test]
    async fn a_credential_file_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in [".env", "id_ed25519", "server.pem"] {
            let file = dir.path().join(name);
            std::fs::write(&file, b"secret").expect("write");
            assert_refused_without_naming_it(read(&file).await, name);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_link_to_or_named_like_a_credential_file_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let secret = dir.path().join(".netrc");
        let plain = dir.path().join("plain.txt");
        std::fs::write(&secret, b"secret").expect("write");
        std::fs::write(&plain, b"text").expect("write");

        let to_secret = dir.path().join("holiday.png");
        std::os::unix::fs::symlink(&secret, &to_secret).expect("link");
        assert_refused_without_naming_it(read(&to_secret).await, "holiday");

        let named_like_one = dir.path().join("id_rsa");
        std::os::unix::fs::symlink(&plain, &named_like_one).expect("link");
        assert_refused_without_naming_it(read(&named_like_one).await, "id_rsa");
    }

    #[tokio::test]
    async fn a_directory_and_a_missing_file_fail_without_naming_the_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        for path in [dir.path().to_path_buf(), dir.path().join("gone.png")] {
            let error = read(&path).await.expect_err("not readable");
            assert!(!error.contains(&*dir.path().to_string_lossy()), "{error}");
        }
    }
}
