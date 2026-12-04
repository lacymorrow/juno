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
    /// The chat-completions URL: OpenAI's, or the person's own endpoint.
    chat_url: String,
    /// `None` sends no `Authorization` header at all, which is what a local
    /// server wants.
    api_key: Option<String>,
    /// Who this brain talks to. Names the provider in the cost log and in
    /// error text.
    provider: crate::agent::providers::types::Provider,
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
            chat_url: OPENAI_API_URL.to_string(),
            api_key: Some(api_key),
            provider: Provider::OpenAI,
            model,
            max_tokens,
            temperature,
            system_prompt,
        })
    }

    /// A brain for an OpenAI-compatible server the person runs (LM Studio,
    /// Ollama, llama.cpp). `base` is the normalized base URL ending in `/v1`.
    ///
    /// No key unless one is given. The reply budget defaults to
    /// [`local::MAX_TOKENS`], because a reasoning model spends hundreds of
    /// tokens thinking before it writes the answer, and the timeout is long
    /// enough for a cold model load.
    pub fn for_endpoint(
        base: &str,
        api_key: Option<String>,
        model: String,
        max_tokens: Option<u32>,
        system_prompt: Option<String>,
    ) -> Result<Self, AgentError> {
        use crate::agent::providers::local;
        use crate::agent::providers::types::Provider;

        Ok(OpenAIBrain {
            client: Client::builder()
                .timeout(local::REQUEST_TIMEOUT)
                .connect_timeout(local::CONNECT_TIMEOUT)
                .build()
                .map_err(|e| {
                    AgentError::ConfigurationError(format!("Failed to create HTTP client: {}", e))
                })?,
            chat_url: local::chat_url(base),
            api_key: api_key.filter(|k| !k.is_empty()),
            provider: Provider::Local,
            model,
            max_tokens: max_tokens.unwrap_or(local::MAX_TOKENS),
            temperature: crate::constants::agent::config::DEFAULT_TEMPERATURE,
            system_prompt,
        })
    }

    /// The Local provider's brain from saved settings. The model is the saved
    /// one, else the first the endpoint listed last time Settings asked.
    pub fn from_local_config(config: &crate::settings::ProviderConfig) -> Result<Self, AgentError> {
        use crate::agent::providers::local;

        let base = local::normalize_endpoint(config.endpoint.as_deref().unwrap_or_default());
        let model = config
            .model
            .clone()
            .filter(|m| !m.trim().is_empty())
            .or_else(local::last_known_first_model)
            .ok_or_else(|| {
                AgentError::ConfigurationError(
                    "No local model is chosen yet. Open Settings, pick a model, and ask again."
                        .into(),
                )
            })?;
        let mut brain = Self::for_endpoint(
            &base,
            local::api_key_from_env(),
            model,
            config.max_tokens,
            config.system_prompt.clone(),
        )?;
        if let Some(temperature) = config.temperature {
            brain.temperature = temperature;
        }
        Ok(brain)
    }

    /// The request body for one turn.
    fn build_request(
        &self,
        messages: &[Message],
        available_tools: &[ToolDefinition],
    ) -> OpenAIRequest {
        // Messages in OpenAI format, system prompt first.
        let openai_messages =
            Self::convert_messages_to_openai(messages, self.system_prompt.as_deref());

        // Tools always go as OpenAI function tools, never as Anthropic's
        // computer-use tool types.
        let tools = if !available_tools.is_empty() {
            Some(
                available_tools
                    .iter()
                    .map(|tool| OpenAITool {
                        tool_type: "function".to_string(),
                        function: OpenAIToolFunction {
                            name: tool.name.clone(),
                            description: tool.description.clone(),
                            parameters: tool.input_schema.clone(),
                        },
                    })
                    .collect(),
            )
        } else {
            None
        };

        OpenAIRequest {
            model: self.model.clone(),
            messages: openai_messages,
            tools,
            temperature: self.temperature,
            max_tokens: self.max_tokens,
        }
    }

    /// The POST for `request`, with a bearer token only when there is a key.
    fn post(&self, request: &OpenAIRequest) -> reqwest::RequestBuilder {
        let mut builder = self
            .client
            .post(&self.chat_url)
            .header("Content-Type", "application/json")
            .json(request);
        if let Some(key) = self.api_key.as_deref().filter(|k| !k.is_empty()) {
            builder = builder.header("Authorization", format!("Bearer {}", key));
        }
        builder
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

    /// A screenshot lifted out of a `computer` / `app_controls` tool result.
    ///
    /// `agent_runner::add_tool_result_to_memory` stores a screenshot as the
    /// *serialised JSON* of `{base64_image, width, height, ...}` in the tool
    /// message's `content`, with `images: None`, and its comment names the only
    /// consumer that ever unpacked it: the Anthropic provider. On this path the
    /// blob therefore reached the model as a few thousand characters of base64
    /// prose, and the model did not say so — it read `width`/`height` out of the
    /// surrounding JSON and described a screen it could not see (LAC-9782).
    fn tool_screenshot(message: &Message) -> Option<ToolScreenshot> {
        if message.role != Role::Tool {
            return None;
        }
        // Gate on the tool name, not on the key alone. `extract_screenshot_base64`
        // also accepts `base64` and `data`, and falls back to treating the whole
        // value as the image; on a path that sees *every* tool's result that
        // would misread an ordinary `{"data": "..."}` reply as a picture. The
        // producer only ever preserves full JSON for these two tools, so the
        // name is the honest discriminator — the same one the Anthropic path uses.
        let name = message.name.as_deref()?;
        if name != "computer"
            && name != crate::agent::tools::anthropic_computer_use::APP_CONTROLS_TOOL
        {
            return None;
        }
        let mut parsed: serde_json::Value = serde_json::from_str(&message.content).ok()?;
        let fields = parsed.as_object_mut()?;
        let encoded = match fields.remove("base64_image") {
            Some(serde_json::Value::String(encoded)) if !encoded.is_empty() => encoded,
            // A computer result with no image (a click, a keystroke) is an
            // ordinary text tool result and must stay one.
            _ => return None,
        };
        let media_type =
            crate::agent::tools::anthropic_computer_use::screenshot_media_type(&encoded);
        Some(ToolScreenshot {
            // Everything except the blob still goes back as the tool reply, so
            // the model keeps `width`, `height`, a `zoom` crop's `region`, and
            // any `output` sentence. A result that carried nothing else gets a
            // sentence rather than a bare `{}`, which says nothing.
            residual_text: if fields.is_empty() {
                "Screenshot taken; the image follows in the next message.".to_string()
            } else {
                serde_json::to_string(&fields).unwrap_or_else(|_| "{}".to_string())
            },
            data_url: format!("data:{};base64,{}", media_type, encoded),
        })
    }

    /// The `user` turn that carries the screenshots a tool block just returned.
    ///
    /// The OpenAI chat schema has no image part on a `role: "tool"` message, so
    /// the image cannot ride on the tool reply itself without gambling on each
    /// server's tolerance. A short text tool reply satisfies the `tool_call_id`
    /// and the picture follows as a `user` turn, which is the one image path on
    /// this provider that was already wired and tested.
    fn screenshot_relay_message(images: Vec<String>) -> OpenAIMessage {
        let count = images.len();
        // Text first, then the image. Anthropic's computer-use guidance is
        // explicit that the instruction belongs before the picture, and
        // LAC-4562 is open against the two existing call sites that do the
        // opposite; a new path should not become the third.
        let mut parts: Vec<OpenAIContentPart> = vec![OpenAIContentPart::Text {
            // No "describe this" nudge: on a computer-use loop that buys a
            // paragraph of narration on every step. The label only says where
            // the picture came from.
            text: if count == 1 {
                "The screenshot returned by the tool call above.".to_string()
            } else {
                format!("The {count} screenshots returned by the tool calls above, in call order.")
            },
        }];
        parts.extend(images.into_iter().map(|url| OpenAIContentPart::ImageUrl {
            image_url: OpenAIImageUrl { url },
        }));
        OpenAIMessage {
            role: "user".to_string(),
            content: Some(OpenAIContent::Parts(parts)),
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }
    }

    /// The whole request's message list, system prompt first.
    ///
    /// One internal message can become two on the wire (a tool reply plus the
    /// `user` turn relaying its screenshot), which is why this is a list-to-list
    /// conversion rather than a `map` over `convert_message_to_openai`.
    fn convert_messages_to_openai(
        messages: &[Message],
        system_prompt: Option<&str>,
    ) -> Vec<OpenAIMessage> {
        let mut converted_messages = Vec::new();

        if let Some(system) = system_prompt {
            converted_messages.push(OpenAIMessage {
                role: "system".to_string(),
                content: Some(OpenAIContent::Text(system.to_string())),
                tool_calls: None,
                tool_call_id: None,
                name: None,
            });
        }

        let mut pending_screenshots: Vec<String> = Vec::new();
        for (index, message) in messages.iter().enumerate() {
            match Self::convert_message_to_openai(message) {
                Ok(mut converted) => {
                    if let Some(screenshot) = Self::tool_screenshot(message) {
                        converted.content = Some(OpenAIContent::Text(screenshot.residual_text));
                        pending_screenshots.push(screenshot.data_url);
                    }
                    converted_messages.push(converted);
                }
                Err(e) => {
                    // Nothing reaches this today, and the way to re-check
                    // that is the single `?` in `convert_message_to_openai`:
                    // `serde_json::to_string` on a tool call's `input`, which
                    // is a `serde_json::Value` and so always serialises. A
                    // second `?` there would make this arm live again.
                    log::warn!("Error converting message to OpenAI format: {}", e);
                }
            }

            // Flush at the end of the tool block, never inside it, so a `user`
            // turn never lands between two `tool` replies to one assistant turn.
            // The Chat Completions reference does not state that as a rule -- it
            // describes `tool_call_id` only as "Tool call that this message is
            // responding to" -- but replies directly after their call is the one
            // ordering the docs ever show, and keeping to it costs nothing here.
            let tool_block_continues = messages
                .get(index + 1)
                .is_some_and(|next| next.role == Role::Tool);
            if !tool_block_continues && !pending_screenshots.is_empty() {
                converted_messages.push(Self::screenshot_relay_message(std::mem::take(
                    &mut pending_screenshots,
                )));
            }
        }

        converted_messages
    }
}

/// A screenshot pulled out of a tool result, split into the two things the wire
/// needs: the text that stays on the tool reply, and the image that cannot.
struct ToolScreenshot {
    residual_text: String,
    data_url: String,
}

#[async_trait]
impl AgentBrain for OpenAIBrain {
    async fn decide_next_action(
        &self,
        messages: &[Message],
        available_tools: &[ToolDefinition],
    ) -> Result<AgentAction, AgentError> {
        let request = self.build_request(messages, available_tools);

        // Log request for debugging
        match serde_json::to_string_pretty(&Self::sanitize_request_for_logging(&request)) {
            Ok(json) => log::debug!("OpenAI request: {}", json),
            Err(e) => log::error!("Failed to serialize OpenAI request: {}", e),
        }

        // Make the API call to OpenAI
        // Times the request for the cost log's `duration_ms`.
        let request_started = std::time::Instant::now();
        let response = self.post(&request).send().await.map_err(|e| {
            if matches!(self.provider, crate::agent::providers::types::Provider::Local) {
                AgentError::LlmError(format!(
                    "Can't reach your local model at {}. Check that the server is running and the address in Settings is right.",
                    self.chat_url
                ))
            } else {
                AgentError::LlmError(format!("HTTP request failed: {}", e))
            }
        })?;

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
                "{} returned error {}: {}",
                self.provider.display_name(),
                status,
                error_body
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
            &self.provider,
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
            // The budget ran out before the answer began: a reasoning model
            // spent it all thinking. Say so rather than hand back a blank.
            _ if choice.finish_reason.as_deref() == Some("length") => {
                Err(AgentError::LlmError(
                    "The model used up its reply limit while thinking and never wrote an answer. Ask again, or raise Max Tokens in Settings."
                        .to_string(),
                ))
            }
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
    use crate::agent::providers::types::Provider;

    fn local_brain(key: Option<&str>) -> OpenAIBrain {
        OpenAIBrain::for_endpoint(
            "http://100.111.32.113:1234/v1",
            key.map(str::to_string),
            "qwen3.8-27b".to_string(),
            None,
            None,
        )
        .expect("brain builds")
    }

    fn a_tool() -> ToolDefinition {
        ToolDefinition {
            name: "get_weather".to_string(),
            description: "Weather for a city".to_string(),
            input_schema: serde_json::json!({"type": "object", "properties": {}}),
            api_type: None,
            beta_flag: None,
        }
    }

    #[test]
    fn local_requests_carry_no_authorization_header_without_a_key() {
        let brain = local_brain(None);
        let request = brain.build_request(&[Message::from_user("hi", None)], &[]);
        let built = brain.post(&request).build().expect("request builds");
        assert!(built.headers().get("authorization").is_none());
        assert_eq!(
            built.url().as_str(),
            "http://100.111.32.113:1234/v1/chat/completions"
        );
    }

    #[test]
    fn a_blank_key_is_no_key_and_a_real_key_is_sent() {
        let blank = local_brain(Some(""));
        let request = blank.build_request(&[], &[]);
        assert!(blank
            .post(&request)
            .build()
            .expect("builds")
            .headers()
            .get("authorization")
            .is_none());

        let keyed = local_brain(Some("sk-lm"));
        let built = keyed.post(&request).build().expect("builds");
        assert_eq!(
            built
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok()),
            Some("Bearer sk-lm")
        );
    }

    #[test]
    fn local_requests_send_function_tools_and_the_large_reply_budget() {
        let brain = local_brain(None);
        let request = brain.build_request(&[Message::from_user("hi", None)], &[a_tool()]);
        let body = serde_json::to_value(&request).expect("serializes");
        assert_eq!(body["max_tokens"], 16_384);
        assert_eq!(body["model"], "qwen3.8-27b");
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["function"]["name"], "get_weather");
        assert!(body["tools"][0].get("name").is_none());
    }

    #[test]
    fn a_configured_reply_budget_is_respected_and_openai_still_sends_its_key() {
        let brain = OpenAIBrain::for_endpoint("http://h/v1", None, "m".into(), Some(2048), None)
            .expect("builds");
        assert_eq!(brain.max_tokens, 2048);

        let openai = OpenAIBrain::new("sk-x".into(), None, None, None, None).expect("builds");
        assert_eq!(openai.provider, Provider::OpenAI);
        let request = openai.build_request(&[], &[]);
        let built = openai.post(&request).build().expect("builds");
        assert_eq!(built.url().as_str(), OPENAI_API_URL);
        assert_eq!(
            built
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok()),
            Some("Bearer sk-x")
        );
    }

    #[test]
    fn reasoning_content_is_ignored_when_reading_a_reply() {
        let body = r#"{"choices":[{"message":{"role":"assistant","content":"Paris.","reasoning_content":"thinking..."},"finish_reason":"stop"}]}"#;
        let parsed: OpenAIResponse = serde_json::from_str(body).expect("parses");
        let message = &parsed.choices[0].message;
        assert_eq!(
            message.content.as_ref().map(OpenAIContent::text).as_deref(),
            Some("Paris.")
        );
    }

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

    // --- LAC-9782: a screenshot has to reach the model as an image ---

    /// Base64 of a PNG header. Only the `iVBOR` prefix is load-bearing: it is
    /// what tells PNG from the JPEG a plain `screenshot` returns.
    const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUg";
    const JPEG_B64: &str = "/9j/4AAQSkZJRg";

    fn tool_result(name: &str, call_id: &str, output: serde_json::Value) -> Message {
        Message {
            role: Role::Tool,
            content: serde_json::to_string(&output).expect("test fixture serialises"),
            tool_calls: None,
            tool_call_id: Some(call_id.to_string()),
            name: Some(name.to_string()),
            images: None,
            success: None,
            stopped: None,
        }
    }

    fn assistant_tool_calls(ids: &[&str]) -> Message {
        Message {
            role: Role::Assistant,
            content: String::new(),
            tool_calls: Some(
                ids.iter()
                    .map(|id| crate::agent::core::ToolCall {
                        id: (*id).to_string(),
                        name: "computer".to_string(),
                        input: serde_json::json!({"action": "screenshot"}),
                    })
                    .collect(),
            ),
            tool_call_id: None,
            name: None,
            images: None,
            success: None,
            stopped: None,
        }
    }

    fn image_urls(message: &OpenAIMessage) -> Vec<String> {
        match &message.content {
            Some(OpenAIContent::Parts(parts)) => parts
                .iter()
                .filter_map(|part| match part {
                    OpenAIContentPart::ImageUrl { image_url } => Some(image_url.url.clone()),
                    OpenAIContentPart::Text { .. } => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    fn text_of(message: &OpenAIMessage) -> String {
        message
            .content
            .as_ref()
            .map(OpenAIContent::text)
            .unwrap_or_default()
    }

    /// The defect itself: the base64 went to the model as prose, and the model
    /// described a screen it could not see rather than reporting the miss.
    #[test]
    fn a_computer_screenshot_is_relayed_as_an_image_part() {
        let messages = vec![
            Message::from_user("what is on screen?", None),
            assistant_tool_calls(&["call_1"]),
            tool_result(
                "computer",
                "call_1",
                serde_json::json!({"base64_image": PNG_B64, "width": 64, "height": 64}),
            ),
        ];

        let wire = OpenAIBrain::convert_messages_to_openai(&messages, None);

        assert_eq!(
            wire.len(),
            4,
            "the tool reply should be followed by a relay turn carrying the image"
        );
        // The tool reply keeps the dimensions and loses the blob.
        assert_eq!(wire[2].role, "tool");
        let tool_text = text_of(&wire[2]);
        assert!(
            !tool_text.contains(PNG_B64),
            "the base64 must not reach the model as text, got {tool_text}"
        );
        assert!(
            tool_text.contains("64"),
            "the dimensions should survive on the tool reply, got {tool_text}"
        );
        // The image arrives as a real image part on a user turn.
        assert_eq!(wire[3].role, "user");
        assert_eq!(
            image_urls(&wire[3]),
            vec![format!("data:image/png;base64,{PNG_B64}")]
        );
        assert!(
            wire[3].tool_call_id.is_none(),
            "the relay turn is a user turn, not a second reply to the tool call"
        );
        // LAC-4562: the label goes before the picture, not after it.
        let Some(OpenAIContent::Parts(parts)) = &wire[3].content else {
            panic!("the relay turn carries content parts");
        };
        assert!(
            matches!(parts.first(), Some(OpenAIContentPart::Text { .. })),
            "the text part leads the relay turn"
        );
        assert!(
            matches!(parts.last(), Some(OpenAIContentPart::ImageUrl { .. })),
            "the image follows the text"
        );
    }

    /// `screenshot` encodes JPEG and only a `zoom` crop is PNG, so a wrong
    /// label here is a wrong `data:` URL for the common case.
    #[test]
    fn a_jpeg_screenshot_is_labelled_jpeg() {
        let messages = vec![
            assistant_tool_calls(&["call_1"]),
            tool_result(
                "computer",
                "call_1",
                serde_json::json!({"base64_image": JPEG_B64, "width": 8, "height": 8}),
            ),
        ];

        let wire = OpenAIBrain::convert_messages_to_openai(&messages, None);

        assert_eq!(
            image_urls(wire.last().expect("a relay turn")),
            vec![format!("data:image/jpeg;base64,{JPEG_B64}")]
        );
    }

    /// Two screenshots in one tool block flush as a single relay turn *after*
    /// the block, never between the replies, so the `tool` replies to one
    /// assistant turn stay next to the turn that called them.
    #[test]
    fn two_screenshots_in_one_tool_block_flush_once_after_it() {
        let messages = vec![
            assistant_tool_calls(&["call_1", "call_2"]),
            tool_result(
                "computer",
                "call_1",
                serde_json::json!({"base64_image": PNG_B64, "width": 1, "height": 1}),
            ),
            tool_result(
                "computer",
                "call_2",
                serde_json::json!({"base64_image": JPEG_B64, "width": 2, "height": 2}),
            ),
        ];

        let wire = OpenAIBrain::convert_messages_to_openai(&messages, None);

        let roles: Vec<&str> = wire.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(
            roles,
            vec!["assistant", "tool", "tool", "user"],
            "a user turn must not be wedged between two tool replies"
        );
        assert_eq!(
            image_urls(&wire[3]),
            vec![
                format!("data:image/png;base64,{PNG_B64}"),
                format!("data:image/jpeg;base64,{JPEG_B64}"),
            ],
            "both images ride the one relay turn, in call order"
        );
    }

    /// No regression for ordinary tools. `data` is a plausible key on anything,
    /// which is why the screenshot path is gated on the tool name.
    #[test]
    fn an_ordinary_tool_result_is_left_exactly_as_it_was() {
        let payload = serde_json::json!({"data": PNG_B64, "base64": JPEG_B64});
        let messages = vec![tool_result("read_file", "call_1", payload.clone())];

        let wire = OpenAIBrain::convert_messages_to_openai(&messages, None);

        assert_eq!(wire.len(), 1, "no relay turn for a non-computer tool");
        assert_eq!(
            text_of(&wire[0]),
            serde_json::to_string(&payload).expect("serialises")
        );
    }

    /// A click or a keystroke returns no picture and must stay a text reply.
    #[test]
    fn a_computer_result_without_a_screenshot_stays_text() {
        let messages = vec![tool_result(
            "computer",
            "call_1",
            serde_json::json!({"output": "clicked", "success": true}),
        )];

        let wire = OpenAIBrain::convert_messages_to_openai(&messages, None);

        assert_eq!(wire.len(), 1, "nothing to relay");
        assert!(text_of(&wire[0]).contains("clicked"));
    }

    /// `app_controls` returns window pictures through the same field, and the
    /// Anthropic path already treats the two tools alike.
    #[test]
    fn an_app_controls_picture_is_relayed_too() {
        let messages = vec![tool_result(
            crate::agent::tools::anthropic_computer_use::APP_CONTROLS_TOOL,
            "call_1",
            serde_json::json!({"base64_image": PNG_B64}),
        )];

        let wire = OpenAIBrain::convert_messages_to_openai(&messages, None);

        assert_eq!(
            image_urls(wire.last().expect("a relay turn")),
            vec![format!("data:image/png;base64,{PNG_B64}")]
        );
        // The reply carried nothing but the blob, so it gets a sentence, not `{}`.
        assert!(text_of(&wire[0]).contains("Screenshot taken"));
    }

    /// A tool block that mixes a screenshot with an ordinary reply: both replies
    /// stay in the block, and only the picture is relayed.
    #[test]
    fn a_mixed_tool_block_relays_only_the_screenshot() {
        let messages = vec![
            assistant_tool_calls(&["call_1", "call_2"]),
            tool_result(
                "computer",
                "call_1",
                serde_json::json!({"base64_image": PNG_B64, "width": 1, "height": 1}),
            ),
            tool_result("read_file", "call_2", serde_json::json!({"content": "hi"})),
        ];

        let wire = OpenAIBrain::convert_messages_to_openai(&messages, None);

        let roles: Vec<&str> = wire.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(roles, vec!["assistant", "tool", "tool", "user"]);
        assert_eq!(
            image_urls(&wire[3]),
            vec![format!("data:image/png;base64,{PNG_B64}")],
            "one image, from the one reply that carried one"
        );
        assert!(
            text_of(&wire[2]).contains("hi"),
            "the plain reply is untouched"
        );
    }

    /// A screenshot followed by the person's next turn: the relay goes in
    /// between, so the picture still precedes what they said about it.
    #[test]
    fn a_relay_turn_lands_before_the_next_user_turn() {
        let messages = vec![
            assistant_tool_calls(&["call_1"]),
            tool_result(
                "computer",
                "call_1",
                serde_json::json!({"base64_image": PNG_B64, "width": 1, "height": 1}),
            ),
            Message::from_user("now click the red half", None),
        ];

        let wire = OpenAIBrain::convert_messages_to_openai(&messages, None);

        assert_eq!(wire.len(), 4);
        assert_eq!(
            image_urls(&wire[2]).len(),
            1,
            "the relay turn is the third message, not appended at the end"
        );
        assert_eq!(text_of(&wire[3]), "now click the red half");
    }

    /// The system prompt still leads the list, and a user attachment still
    /// works, so the relay did not displace the path it reuses.
    #[test]
    fn system_prompt_leads_and_user_attachments_still_convert() {
        let messages = vec![Message::from_user(
            "look",
            Some(vec!["data:image/png;base64,aGk=".to_string()]),
        )];

        let wire = OpenAIBrain::convert_messages_to_openai(&messages, Some("be useful"));

        assert_eq!(wire.len(), 2);
        assert_eq!(wire[0].role, "system");
        assert_eq!(text_of(&wire[0]), "be useful");
        assert_eq!(image_urls(&wire[1]), vec!["data:image/png;base64,aGk="]);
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
