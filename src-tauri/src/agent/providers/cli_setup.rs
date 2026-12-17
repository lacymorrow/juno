//! One-button recovery when a CLI provider is missing or signed out (LAC-9324).
//!
//! A person who is not a developer cannot act on "Run `claude login`". When a
//! turn is refused because the AI tool is not installed or not signed in, the
//! reply carries a button instead. Pressing it lands here: Rust installs the
//! tool with its official installer, or runs the tool's own sign-in (which
//! opens the browser) and waits for it, then re-reads sign-in state from the
//! tool itself. The person is never asked whether they are signed in.
//!
//! The frontend only renders the button and calls [`cli_setup_run`]. Written
//! fresh for Juno; no code is ported, so no third-party notice applies.

use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use log::{info, warn};
use serde::Serialize;
use tauri::Emitter;

use super::{claude_cli, codex_cli};
use crate::agent::local_intents::Reply;

/// How long the browser sign-in may take before Juno stops waiting.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// How long an install may take. Downloads are the slow part.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// The official installer for the Claude CLI: the script Anthropic publishes.
/// Both interpreters are fixed macOS paths, so the person's PATH picks neither.
const CLAUDE_INSTALL_SCRIPT: &str =
    "set -o pipefail; /usr/bin/curl -fsSL https://claude.ai/install.sh | /bin/bash";

/// A refused message the button can send again, and the conversation it was
/// refused in. The conversation travels with it because the card can be pressed
/// while another conversation is on screen (LAC-9837).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRetry {
    pub query: String,
    /// `None` only when the refusal could not tell (headless, no app state).
    pub conversation: Option<String>,
}

/// Refused messages the button can send again, each under the id its card
/// carries. A card sends only its own message, to its own conversation, and a
/// button with no id or an unknown one (model-written text, a card from before
/// a relaunch) sends nothing. Oldest are dropped past the cap.
const MAX_PENDING_RETRIES: usize = 8;
static PENDING_RETRIES: Mutex<VecDeque<(String, PendingRetry)>> = Mutex::new(VecDeque::new());

/// One setup per tool at a time: two cards or two windows must not start two
/// installs or two browser sign-ins.
static CLAUDE_BUSY: AtomicBool = AtomicBool::new(false);
static CODEX_BUSY: AtomicBool = AtomicBool::new(false);

struct BusyGuard(&'static AtomicBool);

impl BusyGuard {
    fn acquire(tool: CliTool) -> Option<Self> {
        let flag = busy_flag(tool);
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| BusyGuard(flag))
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        // A setup just changed the tool: no status read before now still holds.
        // Bump the epoch before clearing the flag: a card that sees the flag
        // clear must also see the new epoch, or it could be served a cached
        // read taken before or during the setup.
        SETUP_EPOCH.fetch_add(1, Ordering::SeqCst);
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliTool {
    Claude,
    Codex,
}

impl CliTool {
    pub fn id(self) -> &'static str {
        match self {
            CliTool::Claude => "claude",
            CliTool::Codex => "codex",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "claude" => Some(CliTool::Claude),
            "codex" => Some(CliTool::Codex),
            _ => None,
        }
    }

    /// What the person calls it.
    pub fn name(self) -> &'static str {
        match self {
            CliTool::Claude => "Claude",
            CliTool::Codex => "Codex",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliProblem {
    Missing,
    SignedOut,
}

impl CliProblem {
    pub fn id(self) -> &'static str {
        match self {
            CliProblem::Missing => "missing",
            CliProblem::SignedOut => "signed_out",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "missing" => Some(CliProblem::Missing),
            "signed_out" => Some(CliProblem::SignedOut),
            _ => None,
        }
    }
}

/// The plain line shown and spoken for a refused turn.
pub fn problem_line(tool: CliTool, problem: CliProblem) -> String {
    match problem {
        CliProblem::SignedOut => format!(
            "You're not signed in to {}, so I can't answer that. Sign in and I'll send your message again.",
            tool.name()
        ),
        CliProblem::Missing => format!(
            "{} isn't set up on this Mac yet, so I can't answer that. Install it and I'll send your message again.",
            tool.name()
        ),
    }
}

/// The reply for a refused turn: the line, and the one button that fixes it.
/// Remembers `query` and the `conversation` it was refused in, so the button
/// can send it again to that conversation.
pub fn setup_reply(
    tool: CliTool,
    problem: CliProblem,
    query: &str,
    conversation: Option<&str>,
) -> Reply {
    let retry_id = uuid::Uuid::new_v4().to_string();
    #[cfg(test)]
    RETRIES_REGISTERED.with(|c| c.set(c.get() + 1));
    if let Ok(mut retries) = PENDING_RETRIES.lock() {
        retries.push_back((
            retry_id.clone(),
            PendingRetry {
                query: query.to_string(),
                conversation: conversation.map(str::to_string),
            },
        ));
        while retries.len() > MAX_PENDING_RETRIES {
            retries.pop_front();
        }
    }
    build_reply(tool, problem, &retry_id)
}

/// The reply alone, with no side effect on the retry list.
fn build_reply(tool: CliTool, problem: CliProblem, retry_id: &str) -> Reply {
    let line = problem_line(tool, problem);
    let label = match problem {
        CliProblem::SignedOut => "Sign in",
        CliProblem::Missing => "Install",
    };
    Reply::card(
        format!(
            "{line}\n\n<CliSetupButton tool=\"{}\" problem=\"{}\" label=\"{label}\" retry=\"{retry_id}\" primary />",
            tool.id(),
            problem.id()
        ),
        line,
    )
}

fn peek_pending_retry(retry_id: Option<&str>) -> Option<PendingRetry> {
    let retry_id = retry_id?;
    let retries = PENDING_RETRIES.lock().ok()?;
    retries
        .iter()
        .find(|(id, _)| id == retry_id)
        .map(|(_, retry)| retry.clone())
}

/// Spend a retry once its message has been accepted for sending.
pub fn finish_retry(retry_id: &str) {
    let _ = take_pending_retry(Some(retry_id));
}

fn take_pending_retry(retry_id: Option<&str>) -> Option<PendingRetry> {
    let retry_id = retry_id?;
    let mut retries = PENDING_RETRIES.lock().ok()?;
    let at = retries.iter().position(|(id, _)| id == retry_id)?;
    retries.remove(at).map(|(_, retry)| retry)
}

/// The reply for a `CliSetup` refusal, from the ids the error carries. `None`
/// for an id this build does not know: the caller answers with its generic
/// failure instead of a card that cannot work. Headless runs never get here;
/// the caller prints the error itself before asking.
pub fn refusal_card(
    tool_id: &str,
    problem_id: &str,
    query: &str,
    conversation: Option<&str>,
) -> Option<Reply> {
    let tool = CliTool::from_id(tool_id)?;
    let problem = CliProblem::from_id(problem_id)?;
    Some(setup_reply(tool, problem, query, conversation))
}

/// What a refusal says, with no card and no entry on the retry list. For text
/// that no button will ever act on (the unfocused-session notification), where
/// `refusal_card` would leave a retry nothing can spend. `None` for an id this
/// build does not know.
pub fn refusal_text(tool_id: &str, problem_id: &str) -> Option<String> {
    let tool = CliTool::from_id(tool_id)?;
    let problem = CliProblem::from_id(problem_id)?;
    Some(problem_line(tool, problem))
}

#[cfg(test)]
thread_local! {
    static RETRIES_REGISTERED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Retries the calling thread has registered. Per thread, so tests running in
/// parallel cannot disturb each other's count. Tests only.
#[cfg(test)]
pub fn retries_registered_here() -> usize {
    RETRIES_REGISTERED.with(|c| c.get())
}

/// The conversation whose turn was just refused: the one that owns the running
/// turn, else the one on screen. An empty id is no conversation.
pub async fn conversation_of_turn(app: &tauri::AppHandle) -> Option<String> {
    use tauri::Manager;
    let state = app.try_state::<crate::state::AppState>()?;
    let owner = state.executing_conversation_id();
    let current = state.current_conversation_id.lock().await.clone();
    choose_conversation(owner, current)
}

/// The decision: the running turn's owner wins over what is on screen, and an
/// empty id on either side means "none", never a conversation named "".
fn choose_conversation(owner: Option<String>, on_screen: String) -> Option<String> {
    owner
        .filter(|id| !id.is_empty())
        .or(Some(on_screen).filter(|id| !id.is_empty()))
}

/// What happened, for the button to show.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SetupOutcome {
    /// Installed and signed in. `retry` is the message to send again, and
    /// `conversation` the one it belongs to.
    Ready {
        retry: Option<String>,
        conversation: Option<String>,
    },
    /// The tool is installed but still not signed in (browser closed, timeout).
    StillSignedOut,
    /// The install did not finish.
    InstallFailed,
    /// Another press is already setting this tool up.
    Busy,
}

async fn is_installed(tool: CliTool) -> bool {
    match tool {
        CliTool::Claude => claude_cli::detect_claude_cli().is_ok(),
        CliTool::Codex => codex_cli::detect_codex_cli().is_ok(),
    }
}

/// Ask the tool itself, bypassing any answer cached earlier in the session.
/// `None` when the tool did not answer in time: no answer, not "signed out".
async fn is_signed_in(tool: CliTool) -> Option<bool> {
    match tool {
        CliTool::Claude => claude_cli::refresh_sign_in().await,
        CliTool::Codex => Some(codex_cli::cli_status().await.is_signed_in()),
    }
}

/// The tool's state right now, read from the tool. The button's text comes
/// from this and never from the card's `problem` attribute, which a model can
/// write: a model-authored card saying `problem="signed_out"` on a Mac with no
/// CLI must not read "Sign in" and then install (LAC-10048).
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CliStatus {
    Missing,
    SignedOut,
    Ready,
    /// A setup for this tool is running. The button waits instead of offering
    /// a press that could only answer "Already working on it."
    Busy,
    /// The sign-in check did not answer in time. The button stays pressable
    /// with its neutral label and does not poll: a press signs in and
    /// re-verifies (LAC-10166).
    Unknown,
}

/// How long a status read answers for a card that just mounted. A
/// conversation with many setup cards opens with one CLI spawn, not one per
/// card (LAC-10071).
const STATUS_TTL: Duration = Duration::from_secs(5);

/// How long a stalled read (`Unknown`) answers for cards that mount while it
/// is fresh. Counted from when the stall ended, not when the probe began: the
/// probe itself can have run for 20s. Short, so a tool that recovers is
/// noticed soon; it exists so N cards mounting together cost one probe wait
/// instead of N (LAC-10417).
const UNKNOWN_TTL: Duration = Duration::from_secs(4);

/// How long one status probe may hold the slot. A little past the auth
/// check's own limit, so that limit normally fires first; this one catches
/// anything else that stalls (LAC-10076).
const STATUS_PROBE_TIMEOUT: Duration = Duration::from_secs(20);

/// Bumped each time a setup ends, so a read taken before or during it is
/// never served after it.
static SETUP_EPOCH: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy)]
struct StatusRead {
    status: CliStatus,
    /// When the probe began. A read is only as new as its start.
    started: Instant,
    /// When the answer arrived. Only `Unknown` ages from here.
    answered: Instant,
    epoch: u64,
}

/// Per tool, the last read. Holding the lock across the probe is the single
/// flight: a caller that arrives mid-probe waits, then takes its answer.
type StatusSlot = tokio::sync::Mutex<Option<StatusRead>>;
static CLAUDE_STATUS: StatusSlot = tokio::sync::Mutex::const_new(None);
static CODEX_STATUS: StatusSlot = tokio::sync::Mutex::const_new(None);

/// Serve the cached read if it is still good, else probe once and keep it.
/// `fresh` asks for a probe that began after this call did: the post-press
/// read, which must see what the press changed.
///
/// A probe that runs past [`STATUS_PROBE_TIMEOUT`] answers `Unknown`, and so
/// can one the probe returns. Either is kept only for [`UNKNOWN_TTL`] so cards
/// mounting together share it instead of each waiting out its own probe
/// (LAC-10417). It is never kept as `SignedOut` or `Ready` (LAC-10076), a
/// `fresh` read still probes, and a setup ending retires it. `Busy` is only a
/// running setup, added by [`status_while`] (LAC-10166).
async fn read_through<F, Fut>(
    slot: &StatusSlot,
    setups: &AtomicU64,
    fresh: bool,
    probe: F,
) -> CliStatus
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = CliStatus>,
{
    let asked = Instant::now();
    let mut cached = slot.lock().await;
    // Load the epoch only once the lock is held: a setup can end while this
    // caller waits behind another probe, and an epoch read before the wait
    // would match a read taken before that setup ended.
    let epoch = setups.load(Ordering::SeqCst);
    if let Some(read) = *cached {
        let good = read.epoch == epoch
            && if fresh {
                read.started >= asked
            } else {
                let (since, ttl) = if read.status == CliStatus::Unknown {
                    (read.answered, UNKNOWN_TTL)
                } else {
                    (read.started, STATUS_TTL)
                };
                asked.saturating_duration_since(since) < ttl
            };
        if good {
            return read.status;
        }
    }
    let started = Instant::now();
    let Ok(status) = tokio::time::timeout(STATUS_PROBE_TIMEOUT, probe()).await else {
        warn!(
            "[CliSetup] status probe gave up after {}s",
            STATUS_PROBE_TIMEOUT.as_secs()
        );
        *cached = Some(StatusRead {
            status: CliStatus::Unknown,
            started,
            answered: Instant::now(),
            epoch,
        });
        return CliStatus::Unknown;
    };
    if status == CliStatus::Busy {
        *cached = None;
        return status;
    }
    *cached = Some(StatusRead {
        status,
        started,
        answered: Instant::now(),
        epoch,
    });
    status
}

fn busy_flag(tool: CliTool) -> &'static AtomicBool {
    match tool {
        CliTool::Claude => &CLAUDE_BUSY,
        CliTool::Codex => &CODEX_BUSY,
    }
}

#[cfg(test)]
fn setup_running(tool: CliTool) -> bool {
    busy_flag(tool).load(Ordering::SeqCst)
}

/// The button's status: `Busy` while a setup holds the slot, else the tool's
/// state through the shared read.
async fn button_status(tool: CliTool, fresh: bool) -> CliStatus {
    let slot = match tool {
        CliTool::Claude => &CLAUDE_STATUS,
        CliTool::Codex => &CODEX_STATUS,
    };
    status_while(busy_flag(tool), slot, &SETUP_EPOCH, fresh, || {
        probe_status(tool)
    })
    .await
}

/// [`button_status`] with its flag, slot and probe passed in, so a test can
/// hold a setup without touching the real tools.
async fn status_while<F, Fut>(
    busy: &AtomicBool,
    slot: &StatusSlot,
    setups: &AtomicU64,
    fresh: bool,
    probe: F,
) -> CliStatus
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = CliStatus>,
{
    if busy.load(Ordering::SeqCst) {
        return CliStatus::Busy;
    }
    read_through(slot, setups, fresh, probe).await
}

/// Reads the tool's state: installed first, then signed in. This is the only
/// place that order lives; `run_setup` branches on it, so the button's label
/// and the press's action cannot drift apart (LAC-10071). Returns `Unknown`
/// when the sign-in check did not answer in time (LAC-10076, LAC-10166); a
/// running setup's `Busy` is added by [`button_status`].
pub async fn probe_status(tool: CliTool) -> CliStatus {
    read_status(&ToolSteps(tool)).await
}

/// The four things a setup can ask of a tool. The real ones spawn the CLI; a
/// test can swap in fakes to pin the order of a whole press.
trait SetupSteps {
    async fn installed(&self) -> bool;
    /// `None`: the tool did not answer in time.
    async fn signed_in(&self) -> Option<bool>;
    async fn install(&self) -> bool;
    async fn sign_in(&self) -> bool;
}

struct ToolSteps(CliTool);

impl SetupSteps for ToolSteps {
    async fn installed(&self) -> bool {
        is_installed(self.0).await
    }
    async fn signed_in(&self) -> Option<bool> {
        is_signed_in(self.0).await
    }
    async fn install(&self) -> bool {
        info!("[CliSetup] Installing {}", self.0.id());
        install(self.0).await
    }
    async fn sign_in(&self) -> bool {
        info!("[CliSetup] Signing in to {}", self.0.id());
        sign_in(self.0).await
    }
}

async fn read_status(steps: &impl SetupSteps) -> CliStatus {
    if !steps.installed().await {
        return CliStatus::Missing;
    }
    match steps.signed_in().await {
        Some(true) => CliStatus::Ready,
        Some(false) => CliStatus::SignedOut,
        None => CliStatus::Unknown,
    }
}

/// How a press ends before the retry is handed back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepsEnd {
    Ready,
    InstallFailed,
    StillSignedOut,
}

/// Install if needed, then sign in if needed. This falls through: one press
/// on a Mac without the tool installs it and then signs in, because a fresh
/// install is normally signed out. Each action is re-verified from the tool.
async fn run_steps(steps: &impl SetupSteps) -> StepsEnd {
    // Branch on the same read the button's label came from (LAC-10071).
    // A first read that stalled (`Unknown`) deliberately goes to sign-in: it
    // is not "ready", and the tool is installed (the install check answered).
    // A browser sign-in on a Mac that was already signed in is harmless, and
    // the re-verify after it decides how the press ends (LAC-10166).
    let mut status = match read_status(steps).await {
        CliStatus::Unknown => CliStatus::SignedOut,
        read => read,
    };
    if status == CliStatus::Missing {
        if !steps.install().await || !steps.installed().await {
            return StepsEnd::InstallFailed;
        }
        // Installed now. An earlier sign-in may still be on this Mac.
        status = if steps.signed_in().await == Some(true) {
            CliStatus::Ready
        } else {
            CliStatus::SignedOut
        };
    }
    if status == CliStatus::SignedOut {
        steps.sign_in().await;
        if steps.signed_in().await != Some(true) {
            return StepsEnd::StillSignedOut;
        }
    }
    StepsEnd::Ready
}

/// The one log line a step leaves: which step, how it ended, how much it said
/// on stderr. Never the text: every log line lands in ~/Library/Logs/Juno for
/// a week, and an installer's stderr can carry paths and tokens.
fn step_line(step: &str, exit: Option<i32>, stderr_bytes: u64) -> String {
    let exit = exit.map_or_else(|| "none".to_string(), |code| code.to_string());
    format!("[CliSetup] step={step} exit={exit} stderr_bytes={stderr_bytes}")
}

/// How long to keep reading stderr after the step has ended.
const DRAIN_GRACE: Duration = Duration::from_secs(2);

/// Run a command to its end, or give up and kill it. Stderr is drained and
/// counted, never kept or logged.
async fn run_to_end(step: &str, mut command: tokio::process::Command, limit: Duration) -> bool {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            warn!("[CliSetup] step={step} could not start: {e}");
            return false;
        }
    };
    let mut drain = child.stderr.take().map(|mut stderr| {
        tauri::async_runtime::spawn(async move {
            tokio::io::copy(&mut stderr, &mut tokio::io::sink())
                .await
                .unwrap_or(0)
        })
    });
    let waited = tokio::time::timeout(limit, child.wait()).await;
    if waited.is_err() {
        let _ = child.kill().await;
    }
    // The pipe closes only when every holder of stderr exits. A backgrounded
    // grandchild can keep it open long after the step itself ended, so the
    // drain gets a short grace, then is aborted. Awaiting it unbounded would
    // defeat `limit` and leave the setup slot held.
    let stderr_bytes = match drain.as_mut() {
        Some(handle) => match tokio::time::timeout(DRAIN_GRACE, &mut *handle).await {
            Ok(joined) => joined.unwrap_or(0),
            Err(_) => {
                handle.abort();
                0
            }
        },
        None => 0,
    };
    match waited {
        Ok(Ok(status)) => {
            info!("{}", step_line(step, status.code(), stderr_bytes));
            status.success()
        }
        Ok(Err(e)) => {
            warn!("[CliSetup] step={step} wait failed: {e}");
            false
        }
        Err(_) => {
            warn!(
                "[CliSetup] step={step} gave up after {}s stderr_bytes={stderr_bytes}",
                limit.as_secs()
            );
            false
        }
    }
}

fn shell(script: &str) -> tokio::process::Command {
    let mut command = tokio::process::Command::new("/bin/bash");
    command.arg("-c").arg(script);
    command.env("PATH", crate::user_env::user_path_now());
    command
}

/// Install with the tool's official route. Codex ships through Homebrew and
/// npm; use whichever the Mac already has.
async fn install(tool: CliTool) -> bool {
    match tool {
        CliTool::Claude => {
            run_to_end(
                "install_claude",
                shell(CLAUDE_INSTALL_SCRIPT),
                INSTALL_TIMEOUT,
            )
            .await
        }
        CliTool::Codex => {
            let script = if crate::user_env::find_on_user_path("brew").is_some() {
                "brew install --cask codex"
            } else if crate::user_env::find_on_user_path("npm").is_some() {
                "npm install -g @openai/codex"
            } else {
                warn!("[CliSetup] No Homebrew or npm to install Codex with");
                return false;
            };
            run_to_end("install_codex", shell(script), INSTALL_TIMEOUT).await
        }
    }
}

/// The tool's own sign-in. It opens the browser and exits when the person
/// finishes.
async fn sign_in(tool: CliTool) -> bool {
    let command = match tool {
        CliTool::Claude => match claude_cli::detect_claude_cli() {
            Ok(path) => {
                let mut command = claude_cli::claude_command(path);
                command.args(["auth", "login"]);
                command
            }
            Err(_) => return false,
        },
        CliTool::Codex => match codex_cli::detect_codex_cli() {
            Ok(path) => {
                let mut command = tokio::process::Command::new(path);
                command.env("PATH", crate::user_env::user_path_now());
                command.arg("login");
                command
            }
            Err(_) => return false,
        },
    };
    run_to_end("sign_in", command, SIGN_IN_TIMEOUT).await
}

/// Install if needed, then sign in if needed, then say whether the tool is
/// ready. Reads state from the tool at each step.
pub async fn run_setup(tool: CliTool, retry_id: Option<&str>) -> SetupOutcome {
    let Some(_busy) = BusyGuard::acquire(tool) else {
        return SetupOutcome::Busy;
    };
    match run_steps(&ToolSteps(tool)).await {
        StepsEnd::Ready => {}
        StepsEnd::InstallFailed => return SetupOutcome::InstallFailed,
        StepsEnd::StillSignedOut => return SetupOutcome::StillSignedOut,
    }
    // Peek, never take: the message is spent only when `dispatch_query`
    // accepts it (`finish_retry`). If the switch to its conversation fails,
    // the card can be pressed again and the message is still here.
    let pending = peek_pending_retry(retry_id);
    SetupOutcome::Ready {
        retry: pending.as_ref().map(|p| p.query.clone()),
        conversation: pending.and_then(|p| p.conversation),
    }
}

/// Run the button's action. `tool` is `claude` or `codex`.
#[tauri::command]
pub async fn cli_setup_run(
    app: tauri::AppHandle,
    tool: String,
    retry: Option<String>,
) -> Result<SetupOutcome, String> {
    let tool = CliTool::from_id(&tool).ok_or_else(|| "Unknown tool".to_string())?;
    let outcome = run_setup(tool, retry.as_deref()).await;
    if matches!(outcome, SetupOutcome::Ready { .. }) {
        // Settings, the warm spare and the default-provider rule all listen.
        if let Err(e) = app.emit(
            crate::constants::settings::events::PROVIDER_SETTINGS_CHANGED,
            (),
        ) {
            warn!("[CliSetup] Could not announce the change: {e}");
        }
    }
    Ok(outcome)
}

/// What the button should say for `tool`: `missing`, `signed_out`, `ready`,
/// or `busy` while a setup runs. Cards mounting together share one probe;
/// `fresh` (the read after a press) waits for a new one.
#[tauri::command]
pub async fn cli_setup_status(tool: String, fresh: Option<bool>) -> Result<CliStatus, String> {
    let tool = CliTool::from_id(&tool).ok_or_else(|| "Unknown tool".to_string())?;
    Ok(button_status(tool, fresh.unwrap_or(false)).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_ids_match_problem_ids() {
        // The button and the Rust card speak the same words (LAC-10048).
        for (status, problem) in [
            (CliStatus::Missing, CliProblem::Missing),
            (CliStatus::SignedOut, CliProblem::SignedOut),
        ] {
            assert_eq!(
                serde_json::to_string(&status).ok(),
                Some(format!("\"{}\"", problem.id()))
            );
        }
        assert_eq!(
            serde_json::to_string(&CliStatus::Ready).as_deref().ok(),
            Some("\"ready\"")
        );
        assert_eq!(
            serde_json::to_string(&CliStatus::Busy).as_deref().ok(),
            Some("\"busy\"")
        );
        assert_eq!(
            serde_json::to_string(&CliStatus::Unknown).as_deref().ok(),
            Some("\"unknown\"")
        );
    }

    /// A probe that counts its calls and takes a moment, like a CLI spawn.
    fn counted(
        calls: &std::sync::Arc<std::sync::atomic::AtomicUsize>,
        status: CliStatus,
    ) -> impl std::future::Future<Output = CliStatus> {
        let calls = calls.clone();
        async move {
            calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(50)).await;
            status
        }
    }

    /// A Mac in memory: what is installed and signed in, and what each action
    /// does to it. Records the actions in order.
    struct FakeMac {
        installed: std::cell::Cell<bool>,
        signed_in: std::cell::Cell<bool>,
        /// The sign-in check never answers in time.
        check_stalls: std::cell::Cell<bool>,
        install_works: bool,
        install_keeps_old_sign_in: bool,
        sign_in_works: bool,
        log: std::cell::RefCell<Vec<&'static str>>,
    }

    impl FakeMac {
        fn new(installed: bool, signed_in: bool) -> Self {
            Self {
                installed: std::cell::Cell::new(installed),
                signed_in: std::cell::Cell::new(signed_in),
                check_stalls: std::cell::Cell::new(false),
                install_works: true,
                install_keeps_old_sign_in: false,
                sign_in_works: true,
                log: std::cell::RefCell::new(Vec::new()),
            }
        }
        fn actions(&self) -> Vec<&'static str> {
            self.log.borrow().clone()
        }
    }

    impl SetupSteps for FakeMac {
        async fn installed(&self) -> bool {
            self.installed.get()
        }
        async fn signed_in(&self) -> Option<bool> {
            if self.check_stalls.get() {
                return None;
            }
            Some(self.installed.get() && self.signed_in.get())
        }
        async fn install(&self) -> bool {
            self.log.borrow_mut().push("install");
            if self.install_works {
                self.installed.set(true);
                if !self.install_keeps_old_sign_in {
                    self.signed_in.set(false);
                }
            }
            self.install_works
        }
        async fn sign_in(&self) -> bool {
            self.log.borrow_mut().push("sign_in");
            if self.sign_in_works {
                self.signed_in.set(true);
            }
            self.sign_in_works
        }
    }

    #[tokio::test]
    async fn one_press_installs_then_signs_in() {
        // A fresh install is signed out: the same press must go on to sign in.
        let mac = FakeMac::new(false, false);
        assert_eq!(read_status(&mac).await, CliStatus::Missing);
        assert_eq!(run_steps(&mac).await, StepsEnd::Ready);
        assert_eq!(mac.actions(), vec!["install", "sign_in"]);
    }

    #[tokio::test]
    async fn an_install_that_finds_an_old_sign_in_skips_the_browser() {
        let mut mac = FakeMac::new(false, true);
        mac.install_keeps_old_sign_in = true;
        assert_eq!(run_steps(&mac).await, StepsEnd::Ready);
        assert_eq!(mac.actions(), vec!["install"]);
    }

    #[tokio::test]
    async fn the_press_does_what_the_label_said() {
        // Whatever `read_status` labels the button, the press's first action
        // matches it (LAC-10071 item 1).
        for (installed, signed_in, label, first) in [
            (false, false, CliStatus::Missing, Some("install")),
            (true, false, CliStatus::SignedOut, Some("sign_in")),
            (true, true, CliStatus::Ready, None),
        ] {
            let mac = FakeMac::new(installed, signed_in);
            assert_eq!(read_status(&mac).await, label);
            run_steps(&mac).await;
            assert_eq!(mac.actions().first().copied(), first);
        }
    }

    #[tokio::test]
    async fn a_failed_step_stops_the_press_where_it_failed() {
        let mut mac = FakeMac::new(false, false);
        mac.install_works = false;
        assert_eq!(run_steps(&mac).await, StepsEnd::InstallFailed);
        assert_eq!(mac.actions(), vec!["install"]);

        let mut mac = FakeMac::new(true, false);
        mac.sign_in_works = false;
        assert_eq!(run_steps(&mac).await, StepsEnd::StillSignedOut);
        assert_eq!(mac.actions(), vec!["sign_in"]);
    }

    #[tokio::test]
    async fn cards_mounting_together_share_one_probe() {
        let slot: StatusSlot = tokio::sync::Mutex::const_new(None);
        let setups = AtomicU64::new(0);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let reads = futures::future::join_all((0..20).map(|_| {
            read_through(&slot, &setups, false, || {
                counted(&calls, CliStatus::SignedOut)
            })
        }))
        .await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(reads.iter().all(|s| *s == CliStatus::SignedOut));
    }

    #[tokio::test]
    async fn the_read_after_a_press_probes_again() {
        let slot: StatusSlot = tokio::sync::Mutex::const_new(None);
        let setups = AtomicU64::new(0);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        read_through(&slot, &setups, false, || {
            counted(&calls, CliStatus::Missing)
        })
        .await;
        let after = read_through(&slot, &setups, true, || counted(&calls, CliStatus::Ready)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(after, CliStatus::Ready);
        // And the fresh read now serves the cards that mount next.
        let next = read_through(&slot, &setups, false, || {
            counted(&calls, CliStatus::Missing)
        })
        .await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(next, CliStatus::Ready);
    }

    #[tokio::test]
    async fn a_finished_setup_retires_the_cached_read() {
        let slot: StatusSlot = tokio::sync::Mutex::const_new(None);
        let setups = AtomicU64::new(0);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        read_through(&slot, &setups, false, || {
            counted(&calls, CliStatus::Missing)
        })
        .await;
        setups.fetch_add(1, Ordering::SeqCst);
        let after = read_through(&slot, &setups, false, || counted(&calls, CliStatus::Ready)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(after, CliStatus::Ready);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_probe_answers_unknown_and_frees_the_slot() {
        // `claude auth status` waiting on a keychain prompt must not hold every
        // card's read behind it (LAC-10076).
        let slot: StatusSlot = tokio::sync::Mutex::const_new(None);
        let setups = AtomicU64::new(0);
        let stalled = read_through(&slot, &setups, false, || {
            std::future::pending::<CliStatus>()
        })
        .await;
        // `Unknown`, not `Busy`: nothing is running, so the button must stay
        // pressable instead of polling (LAC-10166).
        assert_eq!(stalled, CliStatus::Unknown);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        // Cards mounting inside the window share the stall: no new probe.
        let shared =
            read_through(&slot, &setups, false, || counted(&calls, CliStatus::Ready)).await;
        assert_eq!(
            (shared, calls.load(Ordering::SeqCst)),
            (CliStatus::Unknown, 0)
        );
        // A fresh read still probes.
        let fresh = read_through(&slot, &setups, true, || counted(&calls, CliStatus::Ready)).await;
        assert_eq!((fresh, calls.load(Ordering::SeqCst)), (CliStatus::Ready, 1));
    }

    #[tokio::test(start_paused = true)]
    async fn twenty_cards_against_a_stall_cost_one_probe_wait() {
        let slot: StatusSlot = tokio::sync::Mutex::const_new(None);
        let setups = AtomicU64::new(0);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let reads = futures::future::join_all((0..20).map(|_| {
            read_through(&slot, &setups, false, || {
                calls.fetch_add(1, Ordering::SeqCst);
                std::future::pending::<CliStatus>()
            })
        }))
        .await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(reads.iter().all(|s| *s == CliStatus::Unknown));
    }

    #[tokio::test(start_paused = true)]
    async fn a_finished_setup_retires_a_kept_stall() {
        let slot: StatusSlot = tokio::sync::Mutex::const_new(None);
        let setups = AtomicU64::new(0);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        read_through(&slot, &setups, false, || {
            counted(&calls, CliStatus::Unknown)
        })
        .await;
        setups.fetch_add(1, Ordering::SeqCst);
        let after = read_through(&slot, &setups, false, || counted(&calls, CliStatus::Ready)).await;
        assert_eq!((after, calls.load(Ordering::SeqCst)), (CliStatus::Ready, 2));
    }

    #[tokio::test]
    async fn a_check_with_no_answer_is_never_cached_as_signed_out() {
        let mac = FakeMac::new(true, false);
        mac.check_stalls.set(true);
        assert_eq!(read_status(&mac).await, CliStatus::Unknown);

        let slot: StatusSlot = tokio::sync::Mutex::const_new(None);
        let setups = AtomicU64::new(0);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let first = read_through(&slot, &setups, false, || {
            counted(&calls, CliStatus::Unknown)
        })
        .await;
        let second = read_through(&slot, &setups, false, || {
            counted(&calls, CliStatus::SignedOut)
        })
        .await;
        // The stall is shared briefly, never turned into a confident answer.
        assert_eq!((first, second), (CliStatus::Unknown, CliStatus::Unknown));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_press_whose_check_stalls_never_reports_ready() {
        let mac = FakeMac::new(true, true);
        mac.check_stalls.set(true);
        assert_eq!(run_steps(&mac).await, StepsEnd::StillSignedOut);
        // A stalled first read goes to sign-in, then the re-verify decides.
        assert_eq!(mac.actions(), vec!["sign_in"]);
    }

    // Real time, not a paused clock: `read_through` stamps reads with
    // `std::time::Instant`, which a paused tokio clock does not move.
    #[tokio::test]
    async fn a_fresh_read_skips_a_probe_already_in_flight() {
        // The post-press read must not take the answer of a probe that began
        // before it asked: that probe may predate what the press changed.
        let slot: StatusSlot = tokio::sync::Mutex::const_new(None);
        let setups = AtomicU64::new(0);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let older = read_through(&slot, &setups, false, || {
            counted(&calls, CliStatus::Missing)
        });
        let fresh = async {
            // Ask once the older probe holds the slot and is mid-spawn.
            tokio::time::sleep(Duration::from_millis(10)).await;
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            read_through(&slot, &setups, true, || counted(&calls, CliStatus::Ready)).await
        };
        let (older, fresh) = tokio::join!(older, fresh);
        assert_eq!((older, fresh), (CliStatus::Missing, CliStatus::Ready));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let kept = slot.try_lock().ok().and_then(|read| *read);
        assert_eq!(kept.map(|read| read.status), Some(CliStatus::Ready));
    }

    #[tokio::test]
    async fn a_running_setup_answers_busy_without_probing() {
        static HELD: AtomicBool = AtomicBool::new(false);
        let slot: StatusSlot = tokio::sync::Mutex::const_new(None);
        let setups = AtomicU64::new(0);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        HELD.store(true, Ordering::SeqCst);
        let held = status_while(&HELD, &slot, &setups, true, || {
            counted(&calls, CliStatus::Ready)
        })
        .await;
        assert_eq!((held, calls.load(Ordering::SeqCst)), (CliStatus::Busy, 0));
        HELD.store(false, Ordering::SeqCst);
        let free = status_while(&HELD, &slot, &setups, true, || {
            counted(&calls, CliStatus::Ready)
        })
        .await;
        assert_eq!((free, calls.load(Ordering::SeqCst)), (CliStatus::Ready, 1));
    }

    #[tokio::test]
    async fn a_setup_ending_mid_probe_retires_that_probe() {
        // The probe began before the setup ended, so what it saw may be stale.
        let slot: StatusSlot = tokio::sync::Mutex::const_new(None);
        let setups = AtomicU64::new(0);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let bump = &setups;
        let during = read_through(&slot, &setups, false, move || async move {
            bump.fetch_add(1, Ordering::SeqCst);
            CliStatus::Missing
        })
        .await;
        assert_eq!(during, CliStatus::Missing);
        let next = read_through(&slot, &setups, false, || counted(&calls, CliStatus::Ready)).await;
        assert_eq!((next, calls.load(Ordering::SeqCst)), (CliStatus::Ready, 1));
    }

    #[tokio::test]
    async fn status_refuses_an_unknown_tool() {
        assert!(cli_setup_status("nope".to_string(), None).await.is_err());
    }

    #[test]
    fn ids_round_trip() {
        for tool in [CliTool::Claude, CliTool::Codex] {
            assert_eq!(CliTool::from_id(tool.id()), Some(tool));
        }
        for problem in [CliProblem::Missing, CliProblem::SignedOut] {
            assert_eq!(CliProblem::from_id(problem.id()), Some(problem));
        }
        assert_eq!(CliTool::from_id("gemini"), None);
    }

    #[test]
    fn the_reply_has_one_button_and_no_command_or_api_words() {
        for tool in [CliTool::Claude, CliTool::Codex] {
            for problem in [CliProblem::Missing, CliProblem::SignedOut] {
                let reply = build_reply(tool, problem, "r1");
                assert_eq!(reply.display.matches("<CliSetupButton").count(), 1);
                assert!(reply.display.contains("primary"));
                let lower = reply.spoken.to_lowercase();
                for banned in ["login", "api", "terminal", "http", "`"] {
                    assert!(!lower.contains(banned), "{banned} in {lower}");
                }
            }
        }
    }

    #[test]
    fn each_card_sends_only_its_own_message_once() {
        let id_of = |reply: &Reply| {
            let after = reply.display.split("retry=\"").nth(1).unwrap_or_default();
            after.split('"').next().unwrap_or_default().to_string()
        };
        let a = setup_reply(
            CliTool::Claude,
            CliProblem::SignedOut,
            "first message",
            Some("conv-a"),
        );
        let b = setup_reply(
            CliTool::Codex,
            CliProblem::SignedOut,
            "second message",
            Some("conv-b"),
        );
        let (a_id, b_id) = (id_of(&a), id_of(&b));
        assert_ne!(a_id, b_id);
        let first = take_pending_retry(Some(&a_id));
        assert_eq!(
            first.as_ref().map(|r| r.query.as_str()),
            Some("first message")
        );
        assert_eq!(take_pending_retry(Some(&a_id)), None);
        let second = take_pending_retry(Some(&b_id));
        assert_eq!(
            second.as_ref().map(|r| r.query.as_str()),
            Some("second message")
        );
    }

    /// LAC-9837: each card carries the conversation it was refused in, so
    /// pressing A's card after B's still answers to A. A mutant that stores one
    /// shared conversation (or drops the field) fails the asserts below.
    #[test]
    fn each_card_sends_to_the_conversation_it_was_refused_in() {
        let id_of = |reply: &Reply| {
            let after = reply.display.split("retry=\"").nth(1).unwrap_or_default();
            after.split('"').next().unwrap_or_default().to_string()
        };
        let a = setup_reply(
            CliTool::Claude,
            CliProblem::SignedOut,
            "from a",
            Some("conv-a"),
        );
        let b = setup_reply(
            CliTool::Claude,
            CliProblem::SignedOut,
            "from b",
            Some("conv-b"),
        );
        let (a_id, b_id) = (id_of(&a), id_of(&b));
        let for_a = take_pending_retry(Some(&a_id));
        assert_eq!(
            for_a,
            Some(PendingRetry {
                query: "from a".to_string(),
                conversation: Some("conv-a".to_string()),
            })
        );
        let for_b = take_pending_retry(Some(&b_id));
        assert_eq!(
            for_b.and_then(|r| r.conversation).as_deref(),
            Some("conv-b")
        );
    }

    /// LAC-9849: setup finishing must not spend the message. Only
    /// `finish_retry` does, after the send is accepted.
    #[test]
    fn setup_leaves_the_message_until_the_send_is_accepted() {
        let reply = setup_reply(CliTool::Claude, CliProblem::SignedOut, "keep me", Some("c"));
        let after = reply.display.split("retry=\"").nth(1).unwrap_or_default();
        let id = after.split('"').next().unwrap_or_default().to_string();
        assert!(peek_pending_retry(Some(&id)).is_some());
        assert!(peek_pending_retry(Some(&id)).is_some());
        finish_retry(&id);
        assert_eq!(peek_pending_retry(Some(&id)), None);
    }

    #[test]
    fn the_running_turns_owner_wins_and_empty_ids_are_none() {
        let s = |v: &str| v.to_string();
        assert_eq!(choose_conversation(Some(s("a")), s("b")), Some(s("a")));
        assert_eq!(choose_conversation(None, s("b")), Some(s("b")));
        assert_eq!(choose_conversation(Some(s("")), s("b")), Some(s("b")));
        assert_eq!(choose_conversation(None, s("")), None);
        assert_eq!(choose_conversation(Some(s("")), s("")), None);
    }

    #[test]
    fn the_outcome_hands_the_conversation_to_the_button() {
        let ready = SetupOutcome::Ready {
            retry: Some("hi".to_string()),
            conversation: Some("conv-a".to_string()),
        };
        assert_eq!(
            serde_json::to_string(&ready).as_deref().ok(),
            Some(r#"{"ready":{"retry":"hi","conversation":"conv-a"}}"#)
        );
    }

    #[test]
    fn a_button_without_a_known_id_sends_nothing() {
        let _ = setup_reply(CliTool::Claude, CliProblem::SignedOut, "kept", None);
        assert_eq!(take_pending_retry(None), None);
        assert_eq!(take_pending_retry(Some("made-up-by-the-model")), None);
    }

    #[test]
    fn only_one_setup_runs_per_tool() {
        let before = SETUP_EPOCH.load(Ordering::SeqCst);
        let first = BusyGuard::acquire(CliTool::Codex);
        assert!(first.is_some());
        assert!(BusyGuard::acquire(CliTool::Codex).is_none());
        // A card that probes now reads `busy`, not the tool's stale state.
        assert!(setup_running(CliTool::Codex));
        assert!(BusyGuard::acquire(CliTool::Claude).is_some());
        drop(first);
        assert!(!setup_running(CliTool::Codex));
        assert!(SETUP_EPOCH.load(Ordering::SeqCst) > before);
        assert!(BusyGuard::acquire(CliTool::Codex).is_some());
    }

    #[test]
    fn outcomes_serialize_the_way_the_button_reads_them() {
        let ready = serde_json::to_string(&SetupOutcome::Ready {
            retry: Some("hi".to_string()),
            conversation: None,
        });
        assert_eq!(
            ready.as_deref().ok(),
            Some(r#"{"ready":{"retry":"hi","conversation":null}}"#)
        );
        for (outcome, text) in [
            (SetupOutcome::StillSignedOut, "\"still_signed_out\""),
            (SetupOutcome::InstallFailed, "\"install_failed\""),
            (SetupOutcome::Busy, "\"busy\""),
        ] {
            assert_eq!(serde_json::to_string(&outcome).as_deref().ok(), Some(text));
        }
    }

    #[test]
    fn the_step_line_counts_stderr_and_never_quotes_it() {
        let line = step_line("install_claude", Some(1), 412);
        assert_eq!(
            line,
            "[CliSetup] step=install_claude exit=1 stderr_bytes=412"
        );
        assert_eq!(
            step_line("sign_in", None, 0),
            "[CliSetup] step=sign_in exit=none stderr_bytes=0"
        );
    }

    #[test]
    fn the_claude_install_fails_when_the_download_fails() {
        assert!(CLAUDE_INSTALL_SCRIPT.starts_with("set -o pipefail;"));
        // Absolute paths: a bare `curl` or `bash` resolves through PATH, which
        // a GUI-launched app does not control.
        assert!(CLAUDE_INSTALL_SCRIPT.contains("/usr/bin/curl"));
        assert!(CLAUDE_INSTALL_SCRIPT.contains("| /bin/bash"));
        // And nothing beside them: a bare `curl` or `bash` added next to the
        // absolute ones would pass both checks above (LAC-10041).
        assert_eq!(
            CLAUDE_INSTALL_SCRIPT,
            "set -o pipefail; /usr/bin/curl -fsSL https://claude.ai/install.sh | /bin/bash"
        );
    }

    #[tokio::test]
    async fn run_to_end_reports_exit_status() {
        let ok = run_to_end("t", shell("exit 0"), Duration::from_secs(5)).await;
        let bad = run_to_end(
            "t",
            shell("echo secret-text >&2; exit 3"),
            Duration::from_secs(5),
        )
        .await;
        assert!(ok);
        assert!(!bad);
    }

    #[tokio::test]
    async fn a_backgrounded_child_holding_stderr_does_not_hold_the_step() {
        let start = std::time::Instant::now();
        let ok = run_to_end("t", shell("sleep 20 & exit 0"), Duration::from_secs(5)).await;
        assert!(ok);
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn a_timed_out_step_with_a_stderr_holder_still_returns() {
        let start = std::time::Instant::now();
        let ok = run_to_end("t", shell("sleep 20 & sleep 20"), Duration::from_secs(1)).await;
        assert!(!ok);
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_known_refusal_becomes_a_card_and_an_unknown_one_does_not() {
        let card = refusal_card("claude", "signed_out", "hello", None);
        assert!(card
            .as_ref()
            .is_some_and(|r| r.display.contains("<CliSetupButton")));
        assert!(refusal_card("codex", "missing", "hello", None).is_some());
        assert!(refusal_card("gemini", "missing", "hello", None).is_none());
        assert!(refusal_card("claude", "on_fire", "hello", None).is_none());
    }

    #[test]
    fn refusal_text_is_the_card_line_and_leaves_no_retry() {
        let before = retries_registered_here();
        let line = refusal_text("claude", "missing").expect("a line");
        assert_eq!(
            line,
            problem_line(CliTool::from_id("claude").unwrap(), CliProblem::Missing)
        );
        assert!(refusal_text("gemini", "missing").is_none());
        assert!(refusal_text("claude", "on_fire").is_none());
        assert_eq!(retries_registered_here(), before);
    }
}
