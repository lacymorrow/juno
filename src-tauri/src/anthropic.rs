use std::sync::Arc;
use tracing::{error, info, warn};
use uuid;

use serde_json::Value;
use tauri::{Emitter, Manager, State};

use crate::agent::core::AgentError;
use crate::agent::implementations::{
    agent_runner::DefaultAgentRunner, tool_provider::LocalToolProvider,
};
use crate::agent::prompts::PromptManager;
// use crate::agent::providers::anthropic::ToolChoice;
use crate::agent::local_intents::QueryOrigin;
use crate::agent::providers::config::AgentMode;
use crate::agent::providers::factory::BrainFactory;
use crate::agent::tools::{
    basic_tools::register_basic_tools, browser_tools::get_browser_tool_definitions,
    desktop_tools::setup_tools,
};
use crate::agent::traits::{AgentRunnable, MemoryManager, ToolProvider};
use crate::constants::{agent, events};
use crate::message_queue::{self, Admission, Message, Turn};
use crate::persistent_memory::PersistentMemoryStore;
use crate::state::AppState;
use crate::utils::atomic_state::{AtomicExecutionCoordinator, StartOutcome};
use crate::utils::{format_system_context_for_agent, gather_system_context};
// TARS Integration: Import event types
// TODO: Implement event system - currently disabled due to incomplete implementation
// use crate::agent::events::JunoAgentEvent;

/// How long a new query waits for the run before it to stop.
///
/// Every wait inside a run honours the cancel it was sent, so a run normally
/// hands over within moments. This is a backstop for one wedged somewhere
/// that does not, so the new query reports a failure instead of waiting
/// forever. It is not a pace: the wait ends the moment the run does.
const TURN_HANDOVER_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// One agent run at a time, and the newest query wins.
///
/// A query that arrives while a run is going cancels that run and waits for
/// it to end. A query that is itself replaced by a newer one while waiting
/// never runs.
struct AgentExecutionQueue {
    coordinator: Arc<AtomicExecutionCoordinator>,
}

#[derive(Debug, Clone)]
struct QueuedQuery {
    id: String,
    /// Its place in line; only the newest ticket may start.
    ticket: u64,
    query: String,
    /// Images attached to this query, as data URLs.
    images: Option<Vec<String>>,
    app_handle: tauri::AppHandle,
    /// The smart-routing decision for this query, if the router ran.
    route: Option<crate::agent::router::RoutePlan>,
}

impl AgentExecutionQueue {
    fn new() -> Self {
        Self {
            coordinator: Arc::new(AtomicExecutionCoordinator::new()),
        }
    }

    /// Take this query's place in line and ask the running agent, if any, to
    /// stop. Taking a place also replaces any query still waiting.
    async fn queue_query(
        &self,
        query: String,
        images: Option<Vec<String>>,
        route: Option<crate::agent::router::RoutePlan>,
        app_handle: tauri::AppHandle,
        state: &tauri::State<'_, AppState>,
    ) -> QueuedQuery {
        let ticket = self.coordinator.claim_latest();
        if let Some(execution_id) = self.coordinator.get_current_execution_id().await {
            info!("Cancelling current agent execution: {}", execution_id);
            state.signal_cancel();
        }
        let queued = QueuedQuery {
            id: uuid::Uuid::new_v4().to_string(),
            ticket,
            query,
            images,
            app_handle,
            route,
        };
        info!("Queued new agent query with ID: {}", queued.id);
        queued
    }

    /// Run the query once the run before it has ended, unless a newer query
    /// replaced it while it waited.
    ///
    /// `Err` means the run never got its turn. A run that started and failed is
    /// `Ok(QueryOutcome::Failed)`: it has already told the person.
    async fn execute_query(
        &self,
        query: QueuedQuery,
        state: tauri::State<'_, AppState>,
    ) -> Result<QueryOutcome, String> {
        let guard = match self
            .coordinator
            .start_latest(query.ticket, query.id.clone(), TURN_HANDOVER_WAIT)
            .await
        {
            StartOutcome::Started(guard) => guard,
            StartOutcome::Superseded => {
                info!(
                    "Query {} was replaced by a newer one before it started",
                    query.id
                );
                return Ok(QueryOutcome::Cancelled);
            }
            StartOutcome::TimedOut => {
                warn!(
                    "Query {} gave up: the previous agent run did not stop within {:?}",
                    query.id, TURN_HANDOVER_WAIT
                );
                return Err("The previous task did not stop in time".to_string());
            }
        };
        info!("Starting atomic agent execution for query ID: {}", query.id);

        // Execute the actual agent logic
        let result = execute_agent_internal(
            query.query.clone(),
            query.images.clone(),
            query.route.clone(),
            query.ticket,
            state,
            query.app_handle.clone(),
        )
        .await;

        // Guard automatically cleans up on drop
        drop(guard);

        // A run with no session leaves its cursor behind; let go of it now
        // that the run is over, so the ghost fades instead of lingering.
        crate::cursor_overlay::release_transient(&query.app_handle);

        // Handle execution result
        match result {
            Ok(outcome) => {
                info!("Agent execution ended for query ID: {}", query.id);
                Ok(outcome)
            }
            // Setup failed before the agent loop could start.
            Err(e) => {
                error!("Agent execution failed for query {}: {}", query.id, e);
                Ok(QueryOutcome::Failed(FAILED_REPLY.to_string()))
            }
        }
    }
}

/// Global agent execution queue instance
static AGENT_EXECUTION_QUEUE: std::sync::OnceLock<AgentExecutionQueue> = std::sync::OnceLock::new();

/// Get or initialize the global agent execution queue
fn get_agent_execution_queue() -> &'static AgentExecutionQueue {
    AGENT_EXECUTION_QUEUE.get_or_init(AgentExecutionQueue::new)
}

// Remove unused structs AnthropicContentBlock, AnthropicUsage, AnthropicResponse
// They are now handled in agent/providers/anthropic.rs

// Keep this for payload structure, ensure Clone is derived
pub struct SubmitQueryResult {
    pub text: String,
    pub spoken_text: Option<String>, // Optional separate content for TTS
    // No audio field: `crate::tts` plays speech in the backend, so audio bytes
    // never travel back out with the text.
    pub agent_state: String, // Send final state to frontend
    pub screenshot_data: Option<serde_json::Value>, // Optional screenshot data from the session
}

/// How an accepted query ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryOutcome {
    /// Answered by the agent or locally, or there was nothing to run.
    Completed,
    /// Stopped, or replaced by a newer query. Not a failure.
    Cancelled,
    /// The request was not carried out. Holds the reply the person was given,
    /// never the raw error (headless runs excepted, where the error is the reply).
    Failed(String),
    /// Nothing happened: an approval was waiting, or the run that asked for one
    /// was still going. Only an unattended query ends this way, and its caller
    /// decides when to try again.
    Deferred,
}

/// Who is behind a query, which decides what it may do to a waiting approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuerySource {
    /// A person typed, spoke or clicked it. It can answer an approval.
    Person,
    /// Juno started it on its own (an automation, a timer). Its text may be
    /// anything, including model-written "send it", so it never answers,
    /// denies or corrects an approval. It does not start while one is waiting
    /// or while the run that asked is still going. That is checked once, on the
    /// way in.
    Unattended,
}

/// Whether this query must not run yet. A query that runs replaces the turn in
/// progress, which would end its wait for approval or cut off what was approved.
async fn held_for_approval(state: &AppState, source: QuerySource) -> bool {
    source == QuerySource::Unattended && state.unattended_must_wait().await
}

impl QueryOutcome {
    /// Classifies a finished agent run. Read from the agent's result and not
    /// from the reply's `agent_state`: a lost connection or a signed-out
    /// account ends the chat turn as "Finished", yet nothing was done.
    fn of_run(result: &Result<String, AgentError>, reply: &str) -> Self {
        match result {
            Ok(_) => Self::Completed,
            Err(AgentError::Terminated) => Self::Cancelled,
            Err(_) => Self::Failed(reply.to_string()),
        }
    }
}

/// The setup card for a `CliSetup` error, or `None` for any other error, an id
/// this build does not know, or a headless caller (scripts read the error
/// itself, never a button). The one decision, called by both brain init and the
/// run-time arm, so a missing tool and a signed-out one reach the person the
/// same way and deleting either call site reddens a test.
fn cli_setup_card(
    error: &AgentError,
    query: &str,
    conversation: Option<&str>,
    headless: bool,
) -> Option<crate::agent::local_intents::Reply> {
    if headless {
        return None;
    }
    match error {
        AgentError::CliSetup { tool, problem, .. } => {
            crate::agent::providers::cli_setup::refusal_card(tool, problem, query, conversation)
        }
        _ => None,
    }
}

/// The status and notification text a finished run ends with. One function so
/// the terminal-state block's wiring is testable.
fn terminal_outcome(
    result: &Result<String, AgentError>,
    headless: bool,
) -> (crate::agents::AgentSessionStatus, String) {
    use crate::agents::AgentSessionStatus;
    let status = match result {
        Ok(_) => AgentSessionStatus::Finished,
        Err(AgentError::Terminated) => AgentSessionStatus::Cancelled,
        Err(_) => AgentSessionStatus::Failed,
    };
    (status, run_outcome_text(result, headless))
}

/// The text the unfocused-session notification carries for a finished run.
/// A `CliSetup` refusal says what the card says, never the "install it from
/// <URL>" error text; every other outcome is unchanged. A card-less refusal
/// (an id this build does not know) gets the plain failure line, the same text
/// the run-time arm returns; a headless caller reads the error itself. Built
/// without `cli_setup_card`: no button reads this text, so it must not leave a
/// pending retry behind.
fn run_outcome_text(result: &Result<String, AgentError>, headless: bool) -> String {
    match result {
        Ok(message) => message.clone(),
        Err(e @ AgentError::CliSetup { tool, problem, .. }) => {
            if headless {
                return e.to_string();
            }
            crate::agent::providers::cli_setup::refusal_text(tool, problem)
                .unwrap_or_else(|| FAILED_REPLY.to_string())
        }
        // The error's own text names token counts, which is for the log. A
        // person reading a notification gets the line the chat shows.
        Err(AgentError::ContextTooLong(_)) if !headless => CONTEXT_TOO_LONG_REPLY.to_string(),
        Err(e) => e.to_string(),
    }
}

// --- Helper Functions ---

/// Does this text contain a component-style tag the frontend should render?
///
/// There is deliberately no list of known component names here. Any
/// well-formed `<Name ...>` whose name starts with a capital letter counts, so
/// a newly registered component works the moment the agent uses it and nothing
/// that could render is stripped up front. `<TTS>` is the spoken channel and is
/// excluded. `className=` is kept as a hint for bare HTML fragments.
pub fn is_jsx_content(content: &str) -> bool {
    if content.len() < 3 || !content.contains('<') || !content.contains('>') {
        return false;
    }
    if content.contains("className=") {
        return true;
    }
    has_component_tag(content)
}

/// Scan for `<` + uppercase letter + alphanumerics + (whitespace | `>` | `/`),
/// skipping `<TTS`.
fn has_component_tag(content: &str) -> bool {
    let bytes = content.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'<' && bytes[i + 1].is_ascii_uppercase() {
            let name_start = i + 1;
            let mut j = name_start;
            while j < bytes.len() && bytes[j].is_ascii_alphanumeric() {
                j += 1;
            }
            let name = &content[name_start..j];
            let terminated =
                j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/');
            if terminated && name != "TTS" {
                return true;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    false
}

/// Optimized determination of substantial user communication
/// Uses efficient pattern matching and configurable thresholds
fn is_substantial_user_communication(content: &str) -> bool {
    let trimmed = content.trim();

    // Early exit for empty or very short content
    if trimmed.is_empty()
        || trimmed.len() < crate::constants::text::limits::MIN_SUBSTANTIAL_COMMUNICATION_LENGTH
    {
        return false;
    }

    let lower_content = trimmed.to_lowercase();

    // Optimized simple status patterns using static array
    const SIMPLE_STATUS_PATTERNS: &[&str] = &[
        "task completed",
        "operation successful",
        "done",
        "finished",
        "success",
        "failed",
        "error",
        "completed successfully",
        "operation completed",
        "task finished",
        "file saved",
        "file created",
        "file deleted",
        "command executed",
        "action completed",
        "processed successfully",
        "unable to",
        "couldn't",
        "can't",
        "not found",
        "already exists",
    ];

    // Check for simple status messages with early exit
    if trimmed.len() < crate::constants::text::limits::MAX_SHORT_STATUS_MESSAGE_LENGTH {
        for &pattern in SIMPLE_STATUS_PATTERNS {
            if lower_content.contains(pattern) {
                let words: Vec<&str> = trimmed.split_whitespace().collect();
                if words.len() <= crate::constants::text::limits::MAX_SIMPLE_MESSAGE_WORDS {
                    return false;
                }
            }
        }
    }

    // Check for substantial content indicators (optimized order by likelihood)

    // 1. Word count threshold check (fastest)
    let word_count = trimmed.split_whitespace().count();
    if word_count > crate::constants::text::limits::MIN_SUBSTANTIAL_CONTENT_WORDS {
        return true;
    }

    // 2. Multiple sentences check
    let sentence_endings = trimmed.matches(&['.', '?', '!']).count();
    if sentence_endings >= 2 {
        return true;
    }

    // 3. Long single sentence check
    if trimmed.len() > crate::constants::text::limits::MIN_DETAILED_CONTENT_LENGTH
        && sentence_endings >= 1
    {
        return true;
    }

    // 4. Multiple lines check
    if trimmed.lines().count() > crate::constants::text::analysis::MAX_SIMPLE_CONTENT_LINES {
        return true;
    }

    // 5. Content indicators check (most expensive, done last)
    const CONTENT_INDICATORS: &[&str] = &[
        "here's",
        "i found",
        "i've",
        "discovered",
        "located",
        "retrieved",
        "extracted",
        "analysis",
        "results show",
        "data indicates",
        "information",
        "details",
        "explanation",
        "because",
        "since",
        "therefore",
        "however",
        "additionally",
        "furthermore",
    ];

    CONTENT_INDICATORS
        .iter()
        .any(|&indicator| lower_content.contains(indicator))
}

// --- Submit Query Function (Refactored with Orchestrator-Based Architecture) ---

/// What a submission does when Juno is already working.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WhenBusy {
    /// The person's own message: it waits its turn (`crate::message_queue`).
    Wait,
    /// Automations, timers, the cloud and the CLI: the newest query replaces
    /// the running one.
    Replace,
}

#[tauri::command]
pub async fn submit_query(
    query: String,
    // Images pasted or dropped into the composer, as base64 data URLs.
    images: Option<Vec<String>>,
    state: State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    submit(
        query,
        images,
        QueryOrigin::Other,
        QuerySource::Person,
        state,
        app_handle,
        WhenBusy::Replace,
    )
    .await
    .map(|_| ())
}

/// The way in for queries nobody is behind (scheduled automations, timers).
/// Returns how the run ended, or [`QueryOutcome::Deferred`] without having done
/// anything while [`AppState::unattended_must_wait`].
pub(crate) async fn run_unattended_query(
    query: String,
    state: State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<QueryOutcome, String> {
    submit(
        query,
        None,
        QueryOrigin::Other,
        QuerySource::Unattended,
        state,
        app_handle,
        WhenBusy::Replace,
    )
    .await
}

/// A message the person typed or spoke. While Juno is working it is queued
/// and sent when the turn ends; nothing is injected into the running turn.
pub async fn submit_person_message(
    query: String,
    images: Option<Vec<String>>,
    origin: QueryOrigin,
    state: State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    submit(
        query,
        images,
        origin,
        QuerySource::Person,
        state,
        app_handle,
        WhenBusy::Wait,
    )
    .await
    .map(|_| ())
}

async fn submit(
    query: String,
    images: Option<Vec<String>>,
    origin: QueryOrigin,
    source: QuerySource,
    state: State<'_, AppState>,
    app_handle: tauri::AppHandle,
    when_busy: WhenBusy,
) -> Result<QueryOutcome, String> {
    // Ahead of everything else: the lines below reset state the waiting turn
    // is still using.
    if held_for_approval(&state, source).await {
        return Ok(QueryOutcome::Deferred);
    }

    // Length only: a query can be the person's own words for Juno's memory.
    info!(
        "Received query for event-driven processing ({} chars)",
        query.chars().count()
    );

    // --- Validate the message ---
    let trimmed_query = query.trim();
    // A picture on its own is a message ("what is this?").
    let has_images = images.as_ref().is_some_and(|v| !v.is_empty());
    if trimmed_query.is_empty() && !has_images {
        warn!("Received empty or whitespace-only query, ignoring");
        return Ok(QueryOutcome::Completed);
    }

    // --- Answer a pending per-send approval (LAC-4058) by voice (LAC-4066) ---
    // Every query a person is behind funnels through here, including the
    // push-to-talk / hotkey and cloud-voice transcripts. While a connector send
    // is waiting on its approval sheet, a short spoken (or typed) yes/no
    // resolves it through the same approve/deny state the sheet buttons use,
    // instead of starting a new agent turn. This runs before the query is
    // announced to any surface, so nothing is left in a working state. A no-op
    // when nothing is pending or the text is not a clear yes/no.
    //
    // A waiting text or email (the send gate) is answered only by "send it" or
    // the Send button. A bare yes leaves it waiting and Juno says the phrase;
    // anything else said here is a correction the waiting gate hands back to
    // the agent, so nothing is sent and the message is redone.
    use crate::agent::providers::cli_approval::PendingAnswer;
    match approval_answer(&state, trimmed_query, has_images, source).await {
        PendingAnswer::NotAnAnswer => {}
        PendingAnswer::Answered => {
            info!("Query answered a pending tool approval: {}", trimmed_query);
            return Ok(QueryOutcome::Completed);
        }
        PendingAnswer::SayThePhrase(line) => {
            info!("A bare yes to a waiting send; asking for the phrase");
            let app = app_handle.clone();
            tauri::async_runtime::spawn(async move {
                let state = app.state::<AppState>();
                let _ = crate::tts::invoke_tts(line, state, app.clone()).await;
            });
            return Ok(QueryOutcome::Completed);
        }
    }

    // A bare stop never waits: it must reach the run it is ending.
    let waits = when_busy == WhenBusy::Wait
        && !crate::agent::local_intents::acts_on_the_running_turn(trimmed_query);

    // --- Rate limiting check for AI operations ---
    // Here, as the message is sent: one that waits in the queue has already
    // passed, so it cannot be refused (and lost) when its turn comes.
    if let Err(e) = state
        .rate_limiters
        .ai_operations
        .check("default_user")
        .await
    {
        warn!("Rate limit exceeded for AI operations");
        let reason = e.to_user_message();
        // A message that would have waited in line goes back to its text box.
        // Reporting a failure here would end the turn that is still running.
        if waits && !crate::cli::headless::is_headless_mode() && state.message_queue.is_busy() {
            state.take_pending_ptt_screenshot().await;
            message_queue::return_message(
                &app_handle,
                Message::new(trimmed_query.to_string(), images),
            );
            crate::commands::ui_commands::handle_dictation_finished(&app_handle, None).await;
            return Ok(QueryOutcome::Completed);
        }
        if !crate::cli::headless::is_headless_mode() {
            report_submission_failure(&app_handle, trimmed_query, &reason).await;
        }
        return Err(reason);
    }

    // --- Wait in line, or start now ---
    // After the approval answers above: they belong to the running turn.
    let message = Message::new(trimmed_query.to_string(), images).from_origin(origin);
    let (turn, message) = if waits {
        match state.message_queue.admit(message) {
            Admission::Run(turn, next) => (turn, next),
            Admission::Queued => {
                info!("Juno is working; the message waits its turn");
                // A picture of the screen taken as the words were spoken
                // would be stale by the time this runs.
                state.take_pending_ptt_screenshot().await;
                message_queue::publish(&app_handle);
                if !crate::cli::headless::is_headless_mode() {
                    // A spoken follow-up leaves the bar showing the capture;
                    // put it back on the run that is going.
                    crate::commands::ui_commands::handle_dictation_finished(&app_handle, None)
                        .await;
                }
                return Ok(QueryOutcome::Completed);
            }
        }
    } else {
        (state.message_queue.claim(), message)
    };
    message_queue::publish(&app_handle);

    let result = run_turn(message, state, app_handle.clone()).await;
    hand_on(turn, app_handle);
    result
}

/// Whether this message answers a waiting approval. Only a person's words do.
///
/// A message carrying a picture is a message of its own, and answering with it
/// would throw the picture away (LAC-9339). Nobody is behind an unattended
/// query, and its text is whatever was written when the automation or timer was
/// set up, so "send it" in it is not consent (LAC-9486). Either way the ask is
/// left for the person.
async fn approval_answer(
    state: &AppState,
    text: &str,
    has_images: bool,
    source: QuerySource,
) -> crate::agent::providers::cli_approval::PendingAnswer {
    use crate::agent::providers::cli_approval::{self, AnswerSource, PendingAnswer};
    if has_images || source == QuerySource::Unattended {
        return PendingAnswer::NotAnAnswer;
    }
    cli_approval::answer_pending_approval(state, text, AnswerSource::Deliberate).await
}

/// The longest a queued message waits for Juno to stop speaking. The wait
/// normally ends with the speech; this only stops a wedged player from holding
/// the queue forever.
const SPEECH_WAIT_CEILING: std::time::Duration = std::time::Duration::from_secs(300);

async fn wait_for_speech_to_end() {
    if tokio::time::timeout(SPEECH_WAIT_CEILING, crate::tts::wait_until_quiet())
        .await
        .is_err()
    {
        warn!("Speech did not end; sending the queued message anyway");
    }
}

/// End a turn and start the next queued message, if one waits. A queued
/// message is sent once Juno has finished speaking, so it never cuts the
/// reply off.
fn hand_on(turn: Turn, app_handle: tauri::AppHandle) {
    let Some(turn) = turn.finish_unless_next() else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        wait_for_speech_to_end().await;
        // A stop while she was speaking has emptied the queue by now.
        if let Some((turn, message)) = turn.finish() {
            spawn_queued_turns(app_handle, turn, message);
        }
    });
}

/// Run `message`, then whatever is queued behind it, off the caller's task.
pub(crate) fn spawn_queued_turns(app_handle: tauri::AppHandle, turn: Turn, message: Message) {
    tauri::async_runtime::spawn(async move {
        let mut next = Some((turn, message));
        while let Some((turn, message)) = next {
            message_queue::publish(&app_handle);
            let state = app_handle.state::<AppState>();
            // The failure has already been shown by `run_turn`.
            if let Err(e) = run_turn(message, state, app_handle.clone()).await {
                warn!("A queued message could not run: {}", e);
            }
            next = match turn.finish_unless_next() {
                Some(turn) => {
                    wait_for_speech_to_end().await;
                    turn.finish()
                }
                None => None,
            };
        }
    });
}

/// Whether a path that starts no agent run of its own may announce that the
/// work is over. Only when no agent run is executing.
///
/// A query served as a local intent, and a submit or microphone start that
/// failed before its turn, both land beside a live run without stopping it. The
/// announcement and the execution flag are one call, so closing it there would
/// end that run's reply mid-stream (LAC-10163) and release held unattended work
/// into it ([`crate::state::AppState::unattended_must_wait`], LAC-9486). The
/// live run's own end closes the announcement instead.
pub(crate) fn may_close_announcement(state: &AppState) -> bool {
    !state.is_agent_executing()
}

/// One submission, from the checks before a run to the end of the run.
async fn run_turn(
    message: Message,
    state: State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<QueryOutcome, String> {
    let trimmed_query = message.text.as_str();
    let images = (!message.images.is_empty()).then_some(message.images);

    // One task, however many model requests its tool loop takes. Opened after
    // the empty-query return so a no-op submit does not start a run, and
    // deliberately not closed on the way out: the last turn of a task can land
    // after this function returns, and a turn with no run still records under
    // a run of its own.
    crate::cost_log::begin_run(uuid::Uuid::new_v4().to_string());

    // Time a typed query like a voice turn, from the submit. A spoken query
    // arrives here too, and the voice turn already open keeps it.
    crate::turn_timing::begin_typed();

    // A new task starts on the whole screen: the last task's working window,
    // element ids and window picture must not steer this one. Sessions with
    // their own id start fresh by construction; this clears the shared one.
    crate::agent::tools::ax_targeting::forget_listing_baselines();
    crate::agent::tools::ax_targeting::reset_for_new_turn(
        crate::utils::coordinates::DEFAULT_AGENT_KEY,
    );

    // Phase D analytics: fire `onboarding_first_query` exactly once per process
    // once the user has reached OnboardingPhase::Complete. The helper is a
    // no-op if onboarding is incomplete or the event is already recorded.
    crate::commands::onboarding_analytics::maybe_record_first_query(&app_handle).await;

    // TODO: Event-driven logging disabled - event system not yet implemented
    // let user_message_event = JunoAgentEvent::UserMessage {
    //     content: trimmed_query.to_string(),
    //     timestamp: chrono::Utc::now().timestamp_millis() as u64,
    //     session_id: Some(crate::agent::events::generate_session_id()),
    // };
    //
    // // Emit event for logging/observability (non-blocking)
    // if let Err(e) = state.emit_event(user_message_event).await {
    //     warn!("Failed to emit user message event for logging: {}", e);
    //     // Don't fail the entire request for logging issues
    // }

    // --- Announce the submission to every UI surface ---
    // This is the single place a query becomes visible to the user, no matter
    // where it came from (typed, voice, bar, rendered component, cloud, or a
    // scheduled automation): chat windows append the user message and enter
    // their processing state, and the floating bar shows "submitting".
    if !crate::cli::headless::is_headless_mode() {
        announce_query_submission(&app_handle, trimmed_query, images.as_deref()).await;

        // A new query opens a new turn for speech, so a local intent's answer
        // is not mistaken for the tail of a turn that was stopped.
        crate::tts::begin_turn();

        // --- Local intents: deterministic requests answered in-process ---
        // Bare playback commands ("pause Spotify", "what's playing?") resolve to
        // one AppleScript call plus the pre-built live `<NowPlayingCard>`. The
        // agent would spend seconds of model time arriving at that same card,
        // so serve it here and only fall through when the request needs
        // interpretation.
        if crate::agent::local_intents::try_handle_local_intent(
            &app_handle,
            trimmed_query,
            message.origin,
            images.as_ref().is_some_and(|v| !v.is_empty()),
        )
        .await
        {
            info!(
                "Query handled locally as a local intent ({} chars)",
                trimmed_query.chars().count()
            );
            // No agent run will start for this query, so nothing further will
            // ever say it ended, and every surface that switched to a working
            // state when it was accepted would sit there. Close that here, but
            // only when no run is executing: a Replace submission (automation,
            // timer, cloud, CLI) arrives without stopping the live run, and
            // announcing `false` then would clear that run's flag and end its
            // reply mid-stream (LAC-10163). The live run's own end closes the
            // announcement instead. Capture closes itself when the microphone
            // shuts, which has already happened by the time a spoken command
            // reaches this line.
            if may_close_announcement(&state) {
                if let Err(e) = crate::state_management::handle_agent_execution_state_transition(
                    &app_handle,
                    false,
                    None,
                    None,
                )
                .await
                {
                    warn!(
                        "Failed to announce that a locally handled query is done: {}",
                        e
                    );
                }
            } else {
                info!("Local intent served during a live run; leaving the run's state alone");
            }
            return Ok(QueryOutcome::Completed);
        }
    }

    // --- No way to reach a model: say so instead of calling one ---
    // Checked after local intents, which need no network ("pause Spotify"
    // works offline), and before anything that would. A lost connection is
    // not a failure, so the reply is an ordinary answer in plain words with a
    // button to send the same request again, never an error.
    if let Some(blocked) = crate::connectivity::check_before_query().await {
        let had_images = images.as_ref().is_some_and(|v| !v.is_empty());
        let reply = crate::connectivity::blocked_reply(blocked, trimmed_query, had_images);
        info!("Query not sent, no connection: {:?}", blocked);
        if crate::cli::headless::is_headless_mode() {
            return Err(reply.spoken);
        }
        let spoken = reply.spoken.clone();
        crate::agent::local_intents::emit_reply(&app_handle, reply).await;
        return Ok(QueryOutcome::Failed(spoken));
    }

    // --- Smart routing (beta, off by default) ---
    // One quick classifier call picks the route and model for this query.
    // `None` (off, another provider, no key, timeout, any error) leaves the
    // query on the standard path, exactly as before.
    let route = crate::agent::router::plan_route(&app_handle, trimmed_query).await;

    // CRITICAL FIX: Execute agent directly instead of relying on incomplete event system
    // The event-driven refactor was incomplete and caused tool calls to not execute
    info!("Executing agent directly for query: {}", trimmed_query);

    // Use the queue system to ensure only one agent runs at a time
    let queue = get_agent_execution_queue();
    let queued = queue
        .queue_query(
            trimmed_query.to_string(),
            images,
            route,
            app_handle.clone(),
            &state,
        )
        .await;

    // Runs once the previous run (if any) has stopped, or not at all when a
    // newer query replaced this one while it waited.
    match queue.execute_query(queued, state.clone()).await {
        Ok(outcome) => Ok(outcome),
        Err(e) => {
            if !crate::cli::headless::is_headless_mode() {
                report_submission_failure(&app_handle, trimmed_query, &e).await;
            }
            Err(e)
        }
    }
}

/// Broadcast that a query has been accepted for execution.
///
/// Emits `user-message-submitted` so every chat surface appends the message and
/// enters its processing state, and moves the floating bar into `Submitting`.
/// Only `submit_query` calls this, so every query source shares one announcement.
async fn announce_query_submission(
    app_handle: &tauri::AppHandle,
    query: &str,
    images: Option<&[String]>,
) {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    // The attached pictures ride along as data URLs so the person's own
    // bubble can show what they sent, not just their words.
    let payload = serde_json::json!({
        "content": query,
        "timestamp": timestamp,
        "images": images,
    });
    if let Err(e) = app_handle.emit(events::messages::USER_MESSAGE_SUBMITTED, payload) {
        warn!("Failed to emit user-message-submitted event: {}", e);
    }
    crate::commands::ui_commands::handle_query_accepted(app_handle, query.to_string()).await;
}

/// Surface a submission that failed before the agent could run.
///
/// What a person sees when a run fails for a reason of Juno's own. The error
/// itself is logged; its text never reaches the bar or the chat.
const FAILED_REPLY: &str = "Something went wrong, so I stopped. Try again.";

/// What the chat shows when the brain could not be built. A `NoProvider` error
/// is already written for the person, so it is shown as is; anything else is
/// Juno's own fault and gets `FAILED_REPLY`. The error chain only reaches the
/// log (LAC-10112).
fn brain_init_failure_reply(error: &AgentError) -> String {
    match error {
        AgentError::NoProvider(message) => message.clone(),
        _ => FAILED_REPLY.to_string(),
    }
}

/// What a person sees when a conversation outgrew the model and restarting
/// from their last message was not enough either (LAC-10493).
///
/// It never says "something went wrong": nothing did. The chat is simply
/// bigger than the model can read, and the only thing that fixes it is a new
/// one, so that is what the line says. Reaching this means the run loop
/// already shed the history and asked once more, or had nothing left to shed.
const CONTEXT_TOO_LONG_REPLY: &str =
    "This chat is too long for the model to read. Start a new chat and tell me where to pick up.";

/// What a person sees when a run hit Juno's step limit.
const MAX_STEPS_REPLY: &str =
    "I stopped before finishing because it was taking too many steps. Ask me to keep going.";

/// Emits `agent-error` so chat surfaces show the failure and clear their
/// processing state, and returns the floating bar to a non-working state.
async fn report_submission_failure(app_handle: &tauri::AppHandle, query: &str, message: &str) {
    let payload = serde_json::json!({
        "agent_state": "Failed",
        "error_message": message,
        "original_query": query,
    });
    if let Err(e) = app_handle.emit(events::agent::ERROR, payload) {
        warn!("Failed to emit agent-error event: {}", e);
    }
    crate::commands::ui_commands::handle_agent_stopped(app_handle).await;
    crate::commands::ui_commands::handle_backend_response(
        app_handle,
        Some(message.to_string()),
        "Failed".to_string(),
    )
    .await;
}

/// Emit a session's discrete terminal lifecycle event and, when the session
/// ended in the BACKGROUND (not focused), fire a macOS notification so the
/// user learns the outcome. Must run on EVERY exit path of
/// `execute_agent_internal` — including early setup failures — otherwise the
/// roster row silently vanishes with no error animation or notification
/// (LAC-2830 §6). The RAII `SessionHandle::drop` only broadcasts the row
/// removal; it never emits the terminal event.
///
/// The focused session's outcome is already on screen, so notifying for it
/// would be noise. Cancellations are always user-initiated and never notify.
/// Focus is read exactly once (inside `mark_terminal`) so the notification
/// gate and the emitted snapshot cannot disagree.
async fn finish_session_terminal_state(
    session_handle: Option<&crate::agents::SessionHandle>,
    app_handle: &tauri::AppHandle,
    state: &tauri::State<'_, AppState>,
    terminal_status: crate::agents::AgentSessionStatus,
    outcome_message: &str,
) {
    use crate::agents::AgentSessionStatus;

    // Every way out of an agent run passes through here, so this is where the
    // run says it is over. It used to say nothing on the way out: the
    // execution flag was cleared in silence, and anything that shows agent
    // activity kept showing it until some unrelated event happened to make it
    // look at the state again. That is why the menu bar stayed on the agent
    // icon after a run finished.
    //
    // Clearing the flag now belongs to this call too. Callers used to clear it
    // themselves and then call in here to announce, which is two steps that
    // could drift apart, and on the start side they had already drifted. One
    // transition writes the flag and announces it together, so a listener that
    // recomputes from the flag always sees the truth the event describes.
    // This goes above the session-handle check on purpose: a run with no
    // session row still has to announce that it ended.
    if let Err(e) = crate::state_management::handle_agent_execution_state_transition(
        app_handle, false, None, None,
    )
    .await
    {
        warn!("Failed to announce that the agent run ended: {}", e);
    }

    let Some(handle) = session_handle else {
        return;
    };
    let was_focused = handle.mark_terminal(terminal_status).await;

    if !was_focused
        && !crate::cli::headless::is_headless_mode()
        && terminal_status != AgentSessionStatus::Cancelled
    {
        let agent_name = handle.session().agent_name().to_string();
        let (title, level) = if terminal_status == AgentSessionStatus::Finished {
            (format!("{} finished", agent_name), "success")
        } else {
            (format!("{} could not finish", agent_name), "error")
        };
        let data = crate::commands::notifications::NotificationData {
            title,
            message: outcome_message.chars().take(140).collect::<String>(),
            level: level.to_string(),
            important: Some(matches!(terminal_status, AgentSessionStatus::Failed)),
            timeout: None,
            // Nobody was watching this session, which is the only reason to
            // notify about it, so a click goes back to the conversation that
            // ended rather than wherever Juno happened to be left.
            action: crate::commands::notifications::ClickAction::ShowSession {
                session_id: handle.session().id().as_str().to_string(),
            },
        };
        if let Err(e) = crate::commands::notifications::send_notification(
            app_handle.clone(),
            state.clone(),
            data,
        )
        .await
        {
            warn!("Failed to send background-session notification: {}", e);
        }
    }
}

/// Internal agent execution function - handles the actual agent logic
async fn execute_agent_internal(
    query: String,
    images: Option<Vec<String>>,
    route: Option<crate::agent::router::RoutePlan>,
    // This run's place in `AgentExecutionQueue`.
    ticket: u64,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<QueryOutcome, String> {
    // Generate a unique execution ID for this agent run
    let execution_id = uuid::Uuid::new_v4().to_string();
    // Read before the run so its end can tell whether any `settings` call
    // backed a reply that claims a change (LAC-10138).
    let settings_calls_before = crate::agent::tools::settings_claim::calls();
    // Whether "Send again" can resend the whole request, should a lost
    // connection end the turn: only the words can be sent again.
    let had_images = images.as_ref().is_some_and(|v| !v.is_empty());

    // Whatever the previous turn had left to say is not wanted by this one.
    crate::tts::begin_turn();

    // Mark agent execution as started with max iterations (both modes use 15).
    //
    // This goes through the state transition rather than setting the flag
    // directly because setting the flag directly is what hid typed runs: the
    // only thing that ever announced `agent-active = true` was the voice
    // capture path, so a query the user typed set the flag in silence and the
    // menu bar never left its idle icon. The transition writes the flag and
    // announces it as one act, which is also how the finish side works below.
    if let Err(e) = crate::state_management::handle_agent_execution_state_transition(
        &app_handle,
        true,
        Some(execution_id.clone()),
        Some(agent::config::MAX_ITERATIONS),
    )
    .await
    {
        warn!("Failed to announce that the agent run started: {}", e);
    }
    info!(
        "Starting new agent execution with ID: {} (max steps: {})",
        execution_id,
        agent::config::MAX_ITERATIONS
    );

    // Read agent settings once — used for big cursor and companion mode
    let agent_settings = match app_handle.try_state::<crate::settings::manager::SettingsManager>() {
        Some(mgr) => mgr.get_agent_settings().await.ok(),
        None => None,
    };

    let companion_mode = agent_settings
        .as_ref()
        .map(|s| s.companion_mode)
        .unwrap_or(false);
    if companion_mode {
        info!("🔍 Companion mode enabled — computer use tools will be withheld");
    }

    // Register this run in the parallel-agent registry so the switcher UI
    // sees it and per-session cancel/focus commands have a live target.
    // If the parallel cap is hit we log and continue — the queue guarantees
    // at most one run at a time today, so the cap should never actually bite
    // until LAC-1432 lifts the queue serialization.
    let session_handle =
        crate::agents::begin_session_run(&state.agent_sessions(), "orchestrator", &app_handle)
            .await;

    // Identity context handed to the computer-use tool registration so the
    // overlay cursor is keyed by session id and drawn in the session color.
    let session_tool_context = session_handle.as_ref().map(|handle| {
        crate::agent::tools::anthropic_computer_use::SessionToolContext {
            session_id: handle.session().id().to_string(),
            color: handle.session().display_color().to_string(),
        }
    });

    // TODO: TARS Integration disabled - event system not yet implemented
    // let agent_run_start_event = JunoAgentEvent::AgentRunStart {
    //     session_id: execution_id.clone(),
    //     agent_type: "orchestrator".to_string(),
    //     max_iterations: agent::config::MAX_ITERATIONS,
    //     user_query: query.clone(),
    //     timestamp: chrono::Utc::now().timestamp_millis() as u64,
    // };
    // if let Err(e) = state.emit_agent_event(agent_run_start_event).await {
    //     warn!("Failed to emit agent run start event: {}", e);
    // }

    // --- Notify Floating Bar Manager that Agent Started ---
    // Skip in headless mode — no floating bar UI to update
    if !crate::cli::headless::is_headless_mode() {
        let app_handle_for_bar_start = app_handle.clone();
        tauri::async_runtime::spawn(async move {
            crate::commands::ui_commands::handle_agent_started(&app_handle_for_bar_start).await;
        });
    }

    // Reset cancellation signal BEFORE registering escape key
    // so any escape press after registration is honored
    state.reset_cancel();
    info!("Reset cancellation signal for new agent execution");

    // Register escape key for cancellation during agent execution
    // Skip in headless mode — no keyboard to listen to
    if !crate::cli::headless::is_headless_mode() {
        {
            let coordinator = crate::commands::escape_key_coordinator::get_escape_key_coordinator();
            if let Err(e) = coordinator
                .register_escape_user(&app_handle, "agent_execution")
                .await
            {
                warn!("Failed to configure escape key for agent execution: {} - continuing without escape key cancellation", e);
            }
        }
    }

    let trimmed_query = query.trim();

    // --- Gather System Context ---
    let system_context = match gather_system_context(Some(&*state)).await {
        Ok(context) => {
            info!("System context gathered successfully");
            Some(context)
        }
        Err(e) => {
            warn!("Failed to retrieve system context: {}", e);
            None
        }
    };

    // Cancellation: merge the global cancel channel (stop-all, legacy paths)
    // with this session's private cancel channel (per-session cancel from the
    // switcher UI / focused-escape). The runner and all specialists observe
    // the merged receiver, so cancelling one session never disturbs others.
    // The forwarding task exits when the run drops its receivers (merged_tx
    // closes), so it cannot leak across runs.
    let cancel_rx = match session_handle.as_ref() {
        Some(handle) => {
            let (merged_tx, merged_rx) = tokio::sync::watch::channel(false);
            let mut global_rx = state.cancel_rx.clone();
            let mut session_rx = handle.session().cancel_receiver();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::select! {
                        _ = merged_tx.closed() => break,
                        changed = global_rx.changed() => {
                            if changed.is_err() || *global_rx.borrow() {
                                let _ = merged_tx.send(true);
                                break;
                            }
                        }
                        changed = session_rx.changed() => {
                            if changed.is_err() || *session_rx.borrow() {
                                let _ = merged_tx.send(true);
                                break;
                            }
                        }
                    }
                }
            });
            merged_rx
        }
        None => state.cancel_rx.clone(),
    };

    // --- Get Persistent Memory Manager (Orchestrator maintains conversation memory) ---
    let memory_manager_arc = state.get_memory_manager().await;

    // Clean up orphaned tool calls before starting
    {
        let mut memory_manager = memory_manager_arc.lock().await;

        // Generate a current execution ID to distinguish between different agent executions
        let current_execution_id = uuid::Uuid::new_v4().to_string();

        // Mark current execution so new tools won't be considered orphaned
        if let Err(e) = memory_manager
            .set_current_execution_id(&current_execution_id)
            .await
        {
            warn!("Failed to set current execution ID for orchestrator: {}", e);
        }

        // Use the safe clean method that only removes tool calls from previous executions
        if let Err(e) = memory_manager
            .clean_orphaned_tool_calls_from_previous_executions()
            .await
        {
            warn!("Failed to clean orphaned tool calls: {}", e);
        }

        // Also clean up orphaned tool results that have no corresponding tool calls
        match memory_manager.clean_orphaned_tool_results().await {
            Ok(cleaned_count) if cleaned_count > 0 => {
                info!(
                    "Cleaned {} orphaned tool results before agent execution",
                    cleaned_count
                );
            }
            Ok(_) => {} // No orphaned results found
            Err(e) => {
                warn!("Failed to process clean orphaned tool results: {}", e);
            }
        }
    }

    // --- Setup Tool Provider Based on Agent Mode ---
    let agent_mode = BrainFactory::get_agent_mode_with_app_handle(&app_handle).await;
    info!("Using agent mode: {:?}", agent_mode);

    // TEMPORARY DEBUG FIX: Force single agent mode for computer use tasks
    // This ensures direct tool access instead of delegation. Used only when
    // smart routing did not run; when it did, its route decides instead.
    let lower_query = trimmed_query.to_lowercase();
    let contains_computer_keywords = lower_query.contains("click")
        || lower_query.contains("drag")
        || lower_query.contains("mouse")
        || lower_query.contains("screenshot")
        || lower_query.contains("computer")
        || lower_query.contains("spiral")
        || lower_query.contains("draw");

    // Companion mode always runs single-agent — multi-agent + companion is contradictory
    // (orchestrator would hold delegation tools while being told it can't act).
    // Takes effect on the next query; current in-flight run keeps its tools.
    let effective_agent_mode = if companion_mode {
        info!("🔍 Companion mode: forcing single-agent path (no delegation)");
        AgentMode::Single
    } else if let Some(plan) = route.as_ref() {
        if plan.route.forces_single_agent() {
            info!(
                "Smart routing: '{}' route runs single-agent with direct tools",
                plan.route.label()
            );
            AgentMode::Single
        } else {
            agent_mode
        }
    } else if contains_computer_keywords {
        warn!(
            "FORCING SINGLE AGENT MODE for computer use task: {}",
            trimmed_query
        );
        AgentMode::Single
    } else {
        agent_mode
    };
    info!("Effective agent mode: {:?}", effective_agent_mode);

    let agent_result = match effective_agent_mode {
        AgentMode::Single => {
            info!("🔧 Setting up SINGLE AGENT mode with direct tools (no delegation)");

            // Create a clean tool provider for single agent with direct tools only
            let mut single_agent_tool_provider =
                LocalToolProvider::with_app_handle(app_handle.clone());

            // Companion mode: no action tools — agent is observe-only
            if !companion_mode {
                register_basic_tools(&mut single_agent_tool_provider).await;
                info!("✅ Registered basic tools for single agent");

                let _shared_tool_provider = setup_tools(
                    &mut single_agent_tool_provider,
                    state.clone(),
                    app_handle.clone(),
                )
                .await;
                info!("✅ Registered desktop tools for single agent");
            } else {
                info!("🔍 Companion mode: skipping basic + desktop tool registration");
            }

            // Register browser tools for single agent (skipped in companion mode — no action tools)
            let browser_definitions: Vec<_> = if companion_mode {
                vec![]
            } else {
                get_browser_tool_definitions()
            };
            for definition in browser_definitions {
                let tool_name = definition.name.clone();
                let app_handle_for_tool_executor = app_handle.clone();

                let executor = move |input: Value| {
                    let app_handle_captured = app_handle_for_tool_executor.clone();
                    let current_tool_name_captured = tool_name.clone();
                    async move {
                        let state_from_handle = app_handle_captured.state::<AppState>();

                        let browser_controller_instance =
                            match state_from_handle.get_or_init_browser_controller().await {
                                Ok(controller) => controller,
                                Err(e) => {
                                    let err_msg = format!(
                                        "Failed to start {}: {}",
                                        current_tool_name_captured, e
                                    );
                                    error!("{}", err_msg);
                                    return Err(err_msg);
                                }
                            };

                        let result = match current_tool_name_captured.as_str() {
                            "browser_navigate" => {
                                browser_controller_instance.navigate(&input).await
                            }
                            "browser_extract_content" => {
                                browser_controller_instance.extract_content(&input).await
                            }
                            "browser_interact" => {
                                browser_controller_instance.interact(&input).await
                            }
                            "browser_get_current_url" => {
                                browser_controller_instance.get_current_url(&input).await
                            }
                            "browser_screenshot" => {
                                browser_controller_instance.screenshot(&input).await
                            }
                            _ => Err(AgentError::ToolNotFound(current_tool_name_captured)),
                        };

                        match result {
                            Ok(tool_result) => Ok(tool_result.output),
                            Err(agent_error) => Err(agent_error.to_string()),
                        }
                    }
                };
                single_agent_tool_provider
                    .register_async_tool(definition.clone(), executor)
                    .await;
                info!(
                    "✅ Registered browser tool for single agent: {}",
                    definition.name
                );
            }

            // In companion mode, skip all computer use tools — agent observes only
            if !companion_mode {
                if let Err(e) = BrainFactory::register_computer_use_tools_for_session(
                    &mut single_agent_tool_provider,
                    app_handle.clone(),
                    session_tool_context.clone(),
                )
                .await
                {
                    let err_msg = format!(
                        "Failed to register Computer Use tools for single agent: {}",
                        e
                    );
                    error!("{}", err_msg);
                    let coordinator =
                        crate::commands::escape_key_coordinator::get_escape_key_coordinator();
                    let _ = coordinator
                        .unregister_escape_user(&app_handle, "agent_execution")
                        .await;
                    finish_session_terminal_state(
                        session_handle.as_ref(),
                        &app_handle,
                        &state,
                        crate::agents::AgentSessionStatus::Failed,
                        &err_msg,
                    )
                    .await;
                    return Err(err_msg);
                }
                info!("✅ Registered full Computer Use tools for single agent mode");
            } else {
                info!("🔍 Companion mode: skipping Computer Use tools registration");
            }

            // Create single agent brain with enriched system prompt including available MCP tools
            let brain_result = {
                // Load prompt manager to render system prompt with variables
                let settings_manager =
                    match crate::settings::manager::SettingsManager::new(app_handle.clone()) {
                        Ok(m) => Some(m),
                        Err(e) => {
                            warn!(
                                "Failed to create settings manager: {}. Using default prompts.",
                                e
                            );
                            None
                        }
                    };

                // Collect available tool names including MCP tools (enabled only)
                let mut available_tool_names: Vec<String> = {
                    match single_agent_tool_provider.list_tools().await {
                        Ok(defs) => defs.into_iter().map(|d| d.name).collect(),
                        Err(_) => Vec::new(),
                    }
                };

                // Derive available MCP tools — skipped in companion mode (prompt doesn't reference them)
                let mcp_tools: Vec<String> = if companion_mode {
                    Vec::new()
                } else {
                    let mcp_manager = state.get_mcp_manager().await;
                    let guard = mcp_manager.lock().await;
                    guard
                        .get_all_tools()
                        .await
                        .into_iter()
                        .map(|t| t.tool_definition.name)
                        .collect()
                };

                // Ensure MCP tools are included in the total list
                available_tool_names.extend(mcp_tools.clone());

                // Build prompt context
                let prompt_manager = if let Some(ref sm) = settings_manager {
                    PromptManager::load_from_centralized_settings(sm)
                        .await
                        .unwrap_or_else(|_| PromptManager::new())
                } else {
                    PromptManager::new()
                };

                let prompt_context = crate::agent::prompts::types::PromptContext {
                    user_preferences: None,
                    task_context: None,
                    available_tools: available_tool_names,
                    available_mcp_tools: mcp_tools,
                    provider_constraints: None,
                    custom_variables: std::collections::HashMap::new(),
                };

                // Companion mode uses a vision-only advisory prompt
                let prompt_type = if companion_mode {
                    crate::agent::prompts::types::PromptType::SystemCompanion
                } else {
                    crate::agent::prompts::types::PromptType::SystemDefault
                };

                let system_prompt = prompt_manager
                    .get_prompt(prompt_type, Some(prompt_context))
                    .unwrap_or_else(|_| prompt_manager.get_default_system_prompt());

                let system_prompt = append_persistent_memory(system_prompt, &app_handle);
                let system_prompt = inject_chat_only_notice(system_prompt, &app_handle);
                // Smart routing may run this one query on another model.
                let model_override = route
                    .as_ref()
                    .and_then(|plan| plan.model_override.as_deref());
                BrainFactory::create_brain_with_system_prompt_and_model(
                    system_prompt,
                    Some(&app_handle),
                    model_override,
                )
            };
            let brain = match brain_result {
                Ok(brain) => brain,
                Err(e) => {
                    // The AI tool is missing: the brain cannot even be built.
                    // That is the same fixable setup problem the run-time arm
                    // answers with a card, so it gets the card too, never the
                    // raw "not found" text (LAC-9860).
                    {
                        if let AgentError::CliSetup { message, .. } = &e {
                            warn!("Brain init refused, the CLI needs setup: {}", message);
                            let conversation =
                                crate::agent::providers::cli_setup::conversation_of_turn(
                                    &app_handle,
                                )
                                .await;
                            if let Some(reply) = cli_setup_card(
                                &e,
                                &query,
                                conversation.as_deref(),
                                crate::cli::headless::is_headless_mode(),
                            ) {
                                let spoken = reply.spoken.clone();
                                crate::agent::local_intents::emit_reply_message(
                                    &app_handle,
                                    reply,
                                    crate::constants::ui::agent_status::FINISHED,
                                );
                                let coordinator =
                                    crate::commands::escape_key_coordinator::get_escape_key_coordinator();
                                let _ = coordinator
                                    .unregister_escape_user(&app_handle, "agent_execution")
                                    .await;
                                // Deliberate split: the chat reply is FINISHED (a
                                // card, nothing to alarm on) while the session
                                // is Failed (the run did no work). The roster
                                // notification gets the words the person heard.
                                finish_session_terminal_state(
                                    session_handle.as_ref(),
                                    &app_handle,
                                    &state,
                                    crate::agents::AgentSessionStatus::Failed,
                                    &spoken,
                                )
                                .await;
                                return Ok(QueryOutcome::Failed(spoken));
                            }
                        }
                    }
                    // The chain goes to the log; the chat gets one sentence
                    // written for the person (LAC-10112).
                    error!("Failed to initialize single agent brain: {}", e);
                    let reply = brain_init_failure_reply(&e);

                    let error_message_id = uuid::Uuid::new_v4().to_string();
                    crate::agent::tool_logger::emit_stream_start(
                        &app_handle,
                        error_message_id.clone(),
                    );
                    crate::agent::tool_logger::emit_streaming_text_chunk(
                        &app_handle,
                        reply.clone(),
                        Some(error_message_id.clone()),
                        None,
                    );
                    crate::agent::tool_logger::emit_stream_end(
                        &app_handle,
                        error_message_id,
                        reply.clone(),
                    );
                    let coordinator =
                        crate::commands::escape_key_coordinator::get_escape_key_coordinator();
                    let _ = coordinator
                        .unregister_escape_user(&app_handle, "agent_execution")
                        .await;
                    finish_session_terminal_state(
                        session_handle.as_ref(),
                        &app_handle,
                        &state,
                        crate::agents::AgentSessionStatus::Failed,
                        &reply,
                    )
                    .await;
                    return Ok(QueryOutcome::Failed(reply));
                }
            };
            info!("✅ Single agent brain initialized with enriched system prompt");

            // Create single agent runner with direct tools (no delegation)
            let mut single_agent_runner = DefaultAgentRunner::with_boxed_brain(
                {
                    let memory_guard = memory_manager_arc.lock().await;
                    memory_guard.clone()
                },
                single_agent_tool_provider,
                brain,
                agent::config::MAX_ITERATIONS,
                app_handle.clone(),
            )
            .with_session_id(session_handle.as_ref().map(|h| h.session().id().clone()));
            info!("✅ Single agent runner created with direct tools (no delegation capabilities)");

            info!("🚀 Starting single agent run...");

            // Prepare the query with system context
            let contextual_query = if let Some(ref context) = system_context {
                format!(
                    "{}\n\nUser Query: {}",
                    format_system_context_for_agent(context),
                    trimmed_query
                )
            } else {
                trimmed_query.to_string()
            };

            // Whatever was pasted into the composer rides along with the
            // message that started this run.
            single_agent_runner.set_pending_images(images.clone());
            let run = single_agent_runner.run(contextual_query, cancel_rx);
            match session_handle.as_ref() {
                Some(handle) => {
                    crate::agent::tool_logger::scope_session(handle.session().clone(), run).await
                }
                None => run.await,
            }
        }
        AgentMode::Multi => {
            info!("🔧 Setting up MULTI-AGENT mode with orchestrator delegation");

            // Create tool provider for specialist agents (used by delegation system)
            let mut specialist_tool_provider =
                LocalToolProvider::with_app_handle(app_handle.clone());

            // Companion mode always forces Single, so this block is unreachable when companion=true.
            // Guards are applied here symmetrically with the Single path so the boundary holds
            // even if the coercion above is ever removed or bypassed.
            if !companion_mode {
                register_basic_tools(&mut specialist_tool_provider).await;
                info!("✅ Registered basic tools for specialist agents");
            } else {
                info!("🔍 Companion mode: skipping basic tool registration for specialist (unreachable — Single is forced)");
            }

            // Setup desktop tools for specialists and get the shared provider
            let shared_tool_provider = setup_tools(
                &mut specialist_tool_provider,
                state.clone(),
                app_handle.clone(),
            )
            .await;

            // In companion mode, skip all computer use tools — agent observes only
            if !companion_mode {
                if let Err(e) = BrainFactory::register_computer_use_tools_for_session(
                    &mut specialist_tool_provider,
                    app_handle.clone(),
                    session_tool_context.clone(),
                )
                .await
                {
                    let err_msg = format!(
                        "Failed to register Computer Use tools for specialist agent: {}",
                        e
                    );
                    error!("{}", err_msg);
                    let coordinator =
                        crate::commands::escape_key_coordinator::get_escape_key_coordinator();
                    let _ = coordinator
                        .unregister_escape_user(&app_handle, "agent_execution")
                        .await;
                    finish_session_terminal_state(
                        session_handle.as_ref(),
                        &app_handle,
                        &state,
                        crate::agents::AgentSessionStatus::Failed,
                        &err_msg,
                    )
                    .await;
                    return Err(err_msg);
                }
                info!("✅ Registered full Computer Use tools for specialist mode");
            } else {
                info!("🔍 Companion mode: skipping Computer Use tools registration for specialist");
            }

            // Extract the tool provider from Arc<Mutex<>> for specialist agent creation
            let specialist_agent_tool_provider = {
                let guard = shared_tool_provider.lock().await;
                guard.clone()
            };

            // Register browser tools for specialist agents (skipped in companion mode — defense-in-depth)
            let browser_definitions: Vec<_> = if companion_mode {
                vec![]
            } else {
                get_browser_tool_definitions()
            };
            for definition in browser_definitions {
                let tool_name = definition.name.clone();
                let app_handle_for_tool_executor = app_handle.clone();

                let executor = move |input: Value| {
                    let app_handle_captured = app_handle_for_tool_executor.clone();
                    let current_tool_name_captured = tool_name.clone();
                    async move {
                        let state_from_handle =
                            app_handle_captured.state::<crate::state::AppState>();

                        let browser_controller_instance =
                            match state_from_handle.get_or_init_browser_controller().await {
                                Ok(controller) => controller,
                                Err(e) => {
                                    let err_msg = format!(
                                        "Failed to start {}: {}",
                                        current_tool_name_captured, e
                                    );
                                    error!("{}", err_msg);
                                    return Err(err_msg);
                                }
                            };

                        let result = match current_tool_name_captured.as_str() {
                            "browser_navigate" => {
                                browser_controller_instance.navigate(&input).await
                            }
                            "browser_extract_content" => {
                                browser_controller_instance.extract_content(&input).await
                            }
                            "browser_interact" => {
                                browser_controller_instance.interact(&input).await
                            }
                            "browser_get_current_url" => {
                                browser_controller_instance.get_current_url(&input).await
                            }
                            "browser_screenshot" => {
                                browser_controller_instance.screenshot(&input).await
                            }
                            _ => Err(AgentError::ToolNotFound(current_tool_name_captured)),
                        };

                        match result {
                            Ok(tool_result) => Ok(tool_result.output),
                            Err(agent_error) => Err(agent_error.to_string()),
                        }
                    }
                };
                // Register browser tools on the shared provider instance for specialists
                {
                    let guard = shared_tool_provider.lock().await;
                    guard
                        .register_async_tool(definition.clone(), executor)
                        .await;
                }
                info!(
                    "✅ Registered browser tool for specialist agents: {}",
                    definition.name
                );
            }

            // Create orchestrator provider first and enrich it with MCP tools so it can directly use custom MCP tools
            let mut orchestrator_tool_provider =
                LocalToolProvider::with_app_handle(app_handle.clone());
            let mcp_manager_for_orchestrator = state.get_mcp_manager().await;
            orchestrator_tool_provider.set_mcp_manager(mcp_manager_for_orchestrator.clone());
            if let Err(e) = orchestrator_tool_provider.refresh_mcp_tools().await {
                warn!(
                    "Failed to refresh MCP tools for orchestrator provider: {}",
                    e
                );
            }

            // Build orchestrator system prompt with available MCP tools listed for visibility
            let orchestrator_brain_result = {
                // Settings → PromptManager
                let settings_manager =
                    match crate::settings::manager::SettingsManager::new(app_handle.clone()) {
                        Ok(m) => Some(m),
                        Err(e) => {
                            warn!(
                                "Failed to create settings manager: {}. Using default prompts.",
                                e
                            );
                            None
                        }
                    };

                let prompt_manager = if let Some(ref sm) = settings_manager {
                    PromptManager::load_from_centralized_settings(sm)
                        .await
                        .unwrap_or_else(|_| PromptManager::new())
                } else {
                    PromptManager::new()
                };

                // Collect tool names the orchestrator can see (delegation + MCP)
                let available_tool_names: Vec<String> = orchestrator_tool_provider
                    .list_tools()
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .map(|d| d.name)
                    .collect();

                // Collect MCP tool names explicitly
                let mcp_tool_names: Vec<String> = {
                    let guard = mcp_manager_for_orchestrator.lock().await;
                    guard
                        .get_all_tools()
                        .await
                        .into_iter()
                        .map(|t| t.tool_definition.name)
                        .collect()
                };

                // Prepare prompt context
                let prompt_context = crate::agent::prompts::types::PromptContext {
                    user_preferences: None,
                    task_context: None,
                    available_tools: available_tool_names,
                    available_mcp_tools: mcp_tool_names,
                    provider_constraints: None,
                    custom_variables: std::collections::HashMap::new(),
                };

                // Companion mode uses a vision-only advisory prompt even for orchestrator
                let prompt_type = if companion_mode {
                    crate::agent::prompts::types::PromptType::SystemCompanion
                } else {
                    crate::agent::prompts::types::PromptType::OrchestratorPersonality
                };

                let system_prompt = prompt_manager
                    .get_prompt(prompt_type, Some(prompt_context))
                    .unwrap_or_else(|_| prompt_manager.get_orchestrator_personality_prompt());

                let system_prompt = append_persistent_memory(system_prompt, &app_handle);
                let system_prompt = inject_chat_only_notice(system_prompt, &app_handle);
                BrainFactory::create_brain_with_system_prompt(system_prompt, Some(&app_handle))
            };
            let orchestrator_brain = match orchestrator_brain_result {
                Ok(brain) => brain,
                Err(e) => {
                    let err_msg = format!("Failed to initialize orchestrator brain: {}", e);
                    error!("{}", err_msg);

                    // Emit error via streaming events
                    let error_message_id = uuid::Uuid::new_v4().to_string();
                    crate::agent::tool_logger::emit_stream_start(
                        &app_handle,
                        error_message_id.clone(),
                    );
                    crate::agent::tool_logger::emit_streaming_text_chunk(
                        &app_handle,
                        err_msg.clone(),
                        Some(error_message_id.clone()),
                        None,
                    );
                    crate::agent::tool_logger::emit_stream_end(
                        &app_handle,
                        error_message_id,
                        err_msg.clone(),
                    );
                    let coordinator =
                        crate::commands::escape_key_coordinator::get_escape_key_coordinator();
                    let _ = coordinator
                        .unregister_escape_user(&app_handle, "agent_execution")
                        .await;
                    finish_session_terminal_state(
                        session_handle.as_ref(),
                        &app_handle,
                        &state,
                        crate::agents::AgentSessionStatus::Failed,
                        &err_msg,
                    )
                    .await;
                    return Err(err_msg);
                }
            };
            info!("✅ Orchestrator brain initialized with MCP tools visibility");

            // Register delegation tools for the orchestrator (on the same provider enriched with MCP)
            register_orchestrator_delegation_tools(
                &mut orchestrator_tool_provider,
                specialist_agent_tool_provider,
                app_handle.clone(),
            )
            .await;
            info!("✅ Registered delegation tools for orchestrator (no direct tools)");

            // Create the orchestrator agent runner with delegation-only tools
            let mut orchestrator_runner = DefaultAgentRunner::with_boxed_brain(
                {
                    let memory_guard = memory_manager_arc.lock().await;
                    memory_guard.clone()
                },
                orchestrator_tool_provider,
                orchestrator_brain,
                agent::config::MAX_ITERATIONS,
                app_handle.clone(),
            )
            .with_session_id(session_handle.as_ref().map(|h| h.session().id().clone()));
            info!("✅ Orchestrator runner created with delegation tools only");

            info!("🚀 Starting multi-agent orchestrator run...");

            // Prepare the query with system context for orchestrator
            let contextual_query = if let Some(ref context) = system_context {
                format!(
                    "{}\n\nUser Query: {}",
                    format_system_context_for_agent(context),
                    trimmed_query
                )
            } else {
                trimmed_query.to_string()
            };

            // Whatever was pasted into the composer rides along with the
            // message that started this run.
            orchestrator_runner.set_pending_images(images.clone());
            let run = orchestrator_runner.run(contextual_query, cancel_rx);
            match session_handle.as_ref() {
                Some(handle) => {
                    crate::agent::tool_logger::scope_session(handle.session().clone(), run).await
                }
                None => run.await,
            }
        }
    };

    state.reset_cancel();
    info!("Agent cancellation signal reset.");

    // The execution flag is cleared by `finish_session_terminal_state` below,
    // in the same call that announces the end, so the two cannot disagree.
    info!(
        "Agent execution reached its terminal state for ID: {}",
        execution_id
    );

    // --- Parallel-session terminal state (LAC-1432) ---
    // Give the roster UI a final status snapshot (and lifecycle event) before
    // the RAII SessionHandle removes the row, and notify the user when a
    // BACKGROUND session ends. Setup-failure early returns above call the
    // same helper, so every exit path emits a terminal event.
    {
        let (terminal_status, outcome_message) =
            terminal_outcome(&agent_result, crate::cli::headless::is_headless_mode());
        finish_session_terminal_state(
            session_handle.as_ref(),
            &app_handle,
            &state,
            terminal_status,
            &outcome_message,
        )
        .await;
    }

    // TODO: TARS Integration disabled - event system not yet implemented
    // let agent_run_end_event = JunoAgentEvent::AgentRunEnd {
    //     session_id: execution_id.clone(),
    //     status: match &agent_result {
    //         Ok(_) => "completed".to_string(),
    //         Err(AgentError::Terminated) => "cancelled".to_string(),
    //         Err(AgentError::MaxStepsReached) => "max_steps_reached".to_string(),
    //         Err(_) => "failed".to_string(),
    //     },
    //     iterations: state.get_agent_current_step().unwrap_or(0),
    //     elapsed_ms: 0, // We could track this if needed
    //     timestamp: chrono::Utc::now().timestamp_millis() as u64,
    // };
    // if let Err(e) = state.emit_agent_event(agent_run_end_event).await {
    //     warn!("Failed to emit agent run end event: {}", e);
    // }

    // Unregister escape key as agent execution is complete
    // Skip in headless mode — escape key was never registered
    if !crate::cli::headless::is_headless_mode() {
        let coordinator = crate::commands::escape_key_coordinator::get_escape_key_coordinator();
        if let Err(e) = coordinator
            .unregister_escape_user(&app_handle, "agent_execution")
            .await
        {
            warn!(
                "Failed to unregister escape key after agent execution: {} - continuing anyway",
                e
            );
        }
    }

    // --- Process Agent Result ---
    let final_response = match &agent_result {
        Ok(message) => {
            crate::connectivity::record_provider_answer();
            crate::agent::tools::settings_claim::warn_if_unbacked(
                &execution_id,
                message,
                settings_calls_before,
            );
            // Note: Success sound will be played after TTS completes (or immediately if TTS is disabled)

            // TODO: TARS Integration disabled - event system not yet implemented
            // let assistant_message_event = JunoAgentEvent::AssistantMessage {
            //     content: message.clone(),
            //     timestamp: chrono::Utc::now().timestamp_millis() as u64,
            //     session_id: Some(execution_id.clone()),
            // };
            // if let Err(e) = state.emit_agent_event(assistant_message_event).await {
            //     warn!("Failed to emit assistant message event: {}", e);
            // }

            SubmitQueryResult {
                text: message.clone(),
                spoken_text: None, // TTS content is now handled during streaming via XML tags
                agent_state: "Finished".to_string(),
                screenshot_data: None, // Capture screenshot if needed
            }
        }
        Err(e) => {
            error!("Agent run failed: {}", e);

            // TODO: TARS Integration disabled - event system not yet implemented
            // let error_event = JunoAgentEvent::ErrorOccurred {
            //     error_type: match &e {
            //         AgentError::Terminated => "user_cancelled".to_string(),
            //         AgentError::MaxStepsReached => "max_steps_reached".to_string(),
            //         AgentError::LlmError(_) => "llm_error".to_string(),
            //         _ => "unknown".to_string(),
            //     },
            //     message: e.to_string(),
            //     recoverable: !matches!(e, AgentError::Terminated),
            //     timestamp: chrono::Utc::now().timestamp_millis() as u64,
            //     context: Some(serde_json::json!({
            //         "session_id": execution_id,
            //         "agent_type": "orchestrator"
            //     })),
            // };
            // if let Err(e) = state.emit_agent_event(error_event).await {
            //     warn!("Failed to emit error event: {}", e);
            // }

            // Check if this is a network-related error
            let error_message = e.to_string();
            // The network monitor going down mid-turn is the surest sign;
            // the error text is the fallback for a provider that dropped.
            let is_network_error = crate::utils::network::is_network_error(&error_message)
                || !crate::connectivity::network_up();
            if matches!(e, AgentError::LlmError(_)) {
                if is_network_error {
                    crate::connectivity::record_provider_failure();
                } else {
                    // An error from the provider is still an answer from it.
                    crate::connectivity::record_provider_answer();
                }
            }

            let (state_str, msg) = match e {
                AgentError::Terminated => {
                    // Silent: the person stopped it, and a stop they asked for
                    // is not an alert.
                    (
                        "Cancelled".to_string(),
                        "Agent execution was cancelled.".to_string(),
                    )
                }
                AgentError::MaxStepsReached => {
                    if !crate::cli::headless::is_headless_mode() {
                        crate::commands::sound::play_cue(
                            &app_handle,
                            crate::commands::sound::Cue::Failed,
                        );
                    }
                    ("Failed".to_string(), MAX_STEPS_REPLY.to_string())
                }
                AgentError::UsageLimit(limit) if !crate::cli::headless::is_headless_mode() => {
                    // The plan ran out: not a failure. One plain line, when it
                    // comes back, and a button that asks again. Silent: the
                    // line is spoken once, by the reply itself.
                    warn!("Agent run ended on a usage limit: {:?}", limit);
                    let reply = crate::agent::usage_limit::reply(
                        limit,
                        crate::connectivity::current().answerer(),
                        &query,
                        had_images,
                    );
                    let spoken = reply.spoken.clone();
                    crate::agent::local_intents::emit_reply_message(
                        &app_handle,
                        reply,
                        crate::constants::ui::agent_status::FINISHED,
                    );
                    (
                        crate::constants::ui::agent_status::FINISHED.to_string(),
                        spoken,
                    )
                }
                AgentError::UsageLimit(limit) => {
                    // Headless: no bubble or button, but the same plain line
                    // the app shows, not "Usage limit reached".
                    warn!("Agent run ended on a usage limit: {:?}", limit);
                    (
                        crate::constants::ui::agent_status::FINISHED.to_string(),
                        limit.plain_line(crate::connectivity::current().answerer()),
                    )
                }
                AgentError::LlmError(_) if is_network_error => {
                    // A lost connection is not a failure. End the turn with a
                    // plain answer saying what happened, spoken in whatever
                    // voice works offline, with a button to send it again.
                    warn!("LLM error appears to be network-related: {}", error_message);

                    // Silent: the reply says what happened, out loud.
                    let reply = crate::connectivity::lost_mid_turn_reply(
                        &crate::connectivity::current(),
                        &query,
                        had_images,
                    );
                    let spoken = reply.spoken.clone();
                    if !crate::cli::headless::is_headless_mode() {
                        crate::agent::local_intents::emit_reply_message(
                            &app_handle,
                            reply,
                            crate::constants::ui::agent_status::FINISHED,
                        );
                    }
                    (
                        crate::constants::ui::agent_status::FINISHED.to_string(),
                        spoken,
                    )
                }
                // Headless callers (the CLI, scripts) read the error itself.
                _ if crate::cli::headless::is_headless_mode() => {
                    ("Failed".to_string(), format!("Agent error: {}", e))
                }
                // The AI tool is missing or signed out: a button fixes it, so
                // the person gets that, never a command to type (LAC-9324).
                AgentError::CliSetup { message, .. } => {
                    warn!("Agent run refused, the CLI needs setup: {}", message);
                    // The conversation that owns this turn, which is not always
                    // the one on screen by the time the card is pressed.
                    let conversation =
                        crate::agent::providers::cli_setup::conversation_of_turn(&app_handle).await;
                    match cli_setup_card(
                        e,
                        &query,
                        conversation.as_deref(),
                        crate::cli::headless::is_headless_mode(),
                    ) {
                        Some(reply) => {
                            let spoken = reply.spoken.clone();
                            crate::agent::local_intents::emit_reply_message(
                                &app_handle,
                                reply,
                                crate::constants::ui::agent_status::FINISHED,
                            );
                            (
                                crate::constants::ui::agent_status::FINISHED.to_string(),
                                spoken,
                            )
                        }
                        // Headless never reaches this arm (the arm above returns
                        // the raw error), so no card means an id this build
                        // does not know.
                        None => ("Failed".to_string(), FAILED_REPLY.to_string()),
                    }
                }
                AgentError::ContextTooLong(overflow) => {
                    // Not a failure of Juno's: the conversation is bigger than
                    // the model can read. The run loop already shed the
                    // history and asked again, or had nothing to shed, so the
                    // person gets the one line that actually helps and no
                    // error sound. Ahead of the signed-out arm below: a
                    // refusal this specific is never "you are signed out".
                    warn!(
                        "Agent run ended on a context overflow: {}",
                        overflow.describe()
                    );
                    ("Failed".to_string(), CONTEXT_TOO_LONG_REPLY.to_string())
                }
                _ if crate::connectivity::signed_out() => {
                    // Not a failure either: the person isn't signed in, which
                    // they can fix. Say so plainly, with the button, no alarm.
                    warn!("Agent run refused while signed out: {}", e);
                    let reply =
                        crate::connectivity::signed_out_reply(&crate::connectivity::current());
                    let spoken = reply.spoken.clone();
                    crate::agent::local_intents::emit_reply_message(
                        &app_handle,
                        reply,
                        crate::constants::ui::agent_status::FINISHED,
                    );
                    (
                        crate::constants::ui::agent_status::FINISHED.to_string(),
                        spoken,
                    )
                }
                _ => {
                    // Juno's own failure. The error goes to the log; the person
                    // gets one plain line and the one sound, never the error's
                    // text (a provider status, a stack of causes).
                    error!("Agent run failed: {}", e);
                    crate::commands::sound::play_cue(
                        &app_handle,
                        crate::commands::sound::Cue::Failed,
                    );
                    ("Failed".to_string(), FAILED_REPLY.to_string())
                }
            };

            SubmitQueryResult {
                text: msg,
                spoken_text: None, // Error messages use same content for speech
                agent_state: state_str,
                screenshot_data: None,
            }
        }
    };

    // --- Generate TTS Audio ---
    // With XML-based TTS extraction in streaming mode, TTS is already processed immediately
    // Disable fallback TTS processing to prevent duplicates
    let _should_process_final_tts = false; // Always skip final TTS - immediate TTS handles it

    let _tts_enabled = false; // TTS is now handled entirely via immediate processing during streaming

    if final_response.agent_state == "Finished" {
        info!("Agent completed successfully.");
    }

    info!(
        "Agent run complete. Final state: {}",
        final_response.agent_state
    );

    // --- Notify Floating Bar Manager that Agent Stopped ---
    // Skip in headless mode — no floating bar UI
    if !crate::cli::headless::is_headless_mode() {
        let app_handle_for_bar_stop = app_handle.clone();
        tauri::async_runtime::spawn(async move {
            crate::commands::ui_commands::handle_agent_stopped(&app_handle_for_bar_stop).await;
        });

        // --- Update Floating Bar Manager with Completion Details ---
        let app_handle_for_bar = app_handle.clone();
        let agent_state_for_bar = final_response.agent_state.clone();
        let text_for_bar = final_response.text.clone();
        tauri::async_runtime::spawn(async move {
            crate::commands::ui_commands::handle_backend_response(
                &app_handle_for_bar,
                Some(text_for_bar),
                agent_state_for_bar,
            )
            .await;
        });
    }

    // --- Emit agent error event for main chat interface ---
    let replaced = get_agent_execution_queue().coordinator.is_replaced(ticket);
    if ends_with_a_notice(&final_response.agent_state, replaced) {
        let error_event_handle = app_handle.clone();
        let error_state = final_response.agent_state.clone();
        let error_text = final_response.text.clone();
        let trimmed_query = query.trim().to_string();
        tauri::async_runtime::spawn(async move {
            let event_data = serde_json::json!({
                "agent_state": error_state,
                "error_message": error_text,
                "original_query": trimmed_query
            });
            if let Err(e) = error_event_handle.emit(events::agent::ERROR, event_data) {
                warn!(
                    "{}",
                    format!("{}: {}", "Failed to emit agent-error event", e)
                );
            }
        });
    }

    // NOTE: stream_end event is already emitted during streaming by the Anthropic provider
    // Emitting a second stream_end with a new message_id would cause duplicate messages
    // The frontend reconstructs the complete response from the streaming events
    info!("Final response text: \"{}\"", final_response.text);

    Ok(QueryOutcome::of_run(&agent_result, &final_response.text))
}

/// Whether a run that just ended adds a notice to the chat.
///
/// A run cancelled to make way for a newer query ("Stop and send now") adds
/// none: that query's message is already in the chat, so the notice would land
/// under it and read as its answer. The cancelled reply is marked on its own.
fn ends_with_a_notice(agent_state: &str, replaced: bool) -> bool {
    match agent_state {
        "Failed" => true,
        "Cancelled" => !replaced,
        _ => false,
    }
}

/// Register delegation tools that allow the orchestrator to communicate with specialized agents
async fn register_orchestrator_delegation_tools(
    orchestrator_provider: &mut LocalToolProvider,
    specialist_provider: LocalToolProvider,
    _app_handle: tauri::AppHandle,
) {
    use serde_json::json;

    // Wrap the specialist provider in Arc for sharing across tool executions
    let specialist_provider_arc = std::sync::Arc::new(specialist_provider);

    // Delegate to Browser Agent
    let browser_delegation_def = crate::agent::core::ToolDefinition {
        name: agent::tool_names::DELEGATE_TO_BROWSER_AGENT.to_string(),
        description: "Delegate web browsing, navigation, and web interaction tasks to the browser specialist agent".to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "task": {
                    "type": "string",
                    "description": "Clear description of the web browsing task to perform"
                },
                "context": {
                    "type": "string",
                    "description": "Additional context or requirements for the task"
                }
            },
            "required": ["task"]
        }),
        api_type: None,
        beta_flag: None,
    };

    let browser_provider = specialist_provider_arc.clone();
    let browser_app_handle = _app_handle.clone();
    let browser_executor = move |input: serde_json::Value| {
        let provider = browser_provider.clone();
        let handle = browser_app_handle.clone();
        async move {
            // Get the current cancellation receiver from app state to pass to specialist
            let app_state = handle.state::<crate::state::AppState>();
            let cancel_rx = app_state.cancel_rx.clone();

            // Execute the specialist agent task with proper error handling
            match execute_specialized_agent_task(provider, "browser", input, handle, cancel_rx)
                .await
            {
                Ok(result) => Ok(result),
                Err(error_msg) => {
                    // Convert any specialist agent error into a proper error response
                    // This ensures that delegation tool failures are handled gracefully
                    warn!("Browser agent delegation failed: {}", error_msg);
                    Ok(serde_json::json!({
                        "success": false,
                        "agent_type": "browser",
                        "error": error_msg,
                        "message": format!("Browser agent failed: {}", error_msg)
                    }))
                }
            }
        }
    };
    orchestrator_provider
        .register_async_tool(browser_delegation_def, browser_executor)
        .await;

    // Delegate to Desktop Agent
    let desktop_delegation_def = crate::agent::core::ToolDefinition {
        name: agent::tool_names::DELEGATE_TO_DESKTOP_AGENT.to_string(),
        description: "Delegate desktop automation, clicking, typing, and system interaction tasks to the desktop specialist agent".to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "task": {
                    "type": "string",
                    "description": "Clear description of the desktop automation task to perform"
                },
                "context": {
                    "type": "string",
                    "description": "Additional context or requirements for the task"
                }
            },
            "required": ["task"]
        }),
        api_type: None,
        beta_flag: None,
    };

    let desktop_provider = specialist_provider_arc.clone();
    let desktop_app_handle = _app_handle.clone();
    let desktop_executor = move |input: serde_json::Value| {
        let provider = desktop_provider.clone();
        let handle = desktop_app_handle.clone();
        async move {
            // Get the current cancellation receiver from app state to pass to specialist
            let app_state = handle.state::<crate::state::AppState>();
            let cancel_rx = app_state.cancel_rx.clone();

            // Execute the specialist agent task with proper error handling
            match execute_specialized_agent_task(provider, "desktop", input, handle, cancel_rx)
                .await
            {
                Ok(result) => Ok(result),
                Err(error_msg) => {
                    // Convert any specialist agent error into a proper error response
                    // This ensures that delegation tool failures are handled gracefully
                    warn!("Desktop agent delegation failed: {}", error_msg);
                    Ok(serde_json::json!({
                        "success": false,
                        "agent_type": "desktop",
                        "error": error_msg,
                        "message": format!("Desktop agent failed: {}", error_msg)
                    }))
                }
            }
        }
    };
    orchestrator_provider
        .register_async_tool(desktop_delegation_def, desktop_executor)
        .await;

    // Delegate to File Agent
    let file_delegation_def = crate::agent::core::ToolDefinition {
        name: agent::tool_names::DELEGATE_TO_FILE_AGENT.to_string(),
        description: "Delegate file operations, code editing, terminal commands, and development tasks to the file specialist agent".to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "task": {
                    "type": "string",
                    "description": "Clear description of the file/coding task to perform"
                },
                "context": {
                    "type": "string",
                    "description": "Additional context or requirements for the task"
                }
            },
            "required": ["task"]
        }),
        api_type: None,
        beta_flag: None,
    };

    let file_provider = specialist_provider_arc.clone();
    let file_app_handle = _app_handle.clone();
    let file_executor = move |input: serde_json::Value| {
        let provider = file_provider.clone();
        let handle = file_app_handle.clone();
        async move {
            // Get the current cancellation receiver from app state to pass to specialist
            let app_state = handle.state::<crate::state::AppState>();
            let cancel_rx = app_state.cancel_rx.clone();

            // Execute the specialist agent task with proper error handling
            match execute_specialized_agent_task(provider, "file", input, handle, cancel_rx).await {
                Ok(result) => Ok(result),
                Err(error_msg) => {
                    // Convert any specialist agent error into a proper error response
                    // This ensures that delegation tool failures are handled gracefully
                    log::warn!("File agent delegation failed: {}", error_msg);
                    Ok(serde_json::json!({
                        "success": false,
                        "agent_type": "file",
                        "error": error_msg,
                        "message": format!("File agent failed: {}", error_msg)
                    }))
                }
            }
        }
    };
    orchestrator_provider
        .register_async_tool(file_delegation_def, file_executor)
        .await;

    info!("Registered all delegation tools for orchestrator");
}

/// Execute a task using a specialized agent and return a formatted response
async fn execute_specialized_agent_task(
    tool_provider: std::sync::Arc<LocalToolProvider>,
    agent_type: &str,
    input: serde_json::Value,
    app_handle: tauri::AppHandle,
    cancel_rx: crate::state::CancelReceiver,
) -> Result<serde_json::Value, String> {
    let task = input["task"]
        .as_str()
        .ok_or_else(|| "Missing required 'task' parameter".to_string())?;
    let context = input["context"].as_str().unwrap_or("");

    info!("Executing {} agent task: {}", agent_type, task);

    // FIXED: Create a completely independent memory manager for specialist agents
    // This prevents ANY tool calls from being tracked in the orchestrator's memory space
    // which would cause the "orphaned tool call" API error
    let specialist_memory = {
        use crate::agent::core::{Message, Role};
        use crate::agent::implementations::memory_manager::AdvancedMemoryManager;

        // Create a completely fresh memory manager for specialist
        let mut fresh_memory = AdvancedMemoryManager::new();

        // Extract only minimal context for the specialist
        // This prevents sharing ANY tool calls between orchestrator and specialist
        let query = if context.is_empty() {
            task.to_string()
        } else {
            format!("{}\n\nAdditional context: {}", task, context)
        };

        // Initialize with just the task as user message
        let user_message = Message {
            role: Role::User,
            content: query,
            tool_calls: None,
            tool_call_id: None,
            name: None,
            images: None,
            success: None,
            stopped: None,
        };

        if let Err(e) = fresh_memory.add_message(user_message).await {
            warn!("Failed to add task to specialist memory: {}", e);
        }

        // Return the completely isolated memory manager
        fresh_memory
    };

    // Create appropriate brain for the specialist agent with focused system prompt
    let system_prompt = get_specialist_system_prompt(agent_type, &app_handle).await;
    let system_prompt = append_persistent_memory(system_prompt, &app_handle);
    let system_prompt = inject_chat_only_notice(system_prompt, &app_handle);
    let specialist_brain =
        match BrainFactory::create_brain_with_system_prompt(system_prompt, Some(&app_handle)) {
            Ok(brain) => brain,
            Err(e) => return Err(format!("Failed to create specialist brain: {}", e)),
        };

    // Create specialist agent runner with the isolated memory
    let mut specialist_runner = DefaultAgentRunner::with_boxed_brain(
        specialist_memory,
        (*tool_provider).clone(), // Clone the LocalToolProvider from the Arc
        specialist_brain,
        agent::config::MAX_ITERATIONS, // Use same max iterations as orchestrator
        app_handle,
    );

    // Execute the specialist agent with proper cancellation signal
    match specialist_runner.run(task.to_string(), cancel_rx).await {
        Ok(result) => {
            info!("Specialist {} agent completed successfully", agent_type);

            // Check if the result contains JSX content
            let is_jsx = is_jsx_content(&result);

            // Determine if the specialist actually handled user communication
            // User communication is considered handled if:
            // 1. The result contains JSX content (visual components for user)
            // 2. The result contains substantial text content (more than just status messages)
            // 3. The result is not just a simple success/failure indicator
            let user_communication_handled = is_jsx || is_substantial_user_communication(&result);

            // Format a rich result for the orchestrator
            Ok(serde_json::json!({
                "success": true,
                "agent_type": agent_type,
                "result": result,
                "jsx_content": is_jsx,
                "user_communication_handled": user_communication_handled,
                "message": format!("{} agent completed task successfully", agent_type)
            }))
        }
        Err(e) => {
            // Format user-friendly error message based on error type
            let error_msg = match e {
                AgentError::MaxStepsReached => {
                    format!("{} agent ran out of iterations - task was too complex to complete in the allowed number of steps", agent_type)
                }
                AgentError::Timeout(_) => {
                    format!("{} agent failed due to timeout - some tool operations did not complete within the time limit", agent_type)
                }
                AgentError::LlmError(msg) if msg.contains("timed out") => {
                    format!(
                        "{} agent failed due to timeout - operation exceeded time limit",
                        agent_type
                    )
                }
                AgentError::ToolError(msg) if msg.contains("timed out") => {
                    format!("{} agent failed due to tool timeout: {}", agent_type, msg)
                }
                _ => {
                    format!("{} agent failed: {}", agent_type, e)
                }
            };

            error!("Specialist {} agent failed: {}", agent_type, error_msg);
            Err(error_msg)
        }
    }
}

/// Get specialist system prompt for delegation task execution
async fn get_specialist_system_prompt(agent_type: &str, app_handle: &tauri::AppHandle) -> String {
    // Create settings manager from app handle
    let settings_manager = match crate::settings::manager::SettingsManager::new(app_handle.clone())
    {
        Ok(manager) => manager,
        Err(e) => {
            warn!("Failed to create settings manager: {}. Using defaults.", e);
            return PromptManager::new().get_specialist_prompt(agent_type);
        }
    };

    // FIXED: Use prompt manager with proper centralized settings loading
    let prompt_manager = PromptManager::load_from_centralized_settings(&settings_manager).await.unwrap_or_else(|e| {
        warn!("Failed to load prompt configuration from centralized settings: {}. Using defaults.", e);
        PromptManager::new()
    });
    prompt_manager.get_specialist_prompt(agent_type)
}

// --- Prompt For The Next Turn ---

/// The system prompt the next agent turn will run with in the configured mode,
/// built without running one.
///
/// The Claude CLI warm spare is started with it at launch, so the first
/// conversation adopts a booted process instead of paying the cold boot. It is
/// built as [`process_agent_query`] builds it, except that the tool lists hold
/// only the MCP tools: the full lists exist only inside a running turn, and the
/// default prompts do not use them. A turn whose prompt still comes out
/// different (a custom prompt that lists tools, a query sent to the other
/// agent mode) does not match the spare's fingerprint and starts cold, as it
/// would have with no spare.
pub(crate) async fn next_turn_system_prompt(app_handle: &tauri::AppHandle) -> String {
    use crate::agent::prompts::types::{PromptContext, PromptType};

    let companion_mode = match app_handle.try_state::<crate::settings::manager::SettingsManager>() {
        Some(mgr) => mgr
            .get_agent_settings()
            .await
            .map(|s| s.companion_mode)
            .unwrap_or(false),
        None => false,
    };
    let multi_agent = !companion_mode
        && BrainFactory::get_agent_mode_with_app_handle(app_handle).await == AgentMode::Multi;

    let prompt_manager = match crate::settings::manager::SettingsManager::new(app_handle.clone()) {
        Ok(sm) => PromptManager::load_from_centralized_settings(&sm)
            .await
            .unwrap_or_else(|_| PromptManager::new()),
        Err(_) => PromptManager::new(),
    };

    let mcp_tools: Vec<String> = match app_handle.try_state::<AppState>() {
        Some(state) if !companion_mode => {
            let mcp_manager = state.get_mcp_manager().await;
            let guard = mcp_manager.lock().await;
            guard
                .get_all_tools()
                .await
                .into_iter()
                .map(|t| t.tool_definition.name)
                .collect()
        }
        _ => Vec::new(),
    };
    let prompt_context = PromptContext {
        user_preferences: None,
        task_context: None,
        available_tools: mcp_tools.clone(),
        available_mcp_tools: mcp_tools,
        provider_constraints: None,
        custom_variables: std::collections::HashMap::new(),
    };

    let system_prompt = if companion_mode {
        prompt_manager
            .get_prompt(PromptType::SystemCompanion, Some(prompt_context))
            .unwrap_or_else(|_| prompt_manager.get_default_system_prompt())
    } else if multi_agent {
        prompt_manager
            .get_prompt(PromptType::OrchestratorPersonality, Some(prompt_context))
            .unwrap_or_else(|_| prompt_manager.get_orchestrator_personality_prompt())
    } else {
        prompt_manager
            .get_prompt(PromptType::SystemDefault, Some(prompt_context))
            .unwrap_or_else(|_| prompt_manager.get_default_system_prompt())
    };

    let system_prompt = append_persistent_memory(system_prompt, app_handle);
    inject_chat_only_notice(system_prompt, app_handle)
}

// --- Persistent Memory Injection ---

/// Appends Juno's memory section to a system prompt: the rule that only the
/// person writes to it, then every line they asked Juno to remember.
/// Skips injection on any error so agent execution is never blocked.
fn append_persistent_memory(system_prompt: String, app_handle: &tauri::AppHandle) -> String {
    let store = PersistentMemoryStore::new(app_handle.clone());
    match store.injection_block() {
        Ok(block) => format!("{}{}", system_prompt, block),
        Err(e) => {
            warn!("Failed to load persistent memory for injection: {}", e);
            system_prompt
        }
    }
}

/// What a model that cannot drive the computer needs to know about where it is
/// running, so it answers plainly instead of narrating clicks it cannot make.
const CHAT_ONLY_PROMPT_ADDENDUM: &str = "\n\n\
You are running inside Juno, a computer-use app for macOS. Juno can take \
screenshots, move the mouse, type, and run commands. You cannot. In this setup \
you are a text-only model: you cannot see the screen, move the pointer, press \
keys, or run anything.\n\n\
When someone asks for something that needs the computer, give them what you do \
have: the answer, the steps to follow, the command to run, or your reasoning \
about it. Then tell them that picking a computer-use model in Settings > AI \
Provider will let Juno carry it out. Say that once and move on. Do not \
apologize repeatedly, and do not claim to have done anything on screen.";

/// Append the chat-only notice when the configured model cannot drive the
/// computer. Capable models' prompts are returned untouched.
fn inject_chat_only_notice(system_prompt: String, app_handle: &tauri::AppHandle) -> String {
    match BrainFactory::active_computer_use_refusal(app_handle) {
        Some(reason) => {
            info!("Adding chat-only system prompt notice: {}", reason);
            format!("{}{}", system_prompt, CHAT_ONLY_PROMPT_ADDENDUM)
        }
        None => system_prompt,
    }
}

// --- Browser Cleanup Function ---

#[tauri::command]
pub async fn cleanup_browser(app_handle: tauri::AppHandle) -> Result<(), String> {
    info!("Cleaning up browser resources...");

    // Get the app state to access the browser controller
    let state = app_handle.state::<AppState>();

    // Acquire lock on the browser controller
    let mut controller_guard = state.browser_controller.lock().await;

    // If we have a browser controller, clean it up
    if let Some(controller) = controller_guard.take() {
        if let Err(e) = controller.cleanup().await {
            error!("Failed to clean up browser controller: {}", e);
            return Err(format!("Failed to clean up browser: {}", e));
        }
        info!("Browser controller cleaned up successfully");
    } else {
        info!("No browser controller to clean up");
    }

    info!("Browser cleanup completed successfully");
    Ok(())
}

// --- TTS Function ---

#[tauri::command]
pub async fn get_tts_audio(
    text: String,
    state: State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<String, String> {
    // Call the invoke_tts function with the text and state
    crate::tts::invoke_tts(text, state, app_handle).await
}

// --- Clear Conversation History ---

#[tauri::command]
pub async fn clear_conversation_history(state: State<'_, AppState>) -> Result<(), String> {
    info!("Clearing conversation history...");

    let memory_manager_arc = state.get_memory_manager().await;
    let mut memory_manager = memory_manager_arc.lock().await;

    match memory_manager.clear_memory().await {
        Ok(()) => {
            info!("Conversation history cleared successfully");
            Ok(())
        }
        Err(e) => {
            error!("Failed to clear conversation history: {}", e);
            Err(format!("Failed to clear conversation history: {}", e))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{brain_init_failure_reply, is_jsx_content, AgentError, QueryOutcome, FAILED_REPLY};

    /// LAC-10112: with no AI set up the chat showed "Failed to initialize
    /// single agent brain: Juno has no AI...". The person sees only the
    /// sentence written for them.
    #[test]
    fn brain_init_failure_shows_the_person_facing_sentence_only() {
        let message = crate::agent::providers::factory::NO_PROVIDER_MESSAGE;
        let shown = brain_init_failure_reply(&AgentError::NoProvider(message.to_string()));
        assert_eq!(shown, message);
        assert!(!shown.contains("single agent brain"));
        assert!(!shown.contains("Advanced on"));

        // Anything else is Juno's own fault: the plain failure line, no chain.
        let shown = brain_init_failure_reply(&AgentError::ConfigurationError(
            "Unknown provider: 'x'".into(),
        ));
        assert_eq!(shown, FAILED_REPLY);
    }

    /// LAC-9465: a run that failed inside the agent loop reached its caller as
    /// a plain success.
    #[test]
    fn a_failed_run_is_reported_as_failed_with_the_reply_not_the_error() {
        for error in [
            AgentError::LlmError("401 Unauthorized".into()),
            AgentError::ToolError("boom".into()),
            AgentError::MaxStepsReached,
        ] {
            assert_eq!(
                QueryOutcome::of_run(&Err(error), FAILED_REPLY),
                QueryOutcome::Failed(FAILED_REPLY.to_string())
            );
        }
    }

    #[test]
    fn a_stopped_run_is_cancelled_and_an_answer_is_completed() {
        assert_eq!(
            QueryOutcome::of_run(&Err(AgentError::Terminated), "cancelled"),
            QueryOutcome::Cancelled
        );
        assert_eq!(
            QueryOutcome::of_run(&Ok("done".into()), "done"),
            QueryOutcome::Completed
        );
    }

    /// `next_turn_system_prompt` builds the prompt the warm spare is started
    /// with before any turn has listed its tools. That only matches the turn's
    /// prompt while the default prompts leave the tool lists out.
    #[test]
    fn the_default_prompts_do_not_list_tools() {
        use crate::agent::prompts::DefaultPrompts;
        for template in [
            DefaultPrompts::system_default(),
            DefaultPrompts::system_default_development(),
            DefaultPrompts::system_companion(),
            DefaultPrompts::orchestrator_personality(),
        ] {
            for placeholder in ["{{available_tools}}", "{{available_mcp_tools}}"] {
                assert!(
                    !template.content.contains(placeholder),
                    "{} uses {placeholder}",
                    template.id
                );
            }
        }
    }

    #[test]
    fn jsx_detection_accepts_any_capitalized_component_tag() {
        assert!(is_jsx_content("<NowPlayingCard app=\"Spotify\" />"));
        assert!(is_jsx_content(
            "text before\n<BrandNewThing>hi</BrandNewThing>"
        ));
        assert!(is_jsx_content("<Confetti/>"));
        assert!(is_jsx_content("<div className=\"flex\">x</div>"));
    }

    #[test]
    fn jsx_detection_ignores_tts_and_prose() {
        assert!(!is_jsx_content("<TTS>Paused.</TTS>"));
        assert!(!is_jsx_content("plain text with no tags"));
        assert!(!is_jsx_content("a < b and c > d"));
        assert!(!is_jsx_content("<html><body>lowercase html</body></html>"));
        assert!(!is_jsx_content("<"));
    }

    use super::*;

    #[test]
    fn test_is_substantial_user_communication() {
        // Test cases that should NOT be considered substantial user communication
        assert!(!is_substantial_user_communication(""));
        assert!(!is_substantial_user_communication("   "));
        assert!(!is_substantial_user_communication("Done"));
        assert!(!is_substantial_user_communication("Task completed"));
        assert!(!is_substantial_user_communication("Operation successful"));
        assert!(!is_substantial_user_communication(
            "File saved successfully"
        ));
        assert!(!is_substantial_user_communication("Command executed"));
        assert!(!is_substantial_user_communication("Finished"));
        assert!(!is_substantial_user_communication("Unable to complete"));
        assert!(!is_substantial_user_communication("Error occurred"));
        assert!(!is_substantial_user_communication("Not found"));
        assert!(!is_substantial_user_communication("Short message"));

        // Test cases that SHOULD be considered substantial user communication
        assert!(is_substantial_user_communication("I found several files that match your criteria. Here are the results: file1.txt, file2.txt, and file3.txt."));
        assert!(is_substantial_user_communication("The analysis shows that the system is performing well. CPU usage is at 45% and memory usage is at 60%."));
        assert!(is_substantial_user_communication("Here's what I discovered while searching through the codebase. The main function is located in the src directory."));
        assert!(is_substantial_user_communication("I've successfully completed the task.\n\nThe file has been created with the following content:\n- Line 1\n- Line 2\n- Line 3"));
        assert!(is_substantial_user_communication("Based on my analysis, there are several improvements that can be made to optimize performance."));
        assert!(is_substantial_user_communication("The search results indicate that there are multiple matches for your query across different files."));
        assert!(is_substantial_user_communication("I located the configuration file you requested. It contains important settings for the application."));
        assert!(is_substantial_user_communication(
            "After reviewing the logs, I found several error messages that need attention."
        ));

        // Test edge cases
        assert!(is_substantial_user_communication("This is a longer message that provides detailed information about the task that was completed and what the user should know about the results."));
        assert!(!is_substantial_user_communication("Task completed. Done."));
        assert!(is_substantial_user_communication("Task completed. Here are the detailed results of the operation including all the files that were processed."));
    }
}

#[cfg(test)]
mod end_notice_tests {
    use super::ends_with_a_notice;

    #[test]
    fn only_a_run_nothing_replaced_says_it_was_cancelled() {
        assert!(ends_with_a_notice("Cancelled", false));
        assert!(!ends_with_a_notice("Cancelled", true));
        assert!(ends_with_a_notice("Failed", false));
        assert!(ends_with_a_notice("Failed", true));
        assert!(!ends_with_a_notice("Finished", false));
    }
}

#[cfg(test)]
mod approval_answer_tests {
    use super::{approval_answer, held_for_approval, may_close_announcement, QuerySource};
    use crate::agent::local_intents::parse_local_intent;
    use crate::agent::providers::cli_approval::PendingAnswer;
    use crate::agent::tools::mac_apps::send;
    use crate::state::{AppState, ToolApprovalRequest};
    use serde_json::json;

    /// One of each kind of approval, since each is answered by its own rules.
    fn waiting_approvals() -> [ToolApprovalRequest; 3] {
        let ask = |id: &str, tool: &str| {
            ToolApprovalRequest::new(id.into(), tool.into(), json!({}), "An ask".into())
        };
        [
            ask("send", "send_message").with_message(json!({})),
            ask("permission", "list_reminders").with_permission(json!({})),
            ask("tool", "run_terminal_command"),
        ]
    }

    /// LAC-9486: a scheduled run that fired while an approval waited was taken
    /// as the answer: it denied the ask, or became a "correction" to a send,
    /// or approved it if the words happened to say so.
    #[tokio::test]
    async fn an_unattended_query_never_answers_denies_or_corrects_an_approval() {
        let state = AppState::new(None);
        for request in waiting_approvals() {
            let id = request.tool_id.clone();
            for text in [
                "send it",
                "continue",
                "yes",
                "no",
                "check my mail and summarise it",
            ] {
                state.clear_pending_tool_approvals().await;
                state.add_pending_tool_approval(request.clone()).await;

                assert!(held_for_approval(&state, QuerySource::Unattended).await);
                assert_eq!(
                    approval_answer(&state, text, false, QuerySource::Unattended).await,
                    PendingAnswer::NotAnAnswer,
                    "{id}: {text}"
                );
                assert_eq!(
                    state.get_tool_approval_status(&id).await,
                    None,
                    "{id}: {text}"
                );
                assert_eq!(send::take_correction(&id), None, "{id}: {text}");
            }
        }
    }

    #[tokio::test]
    async fn a_person_is_never_held_and_still_answers() {
        let state = AppState::new(None);
        let [send_ask, ..] = waiting_approvals();
        state.add_pending_tool_approval(send_ask).await;

        assert!(!held_for_approval(&state, QuerySource::Person).await);
        assert_eq!(
            approval_answer(&state, "send it", false, QuerySource::Person).await,
            PendingAnswer::Answered
        );
        assert_eq!(state.get_tool_approval_status("send").await, Some(true));
        // Answered but not yet collected: that turn is about to send.
        assert!(held_for_approval(&state, QuerySource::Unattended).await);
    }

    #[tokio::test]
    async fn an_unattended_query_runs_when_nothing_is_waiting() {
        let state = AppState::new(None);
        assert!(!held_for_approval(&state, QuerySource::Unattended).await);

        // A request left behind by a waiter that was dropped holds nothing up.
        //
        // This still ages the request by subtraction, which needs the machine
        // to have been up for the window: `Instant` cannot represent a time
        // before boot, and there is no way to reach `approval_waiting` with a
        // dead request without one. The window itself is pinned without a
        // clock by `an_abandoned_ask_stops_counting_after_its_window` below;
        // what this adds on top is the wiring, that `approval_waiting` is the
        // thing consulting it (LAC-10471).
        let [mut abandoned, ..] = waiting_approvals();
        abandoned.timeout_seconds = 0;
        let window = abandoned.abandon_after_secs();
        abandoned.asked_at = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(window + 1))
            .unwrap_or_else(|| {
                panic!(
                    "this machine has been up for less than {}s, so no Instant is \
                     that far back; nothing is wrong with Juno, re-run it later",
                    window + 1
                )
            });
        state.add_pending_tool_approval(abandoned).await;
        assert!(!held_for_approval(&state, QuerySource::Unattended).await);
    }

    /// The abandonment window, with the clock out of it. A waiter that was
    /// dropped never removes its request, so `approval_waiting` has to stop
    /// counting one eventually or a single dropped future holds every
    /// automation for the rest of the run (LAC-10471).
    #[test]
    fn an_abandoned_ask_stops_counting_after_its_window() {
        use std::time::Duration;
        let [ask, ..] = waiting_approvals();

        // Its own timeout, half as long again, plus 30s of slow-loop grace.
        let mut sixty = ask.clone();
        sixty.timeout_seconds = 60;
        assert_eq!(sixty.abandon_after_secs(), 120);
        assert!(sixty.is_live_after(Duration::from_secs(119)));
        assert!(!sixty.is_live_after(Duration::from_secs(120)));

        // The 30 is a floor, not a scale: a zero timeout keeps the grace, so an
        // ask nobody has had a chance to answer is not already abandoned.
        let mut none = ask.clone();
        none.timeout_seconds = 0;
        assert_eq!(none.abandon_after_secs(), 30);
        assert!(none.is_live_after(Duration::from_secs(29)));
        assert!(!none.is_live_after(Duration::from_secs(30)));

        // A timeout large enough to overflow the arithmetic saturates rather
        // than wrapping to a window in the past, which would read as abandoned.
        let mut huge = ask;
        huge.timeout_seconds = u64::MAX;
        assert_eq!(huge.abandon_after_secs(), u64::MAX);
        assert!(huge.is_live_after(Duration::from_secs(u64::MAX - 1)));
    }

    /// Empty words read as a correction to a waiting send, which denies it. A
    /// picture sent while one waits must leave it alone (LAC-9339).
    #[tokio::test]
    async fn a_message_with_a_picture_never_answers_a_waiting_send() {
        let state = AppState::new(None);
        state
            .add_pending_tool_approval(
                ToolApprovalRequest::new(
                    "send-picture".to_string(),
                    "messages_send".to_string(),
                    json!({ "to": "Doug", "body": "running late" }),
                    "Text Doug Keesler: running late".to_string(),
                )
                .with_message(json!({ "to": "Doug Keesler", "body": "running late" })),
            )
            .await;

        for text in ["", "send it", "make it twenty minutes"] {
            assert_eq!(
                approval_answer(&state, text, true, QuerySource::Person).await,
                PendingAnswer::NotAnAnswer,
                "{text:?}"
            );
            assert_eq!(state.get_tool_approval_status("send-picture").await, None);
        }

        // The same words alone still answer it.
        assert_eq!(
            approval_answer(&state, "send it", false, QuerySource::Person).await,
            PendingAnswer::Answered
        );
    }

    /// LAC-9486 / LAC-10163: words a person says that answer nothing and
    /// resolve to a local intent ("pause Spotify" while a tool ask waits) must
    /// leave every seam alone: the ask is not answered, the live run is not
    /// announced as over, and the unattended work held behind the ask stays
    /// held. A generic tool ask is the case: its text goes to
    /// `parse_spoken_approval`, which owns "not an answer". A waiting *send*
    /// reads anything but the phrase as a correction, which is a different
    /// contract (`a_message_with_a_picture_never_answers_a_waiting_send`).
    ///
    /// These are the three ordered checks a query passes through, and each
    /// one's discriminator is a separate field (`source`, `has_images`, the
    /// text itself). This pins the discriminators and the invariant. It does
    /// not pin their call order in `submit`, which no unit test can reach:
    /// that is held by the comment there and by the `QueryOutcome::Deferred`
    /// return being first.
    #[tokio::test]
    async fn a_persons_local_intent_answers_nothing_and_releases_nothing() {
        let state = AppState::new(None);
        let [.., tool_ask] = waiting_approvals();
        state.add_pending_tool_approval(tool_ask).await;
        state
            .mark_agent_execution_started("live-run".to_string())
            .expect("no run was executing");

        // The words are a local intent, and not an answer to the ask.
        assert!(parse_local_intent("pause Spotify").is_some());
        assert_eq!(
            approval_answer(&state, "pause Spotify", false, QuerySource::Person).await,
            PendingAnswer::NotAnAnswer
        );
        assert_eq!(state.get_tool_approval_status("tool").await, None);

        // A person is never held, and serving the intent beside a live run
        // must not close that run's announcement.
        assert!(!held_for_approval(&state, QuerySource::Person).await);
        assert!(!may_close_announcement(&state));

        // The ask it did not answer still holds unattended work.
        assert!(held_for_approval(&state, QuerySource::Unattended).await);
    }
}

#[cfg(test)]
mod cli_setup_card_tests {
    use super::{
        cli_setup_card, run_outcome_text, terminal_outcome, AgentError, CONTEXT_TOO_LONG_REPLY,
        FAILED_REPLY,
    };
    use crate::agent::providers::cli_setup::retries_registered_here;
    use crate::agents::AgentSessionStatus;

    fn setup(tool: &str, problem: &str) -> AgentError {
        AgentError::CliSetup {
            tool: tool.to_string(),
            problem: problem.to_string(),
            message: "Claude CLI (claude) not found. Install it from https://claude.ai/code"
                .to_string(),
        }
    }

    /// LAC-9860: a missing tool at brain init answers with the card, never the
    /// raw "Failed to initialize" text.
    #[test]
    fn a_missing_tool_at_brain_init_is_a_card() {
        for tool in ["claude", "codex"] {
            let reply = cli_setup_card(
                &setup(tool, "missing"),
                "What is two plus two?",
                None,
                false,
            )
            .expect("a card");
            assert!(reply.display.contains("<CliSetupButton"), "{tool}");
            assert!(!reply.display.contains("Failed to initialize"), "{tool}");
        }
    }

    #[test]
    fn other_errors_get_no_card() {
        assert!(cli_setup_card(
            &AgentError::ConfigurationError("x".into()),
            "q",
            None,
            false
        )
        .is_none());
        assert!(cli_setup_card(&setup("nope", "missing"), "q", None, false).is_none());
    }

    /// LAC-9866: the notification says what the card says, not the install URL.
    #[test]
    fn notification_text_is_the_spoken_card_text() {
        let e: Result<String, AgentError> = Err(setup("claude", "missing"));
        let text = run_outcome_text(&e, false);
        assert!(!text.contains("https://"), "{text}");
        assert!(!text.is_empty());
        let other: Result<String, AgentError> = Err(AgentError::ConfigurationError("x".into()));
        assert_eq!(
            run_outcome_text(&other, false),
            AgentError::ConfigurationError("x".into()).to_string()
        );
        // No card: a person gets the plain line, a script the error itself.
        let unknown: Result<String, AgentError> = Err(setup("nope", "missing"));
        assert_eq!(run_outcome_text(&unknown, false), FAILED_REPLY);
        assert!(run_outcome_text(&unknown, true).contains("Install it from"));
    }

    /// LAC-9981: no button reads the notification, so building it must not
    /// register a retry that would evict a real card's.
    #[test]
    fn notification_text_leaves_no_pending_retry() {
        let before = retries_registered_here();
        let _ = run_outcome_text(&Err(setup("claude", "missing")), false);
        let _ = run_outcome_text(&Err(setup("codex", "signed_out")), false);
        assert_eq!(retries_registered_here(), before);
        // The card sites still register one each.
        let _ = cli_setup_card(&setup("claude", "missing"), "q", None, false);
        assert_eq!(retries_registered_here(), before + 1);
    }

    /// A conversation the model can no longer read reaches the person as the
    /// plain line, never as Juno's generic failure and never as the provider's
    /// own wording. Headless is the other way round on purpose: there is no
    /// chat to read it, and the caller wants the numbers (review of #1287).
    #[test]
    fn an_overflow_notifies_with_the_plain_line() {
        let overflow = Err(AgentError::ContextTooLong(
            crate::agent::context_overflow::ContextOverflow {
                tokens: Some(1_073_260),
                limit: Some(1_000_000),
            },
        ));

        let shown = run_outcome_text(&overflow, false);
        assert_eq!(shown, CONTEXT_TOO_LONG_REPLY);
        assert_ne!(shown, FAILED_REPLY, "an overflow is not a Juno failure");
        assert!(
            !shown.contains("1073260") && !shown.contains("1000000"),
            "token counts are for the log, not the person: {shown}"
        );

        // Headless keeps the error's own text, which names the numbers.
        let headless = run_outcome_text(&overflow, true);
        assert_ne!(headless, CONTEXT_TOO_LONG_REPLY);
        assert!(headless.contains("1073260"), "{headless}");

        // And the status is Failed either way: the turn did not finish.
        let (status, text) = terminal_outcome(&overflow, false);
        assert_eq!(status, AgentSessionStatus::Failed);
        assert_eq!(text, CONTEXT_TOO_LONG_REPLY);
    }

    /// The `Ok` arm carries the run's message, not an empty string.
    #[test]
    fn a_finished_run_notifies_with_its_message() {
        assert_eq!(
            run_outcome_text(&Ok("It is four.".to_string()), false),
            "It is four."
        );
    }

    /// The terminal-state block uses `terminal_outcome`: status and text.
    #[test]
    fn terminal_outcome_pairs_status_with_text() {
        let (s, t) = terminal_outcome(&Ok("done".to_string()), false);
        assert_eq!((s, t.as_str()), (AgentSessionStatus::Finished, "done"));
        let (s, t) = terminal_outcome(&Err(setup("claude", "missing")), false);
        assert_eq!(s, AgentSessionStatus::Failed);
        assert!(!t.contains("https://") && !t.is_empty());
        let (s, _) = terminal_outcome(&Err(AgentError::Terminated), false);
        assert_eq!(s, AgentSessionStatus::Cancelled);
    }

    /// Scripts read the error, never a button.
    #[test]
    fn headless_gets_no_card() {
        assert!(cli_setup_card(&setup("claude", "missing"), "q", None, true).is_none());
        assert!(cli_setup_card(&setup("claude", "signed_out"), "q", None, true).is_none());
    }
}

#[cfg(test)]
mod local_intent_announcement_tests {
    use super::may_close_announcement;
    use crate::state::AppState;

    /// LAC-10163: an automation saying "pause Spotify" while a reply is
    /// streaming must not announce the run is over. That cleared the live
    /// run's flag and settled its bubble, dropping the rest of the reply.
    #[test]
    fn a_local_intent_during_a_live_run_leaves_the_run_alone() {
        let state = AppState::new(None);
        state
            .mark_agent_execution_started("live-run".to_string())
            .unwrap();

        assert!(!may_close_announcement(&state));
        assert!(state.is_agent_executing());
    }

    /// With nothing running, the local intent is the whole turn, and only it
    /// can close the working state its submission opened.
    #[test]
    fn a_local_intent_with_nothing_running_closes_the_announcement() {
        let state = AppState::new(None);
        assert!(may_close_announcement(&state));
    }
}
