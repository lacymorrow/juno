//! Claude declining a turn because it read as a request for its reasoning.
//!
//! The API names this refusal `reasoning_extraction`. The Claude CLI prints it
//! as a long "API Error: ... safeguards flagged this message" text, which used
//! to land in the chat as if it were the answer. It also warns that a flagged
//! session can keep getting flagged, so the CLI session is forgotten rather
//! than resumed (`claude_cli::settle_failed_session`).
//!
//! A provider reads the flag from the structured fields, never from the prose,
//! and ends the turn in `AgentError::ReasoningFlagged`. `anthropic.rs` answers
//! with one plain line and a "Start new chat" button ([`reply`]). Nothing here
//! sends the message again on its own.

use serde_json::Value;

use crate::agent::local_intents::Reply;

const CATEGORY: &str = "reasoning_extraction";

macro_rules! flagged_line {
    () => {
        "Claude mistook that for a request to see its private reasoning, so it didn't answer. Start a new chat and ask again."
    };
}

/// What the person hears, and the words of [`DISPLAY`].
pub const LINE: &str = flagged_line!();

/// What the person reads: the line, and the way to carry on. A provider that
/// already opened a bubble closes it on this, so one event is one message.
pub const DISPLAY: &str = concat!(
    flagged_line!(),
    "\n\n<NewChatButton label=\"Start new chat\" primary />"
);

/// Whether a refusal's `stop_details` names this category.
pub fn in_stop_details(details: Option<&Value>) -> bool {
    details
        .and_then(|d| d.get("category"))
        .and_then(Value::as_str)
        == Some(CATEGORY)
}

/// Whether a Claude CLI frame is its final word that the turn was flagged: the
/// synthetic `assistant` message it writes in place of an answer.
///
/// The raw `stream_event` that reports the same refusal is not enough. The CLI
/// tries once more after the first one, and that attempt can succeed.
pub fn in_cli_frame(frame: &Value) -> bool {
    frame.get("type").and_then(Value::as_str) == Some("assistant")
        && frame.get("error").is_some_and(|e| !e.is_null())
        && frame
            .pointer("/message/stop_reason")
            .and_then(Value::as_str)
            == Some("refusal")
        && in_stop_details(frame.pointer("/message/stop_details"))
}

/// The whole reply, for a turn that opened no bubble of its own.
pub fn reply() -> Reply {
    Reply::card(DISPLAY.to_string(), LINE)
}

/// The frame as Claude CLI 2.1.358 sends it, ids removed.
#[cfg(test)]
pub(crate) fn flagged_frame() -> Value {
    serde_json::json!({
        "type": "assistant",
        "error": "invalid_request",
        "is_api_error_message": true,
        "message": {
            "id": "m-flagged",
            "model": "<synthetic>",
            "role": "assistant",
            "stop_reason": "refusal",
            "stop_details": { "type": "refusal", "category": "reasoning_extraction" },
            "content": [{ "type": "text", "text": "API Error: Opus 5.6's safeguards flagged this message." }]
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_cli_frame_is_read_from_its_fields() {
        assert!(in_cli_frame(&flagged_frame()));
    }

    #[test]
    fn other_refusals_and_answers_are_not_this() {
        let mut other = flagged_frame();
        other["message"]["stop_details"]["category"] = json!("cyber");
        assert!(!in_cli_frame(&other));

        // An answer that talks about the error is still an answer.
        assert!(!in_cli_frame(&json!({
            "type": "assistant",
            "message": {
                "stop_reason": "end_turn",
                "content": [{ "type": "text", "text": "Details: `[reasoning_extraction]`" }]
            }
        })));
    }

    #[test]
    fn the_first_refusal_on_the_stream_is_not_final() {
        assert!(!in_cli_frame(&json!({
            "type": "stream_event",
            "event": {
                "type": "message_delta",
                "delta": {
                    "stop_reason": "refusal",
                    "stop_details": { "category": "reasoning_extraction" }
                }
            }
        })));
    }

    #[test]
    fn the_reply_is_plain_and_offers_a_new_chat() {
        let reply = reply();
        assert_eq!(reply.spoken, LINE);
        assert!(reply.display.contains("<NewChatButton"));
        // A button that resends would put the flagged words straight back.
        assert!(!reply.display.contains("QueryButton"));
        for raw in ["API Error", "reasoning_extraction", "Request ID", "http"] {
            assert!(!reply.display.contains(raw), "{raw} reached the person");
        }
    }
}
