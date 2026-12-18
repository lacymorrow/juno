//! Pictures attached to a message, for the providers that have to decide
//! whether they can send them (Gemini and Codex).

use crate::agent::core::{Message, Role};

/// The pictures on the newest user message: what this turn attached.
pub(super) fn latest_user_images(messages: &[Message]) -> &[String] {
    messages
        .iter()
        .rev()
        .find(|m| m.role == Role::User)
        .and_then(|m| m.images.as_deref())
        .unwrap_or_default()
}

/// The media type and base64 payload of `url`, if it is a picture of one of
/// the `accepted` types.
pub(super) fn readable(url: &str, accepted: &[&str]) -> Option<(String, String)> {
    super::anthropic::parse_data_url(url)
        .filter(|(media_type, _)| accepted.contains(&media_type.as_str()))
}

/// What the person is told when a picture is in a format the provider cannot
/// read. Sent as the reply itself: an error would reach them as Juno's one
/// generic failure line.
pub(super) fn unreadable_reply(provider: &str, formats: &str) -> String {
    format!(
        "I couldn't send that picture to {provider}, so I haven't seen it. \
         {provider} reads {formats} pictures. Attach it in one of those formats and ask again."
    )
}
