//! # Juno's own computer tool, offered to the Claude CLI over MCP
//!
//! The Claude CLI runs its own agent loop in a subprocess, so anything it does
//! to the desktop happens outside Juno unless Juno hands it a tool. It used to
//! be handed `juno-cua`, a separate binary spawned as a stdio MCP server. That
//! worked, in the sense that the mouse moved. It also meant every mouse action
//! took a path through another process that knows nothing about Juno: the
//! smooth-movement setting was never read, the cursor overlay was never told,
//! and the person watching their pointer fly around had no indication that
//! Juno was the one doing it. Both features existed the whole time. Neither was
//! on the road the agent actually travelled.
//!
//! So Juno serves the tool itself. This is an MCP server inside the running
//! app, bound to loopback, whose `computer` tool is the same
//! [`run_computer_action`] the in-process provider calls. One implementation,
//! one cursor, one setting that means something.
//!
//! ## Shape
//!
//! Streamable HTTP, which the CLI accepts as `"type": "http"` in `--mcp-config`.
//! JSON-RPC 2.0 in, a single JSON response out; no SSE stream, because every
//! call here is one request and one answer.
//!
//! ## Who may call it
//!
//! Loopback only, plus a bearer token minted per app run and handed to the CLI
//! through the config file. Loopback alone is not a boundary: any process on
//! the machine can reach 127.0.0.1, and this tool moves the mouse and presses
//! keys. The token is what makes "only the child we spawned" true.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
    Json, Router,
};
use serde_json::{json, Value};
use tracing::{debug, error, info, warn};

use crate::agent::core::AgentError;
use crate::agent::providers::cli_approval;
use crate::agent::tools::anthropic_computer_use::{
    self, create_versioned_tools, run_computer_action,
};
use crate::agent::tools::mac_apps;
use crate::agent::tools::permission_policy::{self, PermissionMode};
use crate::agent::tools::risk_classifier;
use crate::agent::tools::schedule_tools;
use crate::agent::tools::screen_risk::ScreenHazard;
use crate::agent::tools::settings_tool;
use crate::agent::tools::tool_versioning::{ApiVersion, ToolVersionConfig};
use crate::constants::agent::tool_names;
use crate::state::{RiskLevel, ToolApprovalRequest};

/// The MCP protocol revision this server speaks.
const PROTOCOL_VERSION: &str = "2025-06-18";

/// Where the shell screen's `PreToolUse` hook posts (LAC-5010). Off the
/// `/mcp` route because the body is Claude Code's hook payload, not JSON-RPC.
const HOOK_ROUTE: &str = "/hook/pretooluse";

/// The overlay cursor identity for work the Claude CLI drives.
///
/// One identity, because the CLI is one agent however many turns it takes.
pub(crate) const CLI_CURSOR_ID: &str = "claude-cli";

/// The header MCP's streamable HTTP transport uses to name one client
/// connection. The server mints it on `initialize`; the client echoes it on
/// every later request. Each Claude CLI process opens its own connection, so
/// this is what tells two CLI sessions apart (LAC-9898).
///
/// It names a *connection*, which is one CLI process, and that is all it can
/// name. It is deliberately **not** how a step finds its owning
/// `AgentSession`: `initialize` happens once per process, before the warm
/// spare belongs to any conversation, and a persistent process then serves
/// many turns, each of which is its own session. A map from this header to a
/// session would bind nothing for the spare and go stale on the second turn.
/// [`CLAUDE_TOOL_USE_ID_META`] is per call, which is the granularity the
/// question actually has.
const MCP_SESSION_HEADER: &str = "mcp-session-id";

/// The cursor identity for the CLI connection that sent `headers`: one id per
/// connection, `claude-cli` when the client sent none (or a malformed one).
///
/// The id is a label only. The server keeps no per-connection state, so any
/// well-formed value is accepted; the bearer token (`authorized`) is what
/// gates the route. Only the first 8 characters are used, so two ids that
/// differ only after character 8 share a cursor, by design.
fn cursor_id_for(headers: &HeaderMap) -> String {
    let presented = headers
        .get(MCP_SESSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty() && v.len() <= 64)
        .filter(|v| v.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    match presented {
        Some(id) => format!("{CLI_CURSOR_ID}:{}", id.chars().take(8).collect::<String>()),
        None => CLI_CURSOR_ID.to_string(),
    }
}

/// The primary cursor slot: the CLI is one agent, so its cursor wears the
/// color chosen in Settings, Appearance, like any single run (see
/// `cursor_overlay::cursor_color`). This used to be a fixed systemPink; pink
/// is now one of the choices.
const CLI_CURSOR_COLOR: &str = crate::constants::ui::agent_session_colors::SLOT_0;

/// Where the server is listening, and the token that gets you in.
#[derive(Clone, Debug)]
pub struct Endpoint {
    pub url: String,
    /// Where the CLI's own `Bash` calls are read before they run (LAC-5010).
    /// Same server, same token, a different route: this one speaks Claude
    /// Code's `PreToolUse` hook shape rather than MCP.
    pub hook_url: String,
    pub token: String,
}

static ENDPOINT: OnceLock<Endpoint> = OnceLock::new();

#[derive(Clone)]
struct ServerState {
    app: tauri::AppHandle,
    token: String,
}

/// Start the server if it is not already up, and describe how to reach it.
///
/// Idempotent: the first query of the app's life pays for the bind, and every
/// query after it gets the same address back.
pub async fn ensure_running(app: &tauri::AppHandle) -> Result<Endpoint, AgentError> {
    if let Some(endpoint) = ENDPOINT.get() {
        return Ok(endpoint.clone());
    }

    let token = uuid::Uuid::new_v4().to_string();
    let state = ServerState {
        app: app.clone(),
        token: token.clone(),
    };

    let router = Router::new()
        .route("/mcp", post(handle_rpc))
        .route(HOOK_ROUTE, post(handle_shell_screen_hook))
        .with_state(state);

    // Port 0: the OS picks a free one. A fixed port would collide with a second
    // Juno, and with whatever else happens to want it.
    let listener = tokio::net::TcpListener::bind::<SocketAddr>(([127, 0, 0, 1], 0).into())
        .await
        .map_err(|e| {
            AgentError::ConfigurationError(format!("Could not start Juno's tool server: {e}"))
        })?;

    let addr = listener.local_addr().map_err(|e| {
        AgentError::ConfigurationError(format!("Could not read the tool server address: {e}"))
    })?;

    tauri::async_runtime::spawn(async move {
        if let Err(e) = axum::serve(listener, router).await {
            error!("[JunoMCP] Tool server stopped: {}", e);
        }
    });

    let endpoint = Endpoint {
        url: format!("http://{addr}/mcp"),
        hook_url: format!("http://{addr}{HOOK_ROUTE}"),
        token,
    };
    info!("[JunoMCP] Serving Juno's computer tool at {}", endpoint.url);

    // Another task may have won the race; either way one endpoint wins and
    // both callers get the same one.
    Ok(ENDPOINT.get_or_init(|| endpoint).clone())
}

/// Juno's own `computer` tool as the Claude CLI names it.
///
/// The CLI prefixes an MCP tool with the server it came from, so Juno's tool
/// arrives as `mcp__<server>__computer`, where `<server>` is the key
/// [`mcp_config`] writes. A test below fails if the two drift apart.
///
/// This is the name to match on, never the friendly one: [`friendly_tool_name`]
/// strips the prefix, and `computer` with the prefix off is a name anybody's
/// MCP server may use. Account connectors load by default (LAC-4056), so one
/// is reachable in an ordinary turn, and Juno does not run it (LAC-10031).
///
/// [`friendly_tool_name`]: crate::agent::tool_title::friendly_tool_name
pub const CLI_COMPUTER_TOOL: &str = "mcp__juno__computer";

/// The `--mcp-config` contents pointing the CLI at this server.
pub fn mcp_config(endpoint: &Endpoint) -> Value {
    json!({
        "mcpServers": {
            "juno": {
                "type": "http",
                "url": endpoint.url,
                "headers": {
                    "Authorization": format!("Bearer {}", endpoint.token)
                }
            }
        }
    })
}

/// How long the hook waits for Juno before giving up on it.
///
/// The answer is a pure function and a cached atomic read, so a healthy Juno
/// replies in under a millisecond. The limit is here for an unhealthy one:
/// curl writes nothing and exits non-zero, which Claude Code reads as "carry
/// on", so a wedged Juno costs the person five seconds per shell call rather
/// than their whole turn. Measured on `claude` 2.1.311.
const HOOK_TIMEOUT_SECS: u32 = 5;

/// The one header that gets `curl` into the hook route, as the entire contents
/// of the file `curl` reads it from.
///
/// A file, and not `-H 'Authorization: Bearer ...'`, because the hook command
/// is not Juno's own process: Claude Code hands it to `sh -c` on every `Bash`
/// call, and on macOS `ps` shows every user's argv. A token written into that
/// command is readable by any process on the machine for as long as each call
/// lasts, and it is the same token `/mcp` accepts, which moves the mouse and
/// presses keys (LAC-6475).
pub fn hook_auth_header(endpoint: &Endpoint) -> String {
    format!("Authorization: Bearer {}\n", endpoint.token)
}

/// The `--settings` contents that keep the CLI's own shell off the person's
/// screen while background mode is on (LAC-5010).
///
/// Passed only on the spawn that skips permissions, where `approve` is
/// unreachable and a hook is the one thing that still runs. Claude Code merges
/// settings sources rather than replacing them, so the person's own hooks in
/// `~/.claude/settings.json` and in the project still fire alongside this one;
/// verified on 2.1.311.
///
/// `header_file` holds [`hook_auth_header`] and nothing else, and is the
/// caller's to write at mode 0600; no secret appears here. `curl` has read
/// headers from a file since 7.55 (2017), so every macOS at or above Juno's
/// floor ships a `curl` well past it.
///
/// `curl` by absolute path: the hook runs through the person's shell, and a
/// `curl` shadowed on their `PATH` would turn the screen off silently.
pub fn shell_screen_settings(endpoint: &Endpoint, header_file: &Path) -> Result<Value, AgentError> {
    let header_file = single_quoted(header_file)?;
    Ok(json!({
        "hooks": {
            "PreToolUse": [{
                "matcher": cli_approval::BASH_TOOL,
                "hooks": [{
                    "type": "command",
                    "command": format!(
                        "/usr/bin/curl -s --max-time {HOOK_TIMEOUT_SECS} -X POST \
                         -H @{header_file} \
                         -H 'Content-Type: application/json' \
                         --data-binary @- '{}'",
                        endpoint.hook_url
                    ),
                }],
            }],
        }
    }))
}

/// Quote a path for the `sh -c` command line the hook becomes.
///
/// Refuses rather than escapes. The path is Juno's own, under the temporary
/// directory, so a single quote or a non-UTF-8 byte in it means something is
/// wrong that this function cannot fix, and the caller turns a refusal into a
/// spawn with no shell screen. A command that re-splits is worse than no
/// command.
fn single_quoted(path: &Path) -> Result<String, AgentError> {
    let refuse = |why: &str| {
        Err(AgentError::ConfigurationError(format!(
            "Cannot put {} on the shell screen's command line: {why}",
            path.display()
        )))
    };
    let Some(text) = path.to_str() else {
        return refuse("the path is not valid UTF-8");
    };
    if text.contains('\'') {
        return refuse("the path contains a single quote");
    }
    Ok(format!("'{text}'"))
}

/// Read one of the CLI's own shell calls before it runs (LAC-5010).
///
/// Neither MCP nor JSON-RPC: the body in is Claude Code's `PreToolUse`
/// payload and the body out is its hook answer. It is on this server because
/// the verdict needs the live app, the token boundary already exists here, and
/// one more route is cheaper than one more listener.
async fn handle_shell_screen_hook(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> impl IntoResponse {
    if !authorized(&headers, &state.token) {
        warn!("[JunoMCP] Rejected a shell screen hook with no valid token");
        return (StatusCode::UNAUTHORIZED, Json(json!({}))).into_response();
    }
    let answer = cli_approval::background_shell_hook_answer(&state.app, &payload).await;
    (StatusCode::OK, Json(answer)).into_response()
}

async fn handle_rpc(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    if !authorized(&headers, &state.token) {
        warn!("[JunoMCP] Rejected a request with no valid token");
        return (StatusCode::UNAUTHORIZED, Json(json!({}))).into_response();
    }

    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let id = request.get("id").cloned();

    // A notification has no id and expects no answer.
    let Some(id) = id else {
        debug!("[JunoMCP] Notification: {}", method);
        return StatusCode::ACCEPTED.into_response();
    };

    let outcome = match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "juno", "version": env!("CARGO_PKG_VERSION") }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_list() })),
        "tools/call" => call_tool(&state.app, &request, &cursor_id_for(&headers)).await,
        other => Err(RpcError::method_not_found(other)),
    };

    let body = match outcome {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": e.to_json() }),
    };
    (StatusCode::OK, response_headers(method), Json(body)).into_response()
}

/// `initialize` opens a connection: hand it an id the client will echo back.
/// Every other method answers with no extra headers.
fn response_headers(method: &str) -> HeaderMap {
    let mut extra = HeaderMap::new();
    if method == "initialize" {
        if let Ok(value) = axum::http::HeaderValue::from_str(&uuid::Uuid::new_v4().to_string()) {
            extra.insert(
                axum::http::HeaderName::from_static(MCP_SESSION_HEADER),
                value,
            );
        }
    }
    extra
}

fn authorized(headers: &HeaderMap, token: &str) -> bool {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|presented| presented == token)
}

/// The tools this server offers, in MCP's shape.
///
/// `computer`, the Mac app tools (LAC-4233), and `approve` (LAC-4058). Bash
/// and file editing are the CLI's own, and better there: it already has them,
/// they need no desktop, and routing them through Juno would add a hop for
/// nothing. What Juno has that the CLI does not is a pointer people can see,
/// typed access to Reminders, Calendar and Contacts, and a person to ask
/// before something goes out: `approve` is the CLI's
/// `--permission-prompt-tool`, routed into Juno's approval sheet.
fn tool_list() -> Vec<Value> {
    // Only the schema is served here. The CLI picks its own tool types, so the
    // Anthropic tool version on these definitions is never sent anywhere.
    let mut tools: Vec<Value> =
        create_versioned_tools(ToolVersionConfig::new(ApiVersion::Computer20251124))
            .into_iter()
            .filter(|tool| tool.name == "computer")
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "inputSchema": tool.input_schema,
                })
            })
            .collect();
    // The same definitions the API providers register: one schema, two roads.
    tools.extend(mac_apps::tool_definitions().into_iter().map(|tool| {
        json!({
            "name": tool.name,
            "description": tool.description,
            "inputSchema": tool.input_schema,
        })
    }));
    // Juno's own settings: find, show and change them, with the guardrail
    // settings refused (`settings::registry`).
    let settings = settings_tool::definition();
    tools.push(json!({
        "name": settings.name,
        "description": settings.description,
        "inputSchema": settings.input_schema,
    }));
    // Scheduled automations (LAC-8365): without these the CLI only sees the
    // account's cloud routine scheduler and proposes a UTC routine that never
    // reaches Settings > Automations.
    tools.extend(schedule_tools::definitions().into_iter().map(|tool| {
        json!({
            "name": tool.name,
            "description": tool.description,
            "inputSchema": tool.input_schema,
        })
    }));
    tools.push(json!({
        "name": cli_approval::APPROVE_TOOL_NAME,
        "description": "Internal: Juno's permission prompt. The Claude CLI calls this \
            automatically when a tool needs the person's approval. Never call it directly.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "tool_name": { "type": "string" },
                "input": { "type": "object" },
                "tool_use_id": { "type": "string" }
            },
            "required": ["tool_name", "input"]
        }
    }));
    tools
}

async fn call_tool(
    app: &tauri::AppHandle,
    request: &Value,
    cursor_id: &str,
) -> Result<Value, RpcError> {
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");

    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    if name == cli_approval::APPROVE_TOOL_NAME {
        return Ok(cli_approval::handle_approve(app, &arguments).await);
    }
    if name == tool_names::SETTINGS {
        return Ok(match settings_tool::run(app, arguments).await {
            Ok(value) => to_mcp_content(value),
            Err(e) => json!({
                "content": [{ "type": "text", "text": e }],
                "isError": true
            }),
        });
    }
    if schedule_tools::is_schedule_tool(name) {
        return Ok(
            match schedule_tools::run(app.clone(), name, arguments).await {
                Ok(value) => to_mcp_content(value),
                Err(e) => tool_error(&e),
            },
        );
    }
    if is_mac_app_tool(name) {
        // Before anything else, and before the send gate resolves a name through
        // Contacts: no system dialog lands unannounced.
        if let Some(early) = permissions_first(app, name, &arguments).await {
            return Ok(early);
        }
        let mode = permission_mode(app).await;
        return Ok(run_gated(
            name,
            arguments,
            mode,
            mac_apps::preview_send,
            |request| cli_approval::ask_person(app, request),
            mac_apps::dispatch,
        )
        .await);
    }
    if name != "computer" {
        return Err(RpcError::method_not_found(name));
    }

    // The CLI runs MCP tools without prompting, so this is the only ask.
    let hazard = anthropic_computer_use::screen_hazard_for(name, &arguments, None).await;
    let in_front = anthropic_computer_use::app_in_front();
    let mode = permission_mode(app).await;
    let asked = gate_computer(&arguments, hazard.clone(), mode, |request| {
        cli_approval::ask_person(app, request)
    })
    .await;
    match asked {
        ComputerGate::Run => {}
        ComputerGate::Allowed => match &hazard {
            Some(approved) => {
                if !anthropic_computer_use::still_lands_on(
                    approved, in_front, name, &arguments, None,
                )
                .await
                {
                    return Ok(tool_error(
                        "The screen changed while Juno was waiting, so it did not do this. \
                         Take a screenshot and look again.",
                    ));
                }
            }
            None => anthropic_computer_use::return_to_app(in_front).await,
        },
        ComputerGate::Refused(answer) => return Ok(answer),
    }

    // This task is the whole reason the step needs an owner handed to it: it is
    // an axum task serving a subprocess, so it inherits no session from the turn
    // that asked for the work. Inside the scope the step's rows carry their
    // `session_id` and the roster shows what the CLI is doing; outside it they
    // carry none, which is what every CLI `computer` step did until LAC-9971.
    let action = run_computer_action(app, arguments, None, cursor_id, CLI_CURSOR_COLOR);
    let outcome = match owning_session(&params) {
        Some(session) => crate::agent::tool_logger::scope_session(session, action).await,
        None => action.await,
    };
    match outcome {
        Ok(value) => Ok(to_mcp_content(value)),
        // A tool that failed is reported through `isError`, not as a protocol
        // error: the model is supposed to read it and try something else, and a
        // JSON-RPC error would end the turn instead.
        Err(e) => Ok(json!({
            "content": [{ "type": "text", "text": e }],
            "isError": true
        })),
    }
}

/// Where Claude Code puts its own `tool_use` id on a `tools/call`.
///
/// Vendor-specific and undocumented, so it is read defensively: a `claude`
/// that stops sending it leaves the step untagged, exactly as it was before
/// LAC-9971, rather than failing the call. Wire-verified present on 2.1.337,
/// on the one-shot path and on `--input-format stream-json`.
const CLAUDE_TOOL_USE_ID_META: &str = "claudecode/toolUseId";

/// Set once [`warn_missing_tool_use_id_once`] has had its say.
static MISSING_TOOL_USE_ID_SEEN: AtomicBool = AtomicBool::new(false);

/// The session that owns this call, named by the id the turn claimed.
///
/// `None` when the client sent no id Juno recognises, when the turn is one the
/// CLI started for itself, or when the step's claim has already been released.
fn owning_session(params: &Value) -> Option<std::sync::Arc<crate::agents::AgentSession>> {
    owning_session_noting(params, &MISSING_TOOL_USE_ID_SEEN)
}

/// [`owning_session`], with the no-id latch handed in.
///
/// The real latch is process-wide and other tests here call `owning_session`
/// with no-id params, so a test that read the real one would race them.
fn owning_session_noting(
    params: &Value,
    missing_id_seen: &AtomicBool,
) -> Option<std::sync::Arc<crate::agents::AgentSession>> {
    let tool_use_id = params
        .get("_meta")
        .and_then(|meta| meta.get(CLAUDE_TOOL_USE_ID_META))
        .and_then(Value::as_str);
    let Some(tool_use_id) = tool_use_id else {
        warn_missing_tool_use_id_once(missing_id_seen);
        return None;
    };
    let owner = crate::agent::tool_logger::step_owner(tool_use_id);
    if owner.is_none() {
        // Expected, so no louder than `debug`: the claim is made when the
        // reader task sees the streamed `tool_use`, so under load a call can
        // beat its own claim, and a turn the CLI started for itself is never
        // claimed at all. Either way the step runs, untagged.
        debug!("[JunoMCP] computer call {tool_use_id} is claimed by no session; the step runs untagged");
    }
    owner
}

/// Log, once per latch, that a `computer` call carried no usable
/// [`CLAUDE_TOOL_USE_ID_META`]. True when this call was the first.
///
/// The key is undocumented, so this is the tripwire for a `claude` upgrade
/// that drops it: without the id every CLI `computer` step quietly goes back
/// to the `session=-` rows LAC-9971 removed, and nothing else would say so.
/// Once, because the alternative is a line per mouse move.
fn warn_missing_tool_use_id_once(missing_id_seen: &AtomicBool) -> bool {
    let first = !missing_id_seen.swap(true, Ordering::SeqCst);
    if first {
        warn!(
            "[JunoMCP] A computer call arrived with no usable `{}` in `_meta`, so its step runs untagged. Either the client is not Claude Code, or this `claude` no longer sends the key (LAC-9971). Logged once per run.",
            CLAUDE_TOOL_USE_ID_META
        );
    }
    first
}

/// The permission preflight for one Mac app tool (`mac_apps::preflight`).
///
/// `None`: everything it needs is allowed (or was just allowed), so run it.
/// `Some(answer)`: hand this back as the tool's answer and do not run it. A
/// permission that was never asked becomes one line and a Continue button; the
/// system dialog comes up only after "continue" or the button.
async fn permissions_first(app: &tauri::AppHandle, name: &str, input: &Value) -> Option<Value> {
    use mac_apps::preflight::{self, Preflight};

    let asked = match preflight::preflight(name, input).await {
        Preflight::Clear => return None,
        Preflight::Blocked(answer) => return Some(to_mcp_content(answer)),
        Preflight::Ask(asked) => asked,
    };
    let request = preflight::ask_request(name, input, &asked);
    info!(
        "[JunoMCP] Asking before a system dialog: {}",
        request.description
    );
    match cli_approval::ask_person(app, request).await {
        Some(true) => match preflight::continue_after_ask(name, input, asked).await {
            Preflight::Clear => None,
            Preflight::Blocked(answer) => Some(to_mcp_content(answer)),
            Preflight::Ask(_) => Some(tool_error(preflight::NOT_ALLOWED_YET)),
        },
        Some(false) => Some(tool_error(preflight::NOT_CONTINUED)),
        None => Some(tool_error(preflight::NOT_ANSWERED)),
    }
}

fn is_mac_app_tool(name: &str) -> bool {
    mac_apps::tool_definitions()
        .iter()
        .any(|tool| tool.name == name)
}

/// The person's permission mode, or `None` when it could not be read.
///
/// Two ways to get `None`: no [`crate::settings::manager::SettingsManager`] in
/// state (the headless and test paths), or a settings file the store refuses
/// to open. A missing or malformed *section* is not one of them, because
/// `get_agent_settings` reads sections infallibly and degrades them to
/// defaults, so `Err` here means the store itself.
///
/// Separate from [`permission_mode`] because one caller cannot use a default.
/// A per-call gate that guesses [`PermissionMode::AskWhenRisky`] still asks
/// about risky work and still asks about everything Critical, so the guess is
/// safe there. The spawn-time read in `claude_cli::turn_environment` decides
/// whether anything can be asked at all, so a guess there is not recoverable
/// later in the turn, and it fails closed instead
/// ([`super::cli_approval::asks_before_every_change`]).
pub(crate) async fn permission_mode_known(app: &tauri::AppHandle) -> Option<PermissionMode> {
    use tauri::Manager;
    let manager = app.try_state::<crate::settings::manager::SettingsManager>()?;
    match manager.get_agent_settings().await {
        Ok(settings) => Some(PermissionMode::from_setting(&settings.permission_mode)),
        Err(e) => {
            warn!("[JunoMCP] Could not read the permission mode: {}", e);
            None
        }
    }
}

/// The person's permission mode, read fresh so a change in Settings applies to
/// the next call. Unreadable settings fall back to the default, which asks more
/// than "do not ask", never less.
///
/// Only for per-call gates, which keep the Critical floor whatever this
/// returns. The spawn-time decision reads [`permission_mode_known`] instead,
/// because there the default is weaker than a choice the person may have made.
pub(crate) async fn permission_mode(app: &tauri::AppHandle) -> PermissionMode {
    permission_mode_known(app).await.unwrap_or_default()
}

/// What the gate decided about one `computer` call.
#[derive(Debug, PartialEq)]
enum ComputerGate {
    /// Nothing to ask.
    Run,
    /// The person was asked and said yes.
    Allowed,
    /// The answer to hand back instead of running it.
    Refused(Value),
}

/// The `computer` tool's ask: what the keys do ([`risk_classifier`]) and what
/// the action lands on (`hazard`), the same two the in-process runner reads.
///
/// `ask` is a parameter so a test can answer without an app.
async fn gate_computer<Ask, AskFut>(
    input: &Value,
    hazard: Option<ScreenHazard>,
    mode: PermissionMode,
    ask: Ask,
) -> ComputerGate
where
    Ask: FnOnce(ToolApprovalRequest) -> AskFut,
    AskFut: std::future::Future<Output = Option<bool>>,
{
    let (risk, description, shown_input) = match hazard {
        // The input stays off the request: it may be the password.
        Some(hazard) => (RiskLevel::Critical, hazard.description(), json!({})),
        None => (
            risk_classifier::classify_risk("computer", input),
            permission_policy::describe_action("computer", input),
            input.clone(),
        ),
    };
    if !permission_policy::requires_approval(mode, &risk, false) {
        return ComputerGate::Run;
    }
    let request = ToolApprovalRequest::new(
        uuid::Uuid::new_v4().to_string(),
        "computer".to_string(),
        shown_input,
        description.clone(),
    )
    .with_risk(risk)
    .with_timeout(cli_approval::APPROVAL_TIMEOUT_SECS);

    match ask(request).await {
        Some(true) => {
            info!("[JunoMCP] Approved: {}", description);
            ComputerGate::Allowed
        }
        Some(false) => {
            info!("[JunoMCP] Declined: {}", description);
            ComputerGate::Refused(tool_error(
                "The person declined, so Juno did not do this. Tell them it was not done; \
                 they can ask again if they change their mind.",
            ))
        }
        None => {
            info!("[JunoMCP] No answer in time: {}", description);
            ComputerGate::Refused(tool_error(
                "No answer within 60 seconds, so Juno did not do this. Tell the person \
                 their approval was needed and no answer arrived; they can ask again.",
            ))
        }
    }
}

/// Run one Mac app tool behind Juno's own permission gate.
///
/// The CLI runs MCP tools without prompting, so without this a CLI turn could
/// delete a calendar event in a mode that promises to ask. The decision is the
/// same one the in-process runner makes: [`risk_classifier::classify_risk`]
/// then [`permission_policy::requires_approval`]. There is no standing "do not
/// ask again" on this path (the CLI's conversation is not one Juno keys grants
/// to), so `granted` is false; Critical asks regardless.
///
/// A send (a text or an email) asks the same way the in-process runner does:
/// the recipient is resolved first (`preview`), the ask carries the message
/// card, and the only answers that send are "send it" and the Send button. A
/// name that matches more than one person is answered with the candidates and
/// never asked about.
///
/// `preview` resolves a send, `ask` shows the sheet and `exec` runs the tool.
/// They are parameters so a test can pin the order without an app: a declined
/// ask never reaches `exec`.
async fn run_gated<Preview, PreviewFut, Ask, AskFut, Exec, ExecFut>(
    name: &str,
    input: Value,
    mode: PermissionMode,
    preview: Preview,
    ask: Ask,
    exec: Exec,
) -> Value
where
    Preview: FnOnce(String, Value) -> PreviewFut,
    PreviewFut: std::future::Future<Output = Result<mac_apps::send::SendDraft, Value>>,
    Ask: FnOnce(ToolApprovalRequest) -> AskFut,
    AskFut: std::future::Future<Output = Option<bool>>,
    Exec: FnOnce(String, Value) -> ExecFut,
    ExecFut: std::future::Future<Output = Result<Value, String>>,
{
    let risk = risk_classifier::classify_risk(name, &input);
    if permission_policy::requires_approval_for(name, mode, &risk, false) {
        let mut description = permission_policy::describe_action(name, &input);
        let mut timeout = cli_approval::APPROVAL_TIMEOUT_SECS;
        let mut message: Option<Value> = None;
        if risk_classifier::is_send_tool(name) {
            match preview(name.to_string(), input.clone()).await {
                Ok(draft) => {
                    description = draft.description();
                    timeout = mac_apps::send::SEND_TIMEOUT_SECS;
                    message = Some(draft.approval_payload());
                }
                // Nothing to ask about: ambiguous, unknown, no address.
                Err(answer) => return to_mcp_content(answer),
            }
        }
        let approval_id = uuid::Uuid::new_v4().to_string();
        let mut request = ToolApprovalRequest::new(
            approval_id.clone(),
            name.to_string(),
            input.clone(),
            description.clone(),
        )
        .with_risk(risk)
        .with_timeout(timeout);
        if let Some(target) = risk_classifier::extract_target_app(name, &input) {
            request = request.with_target_app(target);
        }
        if let Some(message) = message {
            request = request.with_message(message);
        }
        let is_send = request.is_send();

        let answer = ask(request).await;
        let correction = if is_send {
            mac_apps::send::take_correction(&approval_id)
        } else {
            None
        };
        match answer {
            Some(true) => info!("[JunoMCP] Approved: {}", description),
            Some(false) if is_send => {
                info!("[JunoMCP] Not sent: {}", description);
                return tool_error(&mac_apps::send::not_sent_text(correction.as_deref(), false));
            }
            None if is_send => {
                info!("[JunoMCP] No answer to a send: {}", description);
                return tool_error(&mac_apps::send::not_sent_text(None, true));
            }
            Some(false) => {
                info!("[JunoMCP] Declined: {}", description);
                return tool_error(
                    "The person declined, so Juno did not do this. Tell them it was not done; \
                     they can ask again if they change their mind.",
                );
            }
            None => {
                info!("[JunoMCP] No answer in time: {}", description);
                return tool_error(
                    "No answer within 60 seconds, so Juno did not do this. Tell the person \
                     their approval was needed and no answer arrived; they can ask again.",
                );
            }
        }
    }

    match exec(name.to_string(), input).await {
        Ok(value) => to_mcp_content(value),
        Err(e) => tool_error(&e),
    }
}

/// A tool that failed or was refused, in the shape the model reads and moves on
/// from. Never a JSON-RPC error: that would end the CLI's turn.
fn tool_error(text: &str) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": true
    })
}

/// Turn a computer-tool result into MCP content blocks.
///
/// A screenshot comes back as a struct carrying base64 PNG data, and MCP has a
/// block type for exactly that, so it goes across as an image the model can
/// look at rather than as a wall of base64 in a text block.
fn to_mcp_content(value: Value) -> Value {
    if let Some(image) = value.get("base64_image").and_then(Value::as_str) {
        let mut content = vec![json!({
            "type": "image",
            "data": image,
            "mimeType": image_mime_type(image)
        })];
        // What the picture is and how to read coordinates in it ("This
        // picture is only the Calculator window..."). Dropping it left the
        // model guessing which frame its coordinates were in.
        if let Some(note) = value.get("output").and_then(Value::as_str) {
            content.push(json!({ "type": "text", "text": note }));
        }
        return json!({ "content": content, "isError": false });
    }

    let text = match value.as_str() {
        Some(s) => s.to_string(),
        None => serde_json::to_string(&value).unwrap_or_else(|_| value.to_string()),
    };
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false
    })
}

/// Screenshots are JPEG and zoom crops are PNG; label each as what it is,
/// read from the first bytes of the base64.
fn image_mime_type(base64: &str) -> &'static str {
    if base64.starts_with("/9j/") {
        "image/jpeg"
    } else {
        "image/png"
    }
}

struct RpcError {
    code: i64,
    message: String,
}

impl RpcError {
    fn method_not_found(what: &str) -> Self {
        Self {
            code: -32601,
            message: format!("Unknown method or tool: {what}"),
        }
    }

    fn to_json(&self) -> Value {
        json!({ "code": self.code, "message": self.message })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn served(name: &str) -> Value {
        tool_list()
            .into_iter()
            .find(|tool| tool["name"] == name)
            .unwrap_or(Value::Null)
    }

    #[test]
    fn a_window_picture_carries_its_note_and_its_real_type() {
        let result = to_mcp_content(json!({
            "base64_image": "/9j/4AAQ",
            "output": "This picture is only the Calculator window"
        }));
        assert_eq!(result["content"][0]["mimeType"], "image/jpeg");
        assert_eq!(
            result["content"][1]["text"],
            "This picture is only the Calculator window"
        );
    }

    #[test]
    fn the_computer_tool_offers_elements_first() {
        let tools = tool_list();
        let schema = &tools[0]["inputSchema"]["properties"];
        assert!(schema["action"]["enum"]
            .as_array()
            .is_some_and(|actions| actions.contains(&json!("elements"))));
        assert!(schema["element"].is_object());
        assert!(tools[0]["description"]
            .as_str()
            .is_some_and(|d| d.contains("accessibility first")));
    }

    #[test]
    fn the_schedule_tools_are_offered_and_routed() {
        let names: Vec<String> = tool_list()
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_string))
            .collect();
        for name in [
            "create_scheduled_automation",
            "list_scheduled_automations",
            "delete_scheduled_automation",
        ] {
            assert!(names.iter().any(|n| n == name), "{name} not offered");
            assert!(schedule_tools::is_schedule_tool(name));
        }
        assert!(!schedule_tools::is_schedule_tool("computer"));
    }

    #[test]
    fn the_computer_settings_and_approve_tools_are_offered() {
        let tools = tool_list();
        // computer, settings, approve, and the three schedule tools (LAC-8365).
        assert_eq!(
            tools.len(),
            3 + schedule_tools::definitions().len() + mac_apps::tool_definitions().len()
        );
        assert_eq!(tools[0]["name"], "computer");
        assert!(
            tools[0]["inputSchema"]["properties"]["action"].is_object(),
            "the CLI needs the schema to call it"
        );
        // The permission prompt tool (LAC-4058) must exist on the server the
        // CLI is pointed at, or every gated call would hang and die.
        // Juno's own settings, so "change my voice" works on the CLI path.
        let settings = served("settings");
        assert!(settings["inputSchema"]["properties"]["action"].is_object());
        let approve = served("approve");
        assert!(approve["inputSchema"]["properties"]["tool_name"].is_object());
    }

    /// For tests where no send is involved: a preview must never be asked for.
    async fn no_preview(name: String, _input: Value) -> Result<mac_apps::send::SendDraft, Value> {
        panic!("{name} is not a send, so it is never previewed");
    }

    fn doug_draft(kind: mac_apps::send::SendKind) -> mac_apps::send::SendDraft {
        mac_apps::send::SendDraft {
            kind,
            recipient: mac_apps::recipients::Recipient {
                name: "Doug Keesler".to_string(),
                address: "+17045550100".to_string(),
                service: None,
            },
            subject: Some("Late".to_string()),
            body: "I'm running late".to_string(),
            attachments: Vec::new(),
        }
    }

    /// The send gate on the CLI path: both send tools ask in every mode, the
    /// ask carries the message card, and a no never sends.
    #[tokio::test]
    async fn a_send_over_mcp_asks_in_every_mode_with_the_message_card() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        for (name, kind) in [
            ("messages_send", mac_apps::send::SendKind::Text),
            ("mail_send", mac_apps::send::SendKind::Email),
        ] {
            for mode in [
                PermissionMode::AskFirst,
                PermissionMode::AskWhenRisky,
                PermissionMode::DontAsk,
            ] {
                let ran = Arc::new(AtomicBool::new(false));
                let ran_in = Arc::clone(&ran);
                let result = run_gated(
                    name,
                    json!({"to": "Doug", "body": "I'm running late", "subject": "Late"}),
                    mode,
                    move |_n: String, _i: Value| async move { Ok(doug_draft(kind)) },
                    move |request: ToolApprovalRequest| {
                        assert!(request.is_send(), "{name} {mode:?}");
                        let message = request.message.clone().unwrap_or(Value::Null);
                        assert_eq!(message["to"], "Doug Keesler");
                        assert!(message["prompt"]
                            .as_str()
                            .unwrap_or_default()
                            .ends_with("Say send it."));
                        async { Some(false) }
                    },
                    move |_name: String, _input: Value| {
                        ran_in.store(true, Ordering::SeqCst);
                        async { Ok(json!({"sent": true})) }
                    },
                )
                .await;
                assert!(
                    !ran.load(Ordering::SeqCst),
                    "{name} {mode:?} sent after a no"
                );
                assert_eq!(result["isError"], true);
                let text = result["content"][0]["text"].as_str().unwrap_or("");
                assert!(text.starts_with("Not sent"), "{name}: {text}");
            }
        }
    }

    #[tokio::test]
    async fn an_ambiguous_recipient_is_answered_without_asking_or_sending() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let touched = Arc::new(AtomicBool::new(false));
        let asked_in = Arc::clone(&touched);
        let ran_in = Arc::clone(&touched);
        let result = run_gated(
            "messages_send",
            json!({"to": "Doug", "body": "hi"}),
            PermissionMode::DontAsk,
            |_n: String, _i: Value| async {
                Err(json!({"ok": false, "sent": false, "candidates": ["Doug A", "Doug B"]}))
            },
            move |_request: ToolApprovalRequest| {
                asked_in.store(true, Ordering::SeqCst);
                async { Some(true) }
            },
            move |_name: String, _input: Value| {
                ran_in.store(true, Ordering::SeqCst);
                async { Ok(json!({"sent": true})) }
            },
        )
        .await;
        assert!(
            !touched.load(Ordering::SeqCst),
            "asked about or sent to an ambiguous name"
        );
        let text = result["content"][0]["text"].as_str().unwrap_or("");
        assert!(text.contains("Doug B"), "{text}");
    }

    #[test]
    fn every_mac_app_tool_is_offered() {
        let names = [
            "reminders_list",
            "reminders_create",
            "reminders_complete",
            "calendar_events",
            "calendar_create_event",
            "calendar_move_event",
            "calendar_delete_event",
            "contacts_find",
            "messages_send",
            "messages_recent",
            "facetime_call",
            "mail_unread",
            "mail_search",
            "mail_send",
            "mail_draft",
            "notes_create",
            "notes_append",
            "notes_search",
            "music_play",
            "maps_directions",
            "shortcuts_list",
            "shortcuts_run",
            "focus_set",
        ];
        for name in names {
            let tool = served(name);
            assert_eq!(tool["name"], name, "{name} is not served to the CLI");
            assert_eq!(
                tool["inputSchema"]["type"], "object",
                "{name} has no schema"
            );
            assert!(is_mac_app_tool(name));
        }
        assert_eq!(mac_apps::tool_definitions().len(), names.len());
        // Nothing else of Juno's rides along: the CLI has its own shell and files.
        for name in ["bash", "execute_bash", "browser_interact", "write_file"] {
            assert!(served(name).is_null(), "{name} must not be served");
            assert!(!is_mac_app_tool(name));
        }
    }

    /// The gate that matters on this path: the CLI never prompts for an MCP
    /// tool, so a Critical tool must reach Juno's sheet here, in every mode,
    /// and a no must mean it never runs.
    #[tokio::test]
    async fn a_critical_tool_over_mcp_asks_and_does_not_run_when_declined() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let name = "calendar_delete_event";
        assert_eq!(
            risk_classifier::classify_risk(name, &json!({"id": "abc@1"})),
            crate::state::RiskLevel::Critical
        );

        for mode in [
            PermissionMode::AskFirst,
            PermissionMode::AskWhenRisky,
            PermissionMode::DontAsk,
        ] {
            let asked = Arc::new(AtomicBool::new(false));
            let ran = Arc::new(AtomicBool::new(false));
            let asked_in = Arc::clone(&asked);
            let ran_in = Arc::clone(&ran);

            let result = run_gated(
                name,
                json!({"id": "abc@1"}),
                mode,
                no_preview,
                move |request: ToolApprovalRequest| {
                    asked_in.store(true, Ordering::SeqCst);
                    assert_eq!(request.tool_name, name);
                    assert_eq!(request.risk_level, crate::state::RiskLevel::Critical);
                    async { Some(false) }
                },
                move |_name: String, _input: Value| {
                    ran_in.store(true, Ordering::SeqCst);
                    async { Ok(json!({"deleted": true})) }
                },
            )
            .await;

            assert!(asked.load(Ordering::SeqCst), "{mode:?}: never asked");
            assert!(!ran.load(Ordering::SeqCst), "{mode:?}: ran after a no");
            assert_eq!(result["isError"], true, "{mode:?}");
            let text = result["content"][0]["text"].as_str().unwrap_or("");
            assert!(text.contains("declined"), "{mode:?}: {text}");
        }
    }

    #[tokio::test]
    async fn an_ordinary_computer_call_never_asks() {
        for input in [
            json!({"action": "left_click", "coordinate": [1, 2]}),
            json!({"action": "type", "text": "hello"}),
            json!({"action": "key", "text": "cmd+c"}),
        ] {
            let gate = gate_computer(&input, None, PermissionMode::AskWhenRisky, |_| async {
                panic!("asked about an ordinary action")
            })
            .await;
            assert_eq!(gate, ComputerGate::Run, "{input}");
        }
    }

    #[tokio::test]
    async fn a_password_field_asks_in_every_mode_without_the_password() {
        let input = json!({"action": "type", "text": "hunter2"});
        let gate = gate_computer(
            &input,
            Some(ScreenHazard::PasswordField),
            PermissionMode::DontAsk,
            |request| async move {
                assert_eq!(request.description, "Type into a password field");
                assert_eq!(request.tool_input, json!({}));
                Some(false)
            },
        )
        .await;
        assert!(matches!(gate, ComputerGate::Refused(_)));
    }

    #[tokio::test]
    async fn a_send_shortcut_asks_in_every_mode_and_runs_once_allowed() {
        let input = json!({"action": "key", "text": "cmd+Return"});
        let gate = gate_computer(&input, None, PermissionMode::DontAsk, |_| async {
            Some(true)
        })
        .await;
        assert_eq!(gate, ComputerGate::Allowed);
    }

    #[tokio::test]
    async fn a_read_runs_without_asking_and_a_failure_is_an_is_error() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let asked = Arc::new(AtomicBool::new(false));
        let asked_in = Arc::clone(&asked);
        let result = run_gated(
            "reminders_list",
            json!({}),
            PermissionMode::AskFirst,
            no_preview,
            move |_request: ToolApprovalRequest| {
                asked_in.store(true, Ordering::SeqCst);
                async { Some(true) }
            },
            |_name: String, _input: Value| async { Err("Reminders is off.".to_string()) },
        )
        .await;
        assert!(!asked.load(Ordering::SeqCst), "a read must not ask");
        assert_eq!(result["isError"], true);
        assert_eq!(result["content"][0]["text"], "Reminders is off.");
    }

    use std::path::PathBuf;

    #[test]
    fn two_cli_connections_get_two_cursor_ids() {
        let mut a = HeaderMap::new();
        a.insert(
            MCP_SESSION_HEADER,
            axum::http::HeaderValue::from_static("aaaaaaaa-1111"),
        );
        let mut b = HeaderMap::new();
        b.insert(
            MCP_SESSION_HEADER,
            axum::http::HeaderValue::from_static("bbbbbbbb-2222"),
        );
        assert_eq!(cursor_id_for(&a), "claude-cli:aaaaaaaa");
        assert_eq!(cursor_id_for(&b), "claude-cli:bbbbbbbb");
        assert_ne!(cursor_id_for(&a), cursor_id_for(&b));
    }

    /// The overlay spares and sweeps CLI cursors by `is_cli_cursor`; every id
    /// this server mints has to pass it, or that cursor is treated as a
    /// sessionless API run's and dropped when any query ends.
    #[test]
    fn every_cli_cursor_id_is_one_the_overlay_treats_as_cli() {
        let mut cases = vec![HeaderMap::new()];
        let long = "a".repeat(65);
        for value in [
            "aaaaaaaa-1111",
            "b",
            "0123456789abcdef",
            "not valid!",
            "",
            long.as_str(),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(
                MCP_SESSION_HEADER,
                axum::http::HeaderValue::from_str(value).expect("a valid header value"),
            );
            cases.push(headers);
        }
        for headers in &cases {
            let id = cursor_id_for(headers);
            assert!(
                crate::cursor_overlay::is_cli_cursor(&id),
                "{id} is minted for the CLI but the overlay would not treat it as one"
            );
        }
    }

    #[test]
    fn a_missing_or_malformed_session_header_keeps_the_shared_cursor() {
        assert_eq!(cursor_id_for(&HeaderMap::new()), CLI_CURSOR_ID);
        let mut bad = HeaderMap::new();
        bad.insert(
            MCP_SESSION_HEADER,
            axum::http::HeaderValue::from_static("has space"),
        );
        assert_eq!(cursor_id_for(&bad), CLI_CURSOR_ID);

        let with = |v: &str| {
            let mut h = HeaderMap::new();
            if let Ok(value) = axum::http::HeaderValue::from_str(v) {
                h.insert(MCP_SESSION_HEADER, value);
            }
            h
        };
        // Empty header.
        assert_eq!(cursor_id_for(&with("")), CLI_CURSOR_ID);
        // Longer than 64 characters, though every character is valid.
        assert_eq!(cursor_id_for(&with(&"a".repeat(65))), CLI_CURSOR_ID);
        assert_eq!(cursor_id_for(&with(&"a".repeat(64))), "claude-cli:aaaaaaaa");
        // Non-ASCII: `to_str` refuses it outright, so build the header from bytes.
        let mut non_ascii = HeaderMap::new();
        let bytes = axum::http::HeaderValue::from_bytes("caf\u{e9}-1234".as_bytes())
            .expect("header values accept obs-text bytes");
        non_ascii.insert(MCP_SESSION_HEADER, bytes);
        // Guard the premise: the header is present and non-empty, so it is the
        // ASCII filter, not a missing header, that sends this to the default.
        assert!(non_ascii
            .get(MCP_SESSION_HEADER)
            .is_some_and(|v| !v.is_empty()));
        assert_eq!(cursor_id_for(&non_ascii), CLI_CURSOR_ID);
    }

    #[test]
    fn two_ids_differing_only_after_char_8_share_a_cursor() {
        let with = |v: &'static str| {
            let mut h = HeaderMap::new();
            h.insert(MCP_SESSION_HEADER, axum::http::HeaderValue::from_static(v));
            h
        };
        assert_eq!(
            cursor_id_for(&with("aaaaaaaa-1111")),
            cursor_id_for(&with("aaaaaaaa-2222"))
        );
    }

    #[test]
    fn initialize_returns_a_fresh_session_id_and_nothing_else_does() {
        let first = response_headers("initialize");
        let second = response_headers("initialize");
        let a = first
            .get(MCP_SESSION_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let b = second
            .get(MCP_SESSION_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        assert!(a.is_some(), "initialize must mint mcp-session-id");
        assert_ne!(a, b, "each connection gets its own id");
        // What it mints must be an id cursor_id_for accepts.
        assert_ne!(cursor_id_for(&first), CLI_CURSOR_ID);
        assert!(response_headers("tools/call").is_empty());
        assert!(response_headers("ping").is_empty());
    }

    /// The key is spelled out here rather than taken from the constant: it is
    /// Claude Code's wire shape, measured on 2.1.337, and a change to the
    /// constant is a change to what Juno reads off the wire.
    #[tokio::test]
    async fn a_call_is_owned_by_the_session_that_claimed_its_tool_use_id() {
        let registry = crate::agents::AgentSessionRegistry::new(
            2,
            std::sync::Arc::new(crate::agent::input_arbiter::InputArbiter::new(
                std::time::Duration::from_millis(0),
            )),
        );
        let session = match registry.create("t".to_string()).await {
            Ok(session) => session,
            Err(e) => panic!("could not create a test session: {e}"),
        };
        let want = session.id().to_string();
        let _claim = crate::agent::tool_logger::scope_session(session, async {
            crate::agent::tool_logger::claim_step("toolu_mcp_owned")
        })
        .await;

        let params = json!({
            "name": "computer",
            "arguments": { "action": "screenshot" },
            "_meta": { "claudecode/toolUseId": "toolu_mcp_owned", "progressToken": 2 }
        });
        assert_eq!(
            owning_session(&params).map(|s| s.id().to_string()),
            Some(want)
        );
    }

    /// Every shape that names no session Juno is holding a step for. All of
    /// them run the action untagged, which is what it did before LAC-9971 —
    /// never a failed call.
    #[test]
    fn a_call_with_no_claimed_tool_use_id_has_no_owner() {
        for params in [
            // A client that sends no `_meta` at all: any MCP client but Claude Code.
            json!({ "name": "computer", "arguments": {} }),
            // `_meta`, but not this key.
            json!({ "name": "computer", "_meta": { "progressToken": 2 } }),
            // The key, with something that is not an id in it.
            json!({ "name": "computer", "_meta": { "claudecode/toolUseId": 7 } }),
            json!({ "name": "computer", "_meta": "claudecode/toolUseId" }),
            // A well-formed id that no turn claimed, or whose step is over.
            json!({ "name": "computer", "_meta": { "claudecode/toolUseId": "toolu_never_claimed" } }),
        ] {
            assert!(
                owning_session(&params).is_none(),
                "unexpected owner for {params}"
            );
        }
    }

    /// The tripwire for the undocumented `_meta` key going away, and the
    /// reason it is latched: one line per run, not one per mouse move.
    #[test]
    fn the_missing_tool_use_id_warning_fires_once_not_per_call() {
        let seen = AtomicBool::new(false);
        assert!(
            warn_missing_tool_use_id_once(&seen),
            "the first call is the one that logs"
        );
        for _ in 0..3 {
            assert!(
                !warn_missing_tool_use_id_once(&seen),
                "only the first call logs"
            );
        }
    }

    /// Which of the two no-owner cases gets which line. Every shape carrying
    /// no usable id is the key having gone missing, so it trips the
    /// once-per-run warning; a well-formed id Juno holds no claim for is
    /// expected (the reader task can lag the call, and a turn the CLI started
    /// for itself is never claimed) and gets the per-call `debug` instead, so
    /// it must not spend the warning.
    #[test]
    fn only_a_call_with_no_usable_tool_use_id_trips_the_warning() {
        for params in [
            json!({ "name": "computer", "arguments": {} }),
            json!({ "name": "computer", "_meta": { "progressToken": 2 } }),
            json!({ "name": "computer", "_meta": { "claudecode/toolUseId": 7 } }),
            json!({ "name": "computer", "_meta": "claudecode/toolUseId" }),
        ] {
            let seen = AtomicBool::new(false);
            assert!(owning_session_noting(&params, &seen).is_none());
            assert!(
                seen.load(Ordering::SeqCst),
                "{params} carries no usable id, so it should have tripped the warning"
            );
        }

        let unclaimed = json!({
            "name": "computer",
            "_meta": { "claudecode/toolUseId": "toolu_never_claimed" }
        });
        let seen = AtomicBool::new(false);
        assert!(owning_session_noting(&unclaimed, &seen).is_none());
        assert!(
            !seen.load(Ordering::SeqCst),
            "an id Juno holds no claim for is not the key having gone missing"
        );
    }

    fn test_endpoint() -> Endpoint {
        Endpoint {
            url: "http://127.0.0.1:51234/mcp".to_string(),
            hook_url: "http://127.0.0.1:51234/hook/pretooluse".to_string(),
            token: "secret".to_string(),
        }
    }

    /// LAC-5010. With "Ask before Juno sends" off the CLI spawns with
    /// `--dangerously-skip-permissions`, so `approve` is never called and a
    /// `PreToolUse` hook is the only thing left that still runs. These are the
    /// settings that install it.
    #[test]
    fn the_shell_screen_settings_point_at_the_hook_route() {
        let settings = shell_screen_settings(&test_endpoint(), Path::new("/tmp/hdr.txt"))
            .expect("a plain path is quotable");
        let entry = &settings["hooks"]["PreToolUse"][0];
        assert_eq!(entry["matcher"], "Bash");

        let hook = &entry["hooks"][0];
        assert_eq!(hook["type"], "command");
        let command = hook["command"].as_str().unwrap_or_default();
        assert!(
            command.contains("http://127.0.0.1:51234/hook/pretooluse"),
            "{command}"
        );
        // A dead server must not block the person's shell: curl writes
        // nothing on failure and exits non-zero, which the CLI reads as
        // "carry on". Measured on claude 2.1.311.
        assert!(command.contains("--max-time"), "{command}");
    }

    /// LAC-6475. Claude Code runs this command through `sh -c` on every `Bash`
    /// call, and on macOS `ps` shows every user's argv, so a token on the
    /// command line is a token any process on the machine can read for as long
    /// as the call lasts. The token is the one `/mcp` accepts, which moves the
    /// mouse. It travels in a 0600 file curl reads instead.
    #[test]
    fn the_shell_screen_settings_keep_the_token_off_the_command_line() {
        let endpoint = test_endpoint();
        let settings = shell_screen_settings(&endpoint, Path::new("/tmp/hdr.txt"))
            .expect("a plain path is quotable");
        let command = settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        assert!(!command.contains(&endpoint.token), "{command}");
        assert!(!command.contains("Bearer"), "{command}");
        assert!(!command.contains("Authorization"), "{command}");
        // Read from the file instead, by a path the shell cannot re-split.
        assert!(command.contains("-H @'/tmp/hdr.txt'"), "{command}");
    }

    /// The file's whole contents: one header line, in the shape `curl -H @file`
    /// reads.
    #[test]
    fn the_hook_auth_header_file_carries_the_token() {
        assert_eq!(
            hook_auth_header(&test_endpoint()),
            "Authorization: Bearer secret\n"
        );
    }

    /// Fail closed, again: the quoting refuses rather than escapes, so a path
    /// that would close the quote early gets no settings at all.
    #[test]
    fn a_header_path_holding_a_single_quote_is_refused() {
        let path = PathBuf::from("/tmp/it's-here.txt");
        assert!(shell_screen_settings(&test_endpoint(), &path).is_err());
    }

    /// Fail closed: a header path that cannot be quoted for the shell yields no
    /// settings at all, rather than a command that reads the wrong file or
    /// splits into something unintended.
    #[cfg(unix)]
    #[test]
    fn a_header_path_that_cannot_be_quoted_is_refused() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        // Not valid UTF-8, so there is no &str to quote.
        let path = PathBuf::from(OsStr::from_bytes(b"/tmp/\xff\xfehdr.txt"));
        assert!(shell_screen_settings(&test_endpoint(), &path).is_err());
    }

    #[test]
    fn the_config_points_at_the_server_and_carries_the_token() {
        let endpoint = test_endpoint();
        let config = mcp_config(&endpoint);
        let server = &config["mcpServers"]["juno"];
        assert_eq!(server["type"], "http");
        assert_eq!(server["url"], "http://127.0.0.1:51234/mcp");
        assert_eq!(server["headers"]["Authorization"], "Bearer secret");
    }

    /// `CLI_COMPUTER_TOOL` spells out a prefix this config decides. Renaming
    /// the server key here would silently stop every match on that constant
    /// from recognising Juno's own tool, which is the LAC-10031 bug again
    /// with the blame moved one file over.
    #[test]
    fn the_cli_tool_name_follows_the_server_key_in_the_config() {
        let config = mcp_config(&test_endpoint());
        let servers = config["mcpServers"]
            .as_object()
            .expect("mcpServers is an object");
        let keys: Vec<&String> = servers.keys().collect();
        assert_eq!(keys.len(), 1, "one server, so one prefix: {keys:?}");
        assert_eq!(
            CLI_COMPUTER_TOOL,
            format!("mcp__{}__computer", keys[0]).as_str(),
            "rename the server and CLI_COMPUTER_TOOL has to move with it"
        );
    }

    #[test]
    fn a_request_without_the_token_is_refused() {
        let mut headers = HeaderMap::new();
        assert!(!authorized(&headers, "secret"), "no header at all");
        headers.insert(
            axum::http::header::AUTHORIZATION,
            "Bearer wrong".parse().expect("valid header"),
        );
        assert!(!authorized(&headers, "secret"), "wrong token");
        headers.insert(
            axum::http::header::AUTHORIZATION,
            "Bearer secret".parse().expect("valid header"),
        );
        assert!(authorized(&headers, "secret"));
    }

    #[test]
    fn a_screenshot_crosses_as_an_image_not_as_base64_text() {
        let result = to_mcp_content(json!({
            "base64_image": "iVBORw0KGgo=",
            "original_width": 100,
            "original_height": 50
        }));
        assert_eq!(result["content"][0]["type"], "image");
        assert_eq!(result["content"][0]["mimeType"], "image/png");
        assert_eq!(result["isError"], false);
    }

    #[test]
    fn anything_else_crosses_as_text() {
        let result = to_mcp_content(json!({ "output": "done" }));
        assert_eq!(result["content"][0]["type"], "text");
        assert_eq!(result["isError"], false);
    }
}
