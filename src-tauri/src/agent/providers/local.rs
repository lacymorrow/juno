//! The Local model provider: a model the person runs themselves, on this
//! computer or a server they own, behind an OpenAI-compatible endpoint
//! (LM Studio, Ollama, llama.cpp).
//!
//! The chat itself goes through [`super::openai::OpenAIBrain`], which only
//! needs a different URL and no key. This module owns what is specific to a
//! self-hosted endpoint: turning whatever address the person typed into the
//! one Juno calls, reading the models the endpoint serves, and remembering
//! whether it answered last time.
//!
//! Local is never picked for anyone. It is not a key provider and not a CLI
//! candidate in `startup_default`, so it is only ever active because a person
//! chose it.

use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Where LM Studio listens out of the box.
pub const DEFAULT_ENDPOINT: &str = "http://localhost:1234/v1";

/// The reply budget for a Local turn.
///
/// Reasoning models spend 800 or more tokens thinking before the first word of
/// the answer. At 600 they finish with an empty reply, so the budget is far
/// above what an answer needs.
pub const MAX_TOKENS: u32 = 16_384;

/// How long a chat request may take. A model that is not loaded yet is
/// loaded by the first request, which can take a minute or more, and a long
/// reasoning pass on a home GPU is slower than a hosted API.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(600);

/// How long to wait for the connection itself. A wrong address should say so
/// in seconds, not after the request timeout.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the model list may take. It is a metadata call.
const LIST_TIMEOUT: Duration = Duration::from_secs(8);

/// The environment variable that carries a key for a server that wants one.
/// Most do not, so nothing in Settings asks for it.
pub const API_KEY_ENV: &str = "LOCAL_API_KEY";

/// Turn what the person typed into the base URL Juno calls.
///
/// Accepts `localhost:1234`, `http://host:1234`, `http://host:1234/`,
/// `http://host:1234/v1` and `http://host:1234/v1/`, and returns the last
/// form for all of them. A pasted full endpoint
/// (`.../v1/chat/completions`, `.../v1/models`) is cut back to the base.
/// Blank means the default.
pub fn normalize_endpoint(raw: &str) -> String {
    let mut url = raw.trim().to_string();
    if url.is_empty() {
        return DEFAULT_ENDPOINT.to_string();
    }
    if !url.contains("://") {
        url = format!("http://{url}");
    }
    loop {
        let trimmed = url.trim_end_matches('/').to_string();
        let stripped = trimmed
            .strip_suffix("/chat/completions")
            .or_else(|| trimmed.strip_suffix("/models"))
            .unwrap_or(&trimmed)
            .to_string();
        if stripped == url {
            break;
        }
        url = stripped;
    }
    if url.ends_with("/v1") {
        url
    } else {
        format!("{url}/v1")
    }
}

/// The chat-completions URL for a normalized base.
pub fn chat_url(base: &str) -> String {
    format!("{}/chat/completions", base.trim_end_matches('/'))
}

/// The model-list URL for a normalized base.
pub fn models_url(base: &str) -> String {
    format!("{}/models", base.trim_end_matches('/'))
}

/// Hide any `user:pass@` before a URL reaches a message, the UI or the log.
///
/// `normalize_endpoint` keeps userinfo verbatim, because the server may want
/// it. Nothing that a person reads may carry it: every error and log line
/// lands in `~/Library/Logs/Juno`, which is kept a week, and
/// `.github/ISSUE_TEMPLATE/bug_report.yml` asks people to paste that log
/// into a public issue. The `***@` is left in place deliberately, so the
/// person can see their address carries a password and move it to
/// `LOCAL_API_KEY`.
///
/// Call this at the point of display. The URL Juno dials stays untouched.
pub fn redact_credentials(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    // `/` is ASCII, so the index `find` returns is a char boundary.
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    // Userinfo ends at the LAST `@` before the host, so split from the right.
    match authority.rsplit_once('@') {
        Some((_, host)) => format!("{scheme}://***@{host}{path}"),
        None => url.to_string(),
    }
}

/// What the person is told when their local server does not answer.
///
/// The redaction and the message live together so they cannot drift apart:
/// a caller cannot reach for the message and forget the redaction.
pub fn unreachable_message(chat_url: &str) -> String {
    format!(
        "Can't reach your local model at {}. Check that the server is running and the address in Settings is right.",
        redact_credentials(chat_url)
    )
}

/// The key to send, if the person's environment has one. Blank is none.
pub fn api_key_from_env() -> Option<String> {
    std::env::var(API_KEY_ENV)
        .ok()
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
}

#[derive(Deserialize)]
struct ModelList {
    #[serde(default)]
    data: Vec<ModelEntry>,
}

#[derive(Deserialize)]
struct ModelEntry {
    id: String,
}

/// The chat models in a `GET /models` body, in the order the server gave
/// them. Embedding models are left out: they cannot answer a question, and
/// LM Studio lists them beside the chat models. Anything that is not the
/// OpenAI list shape yields none.
///
/// The `embed` substring is a deliberate heuristic, not an oversight. There
/// is no field in the OpenAI list shape that says what a model is for, so
/// the name is all there is. A chat model with `embed` in its name is hidden
/// by it; that is the accepted cost of not offering a model that cannot
/// hold a conversation. Someone who needs such a model can type its id.
pub fn parse_models(body: &str) -> Vec<String> {
    let Ok(list) = serde_json::from_str::<ModelList>(body) else {
        return Vec::new();
    };
    let mut seen = Vec::<String>::new();
    for entry in list.data {
        let id = entry.id.trim().to_string();
        if id.is_empty() || id.to_lowercase().contains("embed") || seen.contains(&id) {
            continue;
        }
        seen.push(id);
    }
    seen
}

/// The model to run: the saved one while the endpoint still serves it,
/// otherwise the first model it lists. `None` when it lists none.
pub fn pick_model(saved: Option<&str>, listed: &[String]) -> Option<String> {
    let saved = saved.map(str::trim).filter(|m| !m.is_empty());
    match saved {
        Some(model) if listed.iter().any(|m| m == model) => Some(model.to_string()),
        _ => listed.first().cloned(),
    }
}

/// Why the endpoint could not be read, in words for the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListError {
    /// Nothing answered at the address.
    Unreachable,
    /// Something answered, but not with a model list.
    NotAnApi,
}

/// Ask the endpoint which models it serves.
pub async fn list_models(base: &str, api_key: Option<&str>) -> Result<Vec<String>, ListError> {
    let client = reqwest::Client::builder()
        .timeout(LIST_TIMEOUT)
        .build()
        .map_err(|_| ListError::Unreachable)?;
    let mut request = client.get(models_url(base));
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        request = request.bearer_auth(key);
    }
    let response = request.send().await.map_err(|_| ListError::Unreachable)?;
    if !response.status().is_success() {
        return Err(ListError::NotAnApi);
    }
    let body = response.text().await.map_err(|_| ListError::Unreachable)?;
    if serde_json::from_str::<ModelList>(&body).is_err() {
        return Err(ListError::NotAnApi);
    }
    Ok(parse_models(&body))
}

/// What Settings shows for the endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// The endpoint answered and serves at least one model.
    Ready,
    /// The endpoint answered and serves no chat model.
    Empty,
    /// Nothing usable answered at the address.
    Unreachable,
}

/// The answer to "is my local model there", for Settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    pub endpoint: String,
    pub state: State,
    pub models: Vec<String>,
    /// The model Juno will run: the saved one if it is still served, else
    /// the first listed. Empty when there are none.
    pub model: String,
}

impl Status {
    pub fn from_listing(
        endpoint: String,
        saved_model: Option<&str>,
        listing: Result<Vec<String>, ListError>,
    ) -> Self {
        match listing {
            Ok(models) if models.is_empty() => Status {
                endpoint,
                state: State::Empty,
                models,
                model: String::new(),
            },
            Ok(models) => {
                let model = pick_model(saved_model, &models).unwrap_or_default();
                Status {
                    endpoint,
                    state: State::Ready,
                    models,
                    model,
                }
            }
            Err(_) => Status {
                endpoint,
                state: State::Unreachable,
                models: Vec::new(),
                model: String::new(),
            },
        }
    }
}

/// What the last probe found, so the synchronous provider listing and the
/// connectivity monitor can answer without a network call of their own.
#[derive(Default)]
struct Last {
    endpoint: String,
    reachable: Option<bool>,
    first_model: Option<String>,
}

static LAST: Mutex<Option<Last>> = Mutex::new(None);

fn with_last<T>(f: impl FnOnce(&mut Last) -> T) -> T {
    let mut guard = LAST.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(Last::default))
}

/// Remember the endpoint the person has saved, and what a probe of it found.
pub fn record(status: &Status) {
    with_last(|last| {
        last.endpoint = status.endpoint.clone();
        last.reachable = Some(status.state != State::Unreachable);
        last.first_model = status.models.first().cloned();
    });
}

/// Remember the saved endpoint without having probed it.
pub fn remember_endpoint(endpoint: &str) {
    with_last(|last| {
        if last.endpoint != endpoint {
            last.endpoint = endpoint.to_string();
            last.reachable = None;
            last.first_model = None;
        }
    });
}

/// Whether the last probe reached the endpoint. Unknown counts as yes: the
/// provider is not marked down until something has said so.
pub fn last_known_reachable() -> bool {
    with_last(|last| last.reachable.unwrap_or(true))
}

/// The first model the last probe saw, for a brain built before Settings has
/// ever been asked.
pub fn last_known_first_model() -> Option<String> {
    with_last(|last| last.first_model.clone())
}

/// The host and port the connectivity probe should try: the saved endpoint's,
/// not a fixed hosted API.
pub fn probe_target() -> (String, u16) {
    let endpoint = with_last(|last| last.endpoint.clone());
    host_and_port(if endpoint.is_empty() {
        DEFAULT_ENDPOINT
    } else {
        &endpoint
    })
}

fn host_and_port(url: &str) -> (String, u16) {
    let (secure, rest) = match url.split_once("://") {
        Some(("https", rest)) => (true, rest),
        Some((_, rest)) => (false, rest),
        None => (false, url),
    };
    let authority = rest.split('/').next().unwrap_or(rest);
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let default_port = if secure { 443 } else { 80 };
    // A bracketed IPv6 literal keeps its colons inside the brackets.
    if let Some(stripped) = authority.strip_prefix('[') {
        if let Some((host, tail)) = stripped.split_once(']') {
            let port = tail
                .strip_prefix(':')
                .and_then(|p| p.parse().ok())
                .unwrap_or(default_port);
            return (host.to_string(), port);
        }
    }
    match authority.rsplit_once(':') {
        Some((host, port)) => match port.parse() {
            Ok(port) => (host.to_string(), port),
            Err(_) => (authority.to_string(), default_port),
        },
        None => (authority.to_string(), default_port),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_normalize_to_one_form() {
        for raw in [
            "http://localhost:1234/v1",
            "http://localhost:1234/v1/",
            "http://localhost:1234",
            "http://localhost:1234/",
            "localhost:1234",
            "  localhost:1234/v1  ",
            "http://localhost:1234/v1/chat/completions",
            "http://localhost:1234/v1/models/",
        ] {
            assert_eq!(normalize_endpoint(raw), "http://localhost:1234/v1", "{raw}");
        }
    }

    #[test]
    fn a_blank_endpoint_is_the_default_and_https_is_kept() {
        assert_eq!(normalize_endpoint(""), DEFAULT_ENDPOINT);
        assert_eq!(normalize_endpoint("   "), DEFAULT_ENDPOINT);
        assert_eq!(
            normalize_endpoint("https://gpu.example.com/v1/"),
            "https://gpu.example.com/v1"
        );
        assert_eq!(
            normalize_endpoint("100.111.32.113:1234"),
            "http://100.111.32.113:1234/v1"
        );
    }

    #[test]
    fn urls_are_built_from_the_base() {
        assert_eq!(chat_url("http://h:1/v1"), "http://h:1/v1/chat/completions");
        assert_eq!(models_url("http://h:1/v1/"), "http://h:1/v1/models");
    }

    #[test]
    fn redaction_hides_a_pasted_password_and_keeps_the_address_readable() {
        assert_eq!(
            redact_credentials("http://sam:hunter2@gpu.lan:1234/v1/chat/completions"),
            "http://***@gpu.lan:1234/v1/chat/completions"
        );
        // A username on its own is a credential hint; it goes too.
        assert_eq!(
            redact_credentials("https://sam@gpu.lan/v1"),
            "https://***@gpu.lan/v1"
        );
        // Userinfo ends at the LAST `@`, so a literal `@` in the password
        // must not leave the tail of it behind.
        assert_eq!(
            redact_credentials("http://sam:a@b@gpu.lan:1234/v1"),
            "http://***@gpu.lan:1234/v1"
        );
        // No credentials: the address must survive untouched, port and all.
        assert_eq!(
            redact_credentials("http://100.111.32.113:1234/v1"),
            "http://100.111.32.113:1234/v1"
        );
        assert_eq!(
            redact_credentials("http://[::1]:8080/v1"),
            "http://[::1]:8080/v1"
        );
        // No authority to parse: hand it back rather than mangle it.
        assert_eq!(redact_credentials("not a url"), "not a url");
    }

    #[test]
    fn the_unreachable_message_carries_no_password() {
        let message = unreachable_message(&chat_url(&normalize_endpoint(
            "http://sam:hunter2@gpu.lan:1234",
        )));
        assert!(
            !message.contains("hunter2"),
            "the password reached the message, which reaches ~/Library/Logs/Juno: {message}"
        );
        assert!(
            !message.contains("sam"),
            "the username reached the message: {message}"
        );
        // Still useful: it must name the address the person has to fix.
        assert!(message.contains("gpu.lan:1234"), "{message}");
    }

    #[test]
    fn models_parse_and_embeddings_are_filtered() {
        let body = r#"{"object":"list","data":[
            {"id":"qwen3.8-27b","object":"model"},
            {"id":"text-embedding-nomic-embed-text-v1.5","object":"model"},
            {"id":"Nomic-EMBED-v2"},
            {"id":"gemma-4","object":"model"},
            {"id":"gemma-4"}
        ]}"#;
        assert_eq!(parse_models(body), vec!["qwen3.8-27b", "gemma-4"]);
    }

    #[test]
    fn a_body_that_is_not_a_model_list_has_no_models() {
        assert!(parse_models("<html>nope</html>").is_empty());
        assert!(parse_models(r#"{"error":"x"}"#).is_empty());
        assert!(parse_models(r#"{"data":[]}"#).is_empty());
    }

    #[test]
    fn the_saved_model_wins_while_served_else_the_first_listed() {
        let listed = vec!["a".to_string(), "b".to_string()];
        assert_eq!(pick_model(Some("b"), &listed).as_deref(), Some("b"));
        assert_eq!(pick_model(Some("gone"), &listed).as_deref(), Some("a"));
        assert_eq!(pick_model(None, &listed).as_deref(), Some("a"));
        assert_eq!(pick_model(Some(" "), &listed).as_deref(), Some("a"));
        assert_eq!(pick_model(Some("a"), &[]), None);
    }

    #[test]
    fn status_covers_ready_empty_and_unreachable() {
        let ready = Status::from_listing(
            "http://h/v1".into(),
            Some("gone"),
            Ok(vec!["x".into(), "y".into()]),
        );
        assert_eq!(ready.state, State::Ready);
        assert_eq!(ready.model, "x");

        let empty = Status::from_listing("http://h/v1".into(), Some("x"), Ok(vec![]));
        assert_eq!(empty.state, State::Empty);
        assert!(empty.model.is_empty());

        let down =
            Status::from_listing("http://h/v1".into(), Some("x"), Err(ListError::Unreachable));
        assert_eq!(down.state, State::Unreachable);
        assert!(down.models.is_empty());

        let not_api = Status::from_listing("http://h/v1".into(), None, Err(ListError::NotAnApi));
        assert_eq!(not_api.state, State::Unreachable);
    }

    #[test]
    fn the_probe_target_comes_from_the_endpoint() {
        assert_eq!(
            host_and_port("http://100.111.32.113:1234/v1"),
            ("100.111.32.113".to_string(), 1234)
        );
        assert_eq!(
            host_and_port("https://gpu.example.com/v1"),
            ("gpu.example.com".to_string(), 443)
        );
        assert_eq!(
            host_and_port("http://gpu.example.com/v1"),
            ("gpu.example.com".to_string(), 80)
        );
        assert_eq!(
            host_and_port("http://[::1]:8080/v1"),
            ("::1".to_string(), 8080)
        );
    }

    /// Live smoke test against the person's own server. Ignored by default;
    /// run with `LOCAL_MODEL_ENDPOINT=http://host:1234/v1 cargo test -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn live_endpoint_lists_models_and_round_trips_a_tool_call() {
        let Ok(raw) = std::env::var("LOCAL_MODEL_ENDPOINT") else {
            return;
        };
        let base = normalize_endpoint(&raw);
        let models = list_models(&base, None).await.expect("endpoint answers");
        assert!(!models.is_empty(), "endpoint serves a chat model");
        let model = pick_model(std::env::var("LOCAL_MODEL_ID").ok().as_deref(), &models)
            .expect("a model to run");

        let brain = crate::agent::providers::openai::OpenAIBrain::for_endpoint(
            &base, None, model, None, None,
        )
        .expect("brain builds");
        use crate::agent::core::{AgentAction, Message, ToolDefinition};
        use crate::agent::traits::AgentBrain;
        let tool = ToolDefinition {
            name: "get_weather".to_string(),
            description: "Get the current weather for a city.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {"city": {"type": "string"}},
                "required": ["city"]
            }),
            api_type: None,
            beta_flag: None,
        };
        let action = brain
            .decide_next_action(
                &[Message::from_user(
                    "What is the weather in Paris? Use the tool.",
                    None,
                )],
                &[tool],
            )
            .await
            .expect("the model answers");
        match action {
            AgentAction::ExecuteTool(calls) => assert_eq!(calls[0].name, "get_weather"),
            _ => panic!("expected a tool call"),
        }
    }
}
