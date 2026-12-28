use crate::constants::events;
use chrono::{DateTime, Local};
use futures::FutureExt;
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};
use tracing::{error, info, warn};

tokio::task_local! {
    /// The agent session whose run this task belongs to (LAC-9898). Set around
    /// a run with [`scope_session`]; every step event emitted inside it is
    /// tagged with the session id, and sets and clears its `current_action`.
    static EVENT_SESSION: Arc<crate::agents::AgentSession>;
}

/// Run `fut` with `session` as the owner of every step event it emits.
///
/// Scopes on one session nest and overlap: the Claude CLI's turn runs inside
/// one, and each `computer` step it asks Juno's MCP server for opens another on
/// its own axum task. So the sweep that ends a run belongs to the *last* scope
/// out, not to every exit: the guard counts them (LAC-10028). Before that, two
/// batched `computer` calls blanked the roster as soon as the first finished,
/// while the second was still moving the pointer.
///
/// The scope count is also the ceiling on how many steps can be in flight, one
/// per scope, which is what keeps a step that never reports its end from
/// pinning the roster. See `CurrentAction::in_flight`.
pub async fn scope_session<F: std::future::Future>(
    session: Arc<crate::agents::AgentSession>,
    fut: F,
) -> F::Output {
    let _scope = session.enter_action_scope();
    EVENT_SESSION.scope(session.clone(), fut).await
}

/// Set while a roster broadcast is queued but has not started reading yet.
static SESSIONS_BROADCAST_PENDING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// The session this task runs for.
///
/// Only step and pending events are tagged with it (and drive the roster's
/// `current_action`). Stream, thinking and text events are not: the session
/// dots need none of them. Steps of the Claude CLI's `computer` tool run on
/// an axum task outside `scope_session`, so they carry no session either
/// (LAC-9967, needs an `Mcp-Session-Id` to session map).
fn event_session() -> Option<Arc<crate::agents::AgentSession>> {
    EVENT_SESSION.try_with(Arc::clone).ok()
}

/// The session this task is running for, if any.
pub fn current_session() -> Option<Arc<crate::agents::AgentSession>> {
    event_session()
}

/// The id of the session this task is running for, if any.
///
/// Private on purpose (LAC-10043). The scoped session names who a step is
/// *for*; it never says what a step may *do*.
///
/// This was the *ambient* route to it: no argument, so any call site anywhere
/// down an await chain could ask "whose step is this?" with nothing in a
/// signature to show it had. Module-private makes that one an E0603.
///
/// It does not make the question unaskable, and the narrower claim is the
/// honest one. [`step_owner`] stays exported because `juno_mcp` needs it, but
/// it takes the untrusted `tool_use_id` as an explicit parameter, so a gate
/// reaching for an owner has to name it and can be grepped for.
/// `only_the_mcp_path_reaches_a_scoped_session` is that grep, and it scans
/// every file rather than a list of gates, so a new one is caught by default.
fn current_session_id() -> Option<String> {
    event_session().map(|s| s.id().to_string())
}

/// Which session owns a step that some other task is going to run (LAC-9971).
///
/// [`scope_session`] carries the owner down one task's await chain, which is
/// enough for every step Juno runs itself. The Claude CLI's `computer` steps
/// are not among them: the CLI is a subprocess, so it calls Juno's own MCP
/// server over loopback and the action runs on an axum task that is inside no
/// scope at all. Without an owner those steps emit no `session_id`, set no
/// `current_action`, and the roster shows a session doing nothing while the
/// pointer moves across the screen.
///
/// The key is the CLI's own `tool_use` id. Juno reads it out of the stream
/// inside the turn's scope, and the CLI hands the same id back on the MCP call
/// in `params._meta["claudecode/toolUseId"]` (wire-verified on `claude`
/// 2.1.337, on both the one-shot and the `--input-format stream-json` paths).
/// Keying on the call rather than on the connection is what makes this right
/// for turn N of a persistent session and for an adopted warm spare: an
/// `Mcp-Session-Id` is minted once per CLI *process*, so it cannot name the
/// turn, and the one thing Juno could put in the `--mcp-config` to name a
/// process is a per-launch id, which that file cannot carry — it is
/// pid-scoped and shared, deliberately, so the warm spare's fingerprint
/// matches the turn that adopts it.
///
/// Codex names no step on its tool calls, only its thread, so a Codex turn
/// claims the thread id here and holds it until the turn ends (LAC-10367).
///
/// The id is attribution, not authorization. A `tools/call` presenting one
/// gets that session's *scope*, and scope reaches two things: the
/// `session_id` on the step's log rows, and the `current_action` the roster
/// shows (both in `emit_agent_event`). The action is built from the call's
/// own arguments before the owner is looked up, and nothing in the gates
/// reads the scoped session: `risk_classifier`, `permission_policy`,
/// `cli_approval` and `path_gate` mention it nowhere. So an id that is
/// guessed, replayed or merely stale buys a wrong name on a log line and a
/// wrong row in the roster, not a widened step. Keep it that way: a
/// permission decision that read the scoped session would turn a vendor
/// `_meta` field Juno does not control into a capability.
///
/// A `BTreeMap` because `BTreeMap::new` is a `const fn` and `HashMap::new` is
/// not, so this needs no `LazyLock` around it. It costs nothing: the map holds
/// one entry per in-flight out-of-band step (the width of one tool batch) or
/// Codex turn.
static STEP_OWNERS: std::sync::Mutex<std::collections::BTreeMap<String, StepClaim>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Hands out a distinct `generation` to every claim ever made. `const fn`, so
/// `STEP_OWNERS` stays a plain `static`.
static NEXT_STEP_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// What the map holds: the session, plus which claim put it there.
struct StepClaim {
    /// Identity of the *claim*, not of the session. See [`StepOwner`].
    generation: u64,
    session: Arc<crate::agents::AgentSession>,
}

/// One session's claim on one out-of-band step, released when dropped.
///
/// A guard rather than a `release` call so a claim cannot outlive the turn
/// that made it: the step's own bookkeeping holds it (see `PendingTools` on
/// the Claude CLI path), and every path that ends a step drops it, a dropped
/// future included. A leaked claim would pin a finished session in memory and
/// hand its id to whatever reused the `tool_use` id next.
///
/// The guard carries a `generation` because the key alone does not identify
/// what it owns (LAC-10026). A `tool_use` id is unique only as far as one CLI
/// turn, and `claim_step` replaces whatever sits under the key, so a second
/// claim on one id leaves the first guard holding a key whose entry is now
/// somebody else's. Removing by key there would evict the live claim and leave
/// the running step ownerless, the roster back to showing a session doing
/// nothing while the pointer moves, which is the whole defect LAC-9971 fixed.
/// `drop` therefore removes the entry only while it is still the one this
/// guard inserted. An `Arc::ptr_eq` on the session would not do: two claims by
/// the *same* session share one `Arc`, so ptr-equality calls the stale guard
/// the owner too. The token is per claim, which is the granularity the hazard
/// lives at.
pub struct StepOwner {
    tool_use_id: String,
    generation: u64,
}

/// Claim `tool_use_id` for the session in scope.
///
/// `None`, claiming nothing, when no session is in scope: the headless and
/// test paths, and a turn the CLI started on its own. Nothing is inserted in
/// that case, so there is nothing to leak and nothing to release.
pub fn claim_step(tool_use_id: &str) -> Option<StepOwner> {
    let session = event_session()?;
    // Relaxed: the only thing asked of this counter is that no two claims read
    // the same value, which `fetch_add` gives on its own. It orders no other
    // memory, and the map it guards is behind the mutex below.
    let generation = NEXT_STEP_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut owners = STEP_OWNERS.lock().ok()?;
    owners.insert(
        tool_use_id.to_string(),
        StepClaim {
            generation,
            session,
        },
    );
    Some(StepOwner {
        tool_use_id: tool_use_id.to_string(),
        generation,
    })
}

/// The session that owns `tool_use_id`, while its claim is still held.
///
/// The one exported route to a scoped session, and `juno_mcp::owning_session`
/// is meant to be its only caller. That is not a compile error, so it is held
/// by `only_the_mcp_path_reaches_a_scoped_session` instead: adding a caller
/// outside the MCP path, or a public function in this file that names a route
/// and returns a value, whatever it returns, fails that test rather than this
/// one.
pub fn step_owner(tool_use_id: &str) -> Option<Arc<crate::agents::AgentSession>> {
    let owners = STEP_OWNERS.lock().ok()?;
    let claim = owners.get(tool_use_id)?;
    Some(claim.session.clone())
}

impl Drop for StepOwner {
    fn drop(&mut self) {
        if let Ok(mut owners) = STEP_OWNERS.lock() {
            // Only if the entry is still the one this guard inserted. A
            // displaced guard releases nothing: the claim that displaced it
            // owns the step now, and owns taking it out.
            if owners
                .get(&self.tool_use_id)
                .is_some_and(|claim| claim.generation == self.generation)
            {
                owners.remove(&self.tool_use_id);
            }
        }
    }
}

/// What an event says about the roster: a step started, or one ended.
///
/// `None` for every other event, which leaves the roster alone.
enum StepBoundary {
    /// A step began, showing its title — or its tool name when the title is
    /// empty.
    Began(String),
    /// A step ended, however it ended.
    Ended,
}

fn step_boundary(payload: &AgentEventPayload) -> Option<StepBoundary> {
    match payload {
        AgentEventPayload::ToolCallRequest(p) => {
            let text = if p.title.trim().is_empty() {
                p.tool_name.clone()
            } else {
                p.title.clone()
            };
            Some(StepBoundary::Began(text))
        }
        AgentEventPayload::ToolCallResult(_) => Some(StepBoundary::Ended),
        _ => None,
    }
}

/// An event with its owning session beside it, serialized in one pass (a
/// result can carry a multi-megabyte screenshot, so no intermediate tree).
#[derive(Serialize, Clone)]
struct TaggedEvent<'a> {
    #[serde(flatten)]
    event: &'a AgentEvent,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<&'a str>,
}

/// Add `session_id` to an event or pending payload when a session owns it.
fn tag_session(mut value: Value, session_id: Option<String>) -> Value {
    if let (Some(id), Some(map)) = (session_id, value.as_object_mut()) {
        map.insert("session_id".to_string(), Value::String(id));
    }
    value
}

/// Type for tool usage events sent to the frontend
#[derive(Serialize, Clone)]
pub struct ToolUsageEntry {
    timestamp: u64,
    tool: String,
    inputs: Value,
    result: Option<Value>,
    success: bool,
    screenshot_base64: Option<String>, // Optional screenshot data
    show_timestamp: bool,              // New field to control timestamp display
    formatted_time: Option<String>,    // Pre-formatted time string for consistent display
}

/// Configuration for timestamp grouping (similar to Slack/Apple Messages)
struct TimestampGroupingConfig {
    /// Show timestamp if this many minutes have passed since last entry
    time_threshold_minutes: i64,
    /// Show timestamp if this many events have occurred since last timestamp
    event_threshold: usize,
    /// Always show timestamp on first entry of a session
    show_first_timestamp: bool,
    /// Time format for display (12h or 24h)
    use_24h_format: bool,
}

impl Default for TimestampGroupingConfig {
    fn default() -> Self {
        Self {
            time_threshold_minutes: 5, // Show timestamp every 5 minutes like Slack
            event_threshold: 10,       // Or every 10 events, whichever comes first
            show_first_timestamp: true,
            use_24h_format: false, // Default to 12h format (3:45 PM vs 15:45)
        }
    }
}

/// Helper function to determine if timestamp should be shown
fn should_show_timestamp(
    current_timestamp: u64,
    last_timestamp_shown: Option<u64>,
    events_since_last_timestamp: usize,
    config: &TimestampGroupingConfig,
) -> bool {
    // Always show first timestamp
    if last_timestamp_shown.is_none() && config.show_first_timestamp {
        return true;
    }

    // Check event threshold
    if events_since_last_timestamp >= config.event_threshold {
        return true;
    }

    // Check time threshold
    if let Some(last_ts) = last_timestamp_shown {
        let time_diff_minutes = (current_timestamp.saturating_sub(last_ts)) / (1000 * 60);
        if time_diff_minutes >= config.time_threshold_minutes as u64 {
            return true;
        }
    }

    false
}

/// Format timestamp for display based on configuration
fn format_timestamp(timestamp_ms: u64, use_24h: bool) -> String {
    let timestamp_secs = timestamp_ms / 1000;
    let dt = match DateTime::from_timestamp(timestamp_secs as i64, 0) {
        Some(utc_dt) => utc_dt.with_timezone(&Local),
        None => return "Invalid time".to_string(),
    };

    if use_24h {
        dt.format("%H:%M").to_string()
    } else {
        dt.format("%l:%M %p").to_string().trim().to_string()
    }
}

/// Enhanced tool usage entry creation with timestamp grouping
#[allow(clippy::too_many_arguments)]
fn create_tool_usage_entry(
    timestamp: u64,
    tool: String,
    inputs: Value,
    result: Option<Value>,
    success: bool,
    screenshot_base64: Option<String>,
    last_timestamp_shown: Option<u64>,
    events_since_last_timestamp: usize,
) -> ToolUsageEntry {
    let config = TimestampGroupingConfig::default();
    let show_timestamp = should_show_timestamp(
        timestamp,
        last_timestamp_shown,
        events_since_last_timestamp,
        &config,
    );

    let formatted_time = if show_timestamp {
        Some(format_timestamp(timestamp, config.use_24h_format))
    } else {
        None
    };

    ToolUsageEntry {
        timestamp,
        tool,
        inputs,
        result,
        success,
        screenshot_base64,
        show_timestamp,
        formatted_time,
    }
}

/// Wraps a tool execution with logging and event emission
pub async fn log_tool_execution<F>(
    app_handle: &AppHandle,
    tool_name: &str,
    inputs: Value,
    executor: F,
) -> Result<Value, String>
where
    F: FnOnce(Value) -> Result<Value, String>,
{
    use crate::state::AppState;

    // Record the start time
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;

    // Log tool invocation with enhanced formatting using new log formatter
    crate::utils::log_formatter::log_tool_start(tool_name, None);

    // Execute the tool
    let result = executor(inputs.clone());

    // Determine if execution was successful - handle Anthropic Computer Use API error format
    let success = match &result {
        Ok(output) => {
            // Check if this is an Anthropic error response (computer tools)
            !crate::agent::tools::anthropic_computer_use::is_anthropic_error_response(output)
        }
        Err(_) => false, // Traditional error format
    };

    // Enhanced success/error logging
    if success {
        info!("✅ Tool '{}' completed successfully", tool_name);
    } else {
        match &result {
            Ok(output) => {
                // Anthropic error format
                if let Some(error_msg) =
                    crate::agent::tools::anthropic_computer_use::extract_anthropic_error_message(
                        output,
                    )
                {
                    warn!("❌ Tool '{}' failed: {}", tool_name, error_msg);
                } else {
                    warn!(
                        "❌ Tool '{}' failed with unknown Anthropic error format",
                        tool_name
                    );
                }
            }
            Err(e) => {
                // Traditional error format
                warn!("❌ Tool '{}' failed: {}", tool_name, e);
            }
        }
    }

    // If this is a screenshot tool, we want to include the screenshot in the event
    // But only if the operation was successful
    let screenshot_base64 =
        if success && (tool_name == "capture_screenshot" || tool_name == "screenshot") {
            match &result {
                Ok(output) => {
                    if let Some(base64) = output.as_str() {
                        info!("📸 Screenshot captured successfully. Including in event.");
                        Some(base64.to_string())
                    } else {
                        warn!("Screenshot tool returned non-string result");
                        None
                    }
                }
                Err(e) => {
                    warn!("Screenshot capture failed: {}", e);
                    None
                }
            }
        } else {
            None
        };

    // Get timestamp tracking state from AppState
    let (last_timestamp_shown, events_since_last) =
        if let Some(state) = app_handle.try_state::<AppState>() {
            match state.timestamp_tracker.lock() {
                Ok(tracker) => (
                    tracker.last_timestamp_shown,
                    tracker.events_since_last_timestamp,
                ),
                Err(e) => {
                    warn!("Failed to acquire timestamp tracker lock: {}", e);
                    (None, 0) // Safe fallback
                }
            }
        } else {
            warn!("AppState not available for timestamp tracking");
            (None, 0)
        };

    // Create the enhanced tool usage entry with proper timestamp logic
    let entry = create_tool_usage_entry(
        timestamp,
        tool_name.to_string(),
        inputs,
        result.as_ref().ok().cloned(),
        success,
        screenshot_base64,
        last_timestamp_shown,
        events_since_last,
    );

    // Update the timestamp tracker in AppState
    if let Some(state) = app_handle.try_state::<AppState>() {
        match state.timestamp_tracker.lock() {
            Ok(mut tracker) => {
                tracker.record_event(timestamp, entry.show_timestamp);
            }
            Err(e) => {
                warn!("Failed to update timestamp tracker: {}", e);
                // Continue without updating - not critical for operation
            }
        }
    }

    // Emit the event to the frontend
    if let Some(window) = app_handle.get_window("main") {
        if let Err(e) = window.emit(events::tools::USAGE, entry) {
            warn!("Failed to emit tool-usage event: {}", e);
        }
    } else {
        warn!("Main window not found, cannot emit tool-usage event");
    }

    // Return the original result
    result
}

// Add a function to log async tool execution with proper timestamp grouping
pub async fn log_async_tool_execution<F>(
    app_handle: &AppHandle,
    tool_name: &str,
    input: Value,
    execution_future: F,
) -> Result<Value, String>
where
    F: std::future::Future<Output = Result<Value, String>> + Send,
{
    use crate::state::AppState;

    // Record the start time
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;

    // Log tool invocation with enhanced formatting using new log formatter
    crate::utils::log_formatter::log_tool_start(tool_name, None);

    // A panicking tool must not take the app down with it: the panic is caught
    // here and reported as a failed tool call, which the agent loop can show
    // and recover from.
    //
    // This only works while the build unwinds. Under `panic = "abort"` the
    // process dies before `catch_unwind` can return `Err`, so the guard below
    // compiles, reads as protection, and does nothing — which is exactly what
    // shipped until the release profile was corrected. Fail the build instead
    // of failing silently.
    #[cfg(panic = "abort")]
    compile_error!(
        "tool_logger relies on unwinding to contain a panicking tool, but this \
         build sets panic = \"abort\". Either restore panic = \"unwind\" in the \
         workspace Cargo.toml, or remove this catch_unwind and accept that any \
         tool panic aborts the whole app."
    );

    let result = std::panic::AssertUnwindSafe(execution_future)
        .catch_unwind()
        .await;

    // Determine if execution was successful and extract results
    let (success, final_result, screenshot_base64) = match result {
        Ok(Ok(output)) => {
            // Check if this is an Anthropic error response (computer tools)
            let is_anthropic_error =
                crate::agent::tools::anthropic_computer_use::is_anthropic_error_response(&output);
            let is_success = !is_anthropic_error;

            let mut final_screenshot_base64: Option<String> = None;

            // Extract screenshot only if operation was successful
            if is_success
                && (tool_name == "capture_screenshot"
                    || tool_name == "capture_element_screenshot"
                    || tool_name == "browser_screenshot"
                    || tool_name == "computer")
            {
                if let Some(s_val) = output.as_str() {
                    final_screenshot_base64 = Some(s_val.to_string());
                    info!("📸 Screenshot captured successfully. Including in event.");
                } else if let Some(obj) = output.as_object() {
                    // Handle cases where the output might be an object containing the base64 string
                    // Check multiple possible field names for screenshot data
                    if let Some(b64_val) = obj.get("base64_image").and_then(|v| v.as_str()) {
                        final_screenshot_base64 = Some(b64_val.to_string());
                        info!("📸 Screenshot extracted from tool output (base64_image field).");
                    } else if let Some(b64_val) = obj.get("base64").and_then(|v| v.as_str()) {
                        final_screenshot_base64 = Some(b64_val.to_string());
                        info!("📸 Screenshot extracted from tool output (base64 field).");
                    } else if let Some(b64_val) = obj.get("data").and_then(|v| v.as_str()) {
                        final_screenshot_base64 = Some(b64_val.to_string());
                        info!("📸 Screenshot extracted from tool output (data field).");
                    }
                }
            }

            if is_success {
                info!("✅ Tool '{}' completed successfully", tool_name);
                (true, Ok(output.clone()), final_screenshot_base64)
            } else {
                let error_msg =
                    crate::agent::tools::anthropic_computer_use::extract_anthropic_error_message(
                        &output,
                    )
                    .unwrap_or_else(|| "Unknown Anthropic error".to_string());
                warn!("❌ Tool '{}' failed: {}", tool_name, error_msg);
                (false, Err(error_msg), None)
            }
        }
        Ok(Err(e)) => {
            warn!("❌ Tool '{}' failed: {}", tool_name, e);
            (false, Err(e.clone()), None)
        }
        Err(panic_payload) => {
            let err_msg = if let Some(s) = panic_payload.downcast_ref::<String>() {
                format!("Tool {} panicked: {}", tool_name, s)
            } else if let Some(s) = panic_payload.downcast_ref::<&str>() {
                format!("Tool {} panicked: {}", tool_name, s)
            } else {
                format!("Tool {} panicked with unknown type.", tool_name)
            };
            error!("{}", err_msg);
            (false, Err(err_msg.clone()), None)
        }
    };

    // Get timestamp tracking state from AppState
    let (last_timestamp_shown, events_since_last) =
        if let Some(state) = app_handle.try_state::<AppState>() {
            match state.timestamp_tracker.lock() {
                Ok(tracker) => (
                    tracker.last_timestamp_shown,
                    tracker.events_since_last_timestamp,
                ),
                Err(e) => {
                    warn!("Failed to acquire timestamp tracker lock: {}", e);
                    (None, 0) // Safe fallback
                }
            }
        } else {
            warn!("AppState not available for timestamp tracking");
            (None, 0)
        };

    // Create the enhanced tool usage entry with proper timestamp logic
    let entry = create_tool_usage_entry(
        timestamp,
        tool_name.to_string(),
        input,
        final_result.as_ref().ok().cloned(),
        success,
        screenshot_base64,
        last_timestamp_shown,
        events_since_last,
    );

    // Update the timestamp tracker in AppState
    if let Some(state) = app_handle.try_state::<AppState>() {
        match state.timestamp_tracker.lock() {
            Ok(mut tracker) => {
                tracker.record_event(timestamp, entry.show_timestamp);
            }
            Err(e) => {
                warn!("Failed to update timestamp tracker: {}", e);
                // Continue without updating - not critical for operation
            }
        }
    }

    // Emit the event to the frontend
    if let Some(window) = app_handle.get_window("main") {
        if let Err(e) = window.emit(events::tools::USAGE, entry) {
            warn!("Failed to emit tool-usage event: {}", e);
        }
    } else {
        warn!("Main window not found, cannot emit tool-usage event");
    }

    // Return the original result
    final_result
}

// NEW: Define the structure for our generic agent event
#[derive(Clone, Debug, Serialize)]
struct AgentEvent {
    #[serde(rename = "type")]
    event_type: String, // "thinking", "tool_call_request", "tool_call_result", "screenshot"
    payload: AgentEventPayload,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Serialize)]
#[serde(untagged)] // Allows payload to be one of the variants without a type field in payload itself
enum AgentEventPayload {
    Thinking(ThinkingPayload),
    ToolCallRequest(ToolCallRequestPayload),
    ToolCallResult(ToolCallResultPayload),
    Screenshot(ScreenshotPayload),
    GenericContent(GenericContentPayload),
}

#[derive(Clone, Debug, Serialize)]
struct ThinkingPayload {
    content: String,
}

#[derive(Clone, Debug, Serialize)]
struct ToolCallRequestPayload {
    tool_name: String,
    /// One verb phrase for the row ("Reading cleanup.rs"), from
    /// `agent::tool_title`. Empty for `computer`, whose AX title the frontend
    /// still builds. Never carries typed text, file contents or tokens.
    title: String,
    /// The provider's id for this call; the result row carries the same one so
    /// the frontend merges by id, not by "last row with no success yet".
    tool_use_id: Option<String>,
    tool_args: Value,        // Keep as Value for flexibility
    content: Option<String>, // Optional descriptive content
    // NEW: Dynamic tool metadata for intelligent notifications
    tool_category: Option<String>, // Tool category for dynamic icon/message selection
    tool_description: Option<String>, // Tool description for context
    notification_level: String,    // "silent", "minimal", "standard", "detailed"
    estimated_duration: Option<String>, // "instant", "short", "medium", "long"
}

#[derive(Clone, Debug, Serialize)]
struct ToolCallResultPayload {
    tool_name: String,
    tool_use_id: Option<String>,
    /// The step was cut short (Escape, Stop, turn end, process death), not
    /// finished or failed. Always paired with `success: false`. Rust decides
    /// this; the frontend never derives it.
    stopped: bool,
    tool_output: Value, // Keep as Value
    success: bool,
    content: Option<String>,           // Optional descriptive content
    screenshot_base64: Option<String>, // Optional screenshot from the tool
    // NEW: Additional result metadata
    tool_category: Option<String>, // Tool category for consistent handling
    execution_time_ms: Option<u64>, // Actual execution time for performance tracking
    notification_level: String,    // Match the request level
}

#[derive(Clone, Debug, Serialize)]
struct ScreenshotPayload {
    screenshot_base64: String,
    content: Option<String>, // Optional descriptive content like "AI captured a screenshot"
}

#[derive(Clone, Debug, Serialize)]
struct GenericContentPayload {
    content: String,
}

// NEW: Streaming event payloads
#[derive(Clone, Debug, Serialize)]
#[allow(dead_code)]
struct StreamingTextPayload {
    chunk: String,
    message_id: Option<String>, // Optional message ID to track which response this belongs to
}

#[derive(Clone, Debug, Serialize)]
#[allow(dead_code)]
struct StreamStartPayload {
    message_id: String,
}

#[derive(Clone, Debug, Serialize)]
#[allow(dead_code)]
struct StreamEndPayload {
    message_id: String,
    complete_text: String,
}

fn emit_agent_event(app_handle: &AppHandle, event: AgentEvent) {
    let session = event_session();
    let session_id = session.as_ref().map(|s| s.id().to_string());
    if let (Some(session), Some(boundary)) = (session, step_boundary(&event.payload)) {
        // A result clears the roster only when it was the last step in flight:
        // one assistant message can batch two `computer` calls (LAC-10028).
        match boundary {
            StepBoundary::Began(title) => session.begin_action(title),
            StepBoundary::Ended => session.end_action(),
        }
        if let Some(state) = app_handle.try_state::<crate::state::AppState>() {
            // Coalesce: a broadcast already queued will read this write too
            // (it snapshots after clearing the flag), so only the first
            // event of a burst spawns one.
            if !SESSIONS_BROADCAST_PENDING.swap(true, std::sync::atomic::Ordering::AcqRel) {
                let registry = state.agent_sessions();
                let app = app_handle.clone();
                tauri::async_runtime::spawn(async move {
                    SESSIONS_BROADCAST_PENDING.store(false, std::sync::atomic::Ordering::Release);
                    crate::agents::broadcast_sessions_updated(&app, &registry).await;
                });
            }
        }
    }
    // Step rows log one compact line: what ran, how long, did it work. Their
    // arguments and output can hold file contents, commands and tokens, and
    // this line lands in ~/Library/Logs/Juno for a week.
    match &event.payload {
        AgentEventPayload::ToolCallRequest(p) => info!(
            "[Step] request session={} id={} tool={} title={:?}",
            session_id.as_deref().unwrap_or("-"),
            p.tool_use_id.as_deref().unwrap_or("-"),
            p.tool_name,
            p.title
        ),
        AgentEventPayload::ToolCallResult(p) => info!(
            "[Step] result session={} id={} tool={} success={} stopped={} execution_time_ms={}",
            session_id.as_deref().unwrap_or("-"),
            p.tool_use_id.as_deref().unwrap_or("-"),
            p.tool_name,
            p.success,
            p.stopped,
            p.execution_time_ms
                .map(|ms| ms.to_string())
                .unwrap_or_else(|| "-".to_string())
        ),
        // Use sanitized version for logging to prevent base64 console spam
        _ => info!(
            "Emitting agent-event: {:?}",
            sanitize_event_for_logging(&event)
        ),
    }
    let tagged = TaggedEvent {
        event: &event,
        session_id: session_id.as_deref(),
    };
    if let Err(e) = app_handle.emit(events::agent::EVENT, tagged) {
        warn!("Failed to emit agent-event: {}", e);
    }
}

/// Sanitize agent events for logging by removing or truncating base64 data
fn sanitize_event_for_logging(event: &AgentEvent) -> AgentEvent {
    let sanitized_payload = match &event.payload {
        AgentEventPayload::ToolCallResult(payload) => {
            let sanitized_screenshot = payload.screenshot_base64.as_ref().map(|base64| {
                // Truncate base64 data for logging
                if base64.len() > 100 {
                    format!(
                        "{}...[BASE64_SCREENSHOT_TRUNCATED_{}bytes]",
                        crate::utils::strings::truncate_chars(base64, 50),
                        base64.len()
                    )
                } else {
                    base64.clone()
                }
            });

            let sanitized_tool_output = sanitize_value_for_logging(&payload.tool_output);

            AgentEventPayload::ToolCallResult(ToolCallResultPayload {
                tool_name: payload.tool_name.clone(),
                tool_use_id: payload.tool_use_id.clone(),
                stopped: payload.stopped,
                tool_output: sanitized_tool_output,
                success: payload.success,
                content: payload.content.clone(),
                screenshot_base64: sanitized_screenshot,
                tool_category: payload.tool_category.clone(),
                execution_time_ms: payload.execution_time_ms,
                notification_level: payload.notification_level.clone(),
            })
        }
        AgentEventPayload::Screenshot(payload) => {
            let sanitized_base64 = if payload.screenshot_base64.len() > 100 {
                format!(
                    "{}...[BASE64_SCREENSHOT_TRUNCATED_{}bytes]",
                    crate::utils::strings::truncate_chars(&payload.screenshot_base64, 50),
                    payload.screenshot_base64.len()
                )
            } else {
                payload.screenshot_base64.clone()
            };

            AgentEventPayload::Screenshot(ScreenshotPayload {
                screenshot_base64: sanitized_base64,
                content: payload.content.clone(),
            })
        }
        AgentEventPayload::ToolCallRequest(payload) => {
            let sanitized_tool_args = sanitize_value_for_logging(&payload.tool_args);

            AgentEventPayload::ToolCallRequest(ToolCallRequestPayload {
                tool_name: payload.tool_name.clone(),
                title: payload.title.clone(),
                tool_use_id: payload.tool_use_id.clone(),
                tool_args: sanitized_tool_args,
                content: payload.content.clone(),
                tool_category: payload.tool_category.clone(),
                tool_description: payload.tool_description.clone(),
                notification_level: payload.notification_level.clone(),
                estimated_duration: payload.estimated_duration.clone(),
            })
        }
        // Other payload types don't contain base64 data, so clone as-is
        other => other.clone(),
    };

    AgentEvent {
        event_type: event.event_type.clone(),
        payload: sanitized_payload,
    }
}

/// Sanitize serde_json::Value for logging by removing or truncating base64 data
fn sanitize_value_for_logging(value: &Value) -> Value {
    match value {
        Value::String(s) => {
            // Check if this looks like base64 data (long string with base64 characters)
            if s.len() > 100
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '=')
            {
                // Truncate base64 data and add indication it was truncated
                Value::String(format!(
                    "{}...[BASE64_DATA_TRUNCATED_{}bytes]",
                    &s[..std::cmp::min(50, s.len())],
                    s.len()
                ))
            } else {
                Value::String(s.clone())
            }
        }
        Value::Object(obj) => {
            let mut sanitized = serde_json::Map::new();
            for (key, val) in obj {
                sanitized.insert(key.clone(), sanitize_value_for_logging(val));
            }
            Value::Object(sanitized)
        }
        Value::Array(arr) => {
            let sanitized: Vec<_> = arr.iter().map(sanitize_value_for_logging).collect();
            Value::Array(sanitized)
        }
        _ => value.clone(),
    }
}

// Example usage for emitting a thinking event (non-streaming, batch):
pub fn log_thinking(app_handle: &AppHandle, thought: &str) {
    let event = AgentEvent {
        event_type: "thinking".to_string(),
        payload: AgentEventPayload::Thinking(ThinkingPayload {
            content: thought.to_string(),
        }),
    };
    emit_agent_event(app_handle, event);
}

/// Emit thinking stream start event - creates a new streaming thinking message
pub fn emit_thinking_start(app_handle: &AppHandle, message_id: String) {
    let event_data = serde_json::json!({
        "message_id": message_id
    });

    if let Err(e) = app_handle.emit(
        crate::constants::events::streaming::THINKING_START,
        event_data,
    ) {
        warn!("Failed to emit thinking-start event: {}", e);
    }
}

/// Emit thinking stream chunk - appends to the current streaming thinking message
pub fn emit_thinking_chunk(app_handle: &AppHandle, chunk: String, message_id: Option<String>) {
    let event_data = serde_json::json!({
        "chunk": chunk,
        "message_id": message_id
    });

    if let Err(e) = app_handle.emit(
        crate::constants::events::streaming::THINKING_STREAM,
        event_data,
    ) {
        warn!("Failed to emit thinking-stream event: {}", e);
    }
}

/// Emit thinking stream end event - finalizes the streaming thinking message
pub fn emit_thinking_end(app_handle: &AppHandle, message_id: String, complete_text: String) {
    let event_data = serde_json::json!({
        "message_id": message_id,
        "complete_text": complete_text
    });

    if let Err(e) = app_handle.emit(
        crate::constants::events::streaming::THINKING_END,
        event_data,
    ) {
        warn!("Failed to emit thinking-end event: {}", e);
    }
}

/// Announce a tool the model is about to run, before it runs.
///
/// This is the transient "what is about to happen" indicator, NOT the durable
/// conversation row — tools log that themselves when they execute, through
/// `log_tool_call_request`. Emitting this as arguments stream in is what turns
/// several silent seconds into "Clicking 640, 60". Safe to call repeatedly as
/// the description sharpens: the payload replaces, it does not append.
pub fn emit_tool_pending(
    app_handle: &AppHandle,
    message_id: &str,
    tool_use_id: &str,
    tool_name: &str,
    description: &str,
) {
    let event_data = serde_json::json!({
        "message_id": message_id,
        "tool_use_id": tool_use_id,
        "tool_name": tool_name,
        "description": description,
    });
    let event_data = tag_session(event_data, current_session_id());

    if let Err(e) = app_handle.emit(
        crate::constants::events::streaming::TOOL_PENDING,
        event_data,
    ) {
        warn!("Failed to emit agent-tool-pending event: {}", e);
    }
}

/// Clear a pending-tool indicator: its result arrived, or the stream ended.
/// Always paired with `emit_tool_pending` so no spinner is left hanging.
pub fn emit_tool_pending_cleared(
    app_handle: &AppHandle,
    message_id: &str,
    tool_use_id: &str,
    tool_name: &str,
) {
    let event_data = serde_json::json!({
        "message_id": message_id,
        "tool_use_id": tool_use_id,
        "tool_name": tool_name,
    });
    let event_data = tag_session(event_data, current_session_id());

    if let Err(e) = app_handle.emit(
        crate::constants::events::streaming::TOOL_PENDING_CLEARED,
        event_data,
    ) {
        warn!("Failed to emit agent-tool-pending-cleared event: {}", e);
    }
}

// Example usage for emitting a tool call request:
pub fn log_tool_call_request(
    app_handle: &AppHandle,
    tool_use_id: Option<&str>,
    tool_name: &str,
    tool_args: Value,
    content: Option<String>,
) {
    let event = AgentEvent {
        event_type: "tool_call_request".to_string(),
        payload: AgentEventPayload::ToolCallRequest(ToolCallRequestPayload {
            tool_name: tool_name.to_string(),
            title: super::tool_title::step_title(tool_name, &tool_args),
            tool_use_id: tool_use_id.map(str::to_string),
            tool_args,
            content,
            tool_category: None,
            tool_description: None,
            notification_level: "standard".to_string(),
            estimated_duration: None,
        }),
    };
    emit_agent_event(app_handle, event);
}

// NEW: Enhanced tool call request logging with dynamic metadata
pub async fn log_enhanced_tool_call_request(
    app_handle: &AppHandle,
    tool_name: &str,
    tool_args: Value,
    content: Option<String>,
    app_state: Option<&crate::state::AppState>,
) {
    let tool_metadata =
        ToolMetadata::determine_for_tool_with_inputs(tool_name, Some(tool_args.clone()), app_state)
            .await;

    let event = AgentEvent {
        event_type: "tool_call_request".to_string(),
        payload: AgentEventPayload::ToolCallRequest(ToolCallRequestPayload {
            tool_name: tool_name.to_string(),
            title: super::tool_title::step_title(tool_name, &tool_args),
            tool_use_id: None,
            tool_args,
            content: content.or_else(|| tool_metadata.generate_start_message()),
            tool_category: Some(tool_metadata.category),
            tool_description: tool_metadata.description,
            notification_level: tool_metadata.notification_level,
            estimated_duration: tool_metadata.estimated_duration,
        }),
    };
    emit_agent_event(app_handle, event);
}

// Example usage for emitting a tool call result:
#[allow(clippy::too_many_arguments)]
pub fn log_tool_call_result(
    app_handle: &AppHandle,
    tool_use_id: Option<&str>,
    tool_name: &str,
    tool_output: Value,
    success: bool,
    content: Option<String>,
    screenshot_base64: Option<String>,
    execution_time_ms: Option<u64>,
) {
    let event = AgentEvent {
        event_type: "tool_call_result".to_string(),
        payload: AgentEventPayload::ToolCallResult(ToolCallResultPayload {
            tool_name: tool_name.to_string(),
            tool_use_id: tool_use_id.map(str::to_string),
            stopped: false,
            tool_output,
            success,
            content,
            screenshot_base64,
            tool_category: None,
            execution_time_ms,
            notification_level: "standard".to_string(),
        }),
    };
    emit_agent_event(app_handle, event);
}

// NEW: Enhanced tool call result logging with metadata and timing
#[allow(clippy::too_many_arguments)]
pub async fn log_enhanced_tool_call_result(
    app_handle: &AppHandle,
    tool_name: &str,
    tool_output: Value,
    success: bool,
    content: Option<String>,
    screenshot_base64: Option<String>,
    execution_time_ms: Option<u64>,
    app_state: Option<&crate::state::AppState>,
) {
    let tool_metadata = ToolMetadata::determine_for_tool(tool_name, app_state).await;

    let event = AgentEvent {
        event_type: "tool_call_result".to_string(),
        payload: AgentEventPayload::ToolCallResult(ToolCallResultPayload {
            tool_name: tool_name.to_string(),
            tool_use_id: None,
            stopped: false,
            tool_output,
            success,
            content: content
                .or_else(|| tool_metadata.generate_result_message(success, execution_time_ms)),
            screenshot_base64,
            tool_category: Some(tool_metadata.category),
            execution_time_ms,
            notification_level: tool_metadata.notification_level,
        }),
    };
    emit_agent_event(app_handle, event);
}

// NEW: Enhanced tool call result logging with original inputs for better details
#[allow(clippy::too_many_arguments)]
pub async fn log_enhanced_tool_call_result_with_inputs(
    app_handle: &AppHandle,
    tool_name: &str,
    tool_inputs: Option<Value>,
    tool_output: Value,
    success: bool,
    content: Option<String>,
    screenshot_base64: Option<String>,
    execution_time_ms: Option<u64>,
    app_state: Option<&crate::state::AppState>,
) {
    // Use the original inputs to get detailed metadata for result messages
    let tool_metadata = if let Some(inputs) = tool_inputs {
        ToolMetadata::determine_for_tool_with_inputs(tool_name, Some(inputs), app_state).await
    } else {
        ToolMetadata::determine_for_tool(tool_name, app_state).await
    };

    let event = AgentEvent {
        event_type: "tool_call_result".to_string(),
        payload: AgentEventPayload::ToolCallResult(ToolCallResultPayload {
            tool_name: tool_name.to_string(),
            tool_use_id: None,
            stopped: false,
            tool_output,
            success,
            content: content
                .or_else(|| tool_metadata.generate_result_message(success, execution_time_ms)),
            screenshot_base64,
            tool_category: Some(tool_metadata.category),
            execution_time_ms,
            notification_level: tool_metadata.notification_level,
        }),
    };
    emit_agent_event(app_handle, event);
}

/// A tool call whose arguments are final: one durable row, keyed by the
/// provider's `tool_use_id`. The Claude CLI provider's path (both the one-shot
/// and the persistent session); the API provider goes through
/// `log_tool_call_request`.
pub fn emit_step_request(
    app_handle: &AppHandle,
    tool_use_id: &str,
    tool_name: &str,
    tool_args: Value,
    title: String,
) {
    emit_agent_event(
        app_handle,
        AgentEvent {
            event_type: "tool_call_request".to_string(),
            payload: AgentEventPayload::ToolCallRequest(ToolCallRequestPayload {
                tool_name: tool_name.to_string(),
                title,
                tool_use_id: Some(tool_use_id.to_string()),
                tool_args,
                content: None,
                tool_category: None,
                tool_description: None,
                notification_level: "standard".to_string(),
                estimated_duration: None,
            }),
        },
    );
}

/// The matching result, with the measured wall-clock duration.
pub fn emit_step_result(
    app_handle: &AppHandle,
    tool_use_id: &str,
    tool_name: &str,
    tool_output: Value,
    success: bool,
    stopped: bool,
    execution_time_ms: u64,
) {
    emit_agent_event(
        app_handle,
        AgentEvent {
            event_type: "tool_call_result".to_string(),
            payload: AgentEventPayload::ToolCallResult(ToolCallResultPayload {
                tool_name: tool_name.to_string(),
                tool_use_id: Some(tool_use_id.to_string()),
                stopped,
                tool_output,
                success,
                content: None,
                screenshot_base64: None,
                tool_category: None,
                execution_time_ms: Some(execution_time_ms),
                notification_level: "standard".to_string(),
            }),
        },
    );
}

/// The terminal result for a step that never got one: the turn ended, the
/// person pressed Escape, the CLI closed the turn itself, or the process died.
/// Every request gets exactly one terminal result, and Rust is what guarantees
/// it (LAC-9644); the frontend never derives `stopped`.
pub fn emit_step_stopped(
    app_handle: &AppHandle,
    tool_use_id: &str,
    tool_name: &str,
    execution_time_ms: u64,
) {
    emit_step_result(
        app_handle,
        tool_use_id,
        tool_name,
        serde_json::json!({"stopped": true}),
        false,
        true,
        execution_time_ms,
    );
}

/// Tool metadata for dynamic notification generation
#[derive(Debug, Clone)]
struct ToolMetadata {
    category: String,
    description: Option<String>,
    notification_level: String,
    estimated_duration: Option<String>,
    icon: String,
    action_verb: String,
    // NEW: Store actual tool inputs for detailed messaging
    tool_inputs: Option<Value>,
}

impl ToolMetadata {
    fn normalized_category_from_action(action_verb: &str) -> &'static str {
        let lower_action = action_verb.to_ascii_lowercase();
        if lower_action.contains("typing")
            || lower_action.contains("pressing key")
            || lower_action.contains("pressing keys")
        {
            "Keyboard"
        } else if lower_action.contains("running command") {
            "Command"
        } else if lower_action.contains("file") {
            "File"
        } else if lower_action.contains("browser") {
            "Browser"
        } else if lower_action.contains("timer") {
            "Timer"
        } else if lower_action.contains("desktop") {
            "Desktop"
        } else if lower_action.contains("screen")
            || lower_action.contains("screenshot")
            || lower_action.contains("click")
            || lower_action.contains("scroll")
            || lower_action.contains("drag")
            || lower_action.contains("cursor")
        {
            "Computer Use"
        } else {
            "General"
        }
    }

    /// Determine tool metadata dynamically based on tool name and configuration
    async fn determine_for_tool(
        tool_name: &str,
        app_state: Option<&crate::state::AppState>,
    ) -> Self {
        // Try to get more detailed info from tool configuration if available
        if let Some(app_state) = app_state {
            let config_manager = app_state.get_tool_config_manager().await;
            let config_guard = config_manager.lock().await;
            if let Some(tool_config) = config_guard.get_tool_config(tool_name) {
                return Self::from_tool_config(&tool_config);
            }
        }

        // Tool metadata from name patterns (fallback categorization)
        Self::from_tool_name_patterns(tool_name)
    }

    /// Determine tool metadata with inputs for enhanced detail extraction
    async fn determine_for_tool_with_inputs(
        tool_name: &str,
        tool_inputs: Option<Value>,
        app_state: Option<&crate::state::AppState>,
    ) -> Self {
        let mut metadata = Self::determine_for_tool(tool_name, app_state).await;
        metadata.tool_inputs = tool_inputs;
        metadata
    }

    /// Create tool metadata from a tool configuration
    /// This uses the proper tool configuration system when available
    fn from_tool_config(config: &crate::agent::tools::ToolConfig) -> Self {
        use crate::agent::tools::ToolCategory;

        let (icon, action_verb, notification_level, estimated_duration) = match config.category {
            ToolCategory::AnthropicComputerUse => {
                match config.name.as_str() {
                    "screenshot" => ("📸", "Taking screenshot", "standard", Some("instant")),
                    "click" => ("👆", "Clicking", "minimal", Some("instant")),
                    "type" => ("⌨️", "Typing", "minimal", Some("short")),
                    "key" => ("🔤", "Pressing keys", "standard", Some("instant")), // Changed to standard for key details
                    "scroll" => ("📜", "Scrolling", "minimal", Some("instant")),
                    "drag" => ("🖱️", "Dragging", "minimal", Some("short")),
                    "move" => ("↗️", "Moving cursor", "silent", Some("instant")),
                    _ => ("🖥️", "Interacting with screen", "standard", Some("short")),
                }
            }
            ToolCategory::Desktop => ("🖥️", "Controlling desktop", "standard", Some("short")),
            ToolCategory::Browser => ("🌐", "Browser action", "standard", Some("medium")),
            ToolCategory::Timer => ("⏰", "Managing timer", "standard", Some("instant")),
            ToolCategory::Basic => {
                if config.name.contains("file") {
                    ("📁", "File operation", "standard", Some("short"))
                } else if config.name.contains("command")
                    || config.name.contains("shell")
                    || config.name.contains("bash")
                    || config.name.contains("terminal")
                {
                    ("⚡", "Running command", "detailed", Some("medium")) // Changed to detailed for command details
                } else {
                    ("🔧", "Basic operation", "standard", Some("short"))
                }
            }
            ToolCategory::MacApps => ("📅", "Using a Mac app", "standard", Some("short")),
            ToolCategory::MCP => ("🔌", "External tool", "standard", Some("medium")),
        };

        let normalized_category = Self::normalized_category_from_action(action_verb);

        Self {
            category: normalized_category.to_string(),
            description: config.description.clone(),
            notification_level: notification_level.to_string(),
            estimated_duration: estimated_duration.map(|s| s.to_string()),
            icon: icon.to_string(),
            action_verb: action_verb.to_string(),
            tool_inputs: None,
        }
    }

    /// Create tool metadata from pattern matching on tool name
    fn from_tool_name_patterns(tool_name: &str) -> Self {
        // Quick exit for empty tool names
        if tool_name.is_empty() {
            return Self {
                category: "General".to_string(),
                description: None,
                notification_level: "standard".to_string(),
                estimated_duration: Some("short".to_string()),
                icon: "🔧".to_string(),
                action_verb: "Tool execution".to_string(),
                tool_inputs: None,
            };
        }

        // Pattern-based categorization for tools without configuration
        let (icon, action_verb, category, notification_level, estimated_duration) = match tool_name
        {
            // Computer use tools - specific patterns for Anthropic Computer Use
            name if name.starts_with("computer/screenshot") => (
                "📸",
                "Taking screenshot",
                "Computer Use",
                "standard",
                Some("instant"),
            ),
            name if name.starts_with("computer/click(") => {
                ("👆", "Clicking", "Computer Use", "minimal", Some("instant"))
            }
            name if name.starts_with("computer/right_click(") => (
                "🖱️",
                "Right-clicking",
                "Computer Use",
                "minimal",
                Some("instant"),
            ),
            name if name.starts_with("computer/middle_click(") => (
                "🖱️",
                "Middle-clicking",
                "Computer Use",
                "minimal",
                Some("instant"),
            ),
            name if name.starts_with("computer/double_click(") => (
                "👆",
                "Double-clicking",
                "Computer Use",
                "minimal",
                Some("instant"),
            ),
            name if name.starts_with("computer/triple_click(") => (
                "👆",
                "Triple-clicking",
                "Computer Use",
                "minimal",
                Some("instant"),
            ),
            name if name.starts_with("computer/drag(") => {
                ("🖱️", "Dragging", "Computer Use", "minimal", Some("short"))
            }
            name if name.starts_with("computer/move_to(") => (
                "↗️",
                "Moving cursor",
                "Computer Use",
                "silent",
                Some("instant"),
            ),
            name if name.starts_with("computer/mouse_down(") => (
                "🖱️",
                "Mouse down",
                "Computer Use",
                "silent",
                Some("instant"),
            ),
            name if name.starts_with("computer/mouse_up(") => {
                ("🖱️", "Mouse up", "Computer Use", "silent", Some("instant"))
            }
            name if name.starts_with("computer/scroll_") => (
                "📜",
                "Scrolling",
                "Computer Use",
                "minimal",
                Some("instant"),
            ),
            name if name.starts_with("computer/type(") => {
                ("⌨️", "Typing", "Computer Use", "standard", Some("short"))
            }
            name if name.starts_with("computer/press_key(") => (
                "🔤",
                "Pressing key",
                "Computer Use",
                "standard",
                Some("instant"),
            ),
            name if name.starts_with("computer/hold_key(") => (
                "🔤",
                "Holding key",
                "Computer Use",
                "standard",
                Some("short"),
            ),
            name if name.starts_with("computer/wait(") => {
                ("⏳", "Waiting", "Computer Use", "minimal", Some("medium"))
            }
            name if name.starts_with("computer/get_cursor_position") => (
                "📍",
                "Getting cursor position",
                "Computer Use",
                "silent",
                Some("instant"),
            ),
            name if name.starts_with("computer/") => (
                "🖥️",
                "Computer action",
                "Computer Use",
                "standard",
                Some("short"),
            ),

            // General screenshot tools - always highly visible
            name if name.contains("screenshot") => (
                "📸",
                "Taking screenshot",
                "Screenshot",
                "standard",
                Some("instant"),
            ),

            // Mouse and click actions - minimal notifications
            name if name.contains("click") => {
                ("👆", "Clicking", "Mouse", "minimal", Some("instant"))
            }
            name if name.contains("drag") => ("🖱️", "Dragging", "Mouse", "minimal", Some("short")),
            name if name.contains("move") && name.contains("mouse") => {
                ("↗️", "Moving cursor", "Mouse", "silent", Some("instant"))
            }

            // Keyboard actions - standard notifications for better visibility of key details
            name if name.contains("type") => {
                ("⌨️", "Typing", "Keyboard", "standard", Some("short"))
            } // Changed to standard
            name if name.contains("key") || name.contains("press") => (
                "🔤",
                "Pressing keys",
                "Keyboard",
                "standard",
                Some("instant"),
            ), // Changed to standard

            // File operations - standard notifications
            name if name.contains("file") && name.contains("read") => {
                ("📖", "Reading file", "File", "standard", Some("short"))
            }
            name if name.contains("file") && (name.contains("write") || name.contains("save")) => {
                ("💾", "Writing file", "File", "standard", Some("short"))
            }
            name if name.contains("file") => {
                ("📁", "File operation", "File", "standard", Some("short"))
            }

            // Command execution - detailed notifications to show full commands
            name if name.contains("command")
                || name.contains("shell")
                || name.contains("terminal")
                || name.contains("bash")
                || name.contains("exec")
                || name.contains("run") =>
            {
                (
                    "⚡",
                    "Running command",
                    "Command",
                    "detailed",
                    Some("medium"),
                )
            }

            // Browser actions
            name if name.contains("browser") || name.contains("navigate") => (
                "🌐",
                "Browser action",
                "Browser",
                "standard",
                Some("medium"),
            ),

            // Desktop automation
            name if name.contains("desktop") || name.contains("application") => {
                ("🖥️", "Desktop action", "Desktop", "standard", Some("short"))
            }

            // Timer and scheduling
            name if name.contains("timer") => {
                ("⏰", "Timer action", "Timer", "standard", Some("instant"))
            }

            // MCP tools
            name if name.contains("mcp") => {
                ("🔌", "External tool", "MCP", "standard", Some("medium"))
            }

            // Default fallback
            _ => ("🔧", "Tool execution", "General", "standard", Some("short")),
        };

        Self {
            category: category.to_string(),
            description: None,
            notification_level: notification_level.to_string(),
            estimated_duration: estimated_duration.map(|s| s.to_string()),
            icon: icon.to_string(),
            action_verb: action_verb.to_string(),
            tool_inputs: None,
        }
    }

    /// Extract key details from tool inputs for display
    fn extract_key_details(&self) -> Option<String> {
        let inputs = self.tool_inputs.as_ref()?;

        // Extract key information
        if let Some(key) = inputs.get("key").and_then(|v| v.as_str()) {
            let modifier = inputs
                .get("modifier")
                .and_then(|v| v.as_str())
                .map(|m| format!("{}+", m))
                .unwrap_or_default();
            return Some(format!("{}{}", modifier, key));
        }

        None
    }

    /// Extract command details from tool inputs for display
    fn extract_command_details(&self) -> Option<String> {
        let inputs = self.tool_inputs.as_ref()?;

        // Extract command information
        if let Some(command) = inputs.get("command").and_then(|v| v.as_str()) {
            // Truncate very long commands for display
            if command.len() > 100 {
                return Some(format!(
                    "{}...",
                    crate::utils::strings::truncate_chars(command, 97)
                ));
            }
            return Some(command.to_string());
        }

        None
    }

    /// Extract text details from tool inputs for display
    fn extract_text_details(&self) -> Option<String> {
        let inputs = self.tool_inputs.as_ref()?;

        // Extract text information
        if let Some(text) = inputs.get("text").and_then(|v| v.as_str()) {
            // Truncate very long text for display
            if text.len() > 50 {
                return Some(format!(
                    "\"{}...\"",
                    crate::utils::strings::truncate_chars(text, 47)
                ));
            }
            return Some(format!("\"{}\"", text));
        }

        None
    }

    /// Extract file path details from tool inputs for display
    fn extract_file_details(&self) -> Option<String> {
        let inputs = self.tool_inputs.as_ref()?;

        // Extract file path information
        if let Some(path) = inputs.get("path").and_then(|v| v.as_str()) {
            // Show just the filename for brevity
            if let Some(filename) = std::path::Path::new(path).file_name() {
                if let Some(filename_str) = filename.to_str() {
                    return Some(filename_str.to_string());
                }
            }
            // Fallback to showing truncated path
            if path.len() > 30 {
                return Some(format!("...{}", &path[path.len() - 27..]));
            }
            return Some(path.to_string());
        }

        None
    }

    /// Generate a start message for notifications with enhanced details
    fn generate_start_message(&self) -> Option<String> {
        match self.notification_level.as_str() {
            "silent" => None,
            "minimal" => Some(format!("{} {}", self.icon, self.action_verb)),
            "standard" => {
                // Include specific details for standard level
                let mut message = format!("{} {}", self.icon, self.action_verb);

                // Add specific details based on available inputs (no brittle category matching)
                if self.action_verb.to_ascii_lowercase().contains("typing") {
                    if let Some(text_details) = self.extract_text_details() {
                        message = format!("{} {}", message, text_details);
                    }
                }
                if let Some(key_details) = self.extract_key_details() {
                    message = format!("{} {}", message, key_details);
                }
                if self
                    .action_verb
                    .to_ascii_lowercase()
                    .contains("running command")
                {
                    if let Some(command_details) = self.extract_command_details() {
                        message = format!("{}: {}", message, command_details);
                    }
                }
                if let Some(file_details) = self.extract_file_details() {
                    message = format!("{} {}", message, file_details);
                }

                Some(format!("{}...", message))
            }
            "detailed" => {
                let mut message = format!("{} {}", self.icon, self.action_verb);

                // Add comprehensive details for detailed level
                if self
                    .action_verb
                    .to_ascii_lowercase()
                    .contains("running command")
                {
                    if let Some(command_details) = self.extract_command_details() {
                        message = format!("{}: {}", message, command_details);
                    }
                }
                if let Some(key_details) = self.extract_key_details() {
                    message = format!("{} {}", message, key_details);
                }
                if self.action_verb.to_ascii_lowercase().contains("typing") {
                    if let Some(text_details) = self.extract_text_details() {
                        message = format!("{} {}", message, text_details);
                    }
                }
                if let Some(file_details) = self.extract_file_details() {
                    message = format!("{} {}", message, file_details);
                }

                Some(format!(
                    "{} {}",
                    message,
                    self.description.as_deref().unwrap_or("in progress")
                ))
            }
            _ => Some(format!("{} {}", self.icon, self.action_verb)),
        }
    }

    /// Generate a result message for notifications with enhanced details
    fn generate_result_message(
        &self,
        success: bool,
        execution_time_ms: Option<u64>,
    ) -> Option<String> {
        match self.notification_level.as_str() {
            "silent" => None,
            "minimal" => {
                if success {
                    Some(format!("{} ✅", self.icon))
                } else {
                    Some(format!("{} ❌", self.icon))
                }
            }
            "standard" => {
                let status = if success { "completed" } else { "failed" };
                let mut message = format!("{} {}", self.icon, self.action_verb);

                // Add specific details for context
                if let Some(key_details) = self.extract_key_details() {
                    message = format!("{} {}", message, key_details);
                }
                if self.action_verb.to_ascii_lowercase().contains("typing") {
                    if let Some(text_details) = self.extract_text_details() {
                        message = format!("{} {}", message, text_details);
                    }
                }
                if let Some(file_details) = self.extract_file_details() {
                    message = format!("{} {}", message, file_details);
                }

                Some(format!("{} {}", message, status))
            }
            "detailed" => {
                let status = if success { "completed" } else { "failed" };
                let timing = execution_time_ms
                    .map(|ms| format!(" ({}ms)", ms))
                    .unwrap_or_default();

                let mut message = format!("{} {}", self.icon, self.action_verb);

                // Add comprehensive details
                if self
                    .action_verb
                    .to_ascii_lowercase()
                    .contains("running command")
                {
                    if let Some(command_details) = self.extract_command_details() {
                        message = format!("{}: {}", message, command_details);
                    }
                }
                if let Some(key_details) = self.extract_key_details() {
                    message = format!("{} {}", message, key_details);
                }
                if self.action_verb.to_ascii_lowercase().contains("typing") {
                    if let Some(text_details) = self.extract_text_details() {
                        message = format!("{} {}", message, text_details);
                    }
                }
                if let Some(file_details) = self.extract_file_details() {
                    message = format!("{} {}", message, file_details);
                }

                Some(format!("{} {}{}", message, status, timing))
            }
            _ => {
                let status = if success { "✅" } else { "❌" };
                Some(format!("{} {}", self.icon, status))
            }
        }
    }
}

// ===== REMOVED: Large block of deprecated legacy code =====
// This section contained old ToolUsageEntry and logging functions that have been
// replaced by the modern agent-event system. Removed for performance and clarity.

pub fn emit_stream_start(app_handle: &AppHandle, message_id: String) {
    let event_data = serde_json::json!({
        "message_id": message_id
    });

    if let Err(e) = app_handle.emit(
        crate::constants::events::streaming::STREAM_START,
        event_data,
    ) {
        warn!("Failed to emit agent-stream-start event: {}", e);
    }
}

/// A parsed [POINT:x,y:label:screenN] tag from agent text output.
struct PointTag {
    x: f64,
    y: f64,
    label: Option<String>,
    screen: Option<u32>,
}

/// Strip all `[POINT:x,y:label:screenN]` tags from `text`, returning the cleaned string
/// and a list of parsed tags. Incomplete tags (no closing `]`) are left as-is.
fn parse_point_tags(text: &str) -> (String, Vec<PointTag>) {
    let mut result = String::with_capacity(text.len());
    let mut tags = Vec::new();
    let mut remaining = text;

    while let Some(start) = remaining.find("[POINT:") {
        result.push_str(&remaining[..start]);
        let after_prefix = &remaining[start + 7..]; // skip "[POINT:"

        if let Some(end) = after_prefix.find(']') {
            let inner = &after_prefix[..end];
            if let Some(tag) = parse_point_inner(inner) {
                tags.push(tag);
            } else {
                // Malformed tag — preserve it in output
                result.push_str("[POINT:");
                result.push_str(&after_prefix[..end + 1]);
            }
            remaining = &after_prefix[end + 1..];
        } else {
            // No closing bracket in this chunk — preserve and stop
            result.push_str("[POINT:");
            remaining = after_prefix;
            break;
        }
    }

    result.push_str(remaining);
    (result, tags)
}

/// Parse the interior of a POINT tag: `x,y` or `x,y:label` or `x,y:label:screenN`
fn parse_point_inner(inner: &str) -> Option<PointTag> {
    // Split at most into 3 parts: coords, label, screenN
    let mut parts = inner.splitn(3, ':');

    let coords_str = parts.next()?;
    let mut coord_iter = coords_str.splitn(2, ',');
    let x = coord_iter.next()?.trim().parse::<f64>().ok()?;
    let y = coord_iter.next()?.trim().parse::<f64>().ok()?;

    let label = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let screen = parts
        .next()
        .and_then(|s| s.trim().strip_prefix("screen"))
        .and_then(|n| n.parse::<u32>().ok());

    Some(PointTag {
        x,
        y,
        label,
        screen,
    })
}

/// Emit a `cursor-point` Tauri event for a single parsed [POINT] tag.
fn emit_cursor_point(app_handle: &AppHandle, tag: &PointTag) {
    let event_data = serde_json::json!({
        "x": tag.x,
        "y": tag.y,
        "label": tag.label,
        "screen": tag.screen,
    });

    if let Err(e) = app_handle.emit(events::ui::CURSOR_POINT, event_data) {
        warn!("Failed to emit cursor-point event: {}", e);
    }
}

pub fn emit_streaming_text_chunk(
    app_handle: &AppHandle,
    text: String,
    message_id: Option<String>,
    tts_content: Option<String>,
) {
    // Strip [POINT:x,y:label:screenN] tags and fire sidecar cursor-point events
    let (cleaned_text, point_tags) = parse_point_tags(&text);
    for tag in &point_tags {
        emit_cursor_point(app_handle, tag);
    }

    // Keep what the person was shown or told, so a turn cut short can still
    // be saved to the conversation history.
    if let Some(id) = message_id.as_deref() {
        crate::conversation_history::record_streamed(id, &cleaned_text, tts_content.as_deref());
    }

    let event_data = serde_json::json!({
        "chunk": cleaned_text,
        "message_id": message_id,
        "tts_content": tts_content, // Include TTS content for decorative display
        "metadata": {
            "has_spoken_content": tts_content.is_some(),
            "spoken_text": tts_content.clone()
        }
    });

    if let Err(e) = app_handle.emit(crate::constants::events::streaming::TEXT_STREAM, event_data) {
        warn!("Failed to emit agent-text-stream event: {}", e);
    }

    // If TTS content is provided, emit it for immediate processing
    if let Some(tts_text) = tts_content {
        process_tts_content_immediately(app_handle.clone(), tts_text);
    }
}

/// Queue a chunk of a turn's spoken reply.
///
/// Chunks play in the order they are handed in, one at a time and without a
/// gap, so a reply spoken a sentence at a time sounds like one reply. The
/// queue (see `tts::enqueue_speech`) keeps the echo guard and the Escape key
/// held for the whole run, and Escape or a new turn empties it. Returns at
/// once so agent execution carries on.
pub fn process_tts_content_immediately(app_handle: AppHandle, tts_content: String) {
    info!("Queueing TTS content: '{}'", tts_content);
    crate::tts::enqueue_speech(tts_content, app_handle);
}

pub fn emit_stream_end(app_handle: &AppHandle, message_id: String, complete_text: String) {
    // Strip any [POINT] tags from the final accumulated text (tags were already emitted per-chunk)
    let (cleaned_text, _) = parse_point_tags(&complete_text);
    let is_jsx = crate::anthropic::is_jsx_content(&cleaned_text);
    let event_data = serde_json::json!({
        "message_id": message_id,
        "complete_text": cleaned_text,
        "is_jsx": is_jsx
    });

    if let Err(e) = app_handle.emit(crate::constants::events::streaming::STREAM_END, event_data) {
        warn!("Failed to emit agent-stream-end event: {}", e);
    }
}

pub fn emit_stream_end_with_state(
    app_handle: &AppHandle,
    message_id: String,
    complete_text: String,
    agent_state: String,
) {
    // Strip any [POINT] tags from the final accumulated text (tags were already emitted per-chunk)
    let (cleaned_text, _) = parse_point_tags(&complete_text);
    let is_jsx = crate::anthropic::is_jsx_content(&cleaned_text);
    let event_data = serde_json::json!({
        "message_id": message_id,
        "complete_text": cleaned_text,
        "agent_state": agent_state,
        "is_jsx": is_jsx
    });

    if let Err(e) = app_handle.emit(crate::constants::events::streaming::STREAM_END, event_data) {
        warn!("Failed to emit agent-stream-end event: {}", e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(title: &str, tool: &str) -> AgentEventPayload {
        AgentEventPayload::ToolCallRequest(ToolCallRequestPayload {
            tool_name: tool.to_string(),
            title: title.to_string(),
            tool_use_id: Some("t1".to_string()),
            tool_args: Value::Null,
            content: None,
            tool_category: None,
            tool_description: None,
            notification_level: "standard".to_string(),
            estimated_duration: None,
        })
    }

    fn result(success: bool, stopped: bool) -> AgentEventPayload {
        AgentEventPayload::ToolCallResult(ToolCallResultPayload {
            tool_name: "Read".to_string(),
            tool_use_id: Some("t1".to_string()),
            stopped,
            tool_output: Value::Null,
            success,
            content: None,
            screenshot_base64: None,
            tool_category: None,
            execution_time_ms: None,
            notification_level: "standard".to_string(),
        })
    }

    #[test]
    fn an_event_is_tagged_with_its_session() {
        let event = AgentEvent {
            event_type: "tool_call_request".to_string(),
            payload: request("Reading a.rs", "Read"),
        };
        let tagged = serde_json::to_value(TaggedEvent {
            event: &event,
            session_id: Some("s-1"),
        })
        .unwrap();
        assert_eq!(tagged["session_id"], "s-1");
        assert_eq!(tagged["type"], "tool_call_request");
        // No session, no field: the payload is left as it was.
        let bare = serde_json::to_value(TaggedEvent {
            event: &event,
            session_id: None,
        })
        .unwrap();
        assert!(bare.get("session_id").is_none());
    }

    #[test]
    fn a_pending_payload_is_tagged_with_its_session() {
        let pending = serde_json::json!({"tool_use_id": "t1"});
        let tagged = tag_session(pending, Some("s-2".to_string()));
        assert_eq!(tagged["session_id"], "s-2");
    }

    #[test]
    fn a_request_begins_a_step_and_every_result_ends_one() {
        assert!(matches!(
            step_boundary(&request("Reading a.rs", "Read")),
            Some(StepBoundary::Began(title)) if title == "Reading a.rs"
        ));
        // An empty title falls back to the tool name.
        assert!(matches!(
            step_boundary(&request("", "Bash")),
            Some(StepBoundary::Began(title)) if title == "Bash"
        ));
        // Completion, failure and stop are all results.
        for (success, stopped) in [(true, false), (false, false), (false, true)] {
            assert!(matches!(
                step_boundary(&result(success, stopped)),
                Some(StepBoundary::Ended)
            ));
        }
        assert!(step_boundary(&AgentEventPayload::Thinking(ThinkingPayload {
            content: "x".to_string()
        }))
        .is_none());
    }

    #[tokio::test]
    async fn the_scope_names_the_session_inside_and_not_outside() {
        let registry = crate::agents::AgentSessionRegistry::new(
            2,
            Arc::new(crate::agent::input_arbiter::InputArbiter::new(
                std::time::Duration::from_millis(0),
            )),
        );
        let session = registry.create("t".to_string()).await.unwrap();
        let id = session.id().to_string();
        assert_eq!(current_session_id(), None);
        let seen = scope_session(session, async { current_session_id() }).await;
        assert_eq!(seen, Some(id));
        assert_eq!(current_session_id(), None);
    }

    /// Two batched `computer` calls, each in its own scope on the same session,
    /// the way the Claude CLI's MCP calls arrive: separate axum tasks, so they
    /// genuinely overlap. The first to finish must not blank the roster
    /// (LAC-10028).
    ///
    /// Driven through `scope_session` and the two writes `emit_agent_event`
    /// makes, rather than through the emitter itself, because emitting needs an
    /// `AppHandle` and these tests have none.
    #[tokio::test]
    async fn one_of_two_overlapping_scopes_ending_leaves_the_other_showing() {
        let session = a_session().await;
        // The turn's own scope, open across every step, as on the CLI path.
        let turn = session.enter_action_scope();

        // Two oneshots pin the interleaving, so the overlap is the test's and
        // not the scheduler's: B begins before A ends, and B reads the roster
        // after A's scope has exited.
        let (b_began_tx, b_began_rx) = tokio::sync::oneshot::channel::<()>();
        let (a_gone_tx, a_gone_rx) = tokio::sync::oneshot::channel::<()>();

        let call_a = {
            let session = Arc::clone(&session);
            async move {
                scope_session(Arc::clone(&session), async {
                    session.begin_action("Clicking Submit".to_string());
                    b_began_rx.await.ok();
                    // A's result lands while B is still moving the pointer.
                    session.end_action();
                })
                .await;
                // A's scope has now exited too. Before LAC-10028 this is where
                // the roster went blank.
                a_gone_tx.send(()).ok();
            }
        };

        let call_b = {
            let session = Arc::clone(&session);
            async move {
                scope_session(Arc::clone(&session), async {
                    session.begin_action("Typing a reply".to_string());
                    b_began_tx.send(()).ok();
                    a_gone_rx.await.ok();
                    let seen = session.current_action();
                    session.end_action();
                    seen
                })
                .await
            }
        };

        let (_, seen) = tokio::join!(call_a, call_b);
        assert_eq!(
            seen.as_deref(),
            Some("Typing a reply"),
            "A finishing, and its scope exiting, must leave B's step on the roster"
        );
        assert_eq!(
            session.current_action(),
            None,
            "both steps ended, so the roster is blank"
        );
        drop(turn);
    }

    /// The sweep still happens, at the right boundary: the outermost scope. A
    /// step whose result never arrives — Escape, a dead CLI, a dropped future —
    /// must not leave its title on the roster after the turn.
    #[tokio::test]
    async fn the_outermost_scope_still_sweeps_a_step_that_never_ended() {
        let session = a_session().await;
        scope_session(Arc::clone(&session), async {
            // An inner scope, like one MCP call inside the turn.
            scope_session(Arc::clone(&session), async {
                session.begin_action("Clicking Submit".to_string());
            })
            .await;
            assert_eq!(
                session.current_action().as_deref(),
                Some("Clicking Submit"),
                "the inner scope exiting must not sweep the turn"
            );
        })
        .await;
        assert_eq!(
            session.current_action(),
            None,
            "the outermost scope exiting sweeps whatever is left"
        );
    }

    /// A session to claim steps for. The ids are per-test strings because
    /// `STEP_OWNERS` is one process-wide map and tests share a process.
    async fn a_session() -> Arc<crate::agents::AgentSession> {
        let registry = crate::agents::AgentSessionRegistry::new(
            2,
            Arc::new(crate::agent::input_arbiter::InputArbiter::new(
                std::time::Duration::from_millis(0),
            )),
        );
        match registry.create("t".to_string()).await {
            Ok(session) => session,
            Err(e) => panic!("could not create a test session: {e}"),
        }
    }

    #[tokio::test]
    async fn a_claimed_step_names_its_session_from_another_task() {
        let session = a_session().await;
        let id = session.id().to_string();
        let guard = scope_session(session, async { claim_step("toolu_claimed") }).await;
        assert!(
            guard.is_some(),
            "a session was in scope, so it should claim"
        );
        // The point of the map: read from a task that is in no scope at all,
        // which is where the MCP server's axum task reads it.
        let seen = tokio::spawn(async { step_owner("toolu_claimed") })
            .await
            .expect("the reader task should not panic");
        assert_eq!(seen.map(|s| s.id().to_string()), Some(id));
        assert_eq!(current_session_id(), None);
    }

    #[tokio::test]
    async fn a_released_claim_names_nobody() {
        let session = a_session().await;
        {
            let _guard = scope_session(session, async { claim_step("toolu_released") }).await;
            assert!(step_owner("toolu_released").is_some());
        }
        assert!(
            step_owner("toolu_released").is_none(),
            "dropping the claim must take the session out of the map"
        );
    }

    /// Two claims on one `tool_use` id, first one dropped: the live claim
    /// survives (LAC-10026). Removing by key alone would evict it and leave the
    /// running step with no owner at all.
    #[tokio::test]
    async fn dropping_a_displaced_claim_leaves_the_live_one() {
        let first = a_session().await;
        let second = a_session().await;
        let first_id = first.id().to_string();
        let second_id = second.id().to_string();
        assert_ne!(first_id, second_id, "sessions should be distinguishable");

        let first_guard = scope_session(first, async { claim_step("toolu_displaced") }).await;
        let _second_guard = scope_session(second, async { claim_step("toolu_displaced") }).await;
        assert_eq!(
            step_owner("toolu_displaced").map(|s| s.id().to_string()),
            Some(second_id.clone()),
            "the later claim owns the step"
        );

        drop(first_guard);
        assert_eq!(
            step_owner("toolu_displaced").map(|s| s.id().to_string()),
            Some(second_id),
            "dropping the displaced claim must not release the live one"
        );
    }

    /// The other half: a claim that *is* the live one still releases on drop,
    /// so the generation check cannot be satisfied by never removing anything.
    #[tokio::test]
    async fn dropping_the_live_claim_after_a_displacement_releases_it() {
        let first = a_session().await;
        let second = a_session().await;
        let first_guard = scope_session(first, async { claim_step("toolu_live_drop") }).await;
        let second_guard = scope_session(second, async { claim_step("toolu_live_drop") }).await;
        drop(first_guard);
        drop(second_guard);
        assert!(
            step_owner("toolu_live_drop").is_none(),
            "the live claim owns releasing the step"
        );
    }

    /// One session claiming the same id twice, which is the case `Arc::ptr_eq`
    /// cannot see: both claims hold the one `Arc`, so ptr-equality calls the
    /// displaced guard the owner and evicts the live claim. Only a per-claim
    /// token separates them, which is why [`StepOwner`] carries a generation
    /// and not the session pointer. Without this test the suite is green under
    /// either implementation, so the reasoning in that doc comment would be an
    /// unenforced claim (LAC-10026).
    #[tokio::test]
    async fn one_session_claiming_twice_releases_only_its_own_claim() {
        let session = a_session().await;
        let id = session.id().to_string();

        let displaced = scope_session(Arc::clone(&session), async {
            claim_step("toolu_same_session")
        })
        .await;
        let live = scope_session(Arc::clone(&session), async {
            claim_step("toolu_same_session")
        })
        .await;
        assert_eq!(
            step_owner("toolu_same_session").map(|s| s.id().to_string()),
            Some(id.clone()),
            "the session owns its own step"
        );

        drop(displaced);
        assert_eq!(
            step_owner("toolu_same_session").map(|s| s.id().to_string()),
            Some(id),
            "a displaced claim by the same session must not release the live one"
        );

        drop(live);
        assert!(
            step_owner("toolu_same_session").is_none(),
            "the live claim still releases"
        );
    }

    /// A displaced guard must also keep its hands off a *later* claim on the
    /// same id, which is the realistic shape of this hazard: a `tool_use` id is
    /// unique only as far as one CLI turn, so whatever reuses it next is most
    /// likely the same session. Removing by key, or by session pointer, evicts
    /// a claim made long after the guard stopped owning anything.
    #[tokio::test]
    async fn a_displaced_guard_does_not_evict_a_later_claim_on_the_same_id() {
        let session = a_session().await;
        let id = session.id().to_string();

        let displaced = scope_session(Arc::clone(&session), async {
            claim_step("toolu_reused_id")
        })
        .await;
        let live = scope_session(Arc::clone(&session), async {
            claim_step("toolu_reused_id")
        })
        .await;
        drop(live);
        assert!(
            step_owner("toolu_reused_id").is_none(),
            "the live claim released the step"
        );

        // The id comes round again while the first guard is still alive.
        let reused = scope_session(Arc::clone(&session), async {
            claim_step("toolu_reused_id")
        })
        .await;
        drop(displaced);
        assert_eq!(
            step_owner("toolu_reused_id").map(|s| s.id().to_string()),
            Some(id),
            "a guard that owns nothing must not evict the claim holding the id now"
        );
        drop(reused);
    }

    #[tokio::test]
    async fn a_step_claimed_outside_a_session_claims_nothing() {
        assert!(claim_step("toolu_unscoped").is_none());
        assert!(
            step_owner("toolu_unscoped").is_none(),
            "nothing should be inserted when no session is in scope"
        );
    }

    #[test]
    fn parse_single_tag_with_label() {
        let (text, tags) = parse_point_tags("See [POINT:100,200:button] here");
        assert_eq!(text, "See  here");
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].x, 100.0);
        assert_eq!(tags[0].y, 200.0);
        assert_eq!(tags[0].label.as_deref(), Some("button"));
        assert_eq!(tags[0].screen, None);
    }

    #[test]
    fn parse_tag_with_screen() {
        let (text, tags) = parse_point_tags("[POINT:1920,1080:title bar:screen1]");
        assert_eq!(text, "");
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].x, 1920.0);
        assert_eq!(tags[0].y, 1080.0);
        assert_eq!(tags[0].label.as_deref(), Some("title bar"));
        assert_eq!(tags[0].screen, Some(1));
    }

    #[test]
    fn parse_coords_only() {
        let (_, tags) = parse_point_tags("[POINT:50.5,75.0]");
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].x, 50.5);
        assert_eq!(tags[0].y, 75.0);
        assert_eq!(tags[0].label, None);
        assert_eq!(tags[0].screen, None);
    }

    #[test]
    fn parse_multiple_tags() {
        let (text, tags) = parse_point_tags("First [POINT:10,20:A] then [POINT:30,40:B]");
        assert_eq!(text, "First  then ");
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[0].x, 10.0);
        assert_eq!(tags[1].x, 30.0);
    }

    #[test]
    fn preserve_incomplete_tag_no_closing_bracket() {
        let (text, tags) = parse_point_tags("Incomplete [POINT:10,20");
        assert_eq!(text, "Incomplete [POINT:10,20");
        assert_eq!(tags.len(), 0);
    }

    #[test]
    fn preserve_malformed_tag_bad_coords() {
        let (text, tags) = parse_point_tags("[POINT:abc,def:label]");
        assert_eq!(text, "[POINT:abc,def:label]");
        assert_eq!(tags.len(), 0);
    }

    #[test]
    fn empty_label_coerces_to_none() {
        let (_, tags) = parse_point_tags("[POINT:100,200::screen0]");
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].label, None);
        assert_eq!(tags[0].screen, Some(0));
    }

    #[test]
    fn no_tags_returns_input_unchanged() {
        let (text, tags) = parse_point_tags("No tags here");
        assert_eq!(text, "No tags here");
        assert_eq!(tags.len(), 0);
    }

    #[test]
    fn unicode_context_around_tag() {
        let (text, tags) = parse_point_tags("文字 [POINT:10,20:ボタン] テスト");
        assert_eq!(text, "文字  テスト");
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].label.as_deref(), Some("ボタン"));
    }

    #[test]
    fn decimal_coordinates() {
        let (_, tags) = parse_point_tags("[POINT:123.45,678.9:label]");
        assert_eq!(tags.len(), 1);
        assert!((tags[0].x - 123.45).abs() < f64::EPSILON);
        assert!((tags[0].y - 678.9).abs() < f64::EPSILON);
    }

    #[test]
    fn adjacent_tags_no_separator() {
        let (text, tags) = parse_point_tags("[POINT:1,2:a][POINT:3,4:b]");
        assert_eq!(text, "");
        assert_eq!(tags.len(), 2);
    }

    /// Nothing but the MCP path reaches the scoped session (LAC-10043).
    ///
    /// `current_session_id` is module-private, so the ambient route to the
    /// owning session is a compile error. [`step_owner`] cannot be: the Claude
    /// CLI's `computer` steps run on an axum task inside no scope, so
    /// `juno_mcp::owning_session` has to resolve the owner by `tool_use_id`.
    /// That route is closed here instead of by the compiler.
    ///
    /// Why it is worth a test rather than a comment: `owning_session` reads the
    /// id out of `params._meta["claudecode/toolUseId"]`, a vendor field Juno
    /// does not control. Today the owner reaches only the `session_id` on log
    /// rows and the `current_action` on the roster, both cosmetic. A gate that
    /// read it would make a guessed, replayed or stale id into a capability,
    /// and the one before this was an ESLint rule that found a whole
    /// `getUserMedia` pipeline the written rule had not stopped (LAC-3998).
    ///
    /// It is an allowlist of *permitted callers*, not a list of gates to
    /// check. Listing the gates would be the same prose rule one level down:
    /// a fifth gate nobody added to the list would go unpoliced, and the list
    /// would be maintained by a comment asking people to maintain it. Scanning
    /// every file instead means a new gate is caught by default, and the only
    /// way to read an owner is to argue for an entry here.
    ///
    /// An exemption is only as narrow as its reason, though, and three wider
    /// ones each let a route back in (LAC-10064). Every one is future-only
    /// today, and each has a mutant recorded on that issue:
    ///
    /// * `claude_cli.rs` is on the list for its claim/release *tests*, so it
    ///   is exempt for its `mod tests` block alone. Its production half is the
    ///   CLI approval path, which makes it the likeliest file a new gate turns
    ///   up in, and a whole-file exemption would have passed that gate.
    /// * The statics are markers too. The match is case-sensitive, so
    ///   `step_owner` does not cover `STEP_OWNERS`: make either static `pub`
    ///   and a consumer reads the map or the task-local without ever naming a
    ///   marker.
    /// * An allowed file may not hand a route out under another name. It is
    ///   exempt, so a `pub fn owner_of(id)` added to one gives the owner to any
    ///   file, and the consumer names nothing this scan looks for. The third
    ///   assert pins that surface rather than a line asking people not to,
    ///   because a written rule is the thing this test exists to replace. It
    ///   tests whether a public function returns anything while naming a
    ///   route, not how its return type is spelled, so it also catches the
    ///   likelier `-> Option<String>` wrapper that hands out the session
    ///   identity alone; and a public item that is not a function may not name
    ///   a route at all, which closes `pub use step_owner as who`.
    #[test]
    fn only_the_mcp_path_reaches_a_scoped_session() {
        // How much of an allowed file may name a route.
        enum Exempt {
            // All of it.
            WholeFile,
            // Its `#[cfg(test)] mod tests` block only. The production half is
            // policed like any other file's.
            TestsOnly,
        }

        // Files allowed to name a route to a scoped session, relative to
        // `src/`, with the reason. Anything else that names one fails.
        const ALLOWED: [(&str, Exempt); 3] = [
            // Owns the routes.
            ("agent/tool_logger.rs", Exempt::WholeFile),
            // `owning_session`: the one real consumer, for the reason in
            // `step_owner`'s doc comment.
            ("agent/providers/juno_mcp.rs", Exempt::WholeFile),
            // Tests covering the claim/release lifecycle, and nothing else.
            ("agent/providers/claude_cli.rs", Exempt::TestsOnly),
        ];

        // Every spelling that reaches a scoped session. The two private fns
        // are listed so re-exporting one does not quietly reopen the route,
        // and the statics because the match is case-sensitive: `step_owner`
        // does not cover `STEP_OWNERS`, nor `event_session` `EVENT_SESSION`.
        const MARKERS: [&str; 5] = [
            "step_owner",
            "current_session_id",
            "event_session",
            "EVENT_SESSION",
            "STEP_OWNERS",
        ];

        // Every public function in an allowed file that may both name a route
        // and return a value. Anything else that does is handing the owner out
        // under a name no marker catches.
        const PUBLIC_SESSION_FNS: [&str; 3] = [
            // The one read route, for the reason in its doc comment.
            "step_owner",
            // The write side: it takes the owner and scopes it to a task.
            "scope_session",
            // Binds the session in scope to an id. Returns a guard with a
            // private field and no accessor, so it hands out no session.
            "claim_step",
        ];

        // Where a file's own test module starts, as a 0-based line index.
        //
        // Anchored on a top-level `mod tests {` with `#[cfg(test)]` directly
        // above it, not on the first `#[cfg(test)]`: `claude_cli.rs` also has
        // bare `#[cfg(test)]` blocks inside production functions, and the
        // first of those is 555 lines above `mod tests`, so that anchor would
        // have exempted the production half this entry exists to police.
        fn tests_start(lines: &[&str]) -> Option<usize> {
            lines.iter().enumerate().find_map(|(i, line)| {
                // `mod tests{` as well as `mod tests {`: rustfmt writes the
                // space, but an anchor that misses on whitespace fails closed
                // for a tests-only entry and silently widens a whole-file one.
                let anchored = line
                    .strip_prefix("mod tests")
                    .is_some_and(|rest| rest.trim_start().starts_with('{'))
                    && lines[..i]
                        .iter()
                        .rev()
                        .find(|l| !l.trim().is_empty())
                        .is_some_and(|l| l.trim() == "#[cfg(test)]");
                anchored.then_some(i)
            })
        }

        // The name a public `fn` declaration opens, if the line is one.
        // Accepts `pub`, `pub(crate)` and `pub(super)`, and the `async`,
        // `const` and `unsafe` qualifiers.
        fn public_fn_name(code: &str) -> Option<&str> {
            let after_pub = code.strip_prefix("pub")?;
            let mut rest = match after_pub.strip_prefix('(') {
                Some(restricted) => restricted.split_once(')')?.1,
                None => after_pub,
            }
            .trim_start();
            while let Some(unqualified) = rest
                .strip_prefix("async ")
                .or_else(|| rest.strip_prefix("const "))
                .or_else(|| rest.strip_prefix("unsafe "))
            {
                rest = unqualified.trim_start();
            }
            let name = rest.strip_prefix("fn ")?.trim_start();
            let end = name
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(name.len());
            if end == 0 {
                None
            } else {
                Some(&name[..end])
            }
        }

        // Whether any line of `span` names a marker in code. Comments and
        // the markers' own spellings inside string literals do not count,
        // matching the file scan below.
        fn names_a_marker(span: &[&str], markers: &[&str]) -> bool {
            span.iter().any(|line| {
                let code = line.trim_start();
                !code.starts_with("//")
                    && markers.iter().any(|marker| {
                        code.match_indices(marker)
                            .any(|(at, _)| !code[..at].ends_with('"'))
                    })
            })
        }

        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders = Vec::new();
        let mut seen_allowed = Vec::new();
        let mut public_session_fns = Vec::new();

        // A file or directory the scan cannot open is an offender, not a
        // skip: a gate inside it would pass unread (LAC-10064).
        for entry in walkdir::WalkDir::new(&src) {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    offenders.push(format!("unwalkable: {e}"));
                    continue;
                }
            };
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let rel = path
                .strip_prefix(&src)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");
            let text = match std::fs::read_to_string(path) {
                Ok(text) => text,
                Err(e) => {
                    offenders.push(format!("{rel}: unreadable: {e}"));
                    continue;
                }
            };
            let lines: Vec<&str> = text.lines().collect();
            let exempt = ALLOWED.iter().find(|(p, _)| *p == rel).map(|(_, e)| e);

            // Line index as well as the message: a tests-only exemption needs
            // to know which side of its test module a hit fell on.
            let mut hits = Vec::new();
            for (i, line) in lines.iter().enumerate() {
                let code = line.trim_start();
                // The markers are named in this test and in the doc comments
                // above, so every comment form is skipped: //, /// and //!.
                if code.starts_with("//") {
                    continue;
                }
                for marker in MARKERS {
                    // Every occurrence, not just the first: a line that spells
                    // a marker in a string and then uses it for real would
                    // otherwise be read as the string alone and skipped.
                    // `match_indices` yields char boundaries, so the slice is
                    // safe.
                    if code
                        .match_indices(marker)
                        .any(|(at, _)| !code[..at].ends_with('"'))
                    {
                        hits.push((i, format!("{rel}:{}: {marker}", i + 1)));
                    }
                }
            }

            match exempt {
                None => offenders.extend(hits.into_iter().map(|(_, hit)| hit)),
                Some(Exempt::WholeFile) => {
                    if !hits.is_empty() {
                        seen_allowed.push(rel.clone());
                    }
                }
                Some(Exempt::TestsOnly) => match tests_start(&lines) {
                    Some(at) => {
                        if hits.iter().any(|(i, _)| *i > at) {
                            seen_allowed.push(rel.clone());
                        }
                        // On or above the `mod tests {` line is production.
                        offenders.extend(
                            hits.into_iter()
                                .filter(|(i, _)| *i <= at)
                                .map(|(_, hit)| hit),
                        );
                    }
                    // Fail closed. The exemption names a region the file no
                    // longer has, so it covers nothing in it.
                    None if !hits.is_empty() => {
                        offenders.push(format!(
                            "{rel}: exempt for its `#[cfg(test)] mod tests` block, and no \
                             column-zero `mod tests {{` with `#[cfg(test)]` above it was \
                             found, so none of the hits below are exempt"
                        ));
                        offenders.extend(hits.into_iter().map(|(_, hit)| hit));
                    }
                    None => {}
                },
            }

            // An allowed file must not hand a route out under another name.
            // Only its production half can: a `pub fn` in `mod tests` is
            // reachable from nowhere else.
            //
            // The test is whether a public function *returns* anything while
            // naming a route, not how its return type is spelled. Keying on
            // `AgentSession` alone would have missed the likeliest shape --
            // `pub fn owner_id_of(id) -> Option<String>` wrapping
            // `step_owner`, which hands out exactly the session identity that
            // making `current_session_id` private was meant to withhold. And
            // pinning every `pub fn` in these files instead would red on each
            // new event emitter, which is how a guard earns a `#[allow]`.
            //
            // Returning nothing is what makes the emitters safe rather than
            // listed: `emit_tool_pending` and `emit_tool_pending_cleared` both
            // read `current_session_id` to tag a row and hand nothing back, so
            // they cannot leak and need no entry.
            //
            // Two limits, stated rather than papered over. A route reached
            // through a *private* helper in the same file is invisible here
            // unless the public wrapper's own return type names a session. And
            // only a column-zero function's body is read, so a `pub fn` in an
            // `impl` is covered by its signature alone. Both are narrower than
            // the claim this test's name makes, which is why that name is
            // about the MCP path and not about laundering.
            if matches!(exempt, Some(Exempt::WholeFile)) {
                let production = &lines[..tests_start(&lines).unwrap_or(lines.len())];
                let mut idx = 0;
                while idx < production.len() {
                    let line = production[idx];
                    let code = line.trim_start();
                    if code.starts_with("//") {
                        idx += 1;
                        continue;
                    }

                    // A public item that is not a function gets no entry at
                    // all, so naming a route in one is always an offence. A
                    // `pub use step_owner as who` is read by consumers under a
                    // name no marker catches, and a `pub static` hands the map
                    // itself out.
                    if code.starts_with("pub")
                        && public_fn_name(code).is_none()
                        && names_a_marker(std::slice::from_ref(&code), &MARKERS)
                    {
                        offenders.push(format!(
                            "{rel}:{}: a public item that is not a function names a route, so \
                             consumers reach it under a name this scan cannot see",
                            idx + 1
                        ));
                    }

                    let Some(name) = public_fn_name(code) else {
                        idx += 1;
                        continue;
                    };

                    // A signature ends at its body, or at the `;` of a
                    // declaration. Nothing before either can hold a brace.
                    let mut sig = String::new();
                    let mut end = idx;
                    // Tracked rather than inferred from `end`: a signature
                    // that ends on the last line of the region leaves `end`
                    // in bounds, and testing `end >= len` would have called
                    // that a runaway. Only reachable in a file with no test
                    // module, since the region stops above one.
                    let mut found_end = false;
                    while end < production.len() {
                        let part = production[end].trim_start();
                        sig.push_str(part);
                        sig.push(' ');
                        if part.contains('{') || part.ends_with(';') || sig.len() > 4096 {
                            found_end = true;
                            break;
                        }
                        end += 1;
                    }
                    if !found_end || sig.len() > 4096 {
                        // Say so rather than pass because the runaway
                        // swallowed the match.
                        offenders.push(format!(
                            "{rel}:{}: no end to `{name}`'s signature, so its public session \
                             surface was not read",
                            idx + 1
                        ));
                        idx += 1;
                        continue;
                    }

                    // Any `->` ahead of the body. An argument type can hold
                    // one (`pub fn f(cb: impl Fn() -> u8)` returns nothing),
                    // so this over-reads, which costs a false red and never a
                    // false green. Closing the parameter list by paren depth
                    // instead would still misread `fn f<T: Fn() -> u8>(x: T)`,
                    // where the parens sit in a generic bound, and a real fix
                    // is a `syn` parse rather than a longer heuristic. The
                    // failure message names the rule so a false red reads as
                    // one.
                    let returns_value = sig
                        .split('{')
                        .next()
                        .is_some_and(|before_body| before_body.contains("->"));

                    // The body, read without brace counting -- which a string
                    // literal holding a brace would defeat. A column-zero
                    // function's closing brace is at column zero too, the tree
                    // being rustfmt'd, so the span is unambiguous.
                    //
                    // The signature line can hold the whole body, and that is
                    // the shape that slipped through: a one-line
                    // `pub fn f(i) -> Option<String> { step_owner(i) }` keeps
                    // its only marker on the line this used to skip, and the
                    // forward scan then ran on into the *next* function. So
                    // read what follows the `{`, and stop there when the line
                    // closes the body itself.
                    let body_names_a_route =
                        line.starts_with("pub") && production[end].contains('{') && {
                            let opens = production[end];
                            let inline = opens.split_once('{').map_or("", |(_, body)| body);
                            let rest: &[&str] = if inline.trim_end().ends_with('}') {
                                &[]
                            } else {
                                let mut close = end + 1;
                                while close < production.len() && production[close] != "}" {
                                    close += 1;
                                }
                                &production[(end + 1).min(close)..close]
                            };
                            names_a_marker(std::slice::from_ref(&inline), &MARKERS)
                                || names_a_marker(rest, &MARKERS)
                        };

                    if sig.contains("AgentSession") || (returns_value && body_names_a_route) {
                        public_session_fns
                            .push((format!("{rel}:{}: {name}", idx + 1), name.to_string()));
                    }
                    idx = end + 1;
                }
            }
        }

        assert!(
            offenders.is_empty(),
            "a file outside the MCP path reaches the scoped session, or one the scan could \
             not read may. Either turns a vendor `_meta` field Juno does not control into a capability (LAC-10043): {offenders:?}"
        );

        // A stale entry is a standing exemption, so the allowlist has to
        // shrink when a consumer goes away rather than quietly outliving it.
        // It is also this test's non-vacuity tripwire: if the walk breaks, no
        // entry is seen and all three go stale.
        let stale: Vec<_> = ALLOWED
            .iter()
            .filter(|(p, _)| !seen_allowed.iter().any(|seen| seen == p))
            .map(|(p, _)| *p)
            .collect();
        assert!(
            stale.is_empty(),
            "allowlist entry no longer reaches a scoped session, so it is an exemption for \
             nothing -- delete it (or fix its path if the file moved): {stale:?}"
        );

        // Finding `step_owner` and `scope_session` is what says the signature
        // reader ran: a parse that quietly matched nothing would come back
        // empty here rather than pass.
        let mut found: Vec<&str> = public_session_fns
            .iter()
            .map(|(_, name)| name.as_str())
            .collect();
        found.sort_unstable();
        let mut want: Vec<&str> = PUBLIC_SESSION_FNS.to_vec();
        want.sort_unstable();
        assert_eq!(
            found,
            want,
            "the public session surface of the allowlisted files changed (LAC-10064). The rule \
             is that a public fn in one of these files may not both name a route and return a \
             value unless it is listed above: one too many hands the owner out under a name no \
             marker catches, and one too few means a route went away and its entry should go \
             with it. A fn whose *argument* type holds a `->` reads as returning a value here, \
             so if the extra one does not in fact return anything, that is this test \
             over-reading and the entry is the fix. Found: {:?}",
            public_session_fns
                .iter()
                .map(|(where_, _)| where_.as_str())
                .collect::<Vec<_>>()
        );
    }
}
