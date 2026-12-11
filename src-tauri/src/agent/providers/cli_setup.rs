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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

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
        let flag = match tool {
            CliTool::Claude => &CLAUDE_BUSY,
            CliTool::Codex => &CODEX_BUSY,
        };
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| BusyGuard(flag))
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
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
async fn is_signed_in(tool: CliTool) -> bool {
    match tool {
        CliTool::Claude => claude_cli::refresh_sign_in().await,
        CliTool::Codex => codex_cli::cli_status().await.is_signed_in(),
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
}

/// The same checks `run_setup` makes, in the same order, without acting.
pub async fn probe_status(tool: CliTool) -> CliStatus {
    if !is_installed(tool).await {
        CliStatus::Missing
    } else if !is_signed_in(tool).await {
        CliStatus::SignedOut
    } else {
        CliStatus::Ready
    }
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
    if !is_installed(tool).await {
        info!("[CliSetup] Installing {}", tool.id());
        if !install(tool).await || !is_installed(tool).await {
            return SetupOutcome::InstallFailed;
        }
    }
    if !is_signed_in(tool).await {
        info!("[CliSetup] Signing in to {}", tool.id());
        sign_in(tool).await;
        if !is_signed_in(tool).await {
            return SetupOutcome::StillSignedOut;
        }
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

/// What the button should say for `tool`: `missing`, `signed_out` or `ready`.
#[tauri::command]
pub async fn cli_setup_status(tool: String) -> Result<CliStatus, String> {
    let tool = CliTool::from_id(&tool).ok_or_else(|| "Unknown tool".to_string())?;
    Ok(probe_status(tool).await)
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
    }

    #[tokio::test]
    async fn status_refuses_an_unknown_tool() {
        assert!(cli_setup_status("nope".to_string()).await.is_err());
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
        let first = BusyGuard::acquire(CliTool::Codex);
        assert!(first.is_some());
        assert!(BusyGuard::acquire(CliTool::Codex).is_none());
        assert!(BusyGuard::acquire(CliTool::Claude).is_some());
        drop(first);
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
