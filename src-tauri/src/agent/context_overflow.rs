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
//! **Only the Anthropic-shaped path classifies this today, deliberately.**
//! [`ContextOverflow::from_http`] has one call site, in
//! `providers/anthropic.rs`, which covers the Claude API and Copilot (Copilot
//! is `AnthropicBrain` with a different endpoint) and is where juno#1274 was
//! reported. OpenAI, Gemini and `rig` still end an oversized conversation in
//! Juno's generic failure. Wiring them is **LAC-10497**, together with `413
//! request_too_large`, which shedding fixes the same way: each provider's
//! wording has to be checked against its live docs first, never written from
//! memory (LAC-3106). `OVERFLOW_PHRASES` already carries OpenAI's
//! `context_length_exceeded`, but nothing on that path calls this yet.
//!
//! The recovery itself is provider-agnostic: it lives in the shared run loop,
//! so a provider that returns `ContextTooLong` recovers with no further work.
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

/// How much of a body that is not JSON is read as a provider's own message.
///
/// A gateway refusal is a sentence. An HTML error page that echoes the request
/// is not, and scanning one whole would let the prompt's own words decide that
/// the prompt was too long.
const MAX_UNSTRUCTURED_BODY: usize = 2_048;

impl ContextOverflow {
    /// Reads a provider's HTTP failure as an overflow, or `None` for every
    /// other refusal.
    ///
    /// `body` is the raw response body. Anthropic and Copilot wrap the message
    /// in `{"error":{"type":..,"message":..}}`; a gateway in front of either
    /// may put it at `message` instead, or send plain text. Those are the only
    /// three places read: a body that parses as JSON and states no error of
    /// its own is not an overflow, however its echoed content reads. Nothing
    /// but a 400 is ever read as an overflow.
    pub fn from_http(status: u16, body: &str) -> Option<Self> {
        if status != 400 {
            return None;
        }

        // A body that parses as JSON is read only at the places a provider
        // states its own error, never scanned whole: a 400 can echo request
        // content back (a tool description, a quoted argument), and a request
        // that merely talks about a long prompt must not read as one.
        // Unparseable bodies have no such structure, so there the raw text is
        // all there is.
        let json = serde_json::from_str::<serde_json::Value>(body).ok();
        let read = match &json {
            Some(value) => value
                .pointer("/error/message")
                .or_else(|| value.pointer("/message"))
                .and_then(|v| v.as_str())
                .map(str::to_string),
            // A gateway's plain-text refusal is short. Anything long enough to
            // be a page rather than a message is not a provider stating an
            // error, it is a document that might quote the prompt back, so it
            // is not scanned at all (review of #1287).
            None if body.len() <= MAX_UNSTRUCTURED_BODY => Some(body.to_string()),
            None => None,
        };

        let overflow = read.filter(|message| {
            let lowered = message.to_lowercase();
            OVERFLOW_PHRASES
                .iter()
                .any(|phrase| lowered.contains(phrase))
        });

        // Every way of not matching lands here, on purpose: a reworded
        // refusal, a changed envelope and a body too long to read are all
        // invisible otherwise, and each one silently returns Juno to the
        // forever loop this module exists to stop (review of #1287). The line
        // carries the shape of the body, never the body.
        let Some(message) = overflow else {
            log::debug!(
                "A 400 was not read as a context overflow ({}, {} bytes). If Juno is looping on \
                 an oversized conversation, the provider's wording or envelope may have changed.",
                if json.is_some() {
                    "structured"
                } else {
                    "unstructured"
                },
                body.len()
            );
            return None;
        };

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
    use super::{ContextOverflow, MAX_UNSTRUCTURED_BODY};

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

    /// A 400 can quote the request back. The phrase sitting in echoed content
    /// is the request's own words, not the provider's verdict on it, so only
    /// the places a provider states its error are read (review of #1287).
    #[test]
    fn an_echoed_request_body_is_not_the_providers_verdict() {
        for body in [
            // The complaint is a schema fault; the phrase is in the echo.
            r#"{"error":{"type":"invalid_request_error","message":"tools.0.custom.input_schema: Extra inputs are not permitted","request":{"system":"Tell the person when the prompt is too long: 1073260 tokens > 1000000 maximum"}}}"#,
            // Parses as JSON, states no error of its own.
            r#"{"detail":"prompt is too long: 1073260 tokens > 1000000 maximum"}"#,
            r#"{}"#,
        ] {
            assert!(ContextOverflow::from_http(400, body).is_none(), "{body}");
        }
    }

    /// A body that is not JSON is read only while it is short enough to be a
    /// message. An error page long enough to quote the prompt back is a
    /// document, not a provider's verdict (review of #1287).
    #[test]
    fn a_long_unstructured_body_is_not_scanned() {
        let page = format!(
            "<html><body><h1>502</h1><pre>{}prompt is too long: 1073260 tokens</pre></body></html>",
            "x".repeat(MAX_UNSTRUCTURED_BODY)
        );
        assert!(page.len() > MAX_UNSTRUCTURED_BODY);
        assert!(ContextOverflow::from_http(400, &page).is_none());

        // The same wording inside a short gateway reply still counts.
        let short = "prompt is too long: 1073260 tokens > 1000000 maximum";
        assert!(short.len() <= MAX_UNSTRUCTURED_BODY);
        assert!(ContextOverflow::from_http(400, short).is_some());
    }

    /// A gateway that wraps the refusal at the top level still counts: it is
    /// the gateway's own statement, not an echo of what was sent.
    #[test]
    fn a_top_level_message_counts_as_the_providers_own() {
        let body = r#"{"message":"prompt is too long: 1073260 tokens > 1000000 maximum"}"#;
        let overflow = ContextOverflow::from_http(400, body).expect("an overflow");
        assert_eq!(overflow.tokens, Some(1_073_260));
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
