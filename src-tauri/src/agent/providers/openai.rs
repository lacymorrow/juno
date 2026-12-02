use async_trait::async_trait;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::env;

use crate::agent::core::{AgentAction, AgentError, Message, Role, ToolCall, ToolDefinition};
use crate::agent::traits::AgentBrain;

// --- OpenAI API Structs --- //

#[derive(Serialize, Debug)]
struct OpenAIRequest {
    model: String,
    messages: Vec<OpenAIMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<OpenAITool>>,
    temperature: f32,
    max_tokens: u32,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
struct OpenAIMessage {
    role: String,
    content: Option<OpenAIContent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<OpenAIToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

/// OpenAI message content: a plain string for text-only turns, or an array of
/// typed parts when the person attached images. Untagged, so a response
/// (always a string) and either request shape share the one field.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(untagged)]
enum OpenAIContent {
    Text(String),
    Parts(Vec<OpenAIContentPart>),
}

impl OpenAIContent {
    /// The readable text in this content, whatever shape it arrived in.
    fn text(&self) -> String {
        match self {
            OpenAIContent::Text(text) => text.clone(),
            OpenAIContent::Parts(parts) => parts
                .iter()
                .filter_map(|part| match part {
                    OpenAIContentPart::Text { text } => Some(text.as_str()),
                    OpenAIContentPart::ImageUrl { .. } => None,
                })
                .collect::<Vec<_>>()
                .join(""),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
enum OpenAIContentPart {
    Text { text: String },
    ImageUrl { image_url: OpenAIImageUrl },
}

#[derive(Serialize, Deserialize, Debug, Clone)]
struct OpenAIImageUrl {
    url: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
struct OpenAIToolCall {
    id: String,
    #[serde(rename = "type")]
    call_type: String,
    function: OpenAIFunction,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
struct OpenAIFunction {
    name: String,
    arguments: String,
}

#[derive(Serialize, Debug)]
struct OpenAITool {
    #[serde(rename = "type")]
    tool_type: String,
    function: OpenAIToolFunction,
}

#[derive(Serialize, Debug)]
struct OpenAIToolFunction {
    name: String,
    description: String,
    parameters: Value,
}

#[derive(Serialize, Deserialize, Debug)]
struct OpenAIResponse {
    choices: Vec<OpenAIChoice>,
    /// What the request billed. Defaulted rather than required: a shape change
    /// must cost the measurement, never the person's answer.
    #[serde(default)]
    usage: OpenAIUsage,
    // Unused fields from API response - using serde(skip) for performance
}

#[derive(Serialize, Deserialize, Debug)]
struct OpenAIChoice {
    message: OpenAIMessage,
    /// Why the model stopped (`stop`, `tool_calls`, `length`). Recorded as the
    /// turn's outcome in the cost log; nothing else reads it.
    #[serde(default)]
    finish_reason: Option<String>,
    // Unused field (index) removed for performance
}

/// The `usage` block on a chat-completions response.
///
/// **`prompt_tokens` includes the cache reads and the cache writes**, which is
/// the opposite of Anthropic, where `input_tokens` excludes them. Subtracting is
/// therefore required: billing them in both places would double the largest part
/// of an agentic prompt and overstate every cost this log produces.
#[derive(Serialize, Deserialize, Debug, Default)]
struct OpenAIUsage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
    #[serde(default)]
    prompt_tokens_details: Option<OpenAIPromptTokensDetails>,
}

#[derive(Serialize, Deserialize, Debug, Default)]
struct OpenAIPromptTokensDetails {
    #[serde(default)]
    cached_tokens: u64,
    /// Prompt tokens written to the cache. GPT-5.6 and later bill these at
    /// 1.25x the input rate for the default 30-minute lifetime, the only one
    /// Juno asks for (it sends no `prompt_cache_options`).
    #[serde(default)]
    cache_write_tokens: u64,
}

impl From<&OpenAIUsage> for crate::cost_log::TokenUsage {
    fn from(usage: &OpenAIUsage) -> Self {
        let (cached, written) = usage
            .prompt_tokens_details
            .as_ref()
            .map(|d| (d.cached_tokens, d.cache_write_tokens))
            .unwrap_or_default();
        crate::cost_log::TokenUsage {
            // The three buckets do not overlap: OpenAI's `cached_tokens` counts
            // reads and excludes tokens charged as writes. Saturating, so a
            // response that ever reports more of them than prompt tokens yields
            // zero rather than wrapping to u64::MAX.
            input: usage
                .prompt_tokens
                .saturating_sub(cached)
                .saturating_sub(written),
            output: usage.completion_tokens,
            cache_read: cached,
            cache_write: written,
        }
    }
}

// --- OpenAIBrain Implementation --- //

const OPENAI_API_URL: &str = crate::constants::api::endpoints::OPENAI_API_URL;

#[derive(Clone)]
pub struct OpenAIBrain {
    client: Client,
    api_key: String,
    model: String,
    max_tokens: u32,
    temperature: f32,
    system_prompt: Option<String>,
}

impl OpenAIBrain {
    /// Creates a new OpenAI brain with optional configuration.
    pub fn new(
        api_key: String,
        model: Option<String>,
        max_tokens: Option<u32>,
        temperature: Option<f32>,
        system_prompt: Option<String>,
    ) -> Result<Self, AgentError> {
        use crate::agent::providers::types::Provider;

        // Use centralized defaults from provider configuration
        let model = model.unwrap_or_else(|| Provider::OpenAI.default_model().to_string());
        let max_tokens =
            max_tokens.unwrap_or(crate::constants::agent::config::DEFAULT_MAX_TOKENS_STANDARD);
        let temperature =
            temperature.unwrap_or(crate::constants::agent::config::DEFAULT_TEMPERATURE);

        Ok(OpenAIBrain {
            client: Client::builder()
                .timeout(std::time::Duration::from_secs(120))
                .build()
                .map_err(|e| {
                    AgentError::ConfigurationError(format!("Failed to create HTTP client: {}", e))
                })?,
            api_key,
            model,
            max_tokens,
            temperature,
            system_prompt,
        })
    }

    /// Creates a new OpenAIBrain from a CentralizedProviderConfig struct.
    /// The key is the saved one, else the OPENAI_API_KEY env var.
    pub fn from_config(config: &crate::settings::ProviderConfig) -> Result<Self, AgentError> {
        let api_key = crate::secrets::provider_key(&crate::agent::providers::Provider::OpenAI)
            .or_else(|| env::var("OPENAI_API_KEY").ok())
            .ok_or_else(|| {
                AgentError::ConfigurationError(
                    "OpenAI API key not found in settings or OPENAI_API_KEY env var".into(),
                )
            })?;
        Self::new(
            api_key,
            config.model.clone(),
            config.max_tokens,
            config.temperature,
            config.system_prompt.clone(),
        )
    }

    /// Sanitize log content by removing or truncating base64 data to prevent console spam
    fn sanitize_for_logging(value: &serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::String(s) => {
                // Check if this looks like base64 data (long string with base64 characters)
                if s.len() > 100
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '=')
                {
                    // Truncate base64 data and add indication it was truncated
                    serde_json::Value::String(format!(
                        "{}...[BASE64_DATA_TRUNCATED_{}bytes]",
                        &s[..std::cmp::min(50, s.len())],
                        s.len()
                    ))
                } else {
                    serde_json::Value::String(s.clone())
                }
            }
            serde_json::Value::Object(obj) => {
                let mut sanitized = serde_json::Map::new();
                for (key, val) in obj {
                    sanitized.insert(key.clone(), Self::sanitize_for_logging(val));
                }
                serde_json::Value::Object(sanitized)
            }
            serde_json::Value::Array(arr) => {
                let sanitized: Vec<_> = arr.iter().map(Self::sanitize_for_logging).collect();
                serde_json::Value::Array(sanitized)
            }
            _ => value.clone(),
        }
    }

    /// Sanitize API request/response structures for logging
    fn sanitize_request_for_logging(request: &OpenAIRequest) -> serde_json::Value {
        match serde_json::to_value(request) {
            Ok(value) => Self::sanitize_for_logging(&value),
            Err(_) => serde_json::Value::String("[SERIALIZATION_ERROR]".to_string()),
        }
    }

    /// Sanitize API response structures for logging
    fn sanitize_response_for_logging(response: &OpenAIResponse) -> serde_json::Value {
        match serde_json::to_value(response) {
            Ok(value) => Self::sanitize_for_logging(&value),
            Err(_) => serde_json::Value::String("[SERIALIZATION_ERROR]".to_string()),
        }
    }

    // Helper to convert our internal Message format to OpenAI's format
    fn convert_message_to_openai(message: &Message) -> Result<OpenAIMessage, AgentError> {
        let role = match message.role {
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::System => "system",
            Role::Tool => "tool",
        };

        // Convert tool calls to OpenAI format if present
        let tool_calls = if let Some(ref calls) = message.tool_calls {
            let mut openai_calls = Vec::new();
            for call in calls {
                // Convert input JSON to string for OpenAI
                let arguments = serde_json::to_string(&call.input).map_err(|e| {
                    AgentError::LlmError(format!("Failed to serialize tool call arguments: {}", e))
                })?;

                openai_calls.push(OpenAIToolCall {
                    id: call.id.clone(),
                    call_type: "function".to_string(),
                    function: OpenAIFunction {
                        name: call.name.clone(),
                        arguments,
                    },
                });
            }
            Some(openai_calls)
        } else {
            None
        };

        // A user turn with attachments becomes a parts array — image_url
        // parts carrying the data URLs, then the text. Every other turn
        // stays a plain string.
        let images = match message.role {
            Role::User => message.images.as_deref().unwrap_or_default(),
            _ => &[],
        };
        let content = if !images.is_empty() {
            let mut parts: Vec<OpenAIContentPart> = images
                .iter()
                .map(|url| OpenAIContentPart::ImageUrl {
                    image_url: OpenAIImageUrl { url: url.clone() },
                })
                .collect();
            if !message.content.is_empty() {
                parts.push(OpenAIContentPart::Text {
                    text: message.content.clone(),
                });
            }
            Some(OpenAIContent::Parts(parts))
        } else if message.content.is_empty() {
            None
        } else {
            Some(OpenAIContent::Text(message.content.clone()))
        };

        Ok(OpenAIMessage {
            role: role.to_string(),
            content,
            tool_calls,
            tool_call_id: message.tool_call_id.clone(),
            name: message.name.clone(),
        })
    }
}

#[async_trait]
impl AgentBrain for OpenAIBrain {
    async fn decide_next_action(
        &self,
        messages: &[Message],
        available_tools: &[ToolDefinition],
    ) -> Result<AgentAction, AgentError> {
        // Convert messages to OpenAI format
        let mut openai_messages = Vec::new();

        // Prepend system prompt if configured
        if let Some(system) = &self.system_prompt {
            openai_messages.push(OpenAIMessage {
                role: "system".to_string(),
                content: Some(OpenAIContent::Text(system.clone())),
                tool_calls: None,
                tool_call_id: None,
                name: None,
            });
        }

        for message in messages {
            match Self::convert_message_to_openai(message) {
                Ok(msg) => openai_messages.push(msg),
                Err(e) => {
                    log::warn!("Error converting message to OpenAI format: {}", e);
                    continue;
                }
            }
        }

        // Convert tools to OpenAI format
        let tools = if !available_tools.is_empty() {
            let mut openai_tools = Vec::new();
            for tool in available_tools {
                openai_tools.push(OpenAITool {
                    tool_type: "function".to_string(),
                    function: OpenAIToolFunction {
                        name: tool.name.clone(),
                        description: tool.description.clone(),
                        parameters: tool.input_schema.clone(),
                    },
                });
            }
            Some(openai_tools)
        } else {
            None
        };

        // Create request payload
        let request = OpenAIRequest {
            model: self.model.clone(),
            messages: openai_messages,
            tools,
            temperature: self.temperature,
            max_tokens: self.max_tokens,
        };

        // Log request for debugging
        match serde_json::to_string_pretty(&Self::sanitize_request_for_logging(&request)) {
            Ok(json) => log::debug!("OpenAI request: {}", json),
            Err(e) => log::error!("Failed to serialize OpenAI request: {}", e),
        }

        // Make the API call to OpenAI
        // Times the request for the cost log's `duration_ms`.
        let request_started = std::time::Instant::now();
        let response = self
            .client
            .post(OPENAI_API_URL)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .header("Content-Type", "application/json")
            .json(&request)
            .send()
            .await
            .map_err(|e| AgentError::LlmError(format!("HTTP request failed: {}", e)))?;

        // Check for HTTP errors
        if !response.status().is_success() {
            let status = response.status();
            let error_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Failed to read error body".to_string());
            log::error!("OpenAI API Error: Status {}, Body: {}", status, error_body);
            if let Some(limit) =
                crate::agent::usage_limit::UsageLimit::from_http(status.as_u16(), &error_body, None)
            {
                return Err(AgentError::UsageLimit(limit));
            }
            return Err(AgentError::LlmError(format!(
                "OpenAI API returned error {}: {}",
                status, error_body
            )));
        }

        // Parse the response
        let response_body: OpenAIResponse = response
            .json()
            .await
            .map_err(|e| AgentError::LlmError(format!("Failed to parse API response: {}", e)))?;

        log::debug!(
            "Received response from OpenAI: {:?}",
            Self::sanitize_response_for_logging(&response_body)
        );

        crate::cost_log::record_turn(
            &crate::agent::providers::types::Provider::OpenAI,
            &self.model,
            (&response_body.usage).into(),
            request_started.elapsed().as_millis() as u64,
            response_body
                .choices
                .first()
                .and_then(|c| c.finish_reason.as_deref())
                .unwrap_or("unknown"),
        );

        if response_body.choices.is_empty() {
            return Err(AgentError::LlmError(
                "OpenAI returned empty choices array".to_string(),
            ));
        }

        // Process the first choice (typically there's only one)
        let choice = &response_body.choices[0];
        let message = &choice.message;

        // Determine which action to take based on the response
        if let Some(tool_calls) = &message.tool_calls {
            if !tool_calls.is_empty() {
                // Convert OpenAI tool calls to our internal format
                let mut calls = Vec::new();
                for tool_call in tool_calls {
                    if tool_call.call_type != "function" {
                        log::warn!("Unsupported tool call type: {}", tool_call.call_type);
                        continue;
                    }

                    // Parse arguments JSON
                    let input: Value = match serde_json::from_str(&tool_call.function.arguments) {
                        Ok(json) => json,
                        Err(e) => {
                            log::warn!(
                                "Failed to parse tool arguments: {}, args: {}",
                                e,
                                tool_call.function.arguments
                            );
                            continue;
                        }
                    };

                    calls.push(ToolCall {
                        id: tool_call.id.clone(),
                        name: tool_call.function.name.clone(),
                        input,
                    });
                }

                if !calls.is_empty() {
                    return Ok(AgentAction::ExecuteTool(calls));
                }
            }
        }

        // If no tool calls, return the message content as a text response
        match message.content.as_ref().map(OpenAIContent::text) {
            Some(content) if !content.is_empty() => Ok(AgentAction::Finish(content)),
            _ => {
                log::warn!("OpenAI response had no content");
                Err(AgentError::LlmError(
                    "OpenAI response had no content".to_string(),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_attachment_becomes_an_image_url_part() {
        let message = Message::from_user(
            "what is this?",
            Some(vec!["data:image/png;base64,aGk=".to_string()]),
        );
        let converted = OpenAIBrain::convert_message_to_openai(&message).expect("converts");
        let Some(OpenAIContent::Parts(parts)) = converted.content else {
            panic!("a user turn with an attachment should convert to content parts");
        };
        assert_eq!(parts.len(), 2);
        let OpenAIContentPart::ImageUrl { image_url } = &parts[0] else {
            panic!("the first part should carry the image");
        };
        assert_eq!(image_url.url, "data:image/png;base64,aGk=");
        let OpenAIContentPart::Text { text } = &parts[1] else {
            panic!("the second part should carry the text");
        };
        assert_eq!(text, "what is this?");
    }

    #[test]
    fn text_only_user_turn_stays_a_plain_string() {
        let message = Message::from_user("hello", None);
        let converted = OpenAIBrain::convert_message_to_openai(&message).expect("converts");
        match converted.content {
            Some(OpenAIContent::Text(text)) => assert_eq!(text, "hello"),
            other => panic!("expected plain string content, got {other:?}"),
        }
    }

    fn token_usage(usage: Value) -> crate::cost_log::TokenUsage {
        let usage: OpenAIUsage = serde_json::from_value(usage).expect("usage parses");
        (&usage).into()
    }

    /// LAC-9275: written tokens were left in `input` and billed at 1.0x, so the
    /// 1.25x write rate never applied.
    #[test]
    fn usage_splits_the_prompt_into_input_cache_read_and_cache_write() {
        let got = token_usage(serde_json::json!({
            "prompt_tokens": 300_000,
            "completion_tokens": 500,
            "prompt_tokens_details": {
                "cached_tokens": 200_000,
                "cache_write_tokens": 90_000
            }
        }));
        assert_eq!(got.input, 10_000);
        assert_eq!(got.cache_read, 200_000);
        assert_eq!(got.cache_write, 90_000);
        assert_eq!(got.output, 500);
        // The long-context tier is picked from this total.
        assert_eq!(got.prompt_tokens(), 300_000);
    }

    #[test]
    fn usage_without_a_cache_write_field_writes_nothing() {
        let got = token_usage(serde_json::json!({
            "prompt_tokens": 1_000,
            "completion_tokens": 5,
            "prompt_tokens_details": { "cached_tokens": 400 }
        }));
        assert_eq!(got.input, 600);
        assert_eq!(got.cache_read, 400);
        assert_eq!(got.cache_write, 0);
    }
}
