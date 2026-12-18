//! The photo a person pasted, for tools that take an image (LAC-4184).
//!
//! An attachment reaches the model as base64 and is never written to disk, so
//! it has no path the model could pass to `dominant_colors` or `edit_image`.
//! Those tools accept [`ATTACHED`] instead: the newest picture the person
//! attached in this conversation. Reading it from conversation memory means a
//! later text-only turn (a swatch press) still finds the photo, and a new
//! conversation forgets it.

use crate::agent::core::{Message, Role};
use crate::agent::traits::MemoryManager;
use crate::state::AppState;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use tauri::{AppHandle, Manager};

/// The `image` argument that means "the photo they attached".
pub const ATTACHED: &str = "attached";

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
}
