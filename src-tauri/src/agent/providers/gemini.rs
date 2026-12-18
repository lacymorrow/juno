use async_trait::async_trait;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::env;
use std::sync::{Arc, Mutex, PoisonError};
use tracing;

use super::attachments;
use crate::agent::core::{AgentAction, AgentError, Message, Role, ToolCall, ToolDefinition};
use crate::agent::traits::AgentBrain;

#[derive(Serialize, Debug)]
struct GeminiRequest {
    contents: Vec<GeminiContent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<GeminiTool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    system_instruction: Option<GeminiContent>,
    generation_config: GeminiGenerationConfig,
}

#[derive(Serialize, Debug, Clone)]
struct GeminiContent {
    role: String,
    parts: Vec<GeminiPart>,
}

/// A part of a request. Replies are read as [`GeminiReplyPart`] instead.
#[derive(Serialize, Debug, Clone)]
#[serde(untagged)]
enum GeminiPart {
    Text(GeminiTextPart),
    InlineData(GeminiInlineData),
    FunctionCall(GeminiFunctionCall),
    FunctionResponse(GeminiFunctionResponse),
}

#[derive(Serialize, Debug, Clone)]
struct GeminiTextPart {
    text: String,
}

#[derive(Serialize, Debug, Clone)]
struct GeminiInlineData {
    inline_data: GeminiBlob,
}

#[derive(Serialize, Debug, Clone)]
struct GeminiBlob {
    mime_type: String,
    /// Base64, without the `data:` prefix.
    data: String,
}

#[derive(Serialize, Debug, Clone)]
struct GeminiFunctionCall {
    function_call: GeminiFunctionCallData,
    #[serde(rename = "thoughtSignature", skip_serializing_if = "Option::is_none")]
    thought_signature: Option<String>,
}

#[derive(Serialize, Debug, Clone)]
struct GeminiFunctionCallData {
    id: String,
    name: String,
    args: Value,
}

#[derive(Serialize, Debug, Clone)]
struct GeminiFunctionResponse {
    function_response: GeminiFunctionResponseData,
}

#[derive(Serialize, Debug, Clone)]
struct GeminiFunctionResponseData {
    /// The id of the call this answers.
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    name: String,
    /// Always an object: Gemini rejects a bare string or array.
    response: Value,
}

impl GeminiContent {
    fn is_tool_results(&self) -> bool {
        self.parts
            .iter()
            .all(|part| matches!(part, GeminiPart::FunctionResponse(_)))
    }
}

#[derive(Serialize, Debug)]
struct GeminiTool {
    function_declarations: Vec<GeminiFunctionDeclaration>,
}

#[derive(Serialize, Debug)]
struct GeminiFunctionDeclaration {
    name: String,
    description: String,
    /// Juno's tool schemas are full JSON Schema (`additionalProperties`, type
    /// unions), which Gemini's `parameters` field rejects with a 400.
    #[serde(rename = "parametersJsonSchema")]
    parameters: Value,
}

#[derive(Serialize, Debug)]
struct GeminiGenerationConfig {
    temperature: f32,
    top_p: f32,
    top_k: i32,
    max_output_tokens: i32,
}

#[derive(Deserialize, Debug)]
struct GeminiResponse {
    /// Absent when the prompt itself was blocked.
    #[serde(default)]
    candidates: Vec<GeminiCandidate>,
    /// Token counts. Previously dropped as "unused"; the cost log reads it
    /// (LAC-4127). Defaulted, so a response without it still parses.
    #[serde(rename = "usageMetadata", default)]
    usage_metadata: GeminiUsageMetadata,
}

#[derive(Deserialize, Debug)]
struct GeminiCandidate {
    #[serde(default)]
    content: GeminiReplyContent,
    /// Why generation stopped (`STOP`, `MAX_TOKENS`, `SAFETY`). Recorded as
    /// the turn's outcome in the cost log; nothing else reads it.
    #[serde(rename = "finishReason", default)]
    finish_reason: Option<String>,
    // safety_ratings field removed - unused for performance
}

#[derive(Deserialize, Debug, Default)]
struct GeminiReplyContent {
    /// Absent when generation stopped before producing anything.
    #[serde(default)]
    parts: Vec<GeminiReplyPart>,
}

/// A part of a reply, in the REST API's camelCase. Every field is optional, so
/// a kind of part Juno does not read is skipped instead of failing the reply.
#[derive(Deserialize, Debug)]
struct GeminiReplyPart {
    #[serde(default)]
    text: Option<String>,
    /// True on a thought summary, which is not part of the answer.
    #[serde(default)]
    thought: bool,
    #[serde(rename = "functionCall", default)]
    function_call: Option<GeminiReplyCall>,
    #[serde(rename = "thoughtSignature", default)]
    thought_signature: Option<String>,
}

#[derive(Deserialize, Debug)]
struct GeminiReplyCall {
    #[serde(default)]
    id: Option<String>,
    name: String,
    /// Absent for a tool that takes nothing.
    #[serde(default)]
    args: Option<Value>,
}

/// Gemini's token counts.
///
/// `promptTokenCount` **includes** `cachedContentTokenCount`, as on OpenAI and
/// unlike Anthropic, so the cached part is subtracted out rather than billed
/// twice. Gemini bills cache *storage* by the hour rather than per written
/// token, so there is no cache-write count to record.
///
/// **`candidatesTokenCount` does NOT include `thoughtsTokenCount`**, and
/// thinking tokens are billed at the output rate: "response pricing is the sum
/// of output tokens and thinking tokens". Reading candidates alone under-costs
/// every thinking turn by the whole reasoning volume — silently, because the
/// analyzer recomputes from these same tokens and would agree. Every field
/// defaults: a model that is not thinking omits the field entirely, and some
/// preview models omit it even when they are.
#[derive(Deserialize, Debug, Default)]
struct GeminiUsageMetadata {
    #[serde(rename = "promptTokenCount", default)]
    prompt_token_count: u64,
    #[serde(rename = "candidatesTokenCount", default)]
    candidates_token_count: u64,
    #[serde(rename = "cachedContentTokenCount", default)]
    cached_content_token_count: u64,
    /// Reasoning tokens, billed at the output rate and reported apart from
    /// `candidatesTokenCount`.
    #[serde(rename = "thoughtsTokenCount", default)]
    thoughts_token_count: u64,
    /// Content a **server-side** tool pulled in on demand (search grounding,
    /// video frames, a transcript), billed as input. Juno sends only
    /// client-side function declarations, which ride in the ordinary prompt,
    /// so this should be zero on every request Juno makes — see the warning
    /// in the conversion below for what it means if it ever is not.
    #[serde(rename = "toolUsePromptTokenCount", default)]
    tool_use_prompt_token_count: u64,
}

impl From<&GeminiUsageMetadata> for crate::cost_log::TokenUsage {
    fn from(usage: &GeminiUsageMetadata) -> Self {
        // Google documents this as a bucket of its own, beside
        // `promptTokenCount` rather than inside it, but publishes no formula
        // tying the fields to the total. So it is added rather than ignored —
        // under-counting a real billed category is the failure this module
        // exists to prevent — and it says so out loud the first time it ever
        // happens, because the alternative reading would make this a double
        // count. It should never fire on Juno's own requests.
        if usage.tool_use_prompt_token_count > 0 {
            tracing::warn!(
                target: crate::cost_log::TARGET,
                "[CostLog] Gemini reported {} tool-use prompt tokens; counted as input. \
                 Juno sends no server-side tools, so verify this is not already \
                 inside promptTokenCount before trusting the figure.",
                usage.tool_use_prompt_token_count
            );
        }
        crate::cost_log::TokenUsage {
            input: usage
                .prompt_token_count
                .saturating_sub(usage.cached_content_token_count)
                .saturating_add(usage.tool_use_prompt_token_count),
            output: usage
                .candidates_token_count
                .saturating_add(usage.thoughts_token_count),
            cache_read: usage.cached_content_token_count,
            cache_write: 0,
        }
    }
}

const GEMINI_API_BASE: &str = crate::constants::api::endpoints::GEMINI_API_BASE;

/// Picture types sent inline. The image guide lists PNG, JPEG, WebP, HEIC and
/// HEIF (<https://ai.google.dev/gemini-api/docs/image-understanding>); GIF is
/// among the `Blob` reference's examples and `gemini-3.8-flash` accepted one
/// (checked 2026-12-01).
const GEMINI_IMAGE_TYPES: [&str; 6] = [
    "image/png",
    "image/jpeg",
    "image/webp",
    "image/gif",
    "image/heic",
    "image/heif",
];

/// Most base64 picture data put in one request. The image guide caps a whole
/// inline request at 20 MB and the file-input page says 100 MB, so this stays
/// under the smaller one with room for the text and tools.
const GEMINI_IMAGE_BUDGET: usize = 18 * 1024 * 1024;

/// Stands in for an earlier picture that is not being sent, so the model knows
/// there was one and the turn it was in is never empty.
const PICTURE_LEFT_OUT: &str = "[A picture attached here was not sent.]";

/// Google's documented stand-in for a function call it did not sign, such as
/// one another provider made earlier in the conversation
/// (<https://ai.google.dev/gemini-api/docs/thought-signatures>).
const UNSIGNED_CALL_SIGNATURE: &str = "skip_thought_signature_validator";

/// Thought signatures by tool call id.
type Signatures = HashMap<String, String>;

#[derive(Clone)]
pub struct GeminiBrain {
    client: Client,
    api_key: String,
    model: String,
    max_tokens: i32,
    system_prompt: Option<String>,
    temperature: f32,
    api_base: String,
    /// Gemini 3 rejects a replayed function call that lacks the signature it
    /// arrived with. The brain lives for the whole run, which covers the turn
    /// the API checks, so the signatures stay here and out of [`ToolCall`].
    signatures: Arc<Mutex<Signatures>>,
}

impl GeminiBrain {
    pub fn new(
        api_key: String,
        model: Option<String>,
        max_tokens: Option<i32>,
        system_prompt: Option<String>,
        temperature: Option<f32>,
    ) -> Result<Self, AgentError> {
        use crate::agent::providers::types::Provider;

        // Use centralized defaults from provider configuration
        let model = model.unwrap_or_else(|| Provider::Gemini.default_model().to_string());
        let max_tokens =
            max_tokens.unwrap_or(crate::constants::agent::config::DEFAULT_MAX_TOKENS_COMPACT);
        let temperature = temperature.unwrap_or(0.1); // Low temperature for consistent routing decisions

        Ok(GeminiBrain {
            client: Client::builder()
                .timeout(std::time::Duration::from_secs(120))
                .build()
                .map_err(|e| {
                    AgentError::ConfigurationError(format!("Failed to create HTTP client: {}", e))
                })?,
            api_key,
            model,
            max_tokens,
            system_prompt,
            temperature,
            api_base: GEMINI_API_BASE.to_string(),
            signatures: Arc::default(),
        })
    }

    /// Creates a new GeminiBrain from a CentralizedProviderConfig struct.
    /// The key is the saved one, else the GEMINI_API_KEY env var.
    /// Note: GeminiBrain uses i32 for max_tokens, CentralizedProviderConfig uses u32.
    pub fn from_config(config: &crate::settings::ProviderConfig) -> Result<Self, AgentError> {
        let api_key = crate::secrets::provider_key(&crate::agent::providers::Provider::Gemini)
            .or_else(|| env::var("GEMINI_API_KEY").ok())
            .ok_or_else(|| {
                AgentError::ConfigurationError(
                    "Gemini API key not found in settings or GEMINI_API_KEY env var".into(),
                )
            })?;
        let max_tokens = config.max_tokens.map(|t| t as i32);
        Self::new(
            api_key,
            config.model.clone(),
            max_tokens,
            config.system_prompt.clone(),
            config.temperature,
        )
    }

    /// Why this turn's pictures cannot go to Gemini, in words for the person.
    fn picture_problem(messages: &[Message]) -> Option<String> {
        let mut size = 0usize;
        for url in attachments::latest_user_images(messages) {
            let Some((_, data)) = attachments::readable(url, &GEMINI_IMAGE_TYPES) else {
                return Some(attachments::unreadable_reply(
                    "Gemini",
                    "PNG, JPEG, WebP, GIF, HEIC and HEIF",
                ));
            };
            size = size.saturating_add(data.len());
        }
        (size > GEMINI_IMAGE_BUDGET).then(|| {
            "That's more picture than Gemini takes in one message, so I haven't seen it. \
             Send fewer or smaller pictures and ask again."
                .to_string()
        })
    }

    /// The history as Gemini reads it. Every request carries all of it, so the
    /// newest pictures claim the size budget first. A message with nothing to
    /// say is left out: Gemini rejects a turn with no parts.
    /// Results of calls made together go back together, in one turn.
    fn build_contents(
        messages: &[Message],
        signatures: &Signatures,
    ) -> Result<Vec<GeminiContent>, AgentError> {
        let mut image_budget = GEMINI_IMAGE_BUDGET;
        let mut contents = Vec::new();
        for message in messages.iter().rev() {
            if message.role == Role::System {
                continue;
            }
            let content = Self::convert_message_to_gemini(message, &mut image_budget, signatures)?;
            if !content.parts.is_empty() {
                contents.push(content);
            }
        }
        contents.reverse();

        let mut grouped: Vec<GeminiContent> = Vec::with_capacity(contents.len());
        for content in contents {
            match grouped.last_mut() {
                Some(last) if last.is_tool_results() && content.is_tool_results() => {
                    last.parts.extend(content.parts)
                }
                _ => grouped.push(content),
            }
        }
        Ok(grouped)
    }

    fn convert_message_to_gemini(
        message: &Message,
        image_budget: &mut usize,
        signatures: &Signatures,
    ) -> Result<GeminiContent, AgentError> {
        let role = match message.role {
            Role::User => "user",
            Role::Assistant => "model",
            Role::System => {
                return Err(AgentError::LlmError(
                    "System messages should be passed via system_instruction parameter".to_string(),
                ))
            }
            Role::Tool => "user", // A function_response is the user side's turn
        };

        let mut parts = Vec::new();

        // Attached pictures go ahead of the words about them.
        if message.role == Role::User {
            for url in message.images.iter().flatten() {
                let picture = attachments::readable(url, &GEMINI_IMAGE_TYPES)
                    .filter(|(_, data)| data.len() <= *image_budget);
                parts.push(match picture {
                    Some((mime_type, data)) => {
                        *image_budget -= data.len();
                        GeminiPart::InlineData(GeminiInlineData {
                            inline_data: GeminiBlob { mime_type, data },
                        })
                    }
                    None => GeminiPart::Text(GeminiTextPart {
                        text: PICTURE_LEFT_OUT.to_string(),
                    }),
                });
            }
        }

        // Handle regular text content
        if !message.content.is_empty() && message.role != Role::Tool {
            parts.push(GeminiPart::Text(GeminiTextPart {
                text: message.content.clone(),
            }));
        }

        // Handle tool calls (for assistant messages)
        if let Some(tool_calls) = &message.tool_calls {
            for (index, tool_call) in tool_calls.iter().enumerate() {
                // Of calls made together, Gemini signs only the first.
                let thought_signature = signatures
                    .get(&tool_call.id)
                    .cloned()
                    .or_else(|| (index == 0).then(|| UNSIGNED_CALL_SIGNATURE.to_string()));
                parts.push(GeminiPart::FunctionCall(GeminiFunctionCall {
                    function_call: GeminiFunctionCallData {
                        id: tool_call.id.clone(),
                        name: tool_call.name.clone(),
                        args: tool_call.input.clone(),
                    },
                    thought_signature,
                }));
            }
        }

        // Handle tool results
        if message.role == Role::Tool {
            let tool_name = message.name.as_ref().ok_or_else(|| {
                AgentError::LlmError("Tool result message missing tool name".to_string())
            })?;

            let response = match serde_json::from_str::<Value>(&message.content) {
                Ok(object @ Value::Object(_)) => object,
                _ => serde_json::json!({ "output": message.content }),
            };

            parts.push(GeminiPart::FunctionResponse(GeminiFunctionResponse {
                function_response: GeminiFunctionResponseData {
                    id: message.tool_call_id.clone(),
                    name: tool_name.clone(),
                    response,
                },
            }));
        }

        Ok(GeminiContent {
            role: role.to_string(),
            parts,
        })
    }

    /// What a reply asks for: its tool calls, else its words as the answer.
    fn action_from_reply(&self, parts: Vec<GeminiReplyPart>) -> Result<AgentAction, AgentError> {
        let mut tool_calls = Vec::new();
        let mut text_content = String::new();
        let mut signatures = self
            .signatures
            .lock()
            .unwrap_or_else(PoisonError::into_inner);

        for part in parts {
            if let Some(call) = part.function_call {
                let id = call
                    .id
                    .unwrap_or_else(|| format!("call_{}", uuid::Uuid::new_v4()));
                if let Some(signature) = part.thought_signature {
                    signatures.insert(id.clone(), signature);
                }
                tool_calls.push(ToolCall {
                    id,
                    name: call.name,
                    input: call
                        .args
                        .unwrap_or_else(|| Value::Object(serde_json::Map::new())),
                });
            } else if let Some(text) = part.text.filter(|_| !part.thought) {
                text_content.push_str(&text);
            }
        }

        if !tool_calls.is_empty() {
            Ok(AgentAction::ExecuteTool(tool_calls))
        } else if !text_content.trim().is_empty() {
            // Words with no tool call end the turn; the runner would loop on
            // anything else.
            Ok(AgentAction::Finish(text_content))
        } else {
            Err(AgentError::LlmError(
                "Empty response from model".to_string(),
            ))
        }
    }

    fn convert_tool_definitions(tools: &[ToolDefinition]) -> Vec<GeminiFunctionDeclaration> {
        tools.iter().enumerate().map(|(index, tool)| {
            // Debug logging to identify problematic tools
            tracing::debug!("Converting tool {}: {} (index {})", tool.name, tool.description, index);

            // Validate and potentially fix the input schema for Gemini API compatibility
            let sanitized_schema = match &tool.input_schema {
                Value::Object(map) => {
                    let mut sanitized = map.clone();

                    // Ensure the schema follows JSON Schema format expected by Gemini
                    if !sanitized.contains_key("type") {
                        sanitized.insert("type".to_string(), Value::String("object".to_string()));
                    }

                    // Ensure properties is an object, not an array
                    if let Some(properties) = sanitized.get("properties") {
                        if !properties.is_object() {
                            tracing::warn!("Tool {} has invalid properties field (not an object), attempting to fix", tool.name);
                            sanitized.insert("properties".to_string(), Value::Object(serde_json::Map::new()));
                        }
                    } else {
                        sanitized.insert("properties".to_string(), Value::Object(serde_json::Map::new()));
                    }

                    // Ensure required is an array
                    if let Some(required) = sanitized.get("required") {
                        if !required.is_array() {
                            tracing::warn!("Tool {} has invalid required field (not an array), attempting to fix", tool.name);
                            sanitized.insert("required".to_string(), Value::Array(vec![]));
                        }
                    }

                    Value::Object(sanitized)
                }
                _ => {
                    tracing::warn!("Tool {} has invalid input_schema (not an object), using default", tool.name);
                    serde_json::json!({
                        "type": "object",
                        "properties": {},
                        "required": []
                    })
                }
            };

            tracing::debug!("Sanitized schema for tool {}: {}", tool.name, sanitized_schema);

            GeminiFunctionDeclaration {
                name: tool.name.clone(),
                description: tool.description.clone(),
                parameters: sanitized_schema,
            }
        }).collect()
    }
}

#[async_trait]
impl AgentBrain for GeminiBrain {
    async fn decide_next_action(
        &self,
        messages: &[Message],
        available_tools: &[ToolDefinition],
    ) -> Result<AgentAction, AgentError> {
        if let Some(reply) = Self::picture_problem(messages) {
            return Ok(AgentAction::Finish(reply));
        }
        let contents = {
            let signatures = self
                .signatures
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            Self::build_contents(messages, &signatures)?
        };

        // Prepare tools if available
        let tools = if !available_tools.is_empty() {
            Some(vec![GeminiTool {
                function_declarations: Self::convert_tool_definitions(available_tools),
            }])
        } else {
            None
        };

        // Prepare system instruction if available
        let system_instruction = self.system_prompt.as_ref().map(|prompt| GeminiContent {
            role: "user".to_string(),
            parts: vec![GeminiPart::Text(GeminiTextPart {
                text: prompt.clone(),
            })],
        });

        let request = GeminiRequest {
            contents,
            tools,
            system_instruction,
            generation_config: GeminiGenerationConfig {
                temperature: self.temperature,
                top_p: 0.95,
                top_k: 64,
                max_output_tokens: self.max_tokens,
            },
        };

        let url = format!("{}/{}:generateContent", self.api_base, self.model);

        // The API key goes in the x-goog-api-key header, never in the URL:
        // query strings end up in HTTP client logs, proxy logs, and error
        // messages (audit 2026-02-08 item #21).
        // Times the request for the cost log's `duration_ms`.
        let request_started = std::time::Instant::now();
        let response = self
            .client
            .post(&url)
            .header("x-goog-api-key", &self.api_key)
            .json(&request)
            .send()
            .await
            .map_err(|e| AgentError::LlmError(format!("HTTP request failed: {}", e)))?;

        if !response.status().is_success() {
            let status = response.status().as_u16();
            let error_text = response
                .text()
                .await
                .unwrap_or_else(|_| "Unknown error".to_string());
            if let Some(limit) =
                crate::agent::usage_limit::UsageLimit::from_http(status, &error_text, None)
            {
                return Err(AgentError::UsageLimit(limit));
            }
            return Err(AgentError::LlmError(format!("API error: {}", error_text)));
        }

        let gemini_response: GeminiResponse = response
            .json()
            .await
            .map_err(|e| AgentError::LlmError(format!("Failed to parse response: {}", e)))?;

        crate::cost_log::record_turn(
            &crate::agent::providers::types::Provider::Gemini,
            &self.model,
            (&gemini_response.usage_metadata).into(),
            request_started.elapsed().as_millis() as u64,
            gemini_response
                .candidates
                .first()
                .and_then(|c| c.finish_reason.as_deref())
                .unwrap_or("unknown"),
        );

        let candidate = gemini_response
            .candidates
            .into_iter()
            .next()
            .ok_or_else(|| AgentError::LlmError("No candidates in response".to_string()))?;

        self.action_from_reply(candidate.content.parts)
    }
}

impl Default for GeminiBrain {
    fn default() -> Self {
        // Default implementation should provide safe defaults
        // Using empty API key will fail when actually trying to use the provider
        Self {
            client: Client::builder()
                .timeout(std::time::Duration::from_secs(120))
                .build()
                .unwrap_or_else(|e| {
                    // `Default` cannot fail, so the fallback is an untimed
                    // client — which is exactly the hang this timeout exists
                    // to prevent. Say so loudly rather than degrade in
                    // silence; only a TLS backend failure gets here.
                    tracing::error!(
                        "Gemini HTTP client could not be built with a timeout ({}); \
                         falling back to a client with NO request timeout",
                        e
                    );
                    Client::new()
                }),
            api_key: String::new(),
            model: crate::agent::providers::types::Provider::Gemini
                .default_model()
                .to_string(),
            max_tokens: 8192,
            system_prompt: None,
            temperature: 0.1,
            api_base: GEMINI_API_BASE.to_string(),
            signatures: Arc::default(),
        }
    }
}

#[cfg(test)]
mod usage_metadata_tests {
    use super::*;
    use crate::cost_log::TokenUsage;

    fn usage(json: serde_json::Value) -> TokenUsage {
        let parsed: GeminiUsageMetadata =
            serde_json::from_value(json).expect("the fixture matches the struct");
        (&parsed).into()
    }

    /// The regression this module's doc comment is about. Gemini reports
    /// reasoning in `thoughtsTokenCount`, outside `candidatesTokenCount` and
    /// billed at the output rate. Reading candidates alone under-costs the
    /// turn by the entire thinking volume, and nothing downstream notices:
    /// the analyzer recomputes the cost from these same understated tokens
    /// and agrees with itself.
    #[test]
    fn thinking_tokens_are_output_tokens() {
        let usage = usage(serde_json::json!({
            "promptTokenCount": 120,
            "candidatesTokenCount": 40,
            "thoughtsTokenCount": 860,
            "totalTokenCount": 1020,
        }));

        assert_eq!(
            usage.output, 900,
            "40 answer tokens + 860 thinking tokens, not 40"
        );
        assert_eq!(usage.input, 120);
        assert_eq!(usage.cache_read, 0);
    }

    /// A thinking model that answers from thought alone still bills for it.
    #[test]
    fn a_turn_that_is_all_thinking_still_costs_output() {
        let usage = usage(serde_json::json!({
            "promptTokenCount": 10,
            "thoughtsTokenCount": 500,
        }));

        assert_eq!(usage.output, 500);
    }

    /// Not every model reports the field — a non-thinking model omits it, and
    /// some preview models omit it even while thinking. Absent must read as
    /// zero rather than failing the parse and costing the turn its whole row.
    #[test]
    fn an_absent_thoughts_field_reads_as_zero() {
        let usage = usage(serde_json::json!({
            "promptTokenCount": 100,
            "candidatesTokenCount": 25,
        }));

        assert_eq!(usage.output, 25);
        assert_eq!(usage.input, 100);
    }

    /// `promptTokenCount` is inclusive of the cached part, so the cached
    /// tokens are moved to `cache_read` rather than billed twice at the full
    /// input rate. Thinking tokens are unaffected by any of that.
    #[test]
    fn cached_tokens_come_out_of_input_and_leave_thinking_alone() {
        let usage = usage(serde_json::json!({
            "promptTokenCount": 5000,
            "cachedContentTokenCount": 4800,
            "candidatesTokenCount": 30,
            "thoughtsTokenCount": 200,
        }));

        assert_eq!(usage.input, 200, "5000 total prompt less 4800 cached");
        assert_eq!(usage.cache_read, 4800);
        assert_eq!(usage.output, 230);
        assert_eq!(usage.cache_write, 0, "Gemini bills cache storage by time");
    }

    /// Content a server-side tool pulled in is input-side and billed, so it is
    /// added rather than dropped. Juno sends no server-side tools, so this is
    /// a guard against a silent under-count rather than a path in use.
    #[test]
    fn tool_use_prompt_tokens_are_counted_as_input() {
        let usage = usage(serde_json::json!({
            "promptTokenCount": 300,
            "toolUsePromptTokenCount": 1200,
            "candidatesTokenCount": 15,
        }));

        assert_eq!(usage.input, 1500);
        assert_eq!(usage.output, 15);
    }

    /// Cache accounting must not underflow into a vast number when a provider
    /// reports a cached count larger than the prompt it came from.
    #[test]
    fn a_cached_count_larger_than_the_prompt_saturates_at_zero() {
        let usage = usage(serde_json::json!({
            "promptTokenCount": 10,
            "cachedContentTokenCount": 99,
        }));

        assert_eq!(usage.input, 0);
    }
}

#[cfg(test)]
mod picture_tests {
    use super::*;

    const PNG: &str = "data:image/png;base64,aGk=";

    fn sent(messages: &[Message]) -> Value {
        let contents = GeminiBrain::build_contents(messages, &Signatures::new()).expect("converts");
        serde_json::to_value(contents).expect("serializes")
    }

    #[test]
    fn an_attached_picture_is_sent_ahead_of_the_words() {
        let message = Message::from_user("what is this?", Some(vec![PNG.to_string()]));

        assert_eq!(
            sent(&[message])[0]["parts"],
            serde_json::json!([
                { "inline_data": { "mime_type": "image/png", "data": "aGk=" } },
                { "text": "what is this?" },
            ])
        );
    }

    #[test]
    fn a_picture_with_no_words_is_still_a_turn_with_something_in_it() {
        let message = Message::from_user("", Some(vec![PNG.to_string()]));

        let contents = sent(&[message]);

        assert_eq!(contents[0]["parts"].as_array().map(Vec::len), Some(1));
        assert!(contents[0]["parts"][0]["inline_data"].is_object());
    }

    #[test]
    fn a_message_with_nothing_in_it_is_left_out() {
        let messages = [
            Message::from_user("hello", None),
            Message::new(Role::Assistant, ""),
        ];

        assert_eq!(sent(&messages).as_array().map(Vec::len), Some(1));
    }

    #[tokio::test]
    async fn a_picture_gemini_cannot_read_is_said_plainly_without_a_request() {
        let message = Message::from_user("", Some(vec!["data:image/tiff;base64,aGk=".to_string()]));

        // The default brain has no key, so reaching the API would be an error.
        let action = GeminiBrain::default()
            .decide_next_action(&[message], &[])
            .await
            .expect("a reply, not an error");

        assert!(
            matches!(action, AgentAction::Finish(ref text) if text.contains("haven't seen it")),
            "{action:?}"
        );
    }

    #[test]
    fn an_earlier_unreadable_picture_does_not_block_later_turns() {
        let messages = [
            Message::from_user("", Some(vec!["data:image/tiff;base64,aGk=".to_string()])),
            Message::new(Role::Assistant, "I couldn't send that."),
            Message::from_user("never mind", None),
        ];

        assert!(GeminiBrain::picture_problem(&messages).is_none());
        assert_eq!(sent(&messages)[0]["parts"][0]["text"], PICTURE_LEFT_OUT);
    }

    #[test]
    fn the_newest_pictures_claim_the_size_budget() {
        let big = format!(
            "data:image/png;base64,{}",
            "a".repeat(GEMINI_IMAGE_BUDGET / 2 + 1)
        );
        let messages = [
            Message::from_user("first", Some(vec![big.clone()])),
            Message::from_user("second", Some(vec![big])),
        ];

        assert!(GeminiBrain::picture_problem(&messages).is_none());
        let contents =
            GeminiBrain::build_contents(&messages, &Signatures::new()).expect("converts");
        assert!(matches!(contents[0].parts[0], GeminiPart::Text(_)));
        assert!(matches!(contents[1].parts[0], GeminiPart::InlineData(_)));
    }

    #[test]
    fn a_turn_over_the_size_budget_is_said_plainly() {
        let huge = format!(
            "data:image/png;base64,{}",
            "a".repeat(GEMINI_IMAGE_BUDGET + 1)
        );
        let message = Message::from_user("look", Some(vec![huge]));

        assert!(GeminiBrain::picture_problem(&[message]).is_some());
    }
}

#[cfg(test)]
mod tool_turn_tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Serves the replies in order, one per connection, and returns the request
    /// bodies it was sent.
    async fn fake_gemini(
        replies: Vec<Value>,
    ) -> (String, tauri::async_runtime::JoinHandle<Vec<Value>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
        let base = format!("http://{}", listener.local_addr().expect("has an address"));
        let served = tauri::async_runtime::spawn(async move {
            let mut requests = Vec::new();
            for reply in replies {
                let (mut socket, _) = listener.accept().await.expect("accepts");
                let mut received = Vec::new();
                let request = loop {
                    let mut chunk = [0u8; 4096];
                    let read = socket.read(&mut chunk).await.expect("reads");
                    assert!(read > 0, "the request ended early");
                    received.extend_from_slice(&chunk[..read]);
                    let body = received
                        .windows(4)
                        .position(|window| window == b"\r\n\r\n")
                        .and_then(|end| serde_json::from_slice(&received[end + 4..]).ok());
                    if let Some(body) = body {
                        break body;
                    }
                };
                requests.push(request);
                let body = reply.to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                     content-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                socket
                    .write_all(response.as_bytes())
                    .await
                    .expect("replies");
            }
            requests
        });
        (base, served)
    }

    /// The shape `gemini-3.8-flash` replied with on 2026-12-01.
    fn reply(parts: Value) -> Value {
        json!({
            "candidates": [{
                "content": { "role": "model", "parts": parts },
                "finishReason": "STOP",
                "index": 0,
            }]
        })
    }

    fn tool_result(call: &ToolCall, content: &str) -> Message {
        let mut message = Message::new(Role::Tool, content);
        message.tool_call_id = Some(call.id.clone());
        message.name = Some(call.name.clone());
        message
    }

    fn calls(calls: Vec<ToolCall>) -> Message {
        let mut message = Message::new(Role::Assistant, "");
        message.tool_calls = Some(calls);
        message
    }

    #[tokio::test]
    async fn a_tool_call_then_a_plain_answer_finishes_the_turn() {
        let (base, served) = fake_gemini(vec![
            reply(json!([{
                "functionCall": { "id": "call_1", "name": "get_time", "args": { "city": "Paris" } },
                "thoughtSignature": "c2lnbmVk",
            }])),
            reply(json!([{ "text": "It is 14:00 in Paris.", "thoughtSignature": "bW9yZQ==" }])),
        ])
        .await;
        let brain = GeminiBrain {
            api_base: base,
            ..GeminiBrain::default()
        };
        let schema = json!({
            "type": "object",
            "properties": { "city": { "type": ["string", "null"] } },
            "additionalProperties": false,
        });
        let tools = [ToolDefinition {
            name: "get_time".to_string(),
            description: "The time in a city".to_string(),
            input_schema: schema.clone(),
            api_type: None,
            beta_flag: None,
        }];
        let mut messages = vec![Message::from_user("What time is it in Paris?", None)];

        let action = brain
            .decide_next_action(&messages, &tools)
            .await
            .expect("the tool call parses");
        let AgentAction::ExecuteTool(wanted) = action else {
            panic!("expected a tool call, got {action:?}");
        };
        assert_eq!(wanted.len(), 1);
        assert_eq!(wanted[0].name, "get_time");
        assert_eq!(wanted[0].input, json!({ "city": "Paris" }));

        messages.push(calls(wanted.clone()));
        messages.push(tool_result(&wanted[0], "14:00"));
        let action = brain
            .decide_next_action(&messages, &tools)
            .await
            .expect("the answer parses");
        assert!(
            matches!(action, AgentAction::Finish(ref text) if text == "It is 14:00 in Paris."),
            "{action:?}"
        );

        let requests = served.await.expect("served both requests");
        assert!(requests[0]["generation_config"]
            .get("response_mime_type")
            .is_none());
        assert_eq!(
            requests[0]["tools"][0]["function_declarations"][0]["parametersJsonSchema"],
            schema
        );
        assert_eq!(
            requests[1]["contents"],
            json!([
                { "role": "user", "parts": [{ "text": "What time is it in Paris?" }] },
                { "role": "model", "parts": [{
                    "function_call": { "id": "call_1", "name": "get_time", "args": { "city": "Paris" } },
                    "thoughtSignature": "c2lnbmVk",
                }] },
                { "role": "user", "parts": [{
                    "function_response": {
                        "id": "call_1", "name": "get_time", "response": { "output": "14:00" },
                    },
                }] },
            ])
        );
    }

    #[test]
    fn results_of_calls_made_together_share_one_turn() {
        let call = |id: &str| ToolCall {
            id: id.to_string(),
            name: "get_time".to_string(),
            input: json!({}),
        };
        let messages = [
            calls(vec![call("a"), call("b")]),
            tool_result(&call("a"), r#"{"time":"14:00"}"#),
            tool_result(&call("b"), "[1,2]"),
        ];

        let sent = serde_json::to_value(
            GeminiBrain::build_contents(&messages, &Signatures::new()).expect("converts"),
        )
        .expect("serializes");

        assert_eq!(sent.as_array().map(Vec::len), Some(2));
        // A call Gemini never signed gets the stand-in, on the first only.
        assert_eq!(
            sent[0]["parts"][0]["thoughtSignature"],
            UNSIGNED_CALL_SIGNATURE
        );
        assert!(sent[0]["parts"][1].get("thoughtSignature").is_none());
        assert_eq!(
            sent[1]["parts"][0]["function_response"]["response"],
            json!({ "time": "14:00" })
        );
        assert_eq!(
            sent[1]["parts"][1]["function_response"]["response"],
            json!({ "output": "[1,2]" })
        );
    }

    #[test]
    fn an_answer_is_final_whatever_words_it_uses() {
        let parts = serde_json::from_value(json!([
            { "text": "weighing it up", "thought": true },
            { "text": "Hello! " },
            { "text": "How can I help?", "thoughtSignature": "c2ln" },
        ]))
        .expect("parses");

        let action = GeminiBrain::default()
            .action_from_reply(parts)
            .expect("an action");

        assert!(
            matches!(action, AgentAction::Finish(ref text) if text == "Hello! How can I help?"),
            "{action:?}"
        );
    }

    #[test]
    fn a_reply_cut_off_before_any_part_still_parses() {
        let response: GeminiResponse = serde_json::from_value(json!({
            "candidates": [{ "content": { "role": "model" }, "finishReason": "MAX_TOKENS" }]
        }))
        .expect("parses");

        assert!(response.candidates[0].content.parts.is_empty());
    }
}
