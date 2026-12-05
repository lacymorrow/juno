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

use std::process::Stdio;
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
const CLAUDE_INSTALL_SCRIPT: &str = "curl -fsSL https://claude.ai/install.sh | bash";

/// The message to send again once the tool is ready. One slot: only the
/// newest refused message is worth repeating.
static PENDING_RETRY: Mutex<Option<String>> = Mutex::new(None);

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
/// Remembers `query` so the button can send it again.
pub fn setup_reply(tool: CliTool, problem: CliProblem, query: &str) -> Reply {
    if let Ok(mut slot) = PENDING_RETRY.lock() {
        *slot = Some(query.to_string());
    }
    build_reply(tool, problem)
}

/// The reply alone, with no side effect on the retry slot.
fn build_reply(tool: CliTool, problem: CliProblem) -> Reply {
    let line = problem_line(tool, problem);
    let label = match problem {
        CliProblem::SignedOut => "Sign in",
        CliProblem::Missing => "Install",
    };
    Reply::card(
        format!(
            "{line}\n\n<CliSetupButton tool=\"{}\" problem=\"{}\" label=\"{label}\" primary />",
            tool.id(),
            problem.id()
        ),
        line,
    )
}

fn take_pending_retry() -> Option<String> {
    PENDING_RETRY.lock().ok().and_then(|mut slot| slot.take())
}

/// What happened, for the button to show.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SetupOutcome {
    /// Installed and signed in. `retry` is the message to send again.
    Ready { retry: Option<String> },
    /// The tool is installed but still not signed in (browser closed, timeout).
    StillSignedOut,
    /// The install did not finish.
    InstallFailed,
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

/// Run a command to its end, or give up and kill it.
async fn run_to_end(mut command: tokio::process::Command, limit: Duration) -> bool {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            warn!("[CliSetup] Could not start: {e}");
            return false;
        }
    };
    match tokio::time::timeout(limit, child.wait()).await {
        Ok(Ok(status)) => status.success(),
        Ok(Err(e)) => {
            warn!("[CliSetup] Wait failed: {e}");
            false
        }
        Err(_) => {
            warn!("[CliSetup] Gave up after {}s", limit.as_secs());
            let _ = child.kill().await;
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
        CliTool::Claude => run_to_end(shell(CLAUDE_INSTALL_SCRIPT), INSTALL_TIMEOUT).await,
        CliTool::Codex => {
            let script = if crate::user_env::find_on_user_path("brew").is_some() {
                "brew install --cask codex"
            } else if crate::user_env::find_on_user_path("npm").is_some() {
                "npm install -g @openai/codex"
            } else {
                warn!("[CliSetup] No Homebrew or npm to install Codex with");
                return false;
            };
            run_to_end(shell(script), INSTALL_TIMEOUT).await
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
    run_to_end(command, SIGN_IN_TIMEOUT).await
}

/// Install if needed, then sign in if needed, then say whether the tool is
/// ready. Reads state from the tool at each step.
pub async fn run_setup(tool: CliTool) -> SetupOutcome {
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
    SetupOutcome::Ready {
        retry: take_pending_retry(),
    }
}

/// Run the button's action. `tool` is `claude` or `codex`.
#[tauri::command]
pub async fn cli_setup_run(app: tauri::AppHandle, tool: String) -> Result<SetupOutcome, String> {
    let tool = CliTool::from_id(&tool).ok_or_else(|| "Unknown tool".to_string())?;
    let outcome = run_setup(tool).await;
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

#[cfg(test)]
mod tests {
    use super::*;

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
                let reply = build_reply(tool, problem);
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
    fn the_refused_message_is_kept_once_for_the_retry() {
        let _ = setup_reply(
            CliTool::Claude,
            CliProblem::SignedOut,
            "what is on my screen",
        );
        assert_eq!(
            take_pending_retry().as_deref(),
            Some("what is on my screen")
        );
        assert_eq!(take_pending_retry(), None);
    }
}
