//! A request the provider refused because the conversation no longer fits
//! its context window (LAC-10493).
//!
//! This is not a failure Juno should report as one, and it is not a failure
//! trying again can fix: the history that overflowed is still in memory, so
//! every resend of it is refused identically. A long Juno chat on GitHub
//! Copilot hit `400 prompt is too long: 1073260 tokens > 1000000 maximum` and
//! then answered three queries in a row with "Something went wrong, so I
//! stopped. Try again.", because an unclassified 400 lands in the generic
//! failure arm of `anthropic.rs` and nothing touches the history
//! (github.com/lacymorrow/juno#1274).
//!
//! A provider refusal reaches [`ContextOverflow::from_http`] at the source,
//! the turn ends in `AgentError::ContextTooLong`, and the agent run loop
//! sheds the history and sends the person's question once more
//! (`MemoryManager::shed_for_context_overflow`). Only a second refusal
//! reaches the person, and then as a plain line that says what to do.
//!
//! **Why this reads the provider's message text.** The API gives no
//! machine-readable code for it: the type is the same `invalid_request_error`
//! that covers a malformed tool schema or an oversized `max_tokens`. The only
//! thing that distinguishes an overflow is the message, so the match is on
//! the provider's own documented wording, gated on a 400. Same shape
//! `AnthropicBrain::is_data_retention_refusal` already uses for the same
//! reason. Never classify on the message alone: a 400 is required, so a
//! person's query that happens to quote the phrase can never be mistaken for
//! one.

use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

use regex::Regex;

/// The documented wordings a provider uses to refuse an oversized request.
///
/// Compared lowercased against the error message. Each is a phrase the
/// provider writes, not one Juno invents:
/// - `prompt is too long`: Anthropic's Messages API, and Copilot, which
///   serves it. Carries the counts: `1073260 tokens > 1000000 maximum`.
/// - `exceed context limit`: the Messages API when the history fits but
///   `input + max_tokens` does not.
/// - `context_length_exceeded`: the OpenAI-shaped error code, which some
///   gateways in front of the Messages API return instead.
const OVERFLOW_PHRASES: &[&str] = &[
    "prompt is too long",
    "exceed context limit",
    "context_length_exceeded",
];

/// The size of the refused request: `1073260 tokens > 1000000 maximum`.
///
/// The literal `tokens` is required, which is what keeps this off the
/// `200000 + 8192 > 200000` wording: there the left side is a sum and no
/// single number is the total, so the count stays unstated rather than
/// reporting `max_tokens` as the prompt size.
static TOKENS: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(\d[\d,]*)\s*tokens\s*>").ok());

/// The ceiling, which every wording puts to the right of the `>`.
static LIMIT: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r">\s*(\d[\d,]*)").ok());

/// A provider refusing a request for being larger than the model can read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ContextOverflow {
    /// Tokens the refused request carried, when the provider said.
    pub tokens: Option<u64>,
    /// The model's ceiling, when the provider said.
    pub limit: Option<u64>,
}

impl ContextOverflow {
    /// Reads a provider's HTTP failure as an overflow, or `None` for every
    /// other refusal.
    ///
    /// `body` is the raw response body. Anthropic and Copilot wrap the message
    /// in `{"error":{"type":..,"message":..}}`; a gateway in front of either
    /// may not, so a 400 whose body is not that envelope is still scanned for
    /// the same phrases. Nothing but a 400 is ever read as an overflow.
    pub fn from_http(status: u16, body: &str) -> Option<Self> {
        if status != 400 {
            return None;
        }

        let envelope = serde_json::from_str::<serde_json::Value>(body).ok();
        let message = envelope
            .as_ref()
            .and_then(|value| {
                // Only the documented envelope counts as a message. A body
                // that parses as JSON but carries no `error.message` falls
                // back to the raw text below.
                value
                    .pointer("/error/message")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| body.to_string());

        let lowered = message.to_lowercase();
        if !OVERFLOW_PHRASES
            .iter()
            .any(|phrase| lowered.contains(phrase))
        {
            return None;
        }

        Some(Self {
            tokens: Self::first_number(TOKENS.as_ref(), &message),
            limit: Self::first_number(LIMIT.as_ref(), &message),
        })
    }

    /// The first capture of `regex` in `message`, as a number.
    ///
    /// Thousands separators are stripped: the API writes the counts bare, but
    /// a gateway in front of it may group them.
    fn first_number(regex: Option<&Regex>, message: &str) -> Option<u64> {
        regex?
            .captures(message)?
            .get(1)
            .map(|m| m.as_str().replace(',', ""))
            .and_then(|digits| digits.parse::<u64>().ok())
    }

    /// One line for the log, naming the numbers when the provider gave them.
    pub fn describe(&self) -> String {
        match (self.tokens, self.limit) {
            (Some(tokens), Some(limit)) => {
                format!("{tokens} tokens against a {limit} limit")
            }
            (Some(tokens), None) => format!("{tokens} tokens, limit unstated"),
            _ => "size unstated".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ContextOverflow;

    /// The body from the report, verbatim.
    const REPORTED: &str = r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 1073260 tokens > 1000000 maximum"},"request_id":"req_011CV"}"#;

    #[test]
    fn the_reported_copilot_refusal_reads_as_an_overflow() {
        let overflow = ContextOverflow::from_http(400, REPORTED).expect("an overflow");
        assert_eq!(overflow.tokens, Some(1_073_260));
        assert_eq!(overflow.limit, Some(1_000_000));
    }

    #[test]
    fn the_context_limit_wording_reads_as_one_too() {
        let body = r#"{"type":"error","error":{"type":"invalid_request_error","message":"input length and `max_tokens` exceed context limit: 200000 + 8192 > 200000"}}"#;
        let overflow = ContextOverflow::from_http(400, body).expect("an overflow");
        assert_eq!(overflow.limit, Some(200_000));
        // The left side is `200000 + 8192`, so no single number is the total.
        // Reporting `max_tokens` as the prompt size would be a lie in the log.
        assert_eq!(overflow.tokens, None);
    }

    #[test]
    fn grouped_numbers_read() {
        let body = r#"{"error":{"type":"invalid_request_error","message":"prompt is too long: 1,073,260 tokens > 1,000,000 maximum"}}"#;
        let overflow = ContextOverflow::from_http(400, body).expect("an overflow");
        assert_eq!(overflow.tokens, Some(1_073_260));
        assert_eq!(overflow.limit, Some(1_000_000));
    }

    #[test]
    fn a_gateway_that_sends_no_envelope_still_reads() {
        let overflow = ContextOverflow::from_http(400, "prompt is too long").expect("an overflow");
        assert_eq!(overflow.tokens, None);
        assert_eq!(overflow.limit, None);
    }

    #[test]
    fn other_four_hundreds_are_not_overflows() {
        for body in [
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"max_tokens too large"}}"#,
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"In order to access this model, your organization or workspace must have data retention enabled."}}"#,
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"tools.0.custom.input_schema: Extra inputs are not permitted"}}"#,
        ] {
            assert!(ContextOverflow::from_http(400, body).is_none(), "{body}");
        }
    }

    /// Only a 400 is an overflow. A person asking Juno about the phrase, or a
    /// tool result quoting someone else's error, must never end a turn.
    #[test]
    fn only_a_four_hundred_is_an_overflow() {
        for status in [200, 401, 429, 500, 529] {
            assert!(
                ContextOverflow::from_http(status, REPORTED).is_none(),
                "status {status}"
            );
        }
    }

    #[test]
    fn describe_names_the_numbers_when_there_are_any() {
        let known = ContextOverflow {
            tokens: Some(1_073_260),
            limit: Some(1_000_000),
        };
        assert_eq!(known.describe(), "1073260 tokens against a 1000000 limit");
        assert_eq!(ContextOverflow::default().describe(), "size unstated");
    }
}
