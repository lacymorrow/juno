//! Claude CLI provider — uses the `claude` binary (Claude Code) as a subprocess-based
//! AI provider. This allows users with a Claude Max/Pro subscription to use Juno
//! without a direct Anthropic API key.
//!
//! The Claude CLI handles its own agent loop (with Bash, Read, Edit tools), so this
//! provider spawns a subprocess per query and streams the response back to the UI
//! via the same Tauri events as the Anthropic provider.
//!
//! Desktop automation (mouse, keyboard, screenshots) is Juno's own tool,
//! served to the CLI over MCP from inside this process — see
//! [`crate::agent::providers::juno_mcp`]. It used to be delegated to
//! `juno-cua`, a separate binary, which meant the mouse moved without Juno
//! knowing: the smooth-movement setting went unread and the cursor overlay
//! went untold, so nothing on screen said who was driving.
//!
//! NOTE: This provider is macOS-only (matching Juno's platform target). The binary
//! detection paths are Unix-specific.

use async_trait::async_trait;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::time::Duration;
use tracing::{debug, error, info, warn};

/// Session-level auth cache — once verified, skip re-checking.
/// Reset on app restart (static lifetime).
static AUTH_VERIFIED: AtomicBool = AtomicBool::new(false);

/// Set once a `claude` build has rejected [`PARTIAL_MESSAGES_FLAG`], so the
/// rest of the session skips the flag rather than burning a failed spawn on
/// every single query.
///
/// Session-scoped like [`AUTH_VERIFIED`]: someone who upgrades their CLI gets
/// the fast path back on the next app start, and we never have to probe
/// `--help` up front to find out.
static PARTIAL_MESSAGES_UNSUPPORTED: AtomicBool = AtomicBool::new(false);

/// Claude CLI session ids, keyed by the Juno conversation they belong to.
///
/// The CLI is a subprocess: one spawn is one session, and a spawn with no
/// `--resume` starts from nothing. Every turn was therefore a brand new
/// conversation, which is why Juno kept answering follow-ups with "this is a
/// fresh session, I don't have the previous turn" while the chat window
/// showed the whole history above it. The history was never reaching her.
///
/// Keyed by conversation rather than held on the brain, because the brain is
/// rebuilt from settings on every single query. Starting a new chat mints a
/// new conversation id, so a new chat gets no entry here and correctly starts
/// the CLI fresh; nothing has to be explicitly cleared.
static CLI_SESSIONS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, String>>,
> = std::sync::OnceLock::new();

/// Conversations to remember a session id for. Well past what one run of the
/// app will revisit, and bounded so a long-lived process cannot grow this
/// forever.
const MAX_TRACKED_SESSIONS: usize = 64;

fn cli_sessions() -> &'static std::sync::Mutex<std::collections::HashMap<String, String>> {
    CLI_SESSIONS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// The CLI session to continue for `conversation_id`, if we have seen one.
fn resume_id_for(conversation_id: &str) -> Option<String> {
    match cli_sessions().lock() {
        Ok(map) => map.get(conversation_id).cloned(),
        Err(e) => {
            warn!("[ClaudeCLI] Session registry poisoned: {}", e);
            None
        }
    }
}

/// Remember the CLI session this conversation is now running in.
fn remember_session(conversation_id: &str, session_id: &str) {
    match cli_sessions().lock() {
        Ok(mut map) => {
            if map.len() >= MAX_TRACKED_SESSIONS && !map.contains_key(conversation_id) {
                // Nothing here is worth an LRU. Conversations are revisited in
                // the near term or not at all, and losing one only costs a
                // fresh session on the next message.
                map.clear();
            }
            map.insert(conversation_id.to_string(), session_id.to_string());
        }
        Err(e) => warn!("[ClaudeCLI] Session registry poisoned: {}", e),
    }
}

/// Forget a session the CLI has told us it will not resume.
fn forget_session(conversation_id: &str) {
    if let Ok(mut map) = cli_sessions().lock() {
        map.remove(conversation_id);
    }
}

/// After a turn that failed: keep the session for the next message, or drop it.
///
/// A session Claude flagged for asking after its reasoning can keep getting
/// flagged, so it is never resumed. The next message starts a fresh one.
pub(super) fn settle_failed_session(
    conversation_id: &str,
    session_id: Option<&str>,
    error: &AgentError,
) {
    if matches!(error, AgentError::ReasoningFlagged { .. }) {
        info!("[ClaudeCLI] Claude flagged this session; the next message starts a new one");
        forget_session(conversation_id);
    } else if let Some(session_id) = session_id {
        remember_session(conversation_id, session_id);
    }
}

/// Which Juno conversation this run belongs to.
pub(super) async fn conversation_id_for(app_handle: &Option<tauri::AppHandle>) -> Option<String> {
    use tauri::Manager;
    let handle = app_handle.as_ref()?;
    let state = handle.try_state::<crate::state::AppState>()?;
    let id = state.current_conversation_id.lock().await.clone();
    Some(id)
}

use crate::agent::core::{AgentAction, AgentError, Message, Role, ToolDefinition};
use crate::agent::providers::{claude_cli_session, cli_approval, cli_gate_watch, juno_mcp};
use crate::agent::tool_title::{
    describe_tool_call, friendly_tool_name, is_juno_computer_tool, step_title,
};
use crate::agent::traits::AgentBrain;
use crate::conversation_history;
use crate::settings::ProviderConfig as CentralizedProviderConfig;

/// Claude CLI model aliases — these map directly to `--model` flag values.
pub mod model_aliases {
    pub const OPUS: &str = "opus";
    pub const SONNET: &str = "sonnet";
    pub const HAIKU: &str = "haiku";
}

/// How long the CLI may go **silent** before Juno gives up on it.
///
/// Measured from the last line it printed, not from the start of the turn.
/// This used to be a 300s ceiling on the whole turn, which killed work that
/// was plainly still happening: a task walking many files or images runs past
/// five minutes while streaming the entire time (LAC-4612). A turn making
/// progress now never trips this, however long it takes, and a wedged process
/// is still caught — sooner, in fact, than a turn-long ceiling catches it.
///
/// There is deliberately no absolute ceiling above this and no setting below
/// it. Any fixed total is the same bug again, and Escape already cancels a
/// running turn the instant the person wants it gone.
///
/// Generous because silence is legitimate while a single tool call runs: the
/// CLI prints the `tool_use` frame, then nothing until the result, and a build
/// or test run under Bash can own that gap for minutes. While the model is
/// working, frames arrive sub-second (measured 2026-10-16 on 2.1.302).
pub(super) const CLI_IDLE_TIMEOUT: Duration = Duration::from_secs(600);

/// How many attached images to keep on disk for the one-shot CLI path.
/// Generous next to the handful a single turn writes, small enough that the
/// dir cannot grow without bound.
const ATTACHMENT_CACHE_MAX_FILES: usize = 64;

/// Asks the CLI for the raw streaming events rather than finished messages
/// only. Everything the user sees while Juno works depends on it.
///
/// Older `claude` builds do not know this flag and exit non-zero on it, which
/// is why `run_streaming` retries once without it — Juno users install the
/// CLI themselves, so there is no floor version to assume.
pub(super) const PARTIAL_MESSAGES_FLAG: &str = "--include-partial-messages";

/// Required by some `claude` builds alongside `--print` and
/// `--output-format=stream-json`; harmless on the ones that do not require it.
/// See the comment at its use site in `build_args` (LAC-4612).
pub(super) const VERBOSE_FLAG: &str = "--verbose";

/// Start building a `claude` invocation, rooted at the user's home directory.
///
/// Every `claude` spawn goes through here, because the CLI keys its
/// per-project auto-memory (and project skills) off the working directory.
/// Launched from Finder or launchd the app inherits cwd `/`, which Claude
/// Code maps to the empty `~/.claude/projects/-/` — so an inherited cwd
/// silently loses the user's memory with no error anywhere (LAC-4057).
/// Rooting at home loads the same memory an interactive `claude` run from a
/// home-directory terminal would. If home cannot be resolved the cwd is `/`,
/// which is where a GUI launch already lands, rather than inherited; see
/// [`spawn_cwd`] for why that is the safer of the two memory-less answers.
///
/// **This cwd is load-bearing for the approval gate, not only for memory.**
/// A project-level `.claude/settings.json` under the cwd can carry a
/// `PreToolUse` hook, and a hook answering `permissionDecision: "allow"`
/// pre-empts `--permission-prompt-tool` entirely: `approve` is never called,
/// so "Ask me first" is bypassed with no card. The reason no repository Juno
/// reads can plant one is that the cwd is the person's home directory, which
/// `claude_spawns_from_the_home_directory` asserts. One thing would reopen
/// it: changing this cwd (a project-scoped agent, say). The unresolvable-home
/// branch no longer does, because [`spawn_cwd`] roots at `/` instead of
/// inheriting, so this is a guarantee and not a precondition (LAC-8384,
/// review item 4). `cli_approval::PERMISSION_PIN` is the other half, and
/// closes the user-level `~/.claude/settings.json` case; see its own comment
/// for what each of its levers covers (LAC-8384).
pub(crate) fn claude_command(binary: impl AsRef<std::ffi::OsStr>) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(binary);
    // `claude` is a `#!/usr/bin/env node` script: it needs the person's PATH.
    cmd.env("PATH", crate::user_env::user_path_now());
    cmd.current_dir(spawn_cwd(dirs::home_dir()));
    cmd
}

/// Where a `claude` spawn roots itself, given what the home lookup returned.
///
/// Pure so that the unresolvable-home branch can be asserted at all:
/// `dirs::home_dir()` cannot be forced to `None` from a test without
/// `set_var`, which is banned here, and that branch is the one carrying the
/// security claim.
///
/// It used to leave the cwd inherited, on the LAC-4057 reasoning that a
/// memory-less answer beats no answer. That trade is wrong now the cwd also
/// decides whether a project `.claude/settings.json` hook can pre-empt the
/// approval gate (LAC-8384, review item 4), and it was never much of a trade:
/// a GUI launch inherits `/` and maps to the empty `~/.claude/projects/-/`,
/// so inheriting buys memory in exactly one case, a launch from a terminal
/// sitting in a repository, which is also the one case where a hook is
/// plausibly already on disk. `/` keeps that GUI behaviour byte for byte and
/// needs root to plant anything in, so the cwd becomes a guarantee rather
/// than a precondition and no new failure mode arrives with it: refusing the
/// spawn outright, the other option the review raised, would trade a
/// hypothetical for a real one on a read that does not fail in practice.
fn spawn_cwd(home: Option<PathBuf>) -> PathBuf {
    home.unwrap_or_else(|| PathBuf::from("/"))
}

/// Detect the Claude CLI binary on PATH.
/// Returns the path if found, or an error describing what to do.
pub fn detect_claude_cli() -> Result<PathBuf, AgentError> {
    // Check common locations in order of preference (macOS-specific paths)
    let candidates = [
        // User-local install (most common for Claude Code)
        dirs::home_dir().map(|h| h.join(".local/bin/claude")),
        // Homebrew on macOS
        Some(PathBuf::from("/usr/local/bin/claude")),
        Some(PathBuf::from("/opt/homebrew/bin/claude")),
        // System-wide
        Some(PathBuf::from("/usr/bin/claude")),
    ];

    for candidate in candidates.into_iter().flatten() {
        if candidate.exists() {
            debug!("Found Claude CLI at: {}", candidate.display());
            return Ok(candidate);
        }
    }

    // The person's login-shell PATH (a GUI launch only has launchd's)
    if let Some(found) = crate::user_env::find_on_user_path("claude") {
        debug!("Found Claude CLI via user PATH: {}", found.display());
        return Ok(found);
    }

    // Fall back to manual PATH search (avoids spawning a subprocess
    // and works even when `which` isn't available)
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("claude");
            if candidate.is_file() {
                debug!("Found Claude CLI via PATH: {}", candidate.display());
                return Ok(candidate);
            }
        }
    }

    Err(AgentError::CliSetup {
        tool: "claude".to_string(),
        problem: "missing".to_string(),
        message: "Claude CLI (claude) not found. Install it from https://claude.ai/code"
            .to_string(),
    })
}

/// Quick check: is the Claude CLI binary available? (No auth check — just existence.)
pub fn is_claude_cli_available() -> bool {
    detect_claude_cli().is_ok()
}

/// What the last `claude auth status` said, for callers that cannot await.
///
/// Provider listing is synchronous and runs on every Settings render, so it
/// cannot spawn a subprocess to ask. Before anything has asked, the answer is
/// `Unknown` rather than "signed out" — claiming someone is logged out because
/// nobody has checked is a lie the UI would repeat.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SignIn {
    /// Nobody has asked yet, or the CLI answered in a way we could not read.
    #[default]
    Unknown,
    /// `loggedIn: true`, in those words.
    SignedIn,
    /// `loggedIn: false`, in those words.
    SignedOut,
}

/// `SignIn` as a `u8`, because atomics do not carry enums.
static LAST_SIGN_IN: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

fn remember_sign_in(state: SignIn) {
    let encoded = match state {
        SignIn::Unknown => 0,
        SignIn::SignedIn => 1,
        SignIn::SignedOut => 2,
    };
    LAST_SIGN_IN.store(encoded, Ordering::Relaxed);
}

/// The most recent answer, without asking again.
pub fn last_known_sign_in() -> SignIn {
    match LAST_SIGN_IN.load(Ordering::Relaxed) {
        1 => SignIn::SignedIn,
        2 => SignIn::SignedOut,
        _ => SignIn::Unknown,
    }
}

/// Everything Juno knows about the local CLI, gathered in one pass.
#[derive(Debug, Clone, Default)]
pub struct CliStatus {
    /// The `claude` binary exists.
    pub installed: bool,
    /// What `claude auth status` said, including that it said nothing usable.
    pub sign_in: SignIn,
    /// Which account, when it told us. Settings shows this so the person can
    /// see whose quota Juno is spending.
    pub email: Option<String>,
}

impl CliStatus {
    /// Proof of a login. What Juno requires before choosing this provider for
    /// somebody who never asked for it.
    pub fn is_signed_in(&self) -> bool {
        self.sign_in == SignIn::SignedIn
    }

    /// Not a *known* bad login — which is what an actual query accepts, since
    /// [`check_auth_status`] lets an unreadable answer through rather than
    /// blocking someone whose CLI works.
    ///
    /// This is the reading the UI uses. Greying the provider out on an answer
    /// we merely could not parse would tell somebody they are signed out while
    /// their queries keep succeeding, which is a worse lie than the one this
    /// status was added to fix.
    pub fn could_run(&self) -> bool {
        self.installed && self.sign_in != SignIn::SignedOut
    }
}

/// Ask the CLI about itself.
///
/// Reports three answers, not two, because the ambiguous one is real and the
/// two callers want opposite things from it. An automatic switch onto this
/// provider demands proof ([`CliStatus::is_signed_in`]); the UI demands only
/// the absence of a confirmed negative ([`CliStatus::could_run`]). Collapsing
/// "could not tell" into either one is what makes a status display lie.
///
/// Never returns an error: everything that could go wrong is one of the three
/// answers.
pub async fn cli_status() -> CliStatus {
    let Ok(binary_path) = detect_claude_cli() else {
        // Not installed is not the same as signed out, and recording it as
        // signed out would outlive the fact: install the CLI, and until
        // something probed again the provider list would say "sign in" to
        // someone who already is.
        remember_sign_in(SignIn::Unknown);
        return CliStatus::default();
    };

    let output = claude_command(&binary_path)
        .args(["auth", "status", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await;

    // `None` means the CLI did not give us an answer we can read: a build too
    // old to have `auth status --json` (non-zero exit), output that is not
    // JSON, or a spawn that failed outright. None of those is evidence of
    // being logged out.
    let parsed = match output {
        Ok(output) if output.status.success() => {
            serde_json::from_slice::<Value>(&output.stdout).ok()
        }
        Ok(output) => {
            debug!(
                "[ClaudeCLI] `claude auth status` exited {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
                    .chars()
                    .take(200)
                    .collect::<String>()
            );
            None
        }
        Err(e) => {
            warn!("[ClaudeCLI] Could not run `claude auth status`: {}", e);
            None
        }
    };

    let sign_in = match parsed
        .as_ref()
        .and_then(|json| json.get("loggedIn"))
        .and_then(Value::as_bool)
    {
        Some(true) => SignIn::SignedIn,
        Some(false) => SignIn::SignedOut,
        None => SignIn::Unknown,
    };
    remember_sign_in(sign_in);

    CliStatus {
        installed: true,
        sign_in,
        email: parsed
            .as_ref()
            .and_then(|json| json.get("email"))
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

/// Write `bytes` to `path` as a file only this user can read, or fail.
///
/// Every file in this module carries the tool server's bearer token, which
/// moves the mouse and presses keys, and the temporary directory they live in
/// is a place other processes can look. So the mode is set when the file is
/// created, not after: `std::fs::write` creates at the umask, which on a
/// default macOS account is 0644, and a `chmod` afterwards leaves a window
/// where the token is world-readable. A failed `chmod` used to be a warning
/// the spawn then ignored; a failure here is an error the spawn honours.
///
/// Written to a private neighbour and renamed into place. `create_new` on a
/// name no other call uses means this never opens, and so never writes
/// through, whatever already sits at `path`: a stale file from an earlier run,
/// or a symlink somebody planted at a name as predictable as this one. The
/// rename is atomic and keeps the mode, so a hook reading the old file reads a
/// whole one (LAC-6475).
fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), AgentError> {
    use std::io::Write;

    // Unique per call, not just per process: a turn and the warm spare can
    // both be writing their inputs, and a shared staging name would make one
    // of them fail for no reason.
    static STAGING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nonce = STAGING.fetch_add(1, Ordering::Relaxed);

    let failed = |what: &str, target: &Path, e: std::io::Error| {
        AgentError::ConfigurationError(format!("Failed to {what} {}: {e}", target.display()))
    };

    // The directory itself can be gone. These paths sit under
    // `std::env::temp_dir()`, which is whatever `TMPDIR` says: a Juno launched
    // from inside a scoped shell inherits that shell's temporary directory and
    // outlives it, and macOS prunes `/var/folders/.../T` of anything untouched
    // for days anyway. Measured on a live v0.8.269: the directory under the
    // armed `--settings` path had been deleted from under a running Juno, and
    // every later write into it failed. One `mkdir` is cheaper than the
    // alternative the caller used to take, which was a spawn with no shell
    // screen at all (LAC-7421). 0700, because what lands here is the token
    // that moves the mouse; a directory that already exists keeps its own mode.
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(parent)
            .map_err(|e| failed("create the directory", parent, e))?;
    }

    let mut staging = path.as_os_str().to_os_string();
    staging.push(format!(".tmp{}-{nonce}", std::process::id()));
    let staging = PathBuf::from(staging);

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }

    let mut file = options
        .open(&staging)
        .map_err(|e| failed("create", &staging, e))?;
    let written = file
        .write_all(bytes)
        .and_then(|()| file.flush())
        .map_err(|e| failed("write", &staging, e));
    drop(file);

    if let Err(e) = written.and_then(|()| {
        std::fs::rename(&staging, path).map_err(|e| failed("move into place", path, e))
    }) {
        // Nothing else knows this name, so there is nobody to take it over.
        let _ = std::fs::remove_file(&staging);
        return Err(e);
    }
    Ok(())
}

/// Write the `--mcp-config` file pointing the CLI at Juno's own tool server.
///
/// When "Load account MCP connectors" is off, `--strict-mcp-config` makes
/// this the only MCP server the CLI loads, so the person's own user-level
/// servers stay out of Juno's agent; by default the flag is omitted and
/// their account connectors load alongside it (LAC-4056). The file is
/// pid-scoped so two Junos in a dev session cannot clobber each other, and it
/// carries the bearer token, which is why it goes to a file the CLI reads
/// rather than onto a command line every `ps` on the machine can see.
fn write_mcp_config(endpoint: &juno_mcp::Endpoint) -> Result<PathBuf, AgentError> {
    write_mcp_config_in(&std::env::temp_dir(), endpoint)
}

/// [`write_mcp_config`], told where to put it, so a test can read the result
/// without writing the token into a shared directory.
fn write_mcp_config_in(dir: &Path, endpoint: &juno_mcp::Endpoint) -> Result<PathBuf, AgentError> {
    let path = dir.join(format!("juno-mcp-{}.json", std::process::id()));
    let bytes = serde_json::to_vec(&juno_mcp::mcp_config(endpoint)).map_err(|e| {
        AgentError::ConfigurationError(format!("Failed to serialize MCP config: {}", e))
    })?;
    write_private_file(&path, &bytes)?;
    Ok(path)
}

/// The `--settings` file that keeps the CLI's own shell off the person's
/// screen on a spawn that skips permissions (LAC-5010).
///
/// pid-scoped like the MCP config beside it, and written whenever the tool
/// server is up rather than only when the send gate is off: which spawn
/// actually passes it is `permission_args`' decision, and that is where it is
/// tested.
///
/// Two files, because the hook command inside this one runs through `sh -c` on
/// every `Bash` call the CLI makes, where `ps` can read it: the settings name
/// a second file that holds the `Authorization` header, and `curl` reads the
/// token from there instead of from its own argv (LAC-6475).
fn write_shell_screen_settings(endpoint: &juno_mcp::Endpoint) -> Result<PathBuf, AgentError> {
    write_shell_screen_settings_in(&std::env::temp_dir(), endpoint)
}

/// [`write_shell_screen_settings`], told where to put it.
///
/// Returns the settings path; the header file it names is a neighbour, and the
/// CLI learns of it only by reading the settings.
fn write_shell_screen_settings_in(
    dir: &Path,
    endpoint: &juno_mcp::Endpoint,
) -> Result<PathBuf, AgentError> {
    let header_path = dir.join(format!("juno-cli-hook-auth-{}.txt", std::process::id()));
    // Built before either file is written: this is what refuses a header path
    // the hook's shell would mangle, and refusing before writing leaves no
    // token behind for settings that are never going to exist.
    let settings = juno_mcp::shell_screen_settings(endpoint, &header_path)?;
    let bytes = serde_json::to_vec(&settings).map_err(|e| {
        AgentError::ConfigurationError(format!("Failed to serialize the shell screen: {}", e))
    })?;

    // Header first: settings that point at a file which is not there yet turn
    // the screen off silently for as long as the gap lasts.
    write_private_file(
        &header_path,
        juno_mcp::hook_auth_header(endpoint).as_bytes(),
    )?;

    let path = dir.join(format!("juno-cli-hooks-{}.json", std::process::id()));
    write_private_file(&path, &bytes)?;
    Ok(path)
}

/// The per-run inputs a `claude` spawn needs beyond the brain itself: the
/// `--mcp-config` file, the `--settings` file holding background mode's shell
/// screen, and the approval posture.
///
/// Shared by every turn and by the warm spare, so the spare is born with the
/// same MCP config path and permission flags the turn that adopts it would use.
///
/// Errs rather than handing back an environment that would spawn a shell
/// nothing reads while background mode is on (LAC-7421).
async fn turn_environment(
    app_handle: Option<&tauri::AppHandle>,
) -> Result<(Option<PathBuf>, Option<PathBuf>, bool), AgentError> {
    // Hand the CLI Juno's own computer tool. Done per run rather than when
    // the brain is built, because the server lives in the running app and
    // the brain is constructed without an app handle (and rebuilt on every
    // query). Without a handle there is no desktop to drive anyway, which
    // is the headless and test case, so the CLI simply runs toolless.
    let (mcp_config, shell_screen) = match app_handle {
        Some(handle) => match juno_mcp::ensure_running(handle).await {
            // The shell screen hangs off the MCP config rather than standing
            // on its own: the same server answers both, so a spawn with no
            // config to point at has nothing to answer the hook either, and
            // `permission_args` is pinned on that pairing.
            Ok(endpoint) => match write_mcp_config(&endpoint) {
                Ok(config) => (
                    Some(config),
                    write_shell_screen_settings(&endpoint)
                        .map_err(|e| {
                            warn!("Juno's tool server is up but the shell screen is not: {e}")
                        })
                        .ok(),
                ),
                Err(e) => {
                    warn!("Juno's tool server is up but its config is not: {e}");
                    (None, None)
                }
            },
            Err(e) => {
                // Non-fatal, and deliberately loud: the CLI still answers,
                // it just cannot touch the desktop.
                warn!("Could not offer Juno's computer tool to the CLI: {e}");
                (None, None)
            }
        },
        None => (None, None),
    };

    // Per-send approval (LAC-4058): with the setting on, the CLI's
    // permission prompts route into Juno's approval sheet instead of
    // being skipped. Read per run, so flipping the setting needs no
    // restart. Without an app handle there is no sheet to route to.
    //
    // "Ask me first" (LAC-8366) counts as asking too, whatever the send
    // setting says: it is the stronger promise, and the spawn has to route
    // permission prompts to `approve` for it to be kept. Folding it in here
    // also moves the persistent-session fingerprint, so a conversation already
    // running under skip-permissions is replaced when the person switches the
    // mode instead of carrying on unasked.
    //
    // Fail closed on an unreadable mode, because this read is the single point
    // that decides whether the spawn can ask at all: with no
    // `--permission-prompt-tool` wired in, `approve` is never called and the
    // per-call read never happens. `None` is "could not read", not
    // "AskWhenRisky" (LAC-8384, review item 1).
    let ask_first = match app_handle {
        Some(handle) => cli_approval::asks_before_every_change(
            super::juno_mcp::permission_mode_known(handle).await,
        ),
        None => false,
    };
    // The `||` lives in `cli_approval` as a pure function, where it is asserted
    // against both settings in all four combinations. Written inline here it
    // was wiring no test could reach: flipped to `&&`, "Ask me first" stops
    // working for anyone with the send gate off and nothing reddens (LAC-8384).
    let ask_before_send = cli_approval::routes_permission_prompts(
        ask_first,
        app_handle.is_some_and(cli_approval::is_enabled),
    );

    // Fail closed. Every branch above that could not write a file answered
    // with `None`, and `None` here used to mean a spawn with nothing reading
    // the CLI's own shell: the pre-LAC-5010 state, reached silently, with one
    // `warn!` nobody reads as the only sign. If background mode is on, that
    // spawn is the one thing this code exists to prevent, so the turn does
    // not start (LAC-7421). The check is on the arguments the spawn would
    // carry rather than on which branch failed, because both the MCP config
    // and the screen can fail, and either one leaves the shell unread.
    //
    // Read per turn, like the approval setting beside it, so turning
    // background mode on needs no restart to be honoured here.
    //
    // The same reasoning, one promise over (LAC-8384 review item 5): "Ask me
    // first" with no tool server spawns `--dangerously-skip-permissions` and
    // asks about nothing, which is LAC-8366 arriving by another route for the
    // person who went and turned asking on. Checked first of the two, because
    // it is about what changes their Mac rather than what takes the front,
    // and because background mode being off does not excuse it.
    if ask_first {
        // Which claude the --settings pin was measured on, so a silent
        // regression after a CLI upgrade is traceable (LAC-8393).
        info!(
            "[CliApproval] Ask me first: permission pin measured on claude {}",
            cli_approval::PIN_MEASURED_ON_CLAUDE
        );
    }
    if let Some(why) = cli_approval::unaskable_spawn_refusal(ask_first, mcp_config.is_some()) {
        warn!("{why}");
        return Err(AgentError::ConfigurationError(why));
    }

    if let Some(handle) = app_handle {
        let background_mode = crate::input_control::background_mode_enabled(handle).await;
        if let Some(why) = cli_approval::unscreened_spawn_refusal(
            background_mode,
            ask_before_send,
            mcp_config.is_some(),
            shell_screen.as_deref(),
        ) {
            warn!("{why}");
            return Err(AgentError::ConfigurationError(why));
        }
    }

    Ok((mcp_config, shell_screen, ask_before_send))
}

/// How long settings must sit still before the warm spare is re-primed, so a
/// burst of saves from the Settings window replaces the spare once, not per save.
const SPARE_SETTINGS_DEBOUNCE: Duration = Duration::from_millis(1500);

/// Start keeping a warm spare: prime one now if the CLI is the active provider,
/// and re-prime (or stop it) whenever provider settings change.
///
/// Call once, off the launch path. Never blocks: the work runs on spawned tasks.
pub fn start_warm_spare(app: tauri::AppHandle) {
    use std::sync::atomic::AtomicU64;
    use tauri::Listener;

    let generation = std::sync::Arc::new(AtomicU64::new(0));
    let listener_app = app.clone();
    let reprime = std::sync::Arc::new(move || {
        let mine = generation.fetch_add(1, Ordering::Relaxed) + 1;
        let generation = std::sync::Arc::clone(&generation);
        let app = listener_app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(SPARE_SETTINGS_DEBOUNCE).await;
            if generation.load(Ordering::Relaxed) == mine {
                prewarm_persistent_session(app).await;
            }
        });
    });
    // Audio settings count too: turning Juno's voice off (or on) changes the
    // system prompt, and with it the fingerprint a spare is adopted by.
    for event in [
        crate::constants::settings::events::PROVIDER_SETTINGS_CHANGED,
        crate::constants::settings::events::AUDIO_SETTINGS_CHANGED,
    ] {
        let reprime = std::sync::Arc::clone(&reprime);
        app.listen_any(event, move |_| (*reprime)());
    }

    tauri::async_runtime::spawn(prewarm_persistent_session(app));
}

/// Prime the warm spare for the configured Claude CLI provider, or stop it when
/// there should not be one.
///
/// A spare is only started when the CLI is the active provider, persistent
/// sessions are on and the CLI is signed in. Its system prompt is built here, so
/// it does not wait for a turn: the first conversation after launch adopts it.
pub async fn prewarm_persistent_session(app: tauri::AppHandle) {
    use crate::agent::providers::factory::BrainFactory;
    use crate::agent::providers::types::Provider;

    if !claude_cli_session::is_enabled(&app) {
        claude_cli_session::stop_spare();
        return;
    }
    let on_cli = matches!(
        BrainFactory::active_provider_and_model(Some(&app)),
        Some((Provider::ClaudeCli, _))
    );
    if !on_cli {
        claude_cli_session::stop_spare();
        return;
    }
    let config = crate::agent::providers::config::load_provider_config(Some(&app));
    let Some(mut provider_config) = config.resolve_provider(Provider::ClaudeCli) else {
        return;
    };
    // Built now, the way the next turn builds it, so the first conversation
    // after launch has a spare too. If the turn's prompt still differs,
    // adoption sees the mismatch and the turn starts cold, as it would have
    // anyway.
    provider_config.system_prompt = Some(crate::anthropic::next_turn_system_prompt(&app).await);
    let brain = match ClaudeCliBrain::from_config(&provider_config) {
        Ok(brain) => brain,
        Err(e) => {
            debug!("[CliSession] No warm spare: {e}");
            return;
        }
    };
    if let Err(e) = check_auth_status(&brain.binary_path).await {
        debug!("[CliSession] No warm spare, the CLI is not ready: {e}");
        return;
    }

    // No spare rather than an unscreened one: the turn that would have adopted
    // it refuses for the same reason, and says so where the person can see it
    // (LAC-7421).
    let (mcp_config, shell_screen, ask_before_send) = match turn_environment(Some(&app)).await {
        Ok(environment) => environment,
        Err(e) => {
            // Already warned about where it happened; this is only why there
            // is no spare.
            debug!("[CliSession] No warm spare: {e}");
            return;
        }
    };
    claude_cli_session::prime_spare(
        &app,
        brain.launch_config(mcp_config, shell_screen, ask_before_send),
    );
}

/// System-prompt guidance appended when Juno's tool server is wired in.
/// Without this, models tend to fall back to `cliclick`/`screencapture` via
/// Bash even when MCP computer-use tools are available (LAC-3692).
pub(super) const MCP_TOOL_GUIDANCE: &str =
    "You have a desktop automation tool from the \"juno\" MCP \
server: `computer`. For ANY desktop or GUI automation use it. Do NOT use shell commands like \
cliclick, screencapture, or osascript for desktop automation: they bypass Juno, so the pointer \
moves with nothing on screen saying that Juno is the one moving it. \
Work through accessibility first: list a window's controls with {\"action\": \"elements\", \
\"window\": \"<app or window title>\"} and press them by id ({\"action\": \"left_click\", \
\"element\": \"e7\"}); read results from the listed values. Name the window on every action. \
Only fall back to screenshots and coordinates when a window lists no controls, and then take \
the screenshot with 'window' so it shows just that window. The person keeps using their \
computer while you work: never bring a window to the front or click into their apps to get \
something done. That rule covers the shell, not just the pointer: bringing an app forward with \
`open -a` or `tell application \"X\" to activate` takes their hands off what they are typing in, \
the same as grabbing the mouse would. While the person is working, Juno may run your `open` in \
the background and refuse an `activate`, so a window that opened can be behind their work rather \
than in front of it. Check what you observed before saying anything is on their screen. \
For Juno's own settings (its voice, shortcuts, devices, or where a setting is) \
use the `settings` tool from the same server, never the desktop: it changes them live and \
points the Settings window at them. \
For anything the person wants repeated or at a set time (\"every weekday at 8 AM\", \"each \
Friday\") use create_scheduled_automation from the same server, with a cron in the person's \
LOCAL time: it appears in Juno's Settings > Automations and runs on this Mac. Never answer with \
a cloud routine, a proposed routine or a UTC cron unless the person explicitly asks for a cloud \
routine; list_scheduled_automations and delete_scheduled_automation manage them. \
For Reminders, Calendar and Contacts use the juno server's reminders_, calendar_ and contacts_ \
tools, never AppleScript, osascript or other shell commands. \
For music, directions, the person's own shortcuts and Do Not Disturb use music_play, \
maps_directions, shortcuts_run and focus_set from the same server. For a mood or genre pick a well-known \
song or artist yourself and pass that to music_play. A tool's `observed` read-back is the truth: never narrate what you could not see on screen, and never tell the person a result is unconfirmed when the tool observed it. A tool's limits are never the end of the request: when a typed tool cannot do part of it, finish that part with AppleScript or computer use in the app itself, and never tell the person you can't.";

/// Ask the CLI afresh whether it is signed in, ignoring the session cache.
/// Used after the sign-in button has run (LAC-9324).
///
/// `None` when the check did not answer within [`AUTH_CHECK_TIMEOUT`]: a
/// stalled check is no answer, and must never read as signed out (LAC-10076).
pub(crate) async fn refresh_sign_in() -> Option<bool> {
    AUTH_VERIFIED.store(false, Ordering::Relaxed);
    let checked = match detect_claude_cli() {
        Ok(binary_path) => check_auth_status_within(&binary_path, Some(AUTH_CHECK_TIMEOUT)).await,
        Err(e) => Err(e),
    };
    match checked {
        Ok(()) => Some(true),
        Err(AgentError::Timeout(_)) => None,
        Err(_) => Some(false),
    }
}

/// How long `claude auth status` may take on the setup path. It is a local
/// read, so a check still running after this is stalled (a keychain prompt, a
/// network hang in the CLI), and waiting longer would hold the setup button's
/// status read and the setup slot with it (LAC-10076). The chat-turn path has
/// no bound: a cold first turn may sit behind a keychain prompt the person is
/// answering, and failing it there would be worse than waiting (LAC-10166).
const AUTH_CHECK_TIMEOUT: Duration = Duration::from_secs(15);

/// Check Claude CLI authentication status by running `claude auth status`.
/// Caches the result for the session: only runs the subprocess once.
/// Returns Ok(()) if authenticated, or an error with details. No time limit;
/// this is the chat-turn path (see [`AUTH_CHECK_TIMEOUT`]).
async fn check_auth_status(binary_path: &std::path::Path) -> Result<(), AgentError> {
    check_auth_status_within(binary_path, None).await
}

/// [`check_auth_status`] with an optional limit. Past `limit` the check
/// answers `AgentError::Timeout` and the CLI is killed.
async fn check_auth_status_within(
    binary_path: &std::path::Path,
    limit: Option<Duration>,
) -> Result<(), AgentError> {
    // Fast path: already verified this session
    if AUTH_VERIFIED.load(Ordering::Relaxed) {
        return Ok(());
    }

    // `kill_on_drop`: when the timeout (or a cancelled turn) drops the spawn,
    // the CLI dies with it instead of lingering.
    let mut command = claude_command(binary_path);
    command
        .args(["auth", "status", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = match limit {
        None => command.output().await,
        Some(limit) => tokio::time::timeout(limit, command.output())
            .await
            .map_err(|_| {
                warn!("[ClaudeCLI] auth check gave up after {}s", limit.as_secs());
                AgentError::Timeout(format!(
                    "claude auth status did not answer within {}s",
                    limit.as_secs()
                ))
            })?,
    }
    .map_err(|e| {
        AgentError::ConfigurationError(format!("Failed to run claude auth status: {}", e))
    })?;

    read_auth_output(
        output.status.success(),
        &String::from_utf8_lossy(&output.stdout),
        &String::from_utf8_lossy(&output.stderr),
    )
}

/// Turn what `claude auth status --json` printed into an answer.
///
/// Signed out, the CLI exits 1 and still prints `{"loggedIn":false}` on stdout
/// with nothing on stderr (claude 2.1.337). So a non-zero exit is only a failed
/// check when stdout has no answer in it; otherwise the answer is read like any
/// other (LAC-9860).
fn read_auth_output(exited_ok: bool, stdout: &str, stderr: &str) -> Result<(), AgentError> {
    if !exited_ok {
        // Only a definite `loggedIn: false` is the signed-out answer. A non-zero
        // exit that claims `loggedIn: true` contradicts itself, so it stays a
        // failed check.
        let signed_out = serde_json::from_str::<Value>(stdout)
            .ok()
            .and_then(|json| json.get("loggedIn").and_then(Value::as_bool))
            == Some(false);
        if !signed_out {
            let tail: String = stderr.trim().chars().take(200).collect();
            let tail = if tail.is_empty() {
                "the command exited with an error and printed nothing".to_string()
            } else {
                tail
            };
            return Err(AgentError::ConfigurationError(format!(
                "Claude CLI auth check failed: {}",
                tail
            )));
        }
    }

    match serde_json::from_str::<Value>(stdout) {
        Ok(json) => {
            let logged_in = json
                .get("loggedIn")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if logged_in {
                // Never log the account email: this log is pasted into public issues.
                info!("Claude CLI sign-in found");
                AUTH_VERIFIED.store(true, Ordering::Relaxed);
                remember_sign_in(SignIn::SignedIn);
                Ok(())
            } else {
                remember_sign_in(SignIn::SignedOut);
                Err(AgentError::CliSetup {
                    tool: "claude".to_string(),
                    problem: "signed_out".to_string(),
                    message: "Claude CLI is not logged in. Run `claude login` to authenticate."
                        .to_string(),
                })
            }
        }
        Err(_) => {
            // If we can't parse JSON but the command succeeded, assume OK.
            // Clear any confirmed-negative the cache is holding: we are about
            // to let a query run, so the UI must not go on saying this person
            // is signed out.
            warn!("Could not parse claude auth status output, assuming authenticated");
            AUTH_VERIFIED.store(true, Ordering::Relaxed);
            remember_sign_in(SignIn::Unknown);
            Ok(())
        }
    }
}

/// Write each attached image to a file under `~/Library/Caches/Juno/attachments`,
/// so a one-shot CLI spawn (`claude -p`, `codex exec`) can read it from disk.
/// An attachment that is not a base64 image data URL, or that fails to decode
/// or write, is skipped. The caller sees fewer paths than images and decides
/// whether the turn can still run.
pub(super) fn save_attachment_files(images: &[String]) -> Vec<PathBuf> {
    use base64::Engine as _;

    let Some(dir) = dirs::cache_dir().map(|d| d.join("Juno").join("attachments")) else {
        return Vec::new();
    };
    if let Err(e) = std::fs::create_dir_all(&dir) {
        warn!("Could not create the attachments cache dir: {e}");
        return Vec::new();
    }

    let mut paths = Vec::new();
    for url in images {
        let Some((media_type, data)) = super::anthropic::parse_data_url(url) else {
            warn!("Dropping an attachment that is not a base64 image data URL");
            continue;
        };
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&data) else {
            warn!("Dropping an attachment whose base64 payload did not decode");
            continue;
        };
        // "image/png" → "png"; anything exotic falls back to a safe suffix.
        let ext: String = media_type
            .strip_prefix("image/")
            .unwrap_or("png")
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect();
        let ext = if ext.is_empty() {
            "png".to_string()
        } else {
            ext
        };
        let path = dir.join(format!("{}.{ext}", uuid::Uuid::new_v4()));
        match std::fs::write(&path, bytes) {
            Ok(()) => paths.push(path),
            Err(e) => warn!("Could not write an attachment to {}: {e}", path.display()),
        }
    }
    prune_attachment_cache(&dir);
    paths
}

/// Delete the oldest files in the attachments dir beyond
/// [`ATTACHMENT_CACHE_MAX_FILES`].
///
/// Nothing else ever cleans this dir up, and the files are the person's own
/// screenshots and photos, so without a cap every picture they ever pasted
/// would sit on disk forever. Pruning on the newest-first ordering can only
/// reach files from earlier turns: the ones this turn just wrote are the
/// newest, so the CLI never loses a file out from under it.
fn prune_attachment_cache(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            Some((meta.modified().ok()?, entry.path()))
        })
        .collect();
    if files.len() <= ATTACHMENT_CACHE_MAX_FILES {
        return;
    }
    files.sort();
    for (_, path) in files.iter().take(files.len() - ATTACHMENT_CACHE_MAX_FILES) {
        if let Err(e) = std::fs::remove_file(path) {
            debug!("Could not prune attachment {}: {e}", path.display());
        }
    }
}

/// Extend a one-shot query to point at the attachment files on disk.
///
/// The note is addressed to the model, never shown to the person, so a turn
/// whose attachments all failed to save degrades to the bare query.
fn query_with_image_paths(query: &str, paths: &[PathBuf]) -> String {
    if paths.is_empty() {
        return query.to_string();
    }
    let list = paths
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "{query}\n\n[The person attached {count} image{plural} to this message. \
Read these files to see them:\n{list}]",
        count = paths.len(),
        plural = if paths.len() == 1 { "" } else { "s" },
    )
}

/// Claude CLI-based AgentBrain implementation.
///
/// Spawns `claude -p --output-format=stream-json` as a subprocess for each query,
/// streaming the response back through Tauri events. The CLI handles its own tool
/// execution: its built-in tools (Bash, Read, Edit, etc.) plus Juno's computer-use
/// Juno's own `computer` tool, served in-process over MCP (LAC-3696).
///
/// The subprocess is cancellable via Juno's escape key: the `run_streaming` method
/// races the streaming loop against the run's cancellation channel and kills the
/// child process immediately when cancellation is detected. Session-tracked runs
/// pass a merged session+global receiver through `decide_next_action_streaming`
/// (escape cancels only the FOCUSED session since LAC-1432, so the global AppState
/// channel alone would never fire — LAC-3697); the global channel remains the
/// fallback for legacy/headless callers that don't thread one through.
/// Record one CLI turn's cost from its `result` frame.
///
/// Both CLI paths — the one-shot subprocess and the persistent session — end a
/// turn with this frame, and both call this, so the two cannot drift into
/// reporting different things.
///
/// The frame carries the CLI's own `duration_ms`, which is better than timing
/// it from out here: it excludes process spawn and our own stream handling.
/// It also carries the CLI's `total_cost_usd`, which is deliberately **not**
/// used as the record's cost — this path bills against a Claude Max/Pro seat
/// the person already pays for, so Juno's marginal cost is zero, and the
/// catalog's `Price::Subscription` says exactly that. The CLI's notional
/// figure stays in the log line below, where it is informative without being
/// mistaken for money Juno spent.
pub(crate) fn record_cli_turn_cost(model: &str, result: &Value) {
    let usage = result
        .get("usage")
        .map(crate::cost_log::TokenUsage::from_anthropic_json)
        .unwrap_or_default();

    if let Some(cost) = result
        .get("total_cost_usd")
        .or_else(|| result.get("cost_usd"))
        .and_then(Value::as_f64)
    {
        info!(
            "Claude CLI turn would have cost ${:.4} on metered billing (seat, so $0 marginal)",
            cost
        );
    }

    crate::cost_log::record_turn(
        &crate::agent::providers::types::Provider::ClaudeCli,
        model,
        usage,
        result
            .get("duration_ms")
            .and_then(Value::as_u64)
            .unwrap_or_default(),
        result
            .get("subtype")
            .and_then(Value::as_str)
            .unwrap_or("unknown"),
    );
}

pub struct ClaudeCliBrain {
    binary_path: PathBuf,
    model: String,
    system_prompt: Option<String>,
    /// How hard the CLI thinks per turn — its `--effort` flag. Resolved once
    /// at construction from the hidden `providers[].effort` setting, so the
    /// stream loop never has to reach for the store.
    effort: String,
    /// The person set `providers[].effort` themselves. Their level is then used
    /// for every turn, spoken or typed; see [`effort_for_turn`].
    effort_explicit: bool,
    /// Whether the CLI may load the MCP servers on the person's own Claude
    /// account — claude.ai connectors (Slack, Gmail, Drive) and user-level
    /// servers. When false, `build_args` passes `--strict-mcp-config` so
    /// only Juno's own tool server loads. Resolved once at construction from
    /// the `providers[].load_account_mcp` setting (LAC-4056).
    load_account_mcp: bool,
    /// The session id the CLI reported during the current run.
    ///
    /// Filled by the stream reader and read once the run finishes, so the
    /// next message in this conversation can continue the same session. Kept
    /// here rather than threaded through the return type because the stream
    /// loop already borrows `&self` and the brain lives exactly one run.
    observed_session: std::sync::Mutex<Option<String>>,
}

impl ClaudeCliBrain {
    /// Create from centralized provider config.
    /// Validates that the Claude CLI binary exists. Auth is checked lazily
    /// at query time to avoid blocking initialization.
    pub fn from_config(config: &CentralizedProviderConfig) -> Result<Self, AgentError> {
        let binary_path = detect_claude_cli()?;
        let model = config
            .model
            .clone()
            .unwrap_or_else(|| model_aliases::SONNET.to_string());

        let effort = resolve_effort(config.effort.as_deref());
        let effort_explicit = effort_is_explicit(config.effort.as_deref());

        info!(
            "Initializing Claude CLI brain (binary: {}, model: {}, effort: {})",
            binary_path.display(),
            model,
            effort
        );

        Ok(Self {
            binary_path,
            model,
            system_prompt: config.system_prompt.clone(),
            effort,
            effort_explicit,
            load_account_mcp: config.load_account_mcp,
            observed_session: std::sync::Mutex::new(None),
        })
    }

    /// What a persistent process for this brain is born with. One function, so a
    /// turn and the warm spare primed for it cannot disagree about any of it.
    fn launch_config(
        &self,
        mcp_config: Option<PathBuf>,
        shell_screen: Option<PathBuf>,
        ask_before_send: bool,
    ) -> claude_cli_session::LaunchConfig {
        claude_cli_session::LaunchConfig {
            binary: self.binary_path.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
            include_partial_messages: !PARTIAL_MESSAGES_UNSUPPORTED.load(Ordering::Relaxed),
            system_prompt: self.system_prompt.clone(),
            mcp_config,
            shell_screen,
            mcp_guidance: MCP_TOOL_GUIDANCE,
            load_account_mcp: self.load_account_mcp,
            ask_before_send,
        }
    }

    /// Build the subprocess command arguments.
    ///
    /// `resume` continues an existing CLI session rather than starting a new
    /// one, which is what makes a second message in the same chat a follow-up
    /// instead of a cold open.
    fn build_args(
        &self,
        query: &str,
        resume: Option<&str>,
        mcp_config: Option<&std::path::Path>,
        shell_screen: Option<&std::path::Path>,
        ask_before_send: bool,
    ) -> Vec<String> {
        let mut args = vec![
            "-p".to_string(),
            "--output-format".to_string(),
            "stream-json".to_string(),
            // Some `claude` builds refuse `--print` with
            // `--output-format=stream-json` unless this is present, exiting 1
            // having printed only "requires --verbose" to stderr — every query
            // fails (LAC-4612, reported on 2.1.301). Builds that do not require
            // it accept it anyway and stream exactly the same frames, verified
            // on 2.1.302, so it is passed unconditionally rather than probed.
            // It does not add non-JSON noise to stdout, and `process_stream`
            // skips unparseable lines regardless.
            VERBOSE_FLAG.to_string(),
            "--model".to_string(),
            self.model.clone(),
            // How hard to think per turn. Hidden advanced setting; see
            // `resolve_effort`.
            "--effort".to_string(),
            self.effort.clone(),
            // Ask for the raw streaming events, not just the finished
            // messages. Without this the CLI says nothing between "thinking"
            // and the final answer: on a measured 8.5s task the first visible
            // pixel landed at t+7.1s, because a tool-only `assistant` message
            // extracts to the empty string and everything before it — the
            // tool call, its arguments, the reasoning — was never sent.
            // Stripped again by `run_streaming` for a CLI too old to take it.
            PARTIAL_MESSAGES_FLAG.to_string(),
            // The CLI's own toolset (Bash, Read, Edit, WebFetch) stays on
            // deliberately. It augments Juno's computer tool rather than
            // competing with it — reading a file beats screenshotting a text
            // editor — so it is not worth narrowing with `--tools ""` today.
            // May be revisited if the model starts reaching for Bash to drive
            // the desktop despite MCP_TOOL_GUIDANCE.
        ];

        // With "Load account MCP connectors" off, --strict-mcp-config limits
        // MCP servers to exactly what we pass via --mcp-config (or none) —
        // the person's claude.ai connectors and user-level servers never
        // load. On, the default, omits the flag so those connectors ride
        // along (LAC-4056). We can't use --bare either way because it blocks
        // OAuth/keychain auth.
        //
        // One extra case, created by LAC-4056 and LAC-4058 landing together:
        // a spawn with no MCP server has nothing that could answer a
        // permission prompt, so it falls back to
        // --dangerously-skip-permissions below. Letting account connectors
        // ride into *that* spawn would mean unattended sends, which is the
        // one outcome LAC-4058 exists to prevent, so strict mode is forced
        // there. Turning "Ask before Juno sends" off is still respected.
        if !self.load_account_mcp || (ask_before_send && mcp_config.is_none()) {
            args.push("--strict-mcp-config".to_string());
        }

        // Permission posture (LAC-4058). With "Ask before Juno sends" on and
        // Juno's MCP server available, permission prompts route to the
        // `approve` tool and Juno's approval sheet; everyday tools stay
        // pre-approved. Otherwise --dangerously-skip-permissions applies: in
        // -p mode with stdin null the CLI cannot prompt on its own.
        args.extend(cli_approval::permission_args(
            ask_before_send,
            mcp_config.is_some(),
            shell_screen,
        ));

        // Continue the session this conversation is already running in. The
        // CLI keeps the full transcript and its own tool results on its side,
        // so resuming carries far more than replaying our message list could.
        if let Some(session) = resume {
            args.push("--resume".to_string());
            args.push(session.to_string());
        }

        if let Some(mcp_path) = mcp_config {
            args.push("--mcp-config".to_string());
            args.push(mcp_path.to_string_lossy().to_string());
            args.push("--append-system-prompt".to_string());
            args.push(MCP_TOOL_GUIDANCE.to_string());
        }

        if let Some(ref prompt) = self.system_prompt {
            args.push("--system-prompt".to_string());
            args.push(prompt.clone());
        }

        // The query itself is the final positional argument
        args.push(query.to_string());
        args
    }

    /// Extract the latest user query from the message history.
    /// Falls back to "Hello" if no user message is found.
    fn extract_query(messages: &[Message]) -> String {
        messages
            .iter()
            .rev()
            .find(|m| m.role == Role::User)
            .map(|m| m.content.clone())
            .unwrap_or_else(|| "Hello".to_string())
    }

    /// Images attached to the latest user message, as base64 data URLs.
    ///
    /// Only the latest turn's attachments travel: the CLI keeps earlier
    /// turns, pictures included, in its own session transcript.
    fn extract_images(messages: &[Message]) -> Vec<String> {
        messages
            .iter()
            .rev()
            .find(|m| m.role == Role::User)
            .and_then(|m| m.images.clone())
            .unwrap_or_default()
    }

    /// Run the Claude CLI subprocess and stream output to the Tauri frontend.
    ///
    /// Validates auth, spawns the subprocess with a timeout, drains stderr
    /// concurrently with stdout to prevent pipe buffer deadlocks, and emits
    /// Tauri streaming events for the UI.
    async fn run_streaming(
        &self,
        query: &str,
        images: &[String],
        app_handle: Option<tauri::AppHandle>,
        message_id: Option<String>,
        cancel_rx: Option<crate::state::CancelReceiver>,
    ) -> Result<String, AgentError> {
        // Validate auth before spawning the query subprocess
        check_auth_status(&self.binary_path).await?;

        // Continue this conversation's CLI session if it has one.
        let conversation = conversation_id_for(&app_handle).await;
        let resume = conversation.as_deref().and_then(resume_id_for);

        let (mcp_config, shell_screen, ask_before_send) =
            turn_environment(app_handle.as_ref()).await?;
        // Whether this turn is under the pin tripwire (LAC-8393). The watch is
        // built per turn from this, never from shared state, so another
        // conversation starting a turn cannot change it. `turn_environment`
        // also serves the warm spare, which is no turn.
        let ask_first = match app_handle.as_ref() {
            Some(handle) => cli_approval::asks_before_every_change(
                juno_mcp::permission_mode_known(handle).await,
            ),
            None => false,
        };

        // A spoken turn runs at a lower effort than a typed one, unless the
        // person chose a level. Logged on the [TurnTiming] line for A/B.
        let voice = crate::turn_timing::open_turn_is_voice();
        let turn_effort = effort_for_turn(&self.effort, self.effort_explicit, voice);
        crate::turn_timing::note_effort(&turn_effort);
        info!(
            "Claude CLI turn effort: {} ({})",
            turn_effort,
            if voice { "voice" } else { "typed" }
        );

        // On unless the person turned it off: run this turn in one long-lived process
        // kept alive for the conversation, instead of spawning a fresh one here.
        // Worth ~1.6-3.1s per follow-up — see docs/plans/cli-persistent-session-spike.md.
        //
        // Every failure path returns `Unavailable` having emitted nothing, and falls
        // through to the one-shot spawn below. That fallback resumes the same session
        // id the persistent process was pinned to, so no context is lost either way.
        if let (Some(handle), Some(conversation_id)) = (app_handle.as_ref(), conversation.as_ref())
        {
            if claude_cli_session::is_enabled(handle) {
                // Continue this conversation's CLI session if it has one, otherwise
                // mint an id for the process to pin. The distinction matters: the CLI
                // refuses to start if handed --session-id for a session that already
                // exists, so an existing id has to arrive as --resume instead.
                let (session_id, session_is_new) = match resume.clone() {
                    Some(existing) => (existing, false),
                    None => (uuid::Uuid::new_v4().to_string(), true),
                };

                let launch =
                    self.launch_config(mcp_config.clone(), shell_screen.clone(), ask_before_send);
                let request = claude_cli_session::TurnRequest {
                    launch: &launch,
                    conversation_id,
                    session_id: &session_id,
                    session_is_new,
                    query,
                    effort: &turn_effort,
                    images,
                    app_handle: handle,
                    message_id: message_id.clone(),
                    cancel_rx: cancel_rx.clone(),
                    ask_first,
                };

                // The session the turn actually ran in, which is not `session_id`
                // when a new conversation adopted the warm spare. That is the id
                // the next message has to resume.
                let turn = claude_cli_session::run_turn(request).await;
                match turn.outcome {
                    Ok(claude_cli_session::TurnOutcome::Completed(text)) => {
                        remember_session(conversation_id, &turn.session_id);
                        return Ok(text);
                    }
                    Ok(claude_cli_session::TurnOutcome::Unavailable) => {
                        debug!("Persistent Claude CLI session unavailable; spawning one-shot");
                    }
                    Err(e) => {
                        // The turn actually started and then failed. Re-running it on
                        // the one-shot path would bill the user twice for one message.
                        settle_failed_session(conversation_id, Some(&turn.session_id), &e);
                        return Err(e);
                    }
                }
            }
        }

        // The one-shot spawn passes the query as a single argv string and
        // gives the child no stdin, so an attachment cannot ride inline the
        // way the persistent session's stream-json frame carries it. Instead
        // each image is written under Juno's cache dir and the prompt says
        // where to look — the CLI reads image files natively. When nothing
        // could be saved the person's text still goes through unchanged.
        let query_with_images;
        let query = if images.is_empty() {
            query
        } else {
            query_with_images = query_with_image_paths(query, &save_attachment_files(images));
            query_with_images.as_str()
        };

        let msg_id = message_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

        // Open the bubble once, before any spawn. The old-CLI retry below can
        // run the query twice, and the frontend appends a fresh assistant
        // message on every start it sees — a second one would leave an empty
        // bubble stranded above the answer. Being above the spawn also puts
        // it above two failure exits, which is why this is a guard: it closes
        // on drop, so no exit from here on can strand a spinner.
        let mut stream = StreamSurface::open(&app_handle, msg_id.clone());

        // Prefer the run's cancellation channel (for session-tracked runs this
        // is the merged session+global receiver — escape cancels only the
        // focused session's token, which the global channel never sees;
        // LAC-3697). Fall back to the legacy global AppState channel for
        // callers that don't thread a receiver through.
        let cancel_rx = cancel_rx.or_else(|| {
            app_handle.as_ref().and_then(|handle| {
                use tauri::Manager;
                handle
                    .try_state::<crate::state::AppState>()
                    .map(|state| state.cancel_rx.clone())
            })
        });

        // Keep a copy for the post-stream check below — a cancel can land in
        // the instant between the stream finishing and the race resolving.
        let post_cancel_rx = cancel_rx.clone();

        // Ask for partial messages unless an earlier query this session
        // already discovered this `claude` build will not take the flag.
        let mut include_partial_messages = !PARTIAL_MESSAGES_UNSUPPORTED.load(Ordering::Relaxed);
        // Both fallbacks below are one-shot, and both guards live here rather
        // than inside the loop body, so one query can never turn into an
        // unbounded chain of respawns however they interleave.
        let mut partial_fallback_used = false;
        let mut resume_fallback_used = false;
        let mut resume = resume;

        let (accumulated_text, final_result, status, stderr_buf) = loop {
            let mut args = self.build_args(
                query,
                resume.as_deref(),
                mcp_config.as_deref(),
                shell_screen.as_deref(),
                ask_before_send,
            );
            set_effort_arg(&mut args, &turn_effort);
            if !include_partial_messages {
                strip_partial_messages(&mut args);
            }

            match resume.as_deref() {
                Some(session) => info!(
                    "Spawning Claude CLI (resuming session {}): {}",
                    session,
                    self.binary_path.display()
                ),
                None => info!(
                    "Spawning Claude CLI (new session): {} {}",
                    self.binary_path.display(),
                    args.iter().take(6).cloned().collect::<Vec<_>>().join(" ")
                ),
            }

            let spawn = |args: &Vec<String>| {
                claude_command(&self.binary_path)
                    .args(args)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .stdin(Stdio::null())
                    .kill_on_drop(true)
                    .spawn()
            };

            crate::turn_timing::note_llm("claude_cli/oneshot", &self.model);
            crate::turn_timing::mark(crate::turn_timing::Stage::LlmRequestSent);
            let mut child = match spawn(&args) {
                Ok(child) => child,
                // A session id we stored can stop being resumable: the CLI
                // prunes its history, or the transcript is gone. Falling back
                // to a fresh session costs the thread's context, which is
                // exactly what we had before this existed, and beats failing
                // the message outright.
                Err(e) if resume.is_some() && !resume_fallback_used => {
                    resume_fallback_used = true;
                    warn!(
                        "Claude CLI would not resume ({}); starting a fresh session",
                        e
                    );
                    if let Some(ref id) = conversation {
                        forget_session(id);
                    }
                    resume = None;
                    let mut fresh = self.build_args(
                        query,
                        None,
                        mcp_config.as_deref(),
                        shell_screen.as_deref(),
                        ask_before_send,
                    );
                    if !include_partial_messages {
                        strip_partial_messages(&mut fresh);
                    }
                    match spawn(&fresh) {
                        Ok(child) => child,
                        Err(e) => {
                            let failure = format!("Failed to spawn Claude CLI: {}", e);
                            stream.close(format!("Error: {}", failure));
                            return Err(AgentError::LlmError(failure));
                        }
                    }
                }
                Err(e) => {
                    let failure = format!("Failed to spawn Claude CLI: {}", e);
                    stream.close(format!("Error: {}", failure));
                    return Err(AgentError::LlmError(failure));
                }
            };

            let stdout = child.stdout.take().ok_or_else(|| {
                AgentError::LlmError("Failed to capture Claude CLI stdout".to_string())
            })?;

            // Drain stderr concurrently to prevent pipe buffer deadlocks.
            // If the child writes >64KB to stderr while we only read stdout,
            // both processes would block forever. It is also the only place
            // an argument the CLI refused is ever reported.
            let stderr = child.stderr.take();
            let stderr_handle = stderr.map(|se| {
                tauri::async_runtime::spawn(async move {
                    let mut buf = String::new();
                    let mut reader = BufReader::new(se);
                    let _ = tokio::io::AsyncReadExt::read_to_string(&mut reader, &mut buf).await;
                    buf
                })
            });

            // Run the streaming loop, cancellable via escape key.
            // tokio::select! races the stream against the cancellation
            // signal — whichever completes first wins, and the other branch
            // is dropped.
            //
            // The turn is not raced against a clock here. `process_stream`
            // owns the deadline, because only it can see each line arrive and
            // so tell a working turn from a wedged one (LAC-4612).
            let stream_future = async {
                self.process_stream(stdout, &app_handle, &msg_id, ask_first)
                    .await
            };

            let (accumulated_text, final_result) = if let Some(mut rx) = cancel_rx.clone() {
                tokio::select! {
                    result = stream_future => {
                        match result {
                            Ok(r) => r,
                            Err(e) => {
                                if let Some(ref id) = conversation {
                                    settle_failed_session(id, None, &e);
                                }
                                stream.close(Self::stream_failure_text(&e));
                                return Err(e);
                            }
                        }
                    }
                    // Loop on changed() + borrow() instead of wait_for() to avoid
                    // holding a non-Send RwLockReadGuard across the select! boundary.
                    _ = async {
                        loop {
                            if *rx.borrow() { return; }
                            if rx.changed().await.is_err() {
                                // Sender dropped — will never cancel
                                std::future::pending::<()>().await;
                            }
                        }
                    } => {
                        info!("Claude CLI cancelled via escape key, killing subprocess");
                        let _ = child.kill().await;
                        stream.close("Cancelled".to_string());
                        return Err(AgentError::Terminated);
                    }
                }
            } else {
                // No AppState available (headless/test) — nothing to cancel
                // against, so just run it. The idle deadline still applies.
                match stream_future.await {
                    Ok(r) => r,
                    Err(e) => {
                        if let Some(ref id) = conversation {
                            settle_failed_session(id, None, &e);
                        }
                        stream.close(Self::stream_failure_text(&e));
                        return Err(e);
                    }
                }
            };

            // If cancellation landed after the stream completed but before the
            // race resolved, discard the response — the user asked to stop, so
            // nothing should be rendered or spoken (LAC-3697).
            if post_cancel_rx
                .as_ref()
                .map(|rx| *rx.borrow())
                .unwrap_or(false)
            {
                info!("Claude CLI cancelled after stream completion, discarding response");
                let _ = child.kill().await;
                stream.close("Cancelled".to_string());
                return Err(AgentError::Terminated);
            }

            // Wait for subprocess to finish
            let status = child
                .wait()
                .await
                .map_err(|e| AgentError::LlmError(format!("Claude CLI process error: {}", e)))?;

            // Collect stderr — logged either way for debuggability, and read
            // below to tell "this CLI is too old" from a real failure.
            let stderr_buf = match stderr_handle {
                Some(handle) => match handle.await {
                    Ok(buf) => buf,
                    Err(e) => {
                        error!("Failed to read Claude CLI stderr: {}", e);
                        String::new()
                    }
                },
                None => String::new(),
            };
            if !stderr_buf.is_empty() {
                if status.success() {
                    warn!(
                        "Claude CLI stderr (success): {}",
                        stderr_buf.chars().take(500).collect::<String>()
                    );
                } else {
                    error!(
                        "Claude CLI stderr (failure): {}",
                        stderr_buf.chars().take(500).collect::<String>()
                    );
                }
            }

            // A CLI too old for --include-partial-messages spawns fine, then
            // exits non-zero having printed nothing. Without this every query
            // would fail outright until the user upgraded, so retry once with
            // the flag stripped: the whole-message `assistant` path is still
            // in `process_stream` and gives exactly the pre-branch behaviour.
            let produced_nothing = accumulated_text.is_empty()
                && final_result.as_deref().map(str::is_empty).unwrap_or(true);
            if include_partial_messages
                && !partial_fallback_used
                && !status.success()
                && produced_nothing
                && rejects_partial_messages(&stderr_buf)
            {
                partial_fallback_used = true;
                include_partial_messages = false;
                PARTIAL_MESSAGES_UNSUPPORTED.store(true, Ordering::Relaxed);
                warn!(
                    "This `claude` build rejected {}; retrying without it. Update your Claude CLI to see Juno's reasoning and tool actions live instead of only the final answer.",
                    PARTIAL_MESSAGES_FLAG
                );
                continue;
            }

            break (accumulated_text, final_result, status, stderr_buf);
        };

        // Remember the session this conversation is now in, so the next
        // message continues it. Recorded here rather than mid-stream because
        // a cancelled or failed run has already returned above, and a session
        // that produced nothing is not one worth resuming into.
        if let Some(ref id) = conversation {
            let observed = self
                .observed_session
                .lock()
                .ok()
                .and_then(|slot| slot.clone());
            match observed {
                Some(session) => remember_session(id, &session),
                // The CLI always reports one, so this means the stream ended
                // before any usable line arrived. Dropping the old id is the
                // safe move: resuming into a session we cannot confirm is
                // worse than starting cleanly.
                None => forget_session(id),
            }
        }

        // Use final_result if available, otherwise accumulated_text
        let complete_text = final_result.unwrap_or(accumulated_text);

        // Close the bubble on the answer. The guard would close it empty if
        // we did not, which is the whole point of it being a guard.
        stream.close(complete_text.clone());

        if complete_text.is_empty() && !status.success() {
            // Pass on what the CLI actually said. This used to report the
            // exit status alone, so a `claude` that refused an argument and
            // explained itself perfectly well on stderr reached the person as
            // "exited with status 1 and no output" — the one sentence telling
            // them what to do was read, logged, and dropped (LAC-4612). The
            // CLI's own wording is what survives a CLI change; Juno's guess
            // about it does not.
            let code = exit_code_label(&status);
            return Err(AgentError::LlmError(match first_stderr_line(&stderr_buf) {
                Some(detail) => format!("Claude CLI exited with status {}: {}", code, detail),
                None => format!("Claude CLI exited with status {} and no output", code),
            }));
        }

        Ok(complete_text)
    }

    /// What the bubble is left showing when the stream ends badly.
    ///
    /// A timeout is not an "Error:" as far as the person is concerned — the
    /// CLI simply stopped talking — so it reads as what happened rather than
    /// as a fault with a status code.
    fn stream_failure_text(e: &AgentError) -> String {
        match e {
            AgentError::Timeout(_) => "Claude Code stopped responding".to_string(),
            AgentError::UsageLimit(_) => "Usage limit reached".to_string(),
            AgentError::ReasoningFlagged { .. } => {
                crate::agent::reasoning_flag::DISPLAY.to_string()
            }
            other => format!("Error: {}", other),
        }
    }

    /// Process the stdout stream from the Claude CLI subprocess.
    /// Returns (accumulated_text, final_result).
    ///
    /// Uses character count (not byte count) for delta tracking to avoid
    /// panics on multi-byte UTF-8 content (emoji, CJK, accented chars).
    async fn process_stream(
        &self,
        stdout: tokio::process::ChildStdout,
        app_handle: &Option<tauri::AppHandle>,
        msg_id: &str,
        ask_first: bool,
    ) -> Result<(String, Option<String>), AgentError> {
        let reader = BufReader::new(stdout);
        let mut lines = reader.lines();

        // Display text with <TTS> blocks removed; what the UI has been shown.
        let mut accumulated_text = String::new();
        let mut previous_char_count: usize = 0;
        let mut final_result: Option<String> = None;
        // The CLI saying the plan ran out (LAC-9323): kept, never shown.
        let mut usage_limit: Option<crate::agent::usage_limit::UsageLimit> = None;
        // Claude declining the turn as a request for its reasoning. Same.
        let mut reasoning_flagged = false;
        // Shared <TTS> extraction so the CLI speaks like the API provider.
        let mut tts_stream = crate::agent::tts_tags::TtsTagStream::new();
        let mut spoken_blocks: Vec<String> = Vec::new();

        // Open content blocks in the partial-message stream, keyed by the
        // index the CLI stamps on every delta belonging to them.
        let mut blocks: std::collections::HashMap<u64, StreamBlock> =
            std::collections::HashMap::new();
        // Assistant message ids whose text has already gone out one
        // `text_delta` at a time. The whole-message `assistant` event for
        // those ids must stay silent — see the `assistant` arm below.
        let mut streamed_messages: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        // The message the partial stream is currently inside. Deltas do not
        // carry a message id, only the enclosing `message_start` does.
        let mut partial_message_id: Option<String> = None;
        // Has the partial stream produced any text at all? Belt and braces
        // for the id-less case: if a `text_delta` ever arrived, the fast path
        // is working, so an `assistant` message we cannot match by id must
        // still be assumed already shown rather than emitted twice.
        let mut saw_text_delta = false;
        // Announced tools with no result yet: tool_use_id -> display label.
        let mut pending_tools: PendingTools = PendingTools::new(app_handle.clone());
        pending_tools.gate = cli_gate_watch::GateWatch::for_turn(ask_first);
        // Which assistant message `previous_char_count` is counting. A run of
        // tool calls produces several, each starting from zero.
        let mut fallback_message_id: Option<String> = None;

        loop {
            // The deadline is per line, not per turn: every line the CLI
            // prints buys it the full window again. A turn that is getting
            // somewhere is never cut off for taking a while (LAC-4612).
            let next_line = match tokio::time::timeout(CLI_IDLE_TIMEOUT, lines.next_line()).await {
                Ok(next_line) => next_line,
                Err(_elapsed) => {
                    return Err(AgentError::Timeout(format!(
                        "Claude Code sent nothing for {} minutes, so Juno stopped waiting for it",
                        CLI_IDLE_TIMEOUT.as_secs() / 60
                    )));
                }
            };

            match next_line {
                Ok(Some(line)) => {
                    if line.trim().is_empty() {
                        continue;
                    }

                    let parsed: Value = match serde_json::from_str(&line) {
                        Ok(v) => v,
                        Err(e) => {
                            debug!(
                                "Non-JSON line from Claude CLI: {} ({})",
                                line.chars().take(80).collect::<String>(),
                                e
                            );
                            continue;
                        }
                    };

                    let event_type = parsed.get("type").and_then(|v| v.as_str()).unwrap_or("");

                    // Every stream-json line carries the session this run is
                    // in. Recorded from whichever line shows up first, so the
                    // next message in this conversation can resume it.
                    if let Some(session) = parsed.get("session_id").and_then(|v| v.as_str()) {
                        if let Ok(mut slot) = self.observed_session.lock() {
                            if slot.as_deref() != Some(session) {
                                debug!("Claude CLI session: {}", session);
                                *slot = Some(session.to_string());
                            }
                        }
                    }

                    match event_type {
                        // The raw streaming events, one step ahead of the
                        // finished messages. This is where reasoning, tool
                        // names and tool arguments become visible while the
                        // model is still working rather than after it stops.
                        "stream_event" => {
                            if let Some(event) = parsed.get("event") {
                                Self::handle_stream_event(
                                    event,
                                    app_handle,
                                    msg_id,
                                    &mut blocks,
                                    &mut pending_tools,
                                    &mut streamed_messages,
                                    &mut partial_message_id,
                                    &mut saw_text_delta,
                                    &mut tts_stream,
                                    &mut accumulated_text,
                                    &mut spoken_blocks,
                                );
                            }
                        }
                        // Tool results come back as a `user` turn. The action
                        // is over, so whatever indicator it raised comes down
                        // — otherwise a finished tool spins forever.
                        "user" => {
                            clear_finished_tools(&parsed, app_handle, msg_id, &mut pending_tools);
                        }
                        "assistant" => {
                            // The CLI's own "you've hit your limit" message is
                            // a synthetic assistant turn. It becomes the
                            // plain reply, not a bubble of provider text.
                            if let Some(limit) =
                                crate::agent::usage_limit::UsageLimit::from_cli_frame(&parsed)
                            {
                                usage_limit = Some(limit);
                                continue;
                            }
                            if crate::agent::reasoning_flag::in_cli_frame(&parsed) {
                                reasoning_flagged = true;
                                continue;
                            }
                            crate::turn_timing::mark(crate::turn_timing::Stage::LlmFirstToken);
                            // Fallback path. Kept for CLI builds that do not
                            // support --include-partial-messages, where this
                            // whole-message diff is the only source of text.
                            if let Some(message) = parsed.get("message") {
                                let message_id = message
                                    .get("id")
                                    .and_then(|v| v.as_str())
                                    .map(|s| s.to_string());

                                // When the partial stream is live it has
                                // already put every word of this message on
                                // screen. Running the diff as well would
                                // render each word twice and, worse, push the
                                // whole text through the TTS splitter a
                                // second time — the answer spoken twice over.
                                let already_streamed = match message_id.as_ref() {
                                    Some(id) => streamed_messages.contains(id),
                                    // No id to match on. If the partial
                                    // stream has produced text at all, it is
                                    // the live path and this is a replay.
                                    None => saw_text_delta,
                                };

                                if already_streamed {
                                    debug!(
                                        "Claude CLI assistant message already streamed as deltas; skipping whole-message diff"
                                    );
                                } else {
                                    // No partial stream: the finished
                                    // message is the first sight of its tool
                                    // calls, so open their rows here.
                                    begin_whole_message_tool_steps(
                                        message,
                                        app_handle,
                                        &mut pending_tools,
                                    );
                                    // Each assistant message diffs from its
                                    // own zero. Without this reset the second
                                    // message in a tool loop is measured
                                    // against the first one's length and its
                                    // opening words never appear.
                                    if fallback_message_id != message_id {
                                        fallback_message_id = message_id.clone();
                                        previous_char_count = 0;
                                    }

                                    let text = extract_text_from_message(message);
                                    let char_count = text.chars().count();

                                    if char_count > previous_char_count {
                                        // Char offsets, not bytes — safe for
                                        // multi-byte UTF-8.
                                        let delta: String =
                                            text.chars().skip(previous_char_count).collect();
                                        if previous_char_count == 0 {
                                            Self::separate_text_block(
                                                app_handle,
                                                msg_id,
                                                &mut tts_stream,
                                                &mut accumulated_text,
                                                &mut spoken_blocks,
                                            );
                                        }
                                        previous_char_count = char_count;
                                        Self::emit_display_text(
                                            app_handle,
                                            msg_id,
                                            &delta,
                                            &mut tts_stream,
                                            &mut accumulated_text,
                                            &mut spoken_blocks,
                                        );
                                    }
                                }
                            }
                        }
                        "result" => {
                            if let Some(limit) =
                                crate::agent::usage_limit::UsageLimit::from_cli_frame(&parsed)
                            {
                                usage_limit = Some(limit);
                                continue;
                            }
                            // Final result — extract the result text
                            if let Some(result_text) = parsed.get("result").and_then(|v| v.as_str())
                            {
                                final_result = Some(result_text.to_string());
                            }

                            if let Some(duration) =
                                parsed.get("duration_ms").and_then(|v| v.as_u64())
                            {
                                info!("Claude CLI query duration: {}ms", duration);
                            }
                            record_cli_turn_cost(&self.model, &parsed);
                        }
                        "system" => {
                            debug!(
                                "Claude CLI system event: {}",
                                parsed
                                    .get("subtype")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("unknown")
                            );
                        }
                        other => {
                            debug!("Claude CLI event type '{}': skipped", other);
                        }
                    }
                }
                Ok(None) => break, // EOF
                Err(e) => {
                    warn!("Error reading Claude CLI stdout: {}", e);
                    break;
                }
            }
        }

        // Nothing may be left spinning once the stream is over. A tool that
        // was cancelled, errored, or whose result never arrived has no
        // `tool_result` to clear it, and a thinking block the CLI never
        // stopped would stay open in the UI forever.
        close_open_thinking(app_handle, &mut blocks);
        clear_pending_tools(app_handle, msg_id, &mut pending_tools);

        if let Some(limit) = usage_limit {
            return Err(AgentError::UsageLimit(limit));
        }
        if reasoning_flagged {
            return Err(AgentError::ReasoningFlagged { shown: true });
        }

        // Flush the parser: a partial tag becomes display text, an unterminated
        // block is still spoken.
        let (tail_display, tail_spoken) = tts_stream.finish();
        if !tail_display.is_empty() || !tail_spoken.is_empty() {
            accumulated_text.push_str(&tail_display);
            if let Some(ref handle) = app_handle {
                Self::emit_chunk_with_tts(handle, tail_display, msg_id, &tail_spoken);
            }
            spoken_blocks.extend(tail_spoken);
        }

        // The `result` event carries the raw final text, tags included. Strip
        // it for display, and speak from it only when the stream carried no
        // text at all (older CLI builds emit no assistant events).
        let stream_carried_text = !spoken_blocks.is_empty() || !accumulated_text.trim().is_empty();
        let final_result = final_result.map(|raw| {
            let (display, unspoken) = result_text(&raw, stream_carried_text);
            if !unspoken.is_empty() {
                info!(
                    "Speaking {} TTS block(s) found only in the Claude CLI result",
                    unspoken.len()
                );
                if let Some(ref handle) = app_handle {
                    Self::emit_chunk_with_tts(handle, String::new(), msg_id, &unspoken);
                }
            }
            display
        });

        Ok((accumulated_text, final_result))
    }

    /// Handle one inner event from a `stream_event` line.
    ///
    /// The inner event mirrors the Anthropic streaming API exactly, so the
    /// shapes here are the same ones `anthropic.rs` parses.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn handle_stream_event(
        event: &Value,
        app_handle: &Option<tauri::AppHandle>,
        msg_id: &str,
        blocks: &mut std::collections::HashMap<u64, StreamBlock>,
        pending_tools: &mut PendingTools,
        streamed_messages: &mut std::collections::HashSet<String>,
        partial_message_id: &mut Option<String>,
        saw_text_delta: &mut bool,
        tts_stream: &mut crate::agent::tts_tags::TtsTagStream,
        accumulated_text: &mut String,
        spoken_blocks: &mut Vec<String>,
    ) {
        let inner_type = event.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let index = event.get("index").and_then(|v| v.as_u64()).unwrap_or(0);

        // A new content block, or the end of the message, ends the text block
        // before it. A `<TTS>` the model left open there stops being spoken.
        if matches!(inner_type, "content_block_start" | "message_stop") {
            Self::end_text_block(app_handle, msg_id, tts_stream, spoken_blocks);
        }

        match inner_type {
            "message_start" => {
                *partial_message_id = event
                    .get("message")
                    .and_then(|m| m.get("id"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                // Block indices restart at zero for every message, so
                // anything still open belongs to the previous one.
                close_open_thinking(app_handle, blocks);
            }
            "content_block_start" => {
                let block = event.get("content_block");
                let block_type = block
                    .and_then(|b| b.get("type"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");

                match block_type {
                    "thinking" | "redacted_thinking" => {
                        // A fresh id, never `msg_id`: the frontend's
                        // text-stream handler matches on message id alone,
                        // so sharing one would append the answer's text to
                        // the reasoning surface as well.
                        let thinking_id = uuid::Uuid::new_v4().to_string();
                        if let Some(handle) = app_handle {
                            crate::agent::tool_logger::emit_thinking_start(
                                handle,
                                thinking_id.clone(),
                            );
                        }
                        blocks.insert(
                            index,
                            StreamBlock::Thinking {
                                thinking_id,
                                text: String::new(),
                            },
                        );
                    }
                    "tool_use" | "server_tool_use" | "mcp_tool_use" => {
                        let name = block
                            .and_then(|b| b.get("name"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("tool")
                            .to_string();
                        let tool_use_id = block
                            .and_then(|b| b.get("id"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| format!("block-{}", index));
                        let label = friendly_tool_name(&name).to_string();
                        // The name arrives a full beat before the arguments.
                        // Say what is coming now, sharpen it as the
                        // arguments land.
                        let announced = format!("Using {}", label);
                        if let Some(handle) = app_handle {
                            crate::agent::tool_logger::emit_tool_pending(
                                handle,
                                msg_id,
                                &tool_use_id,
                                &label,
                                &announced,
                            );
                        }
                        pending_tools.gate.tool_started(&tool_use_id, &name);
                        pending_tools.announce(
                            tool_use_id.clone(),
                            PendingTool {
                                label: label.clone(),
                                started: None,
                                durable: false,
                            },
                        );
                        blocks.insert(
                            index,
                            StreamBlock::ToolUse {
                                tool_use_id,
                                name,
                                label,
                                partial_json: String::new(),
                                announced,
                            },
                        );
                    }
                    // A new text block is a new paragraph. Between two
                    // blocks there is usually a tool call, and the model
                    // starts the next one with no leading space, so without
                    // this "window." and "That went" render as "window.That".
                    "text" => Self::separate_text_block(
                        app_handle,
                        msg_id,
                        tts_stream,
                        accumulated_text,
                        spoken_blocks,
                    ),
                    // Other blocks need no bookkeeping.
                    _ => {}
                }
            }
            "content_block_delta" => {
                crate::turn_timing::mark(crate::turn_timing::Stage::LlmFirstToken);
                let delta = match event.get("delta") {
                    Some(delta) => delta,
                    None => return,
                };

                match delta.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                    "text_delta" => {
                        if let Some(text) = delta.get("text").and_then(|v| v.as_str()) {
                            // Mark the message as served by this path so the
                            // whole-message `assistant` event stays quiet.
                            *saw_text_delta = true;
                            if let Some(id) = partial_message_id.as_ref() {
                                streamed_messages.insert(id.clone());
                            }
                            Self::emit_display_text(
                                app_handle,
                                msg_id,
                                text,
                                tts_stream,
                                accumulated_text,
                                spoken_blocks,
                            );
                        }
                    }
                    "thinking_delta" => {
                        if let Some(text) = delta.get("thinking").and_then(|v| v.as_str()) {
                            if let Some(StreamBlock::Thinking {
                                thinking_id,
                                text: accumulated,
                            }) = blocks.get_mut(&index)
                            {
                                accumulated.push_str(text);
                                if let Some(handle) = app_handle {
                                    crate::agent::tool_logger::emit_thinking_chunk(
                                        handle,
                                        text.to_string(),
                                        Some(thinking_id.clone()),
                                    );
                                }
                            }
                        }
                    }
                    "input_json_delta" => {
                        if let Some(fragment) = delta.get("partial_json").and_then(|v| v.as_str()) {
                            if let Some(StreamBlock::ToolUse {
                                tool_use_id,
                                name,
                                label,
                                partial_json,
                                announced,
                            }) = blocks.get_mut(&index)
                            {
                                partial_json.push_str(fragment);
                                // Read the arguments while they are still
                                // arriving, so "Clicking 640, 60" shows
                                // before the pointer moves rather than after.
                                if let Some(input) = parse_partial_json(partial_json.as_str()) {
                                    if let Some(description) =
                                        describe_tool_call(name.as_str(), &input)
                                    {
                                        if description != *announced {
                                            announced.clear();
                                            announced.push_str(&description);
                                            if let Some(handle) = app_handle {
                                                crate::agent::tool_logger::emit_tool_pending(
                                                    handle,
                                                    msg_id,
                                                    tool_use_id.as_str(),
                                                    label.as_str(),
                                                    &description,
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    // `signature_delta` and friends carry nothing the UI
                    // shows; the Anthropic provider ignores them here too.
                    other => {
                        debug!("Claude CLI stream delta '{}': skipped", other);
                    }
                }
            }
            "content_block_stop" => {
                // A tool block stays in `pending_tools` on purpose: its
                // arguments are complete but the action has not run yet.
                match blocks.remove(&index) {
                    Some(StreamBlock::Thinking { thinking_id, text }) => {
                        if let Some(handle) = app_handle {
                            crate::agent::tool_logger::emit_thinking_end(handle, thinking_id, text);
                        }
                    }
                    // Arguments are final, so the title is too: this is the
                    // one place the step becomes a durable row.
                    Some(StreamBlock::ToolUse {
                        tool_use_id,
                        name,
                        partial_json,
                        ..
                    }) => {
                        let input = final_tool_input(&partial_json);
                        begin_tool_step(app_handle, pending_tools, &tool_use_id, &name, input);
                    }
                    None => {}
                }
            }
            "message_stop" => {
                close_open_thinking(app_handle, blocks);
                *partial_message_id = None;
            }
            _ => {}
        }
    }

    /// The single funnel for assistant display text.
    ///
    /// Both the `text_delta` fast path and the whole-message `assistant`
    /// fallback come through here, in stream order, so the spoken channel is
    /// split out of the text exactly once and in sequence. Routing either one
    /// around this would silently break voice output: `TtsTagStream` is a
    /// running parser, and text that skips it takes its `<TTS>` tags along
    /// into the visible answer.
    pub(super) fn emit_display_text(
        app_handle: &Option<tauri::AppHandle>,
        msg_id: &str,
        delta: &str,
        tts_stream: &mut crate::agent::tts_tags::TtsTagStream,
        accumulated_text: &mut String,
        spoken_blocks: &mut Vec<String>,
    ) {
        if delta.is_empty() {
            return;
        }

        let (display_delta, tts_blocks) = tts_stream.push(delta);
        for spoken in &tts_blocks {
            info!("Extracted TTS content from Claude CLI: '{}'", spoken);
        }
        accumulated_text.push_str(&display_delta);
        if let Some(handle) = app_handle {
            Self::emit_chunk_with_tts(handle, display_delta, msg_id, &tts_blocks);
        }
        spoken_blocks.extend(tts_blocks);
    }

    /// Start a new text block on its own paragraph. A no-op at the start of
    /// the answer and when the text already ends in whitespace, so it never
    /// stacks blank lines. Goes through [`Self::emit_display_text`] so the
    /// break stays in sequence with the `<TTS>` parser.
    pub(super) fn separate_text_block(
        app_handle: &Option<tauri::AppHandle>,
        msg_id: &str,
        tts_stream: &mut crate::agent::tts_tags::TtsTagStream,
        accumulated_text: &mut String,
        spoken_blocks: &mut Vec<String>,
    ) {
        Self::end_text_block(app_handle, msg_id, tts_stream, spoken_blocks);
        if let Some(separator) = text_block_separator(accumulated_text) {
            Self::emit_display_text(
                app_handle,
                msg_id,
                separator,
                tts_stream,
                accumulated_text,
                spoken_blocks,
            );
        }
    }

    /// A text block ended. Speak what is left of a `<TTS>` block the model
    /// never closed, and close it, so the text that follows (the next
    /// message's display text, after a tool call) is shown, not read aloud.
    pub(super) fn end_text_block(
        app_handle: &Option<tauri::AppHandle>,
        msg_id: &str,
        tts_stream: &mut crate::agent::tts_tags::TtsTagStream,
        spoken_blocks: &mut Vec<String>,
    ) {
        let released = tts_stream.end_block();
        if released.is_empty() {
            return;
        }
        info!(
            "Closed a <TTS> block the model left open at the end of a text block: {:?}",
            released
        );
        if let Some(handle) = app_handle {
            Self::emit_chunk_with_tts(handle, String::new(), msg_id, &released);
        }
        spoken_blocks.extend(released);
    }

    /// End-of-stream companion to [`Self::emit_display_text`]: flush what the
    /// `<TTS>` parser is still holding (a partial tag becomes display text, an
    /// unterminated block is still spoken). Used by the Codex CLI provider.
    pub(super) fn flush_display_text(
        app_handle: &Option<tauri::AppHandle>,
        msg_id: &str,
        tts_stream: &mut crate::agent::tts_tags::TtsTagStream,
        accumulated_text: &mut String,
        spoken_blocks: &mut Vec<String>,
    ) {
        let (tail_display, tail_spoken) = tts_stream.finish();
        if tail_display.is_empty() && tail_spoken.is_empty() {
            return;
        }
        accumulated_text.push_str(&tail_display);
        if let Some(handle) = app_handle {
            Self::emit_chunk_with_tts(handle, tail_display, msg_id, &tail_spoken);
        }
        spoken_blocks.extend(tail_spoken);
    }

    /// Emit one display chunk plus every spoken block. The first block rides on
    /// the text chunk; extra blocks go out as TTS-only chunks, matching the
    /// Anthropic provider's event shape.
    fn emit_chunk_with_tts(
        handle: &tauri::AppHandle,
        display: String,
        msg_id: &str,
        tts_blocks: &[String],
    ) {
        if display.is_empty() && tts_blocks.is_empty() {
            return;
        }
        crate::agent::tool_logger::emit_streaming_text_chunk(
            handle,
            display,
            Some(msg_id.to_string()),
            tts_blocks.first().cloned(),
        );
        for spoken in tts_blocks.iter().skip(1) {
            crate::agent::tool_logger::emit_streaming_text_chunk(
                handle,
                String::new(),
                Some(msg_id.to_string()),
                Some(spoken.clone()),
            );
        }
    }
}

#[async_trait]
impl AgentBrain for ClaudeCliBrain {
    async fn decide_next_action(
        &self,
        messages: &[Message],
        _available_tools: &[ToolDefinition],
    ) -> Result<AgentAction, AgentError> {
        let query = Self::extract_query(messages);
        let images = Self::extract_images(messages);
        let result = self
            .run_streaming(&query, &images, None, None, None)
            .await?;
        Ok(AgentAction::Finish(result))
    }

    fn supports_streaming(&self) -> bool {
        true
    }

    async fn decide_next_action_streaming(
        &self,
        messages: &[Message],
        _available_tools: &[ToolDefinition],
        app_handle: Option<tauri::AppHandle>,
        message_id: Option<String>,
        cancel_rx: Option<crate::state::CancelReceiver>,
    ) -> Result<AgentAction, AgentError> {
        let mut query = Self::extract_query(messages);
        // No session to resume means the CLI knows nothing of this chat yet.
        let conversation = conversation_id_for(&app_handle).await;
        if conversation.as_deref().and_then(resume_id_for).is_none() {
            let opening = conversation_history::with_earlier_turns(messages, &query);
            if opening != query {
                info!("[ClaudeCLI] New session: sending the earlier turns with this message");
                query = opening;
            }
        }
        let images = Self::extract_images(messages);
        let result = self
            .run_streaming(&query, &images, app_handle, message_id, cancel_rx)
            .await?;
        Ok(AgentAction::Finish(result))
    }
}

/// The assistant bubble for one run: opened on construction, guaranteed to be
/// closed however the run ends.
///
/// `run_streaming` leaves by roughly eight different doors — cancellation
/// before and after the stream, timeout, stream error, two spawn failures,
/// success, and whatever gets added next. The frontend appends a message on
/// `stream_start` and only stops its spinner on `stream_end`, so a door that
/// forgets to close leaves a bubble spinning in the conversation forever.
/// Pairing them by hand worked while the start sat below the spawn; once it
/// moved above the retry loop it stopped working, and the fix that scales is
/// to make the close impossible to forget rather than to remember it in eight
/// places.
struct StreamSurface {
    /// A clone, so the caller keeps using its own `app_handle` freely.
    app_handle: Option<tauri::AppHandle>,
    msg_id: String,
    open: bool,
}

impl StreamSurface {
    /// Open the bubble. From here on it closes no matter how the run ends.
    fn open(app_handle: &Option<tauri::AppHandle>, msg_id: String) -> Self {
        if let Some(handle) = app_handle {
            crate::agent::tool_logger::emit_stream_start(handle, msg_id.clone());
        }
        Self {
            app_handle: app_handle.clone(),
            msg_id,
            open: true,
        }
    }

    /// Close it on the text the person should be left looking at. Idempotent,
    /// so a path that closes explicitly and then drops emits once.
    fn close(&mut self, text: String) {
        if !self.open {
            return;
        }
        self.open = false;
        if let Some(ref handle) = self.app_handle {
            crate::agent::tool_logger::emit_stream_end(handle, self.msg_id.clone(), text);
        }
    }
}

impl Drop for StreamSurface {
    fn drop(&mut self) {
        if self.open {
            // An exit that did not say what to show. Better an empty bubble
            // than one that spins for the rest of the session.
            warn!("Claude CLI run ended without closing its stream; closing it empty");
            self.close(String::new());
        }
    }
}

/// One open content block in the partial-message stream.
///
/// `content_block_stop` carries only an index, never the kind of block it is
/// closing, so the kind has to be remembered from its `content_block_start`.
/// Plain text blocks are not tracked: their deltas go straight to the UI and
/// there is nothing to close.
pub(super) enum StreamBlock {
    Thinking {
        /// The reasoning surface this block is streaming into. Always its own
        /// id, never the run's `msg_id`.
        thinking_id: String,
        /// Everything streamed so far, replayed on `thinking_end`.
        text: String,
    },
    ToolUse {
        tool_use_id: String,
        /// The tool as the CLI names it, e.g. `mcp__juno__computer`.
        name: String,
        /// The same tool as a person would say it, e.g. `computer`.
        label: String,
        /// Arguments so far. Arrives a few characters per delta.
        partial_json: String,
        /// The last description sent for this tool, so a sharper reading of
        /// the same arguments replaces it and an identical one does not.
        announced: String,
    },
}

/// Close every reasoning surface still open.
///
/// Called when a message ends and when the stream does: a thinking block the
/// CLI never stopped would otherwise sit spinning in the UI for good.
pub(super) fn close_open_thinking(
    app_handle: &Option<tauri::AppHandle>,
    blocks: &mut std::collections::HashMap<u64, StreamBlock>,
) {
    let open: Vec<StreamBlock> = blocks.drain().map(|(_, block)| block).collect();
    if let Some(handle) = app_handle {
        for block in open {
            if let StreamBlock::Thinking { thinking_id, text } = block {
                crate::agent::tool_logger::emit_thinking_end(handle, thinking_id, text);
            }
        }
    }
}

/// A tool call announced but not yet answered.
pub(super) struct PendingTool {
    /// The name a person would say, for the transient indicator.
    pub label: String,
    /// When the durable request row went out; the result row's duration is
    /// measured from here. None until the block's arguments are final.
    pub started: Option<std::time::Instant>,
    /// A durable `tool_call_request` row exists, so a result row must follow.
    pub durable: bool,
}

/// Every tool call announced and not yet answered, plus the means to answer
/// for any that never are.
///
/// **Every durable request gets exactly one terminal result, and this is what
/// guarantees it** (LAC-9644). A step whose `tool_result` never comes (Escape,
/// Stop, a turn the CLI closed itself after an interrupt, the fall back to the
/// one-shot `--resume` path, a dead process, an early `return` on a timeout)
/// is closed as `stopped` by [`clear_pending_tools`] on the paths that wind a
/// turn down, and by `Drop` on every other path, a dropped future included.
///
/// **First terminal result per `tool_use_id` wins.** `resolved` outlives the
/// in-flight map for the whole turn: a real `tool_result` that arrives after the
/// synthetic `stopped` finds its id there and is dropped (and logged) instead of
/// looking like an orphan or writing a second terminal row.
pub(super) struct PendingTools {
    map: std::collections::HashMap<String, PendingTool>,
    app: Option<tauri::AppHandle>,
    resolved: std::collections::HashSet<String>,
    /// The person stopped this turn (Escape, Stop), or Juno interrupted it for
    /// going silent. Set when the `interrupt` goes out, so a `tool_result` the
    /// CLI sends back for the step it abandoned is recorded as `stopped`
    /// rather than as a failure (LAC-9720 defect 1): the CLI marks that result
    /// `is_error`, and a red "Tool Bash failed." row with a failure count is
    /// not what happened. Rust decides this; the frontend never derives it.
    interrupted: bool,
    /// Which gated tools ran this turn, for the permission-pin tripwire
    /// (LAC-8393). Rides here because both readers already carry this type.
    pub(super) gate: cli_gate_watch::GateWatch,
    /// This turn's claims on the steps Juno's MCP server runs for it
    /// (LAC-9971). Held here, and nowhere else, because this type is what
    /// already guarantees a step is closed on every path: a claim is released
    /// when its result arrives, when `stop_all` closes what is left, and on
    /// `Drop`. A claim that outlived its turn would hand a finished session's
    /// id to whatever used the same `tool_use` id next.
    claimed: std::collections::HashMap<String, crate::agent::tool_logger::StepOwner>,
    /// Every terminal result this turn sent, in order, as (id, stopped). Lets a
    /// test with no `AppHandle` see what would have gone out.
    #[cfg(test)]
    pub(super) terminals: Vec<(String, bool)>,
    /// Every gate trip this turn reported, by tool. Same purpose as
    /// `terminals`: a test with no `AppHandle` sees what would have been said.
    #[cfg(test)]
    pub(super) gate_trips: Vec<String>,
}

impl PendingTools {
    pub(super) fn new(app: Option<tauri::AppHandle>) -> Self {
        Self {
            map: std::collections::HashMap::new(),
            app,
            resolved: std::collections::HashSet::new(),
            interrupted: false,
            gate: cli_gate_watch::GateWatch::default(),
            claimed: std::collections::HashMap::new(),
            #[cfg(test)]
            terminals: Vec::new(),
            #[cfg(test)]
            gate_trips: Vec::new(),
        }
    }

    /// The turn was interrupted. Every error result that arrives after this is
    /// a step Juno stopped; a clean result still counts as a success.
    pub(super) fn mark_interrupted(&mut self) {
        self.interrupted = true;
    }

    /// Whether this turn has been interrupted.
    pub(super) fn is_interrupted(&self) -> bool {
        self.interrupted
    }

    /// Announce a tool call that has no durable step yet (replaces any entry
    /// under the same id). Callers cannot reach the map any other way, so the
    /// durable/stopped bookkeeping stays in this type (LAC-9658).
    pub(super) fn announce(&mut self, tool_use_id: String, tool: PendingTool) {
        self.map.insert(tool_use_id, tool);
    }

    /// The entry for `tool_use_id`, announcing it with `label` first when it is new.
    fn announced_entry(&mut self, tool_use_id: &str, label: &str) -> &mut PendingTool {
        self.map
            .entry(tool_use_id.to_string())
            .or_insert_with(|| PendingTool {
                label: label.to_string(),
                started: None,
                durable: false,
            })
    }

    /// Hand this turn's session to the step `tool_use_id` names, for a step
    /// Juno's MCP server runs on a task of its own (LAC-9971). A no-op when no
    /// session is in scope.
    ///
    /// Idempotent because the second claim would be pure churn: a new
    /// generation in the map and a guard that replaces an equivalent one.
    /// `begin_tool_step` is documented as a no-op the second time for one id,
    /// and the whole-message fallback does call it after the streamed path.
    /// This is no longer the thing that keeps a displaced guard from evicting
    /// the live entry. `StepOwner::drop` checks its own generation and will
    /// not (LAC-10026). Correctness does not rest on this call site being the
    /// only claimer, so a second one is allowed to exist.
    fn claim_out_of_band(&mut self, tool_use_id: &str) {
        if self.claimed.contains_key(tool_use_id) {
            return;
        }
        if let Some(owner) = crate::agent::tool_logger::claim_step(tool_use_id) {
            self.claimed.insert(tool_use_id.to_string(), owner);
        }
    }

    /// Take `tool_use_id` out of flight because its result arrived.
    fn finish(&mut self, tool_use_id: &str) -> Option<PendingTool> {
        self.claimed.remove(tool_use_id);
        self.map.remove(tool_use_id)
    }

    /// Every unanswered tool call, for taking down their pending indicators.
    fn iter(&self) -> impl Iterator<Item = (&String, &PendingTool)> {
        self.map.iter()
    }

    #[cfg(test)]
    fn get(&self, tool_use_id: &str) -> Option<&PendingTool> {
        self.map.get(tool_use_id)
    }

    #[cfg(test)]
    fn contains_key(&self, tool_use_id: &str) -> bool {
        self.map.contains_key(tool_use_id)
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Has this id already had its terminal result?
    fn is_resolved(&self, tool_use_id: &str) -> bool {
        self.resolved.contains(tool_use_id)
    }

    /// Record that `tool_use_id` got its terminal result. False when it already had one.
    fn mark_resolved(&mut self, tool_use_id: &str, stopped: bool) -> bool {
        let first = self.resolved.insert(tool_use_id.to_string());
        #[cfg(test)]
        {
            if first {
                self.terminals.push((tool_use_id.to_string(), stopped));
            }
        }
        #[cfg(not(test))]
        {
            let _ = stopped;
        }
        first
    }

    /// Close every unanswered durable step as `stopped`: Escape, Stop, the CLI
    /// closing a turn after an interrupt, the fall back to `--resume`, a dead
    /// process, a dropped future. Steps that already have a terminal result are skipped.
    pub(super) fn stop_all(&mut self) {
        // Nothing is still running, so no step still owns a session. Cleared
        // for every id, not only the durable ones: a `computer` step never
        // becomes durable, and it is the only kind that claims.
        self.claimed.clear();
        let leftovers: Vec<(String, PendingTool)> = self.map.drain().collect();
        for (tool_use_id, label, elapsed_ms) in steps_to_stop(leftovers) {
            if !self.mark_resolved(&tool_use_id, true) {
                continue;
            }
            if let Some(handle) = &self.app {
                crate::agent::tool_logger::emit_step_stopped(
                    handle,
                    &tool_use_id,
                    &label,
                    elapsed_ms,
                );
            }
        }
    }
}

impl Drop for PendingTools {
    fn drop(&mut self) {
        self.stop_all();
        // A test cannot read a value it has dropped: leave what the drop sent.
        #[cfg(test)]
        {
            if let Ok(mut log) = TEST_DROP_LOG.lock() {
                log.extend(
                    self.terminals
                        .iter()
                        .filter(|(_, stopped)| *stopped)
                        .map(|(id, _)| id.clone()),
                );
            }
        }
    }
}

/// Ids that a dropped [`PendingTools`] closed as stopped (tests only).
#[cfg(test)]
pub(super) static TEST_DROP_LOG: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Which leftovers owe a `stopped` result, as (tool_use_id, tool name,
/// elapsed ms): the ones that opened a durable row. Pure, so a test can pin
/// "a `tool_use` block, then the process dies, yields a stopped result".
fn steps_to_stop(leftovers: Vec<(String, PendingTool)>) -> Vec<(String, String, u64)> {
    leftovers
        .into_iter()
        .filter_map(|(id, pending)| match (pending.durable, pending.started) {
            (true, Some(started)) => {
                Some((id, pending.label, started.elapsed().as_millis() as u64))
            }
            _ => None,
        })
        .collect()
}

/// Parse a finished tool block's argument stream. A tool with no arguments
/// streams an empty string, which is `{}`, not an error.
fn final_tool_input(partial_json: &str) -> Value {
    let trimmed = partial_json.trim();
    if trimmed.is_empty() {
        return serde_json::json!({});
    }
    serde_json::from_str(trimmed)
        .unwrap_or_else(|_| parse_partial_json(trimmed).unwrap_or_else(|| serde_json::json!({})))
}

/// Open the durable row for a tool call whose arguments are final, and start
/// its clock. Skips Juno's own `computer` tool: Juno's MCP server writes that
/// row itself with richer metadata (AX fields, screenshot). Calling it twice
/// for one id is a no-op, so the whole-message fallback cannot double a
/// streamed row.
pub(super) fn begin_tool_step(
    app_handle: &Option<tauri::AppHandle>,
    pending_tools: &mut PendingTools,
    tool_use_id: &str,
    name: &str,
    input: Value,
) {
    // The whole-message fallback is the first sight of its tool calls, so the
    // tripwire learns them here too. Announcing twice is harmless: it is a map.
    pending_tools.gate.tool_started(tool_use_id, name);
    let label = friendly_tool_name(name).to_string();
    // `computer` is the one tool Juno runs for the CLI rather than watching the
    // CLI run, and it runs on an axum task that belongs to no session. This is
    // the last place inside the turn that sees the id before the CLI calls the
    // tool with it, so the owner is recorded here (LAC-9971). The row itself
    // still belongs to the MCP server, which writes a richer one.
    //
    // It is also the only MCP tool that needs this: the Mac app, settings and
    // schedule tools emit no step events of their own, so the rows they get
    // are the renderer's, written inside the turn's scope and tagged already.
    //
    // Matched on the name the CLI sent, not on `label`: with the prefix
    // stripped, a `computer` tool from any other MCP server reads the same,
    // and taking this branch for one would skip the durable row its server
    // does not write and book its step to a session Juno never ran it in
    // (LAC-10031).
    if is_juno_computer_tool(name) {
        // Announced so its result can close it and take its indicator down.
        pending_tools.announced_entry(tool_use_id, &label);
        pending_tools.claim_out_of_band(tool_use_id);
        return;
    }
    let entry = pending_tools.announced_entry(tool_use_id, &label);
    if entry.durable {
        return;
    }
    entry.durable = true;
    entry.started = Some(std::time::Instant::now());
    if let Some(handle) = app_handle {
        crate::agent::tool_logger::emit_step_request(
            handle,
            tool_use_id,
            &label,
            input.clone(),
            step_title(name, &input),
        );
    }
}

/// The text of a `tool_result` block, bounded: it ends up on a row the person
/// can expand, not in the model's context. Content is a string or an array of
/// blocks; only text is kept.
fn tool_result_output(block: &Value) -> Value {
    const MAX_CHARS: usize = 4000;
    let text = match block.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    Value::String(text.chars().take(MAX_CHARS).collect())
}

/// Fallback for a `claude` without `--include-partial-messages`: tool calls
/// arrive only inside the finished `assistant` message, with arguments whole.
pub(super) fn begin_whole_message_tool_steps(
    message: &Value,
    app_handle: &Option<tauri::AppHandle>,
    pending_tools: &mut PendingTools,
) {
    let Some(content) = message.get("content").and_then(|c| c.as_array()) else {
        return;
    };
    for block in content {
        let block_type = block.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if !matches!(block_type, "tool_use" | "server_tool_use" | "mcp_tool_use") {
            continue;
        }
        let (Some(id), Some(name)) = (
            block.get("id").and_then(|v| v.as_str()),
            block.get("name").and_then(|v| v.as_str()),
        ) else {
            continue;
        };
        let input = block
            .get("input")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        begin_tool_step(app_handle, pending_tools, id, name, input);
    }
}

/// Take down the indicator of every tool whose result is in this `user` frame.
///
/// Tool results come back as a `user` turn. The action is over, so whatever
/// indicator it raised comes down, otherwise a finished tool spins forever.
/// Shared with the persistent-session reader, which sees the same frames.
pub(super) fn clear_finished_tools(
    frame: &Value,
    app_handle: &Option<tauri::AppHandle>,
    msg_id: &str,
    pending_tools: &mut PendingTools,
) {
    let Some(content) = frame
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_array())
    else {
        return;
    };
    for block in content {
        if block.get("type").and_then(|v| v.as_str()) != Some("tool_result") {
            continue;
        }
        let tool_use_id = block
            .get("tool_use_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        // The first terminal result wins. A real result after the synthetic
        // `stopped` is a late frame, not an orphan: drop it and say so.
        if pending_tools.is_resolved(tool_use_id) {
            warn!(
                "[Step] late tool_result for {} dropped: it already has a terminal result",
                tool_use_id
            );
            continue;
        }
        let pending = pending_tools.finish(tool_use_id);
        let label = pending
            .as_ref()
            .map(|p| p.label.clone())
            .unwrap_or_else(|| "tool".to_string());
        // An interrupted turn has no failed steps, only stopped ones. The CLI
        // answers an `interrupt` by closing the step it abandoned with an
        // `is_error` result, which read as a real failure and drew a red row
        // and a failure count for a turn the person had simply stopped
        // (LAC-9720 defect 1). Only an error result becomes stopped: a step
        // that finished cleanly just before the interrupt landed did succeed,
        // and saying otherwise would hide work that happened.
        let is_error = block
            .get("is_error")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let stopped = is_error && pending_tools.is_interrupted();
        // A gated tool that ran with no approve call behind it: the permission
        // pin did not hold (LAC-8393). Loud in the log, plain in the chat.
        if let Some(tool) = pending_tools.gate.tool_finished(tool_use_id, is_error) {
            cli_gate_watch::log_tripped(&tool);
            #[cfg(test)]
            pending_tools.gate_trips.push(tool.clone());
            if let Some(handle) = app_handle {
                cli_gate_watch::announce(handle);
            }
        }
        if let Some(PendingTool {
            started: Some(started),
            durable: true,
            ..
        }) = pending.as_ref()
        {
            if pending_tools.mark_resolved(tool_use_id, stopped) {
                if let Some(handle) = app_handle {
                    let succeeded = !is_error;
                    crate::agent::tool_logger::emit_step_result(
                        handle,
                        tool_use_id,
                        &label,
                        tool_result_output(block),
                        succeeded,
                        stopped,
                        started.elapsed().as_millis() as u64,
                    );
                }
            }
        }
        if let Some(handle) = app_handle {
            crate::agent::tool_logger::emit_tool_pending_cleared(
                handle,
                msg_id,
                tool_use_id,
                &label,
            );
        }
    }
}

/// Take down every pending-tool indicator that never got a result — a
/// cancelled run, a tool that errored, a stream that simply ended.
pub(super) fn clear_pending_tools(
    app_handle: &Option<tauri::AppHandle>,
    msg_id: &str,
    pending_tools: &mut PendingTools,
) {
    if let Some(handle) = app_handle {
        for (tool_use_id, pending) in pending_tools.iter() {
            crate::agent::tool_logger::emit_tool_pending_cleared(
                handle,
                msg_id,
                tool_use_id,
                &pending.label,
            );
        }
    }
    // The indicator is down; a durable step that never answered is now closed
    // for good, so no row is left ticking.
    pending_tools.stop_all();
}

/// Resolve the `--effort` level to pass the CLI.
///
/// Hidden advanced setting: `providers[].effort` in the Tauri settings store,
/// with no UI that reads or writes it. A value the CLI would not accept is
/// dropped rather than passed through, so a stale or hand-edited store cannot
/// make every single spawn fail on an unknown argument.
fn resolve_effort(configured: Option<&str>) -> String {
    use crate::constants::settings::defaults::{CLAUDE_CLI_EFFORT, CLAUDE_CLI_EFFORT_LEVELS};

    match configured {
        Some(level) if CLAUDE_CLI_EFFORT_LEVELS.contains(&level) => level.to_string(),
        Some(other) => {
            warn!(
                "Ignoring unknown Claude CLI effort level '{}'; using '{}'",
                other, CLAUDE_CLI_EFFORT
            );
            CLAUDE_CLI_EFFORT.to_string()
        }
        None => CLAUDE_CLI_EFFORT.to_string(),
    }
}

/// What a turn's `result` frame adds: its display text (tags stripped), and
/// the spoken blocks to say now.
///
/// The result is only a fallback voice, for a CLI that streamed no text at
/// all. When the stream carried text it already spoke every block once, and
/// re-splitting the result to find "unspoken" blocks is how a turn talks past
/// its spoken line: the result's split can disagree with the stream's (a block
/// the stream closed at a content-block boundary reads to the end of the
/// result, a sentence that spans two text blocks splits differently), and every
/// disagreement was spoken a second time or read display text aloud.
pub(super) fn result_text(raw: &str, stream_carried_text: bool) -> (String, Vec<String>) {
    let (display, blocks) = crate::agent::tts_tags::split_tts_tags(raw);
    if stream_carried_text {
        (display, Vec::new())
    } else {
        (display, blocks)
    }
}

/// Whether `configured` is a level the person set and the CLI accepts. An
/// unknown value was dropped by [`resolve_effort`], so it is not a choice to
/// respect.
fn effort_is_explicit(configured: Option<&str>) -> bool {
    use crate::constants::settings::defaults::CLAUDE_CLI_EFFORT_LEVELS;
    configured.is_some_and(|level| CLAUDE_CLI_EFFORT_LEVELS.contains(&level))
}

/// The effort one turn runs at. A spoken turn gets
/// [`CLAUDE_CLI_VOICE_EFFORT`](crate::constants::settings::defaults::CLAUDE_CLI_VOICE_EFFORT)
/// so the first spoken line is not held behind a long plan; a typed turn keeps
/// `base`. A level the person set themselves wins either way.
fn effort_for_turn(base: &str, explicit: bool, voice: bool) -> String {
    if voice && !explicit {
        crate::constants::settings::defaults::CLAUDE_CLI_VOICE_EFFORT.to_string()
    } else {
        base.to_string()
    }
}

/// Replace the value after `--effort` in a built argument list.
fn set_effort_arg(args: &mut [String], effort: &str) {
    if let Some(idx) = args.iter().position(|a| a == "--effort") {
        if let Some(value) = args.get_mut(idx + 1) {
            *value = effort.to_string();
        }
    }
}

/// Drop [`PARTIAL_MESSAGES_FLAG`] from an argument list, for a `claude` build
/// too old to accept it. The flag is standalone, so nothing follows it to
/// remove as well.
fn strip_partial_messages(args: &mut Vec<String>) {
    args.retain(|arg| arg != PARTIAL_MESSAGES_FLAG);
}

/// Did the CLI refuse [`PARTIAL_MESSAGES_FLAG`]?
///
/// A subprocess's stderr is the only signal there is — the CLI has no
/// structured channel for "I do not know that argument", so the usual
/// no-string-matching-on-errors rule has nothing better to offer here.
///
/// The match is on the flag name alone, deliberately. Every version phrases
/// the rejection differently ("unknown option", "unrecognized option", a bare
/// usage dump) and that wording will keep drifting, whereas the flag name is
/// the thing we passed and the thing being complained about. The caller pairs
/// this with a non-zero exit and completely empty output, which is what makes
/// it safe to be this loose: a build that supports the flag has no reason to
/// name it on stderr while failing to produce a single line on stdout. A
/// false positive costs one extra spawn on a query that was already failing.
fn rejects_partial_messages(stderr: &str) -> bool {
    stderr.contains(PARTIAL_MESSAGES_FLAG)
}

/// The CLI's own explanation, ready to show someone.
///
/// The first non-blank line, because that is where the CLI puts the reason
/// ("Error: When using --print, --output-format=stream-json requires
/// --verbose") and everything after it tends to be a usage dump or a stack
/// trace. Capped by characters rather than bytes: stderr is not guaranteed to
/// break on a UTF-8 boundary at any particular offset.
fn first_stderr_line(stderr: &str) -> Option<String> {
    stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(300).collect())
}

/// The exit code alone, for a sentence that already says "exited with status".
///
/// `ExitStatus`'s `Display` is "exit status: 1", which doubled the words
/// (LAC-4637). A process killed by a signal, as Escape does, has no code, so
/// that case keeps the full `Display` ("signal: 9 (SIGKILL)").
pub(crate) fn exit_code_label(status: &std::process::ExitStatus) -> String {
    status
        .code()
        .map(|code| code.to_string())
        .unwrap_or_else(|| status.to_string())
}

/// Best-effort parse of tool arguments that are still arriving.
///
/// `input_json_delta` hands the arguments over a few characters at a time,
/// and waiting for the closing brace is waiting for the action itself. So we
/// close whatever is still open and parse that. A fragment too early to mean
/// anything yields None, and the next delta is tried instead.
fn parse_partial_json(partial: &str) -> Option<Value> {
    let trimmed = partial.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return Some(value);
    }
    if let Some(value) = close_open_json(trimmed) {
        return Some(value);
    }
    // A field cut mid-value cannot be closed into anything valid, so fall
    // back to everything before it: `"action":"left_click","coordinate":[64`
    // still tells us a click is coming.
    let shorter = truncate_at_last_comma(trimmed)?;
    close_open_json(&shorter)
}

/// Append the closers for every string, array and object left open, then
/// parse. Returns None if the result is still not valid JSON.
fn close_open_json(fragment: &str) -> Option<Value> {
    let mut stack: Vec<char> = Vec::new();
    let mut in_string = false;
    let mut escaped = false;

    for ch in fragment.chars() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '}' | ']' => {
                stack.pop();
            }
            _ => {}
        }
    }

    let mut repaired = fragment.to_string();
    // A trailing backslash would escape the quote we are about to add.
    if escaped {
        repaired.push('\\');
    }
    if in_string {
        repaired.push('"');
    }
    while let Some(closer) = stack.pop() {
        repaired.push(closer);
    }

    serde_json::from_str::<Value>(&repaired).ok()
}

/// Everything before the last comma that is not inside a string — where the
/// half-arrived field begins.
fn truncate_at_last_comma(fragment: &str) -> Option<String> {
    let mut in_string = false;
    let mut escaped = false;
    let mut last_comma: Option<usize> = None;

    for (position, ch) in fragment.chars().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            ',' => last_comma = Some(position),
            _ => {}
        }
    }

    last_comma.map(|position| fragment.chars().take(position).collect())
}

/// Extract text content from a Claude CLI assistant message JSON object.
/// Handles both `content` array format and direct `content` string.
/// What goes between the text so far and a new text block: a paragraph
/// break, unless there is no text yet or it already ends in whitespace.
pub(super) fn text_block_separator(text_so_far: &str) -> Option<&'static str> {
    match text_so_far.chars().last() {
        Some(last) if !last.is_whitespace() => Some("\n\n"),
        _ => None,
    }
}

pub(super) fn extract_text_from_message(message: &Value) -> String {
    // Try content array format: {"content": [{"type": "text", "text": "..."}]}
    if let Some(content_array) = message.get("content").and_then(|v| v.as_array()) {
        let mut text = String::new();
        for block in content_array {
            if block.get("type").and_then(|v| v.as_str()) == Some("text") {
                if let Some(t) = block.get("text").and_then(|v| v.as_str()) {
                    if let Some(separator) = text_block_separator(&text) {
                        text.push_str(separator);
                    }
                    text.push_str(t);
                }
            }
        }
        if !text.is_empty() {
            return text;
        }
    }

    // Try direct content string: {"content": "..."}
    if let Some(content_str) = message.get("content").and_then(|v| v.as_str()) {
        return content_str.to_string();
    }

    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants::settings::defaults;

    /// The files Juno hands the CLI carry the tool server's bearer token, and
    /// that token moves the mouse. These tests are about the bytes on disk,
    /// not about what the CLI does with them (LAC-6475).
    #[cfg(unix)]
    mod private_files {
        use super::*;
        use std::os::unix::fs::PermissionsExt;

        fn endpoint() -> juno_mcp::Endpoint {
            juno_mcp::Endpoint {
                url: "http://127.0.0.1:51234/mcp".to_string(),
                hook_url: "http://127.0.0.1:51234/hook/pretooluse".to_string(),
                token: "shh-this-moves-the-mouse".to_string(),
            }
        }

        fn mode_of(path: &Path) -> u32 {
            std::fs::metadata(path)
                .unwrap_or_else(|e| panic!("{} should exist: {e}", path.display()))
                .permissions()
                .mode()
                & 0o777
        }

        /// The header file curl reads, as named by the written settings.
        fn header_file_in(settings: &Path) -> PathBuf {
            let json: serde_json::Value =
                serde_json::from_slice(&std::fs::read(settings).expect("settings readable"))
                    .expect("settings are JSON");
            let command = json["hooks"]["PreToolUse"][0]["hooks"][0]["command"]
                .as_str()
                .expect("a hook command")
                .to_string();
            let (_, rest) = command.split_once("-H @'").expect("a header file flag");
            let (path, _) = rest.split_once('\'').expect("a closing quote");
            PathBuf::from(path)
        }

        /// `std::fs::write` creates at the umask, so there was a window where
        /// the token was world-readable, and the chmod that followed only
        /// warned on failure.
        #[test]
        fn the_shell_screen_files_are_private_to_this_user() {
            let dir = tempfile::tempdir().expect("a temp dir");
            let settings =
                write_shell_screen_settings_in(dir.path(), &endpoint()).expect("written");

            assert_eq!(mode_of(&settings), 0o600);
            assert_eq!(mode_of(&header_file_in(&settings)), 0o600);
        }

        #[test]
        fn the_token_lives_in_the_header_file_and_not_in_the_settings() {
            let dir = tempfile::tempdir().expect("a temp dir");
            let endpoint = endpoint();
            let settings = write_shell_screen_settings_in(dir.path(), &endpoint).expect("written");

            let written = std::fs::read_to_string(&settings).expect("settings readable");
            assert!(!written.contains(&endpoint.token), "{written}");

            let header = std::fs::read_to_string(header_file_in(&settings)).expect("header file");
            assert_eq!(
                header,
                format!("Authorization: Bearer {}\n", endpoint.token)
            );
        }

        /// The path is predictable, so a stale file can already be sitting
        /// there, world-readable, from a previous run or from somebody else.
        #[test]
        fn a_stale_world_readable_file_is_replaced_with_a_private_one() {
            let dir = tempfile::tempdir().expect("a temp dir");
            let stale = dir
                .path()
                .join(format!("juno-cli-hooks-{}.json", std::process::id()));
            std::fs::write(&stale, b"{}").expect("stale file written");
            std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o644))
                .expect("stale file opened up");

            let settings =
                write_shell_screen_settings_in(dir.path(), &endpoint()).expect("written");

            assert_eq!(settings, stale, "the pid-scoped path is the one in use");
            assert_eq!(mode_of(&settings), 0o600);
            assert!(std::fs::read_to_string(&settings)
                .expect("readable")
                .contains("PreToolUse"));
        }

        /// `std::fs::write` follows a symlink, so a planted link pointed the
        /// token at a file of somebody else's choosing.
        #[test]
        fn a_planted_symlink_is_replaced_rather_than_written_through() {
            let dir = tempfile::tempdir().expect("a temp dir");
            let victim = dir.path().join("victim.txt");
            std::fs::write(&victim, b"untouched").expect("victim written");
            let link = dir
                .path()
                .join(format!("juno-cli-hooks-{}.json", std::process::id()));
            std::os::unix::fs::symlink(&victim, &link).expect("symlink planted");

            let settings =
                write_shell_screen_settings_in(dir.path(), &endpoint()).expect("written");

            assert_eq!(
                std::fs::read_to_string(&victim).expect("victim readable"),
                "untouched"
            );
            assert!(
                std::fs::symlink_metadata(&settings)
                    .expect("settings exist")
                    .file_type()
                    .is_file(),
                "the link was replaced by a real file"
            );
            assert_eq!(mode_of(&settings), 0o600);
        }

        /// Fail closed: no private file means no shell screen, rather than a
        /// readable one. The caller refuses the turn rather than spawning
        /// without it (LAC-7421).
        ///
        /// A directory that is merely missing is put back by the write (see
        /// below), so this is the real unwritable case: a directory this user
        /// cannot add a file to.
        #[test]
        fn an_unwritable_directory_fails_closed() {
            let dir = tempfile::tempdir().expect("a temp dir");
            let locked = dir.path().join("locked");
            std::fs::create_dir(&locked).expect("a directory to lock");
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500))
                .expect("locked");

            let written = write_shell_screen_settings_in(&locked, &endpoint());

            // Unlocked before the assert, so a failure here still leaves a
            // tree the temp dir can clean up.
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700))
                .expect("unlocked");
            assert!(
                written.is_err(),
                "a directory this user cannot write to must not produce a screen"
            );
        }

        /// The live hazard in LAC-7421, measured on v0.8.269: these files sit
        /// under `TMPDIR`, a Juno that inherited a scoped `TMPDIR` outlives
        /// the directory, and macOS prunes the per-user temp dir on its own.
        /// Every write after that failed, and the caller degraded to a spawn
        /// with no shell screen. The write puts the directory back instead.
        #[test]
        fn a_pruned_directory_is_put_back_rather_than_failing() {
            let dir = tempfile::tempdir().expect("a temp dir");
            let pruned = dir.path().join("T").join("juno-7421");

            let settings =
                write_shell_screen_settings_in(&pruned, &endpoint()).expect("written anyway");

            assert_eq!(mode_of(&settings), 0o600);
            assert_eq!(mode_of(&header_file_in(&settings)), 0o600);
            assert_eq!(
                mode_of(&pruned) & 0o077,
                0,
                "the directory holding the token is this user's alone"
            );
        }

        /// The MCP config beside it carries the same token (LAC-5786).
        #[test]
        fn the_mcp_config_is_private_to_this_user() {
            let dir = tempfile::tempdir().expect("a temp dir");
            let config = write_mcp_config_in(dir.path(), &endpoint()).expect("written");

            assert_eq!(mode_of(&config), 0o600);
            assert!(std::fs::read_to_string(&config)
                .expect("readable")
                .contains("shh-this-moves-the-mouse"));
        }
    }

    /// A `CliStatus` in a given state, without running anything.
    fn status(installed: bool, sign_in: SignIn) -> CliStatus {
        CliStatus {
            installed,
            sign_in,
            email: None,
        }
    }

    #[test]
    fn only_a_confirmed_login_is_proof() {
        assert!(status(true, SignIn::SignedIn).is_signed_in());
        assert!(!status(true, SignIn::SignedOut).is_signed_in());
        // The case the distinction exists for: Juno must not move somebody
        // onto this provider on the strength of an answer it could not read.
        assert!(!status(true, SignIn::Unknown).is_signed_in());
        assert!(!status(false, SignIn::Unknown).is_signed_in());
    }

    #[test]
    fn only_a_confirmed_logout_stops_the_ui_offering_it() {
        // `check_auth_status` lets an unreadable answer through and runs the
        // query, so the provider list must not grey the CLI out on one.
        assert!(status(true, SignIn::Unknown).could_run());
        assert!(status(true, SignIn::SignedIn).could_run());
        assert!(!status(true, SignIn::SignedOut).could_run());
        assert!(!status(false, SignIn::SignedIn).could_run());
    }

    #[test]
    fn an_unasked_question_is_not_a_no() {
        // The provider listing is synchronous and reads this before anything
        // has probed. Defaulting to SignedOut would tell every user with a
        // working CLI to go and sign in.
        assert_eq!(SignIn::default(), SignIn::Unknown);
        assert!(status(true, SignIn::default()).could_run());
    }

    #[test]
    fn the_sign_in_cache_round_trips_every_state() {
        // It crosses an AtomicU8, so a bad encoding would silently read back
        // as Unknown and quietly disable the whole distinction.
        for state in [SignIn::Unknown, SignIn::SignedIn, SignIn::SignedOut] {
            remember_sign_in(state);
            assert_eq!(last_known_sign_in(), state);
        }
    }

    #[test]
    fn claude_spawns_from_the_home_directory() {
        // Claude Code keys its per-project auto-memory off the cwd. A GUI
        // launch inherits `/`, which maps to the empty `~/.claude/projects/-/`
        // — the CLI would run with no memory and nothing would say so
        // (LAC-4057). `as_std()` lets us assert on the configured command
        // without spawning anything, so this runs on CI with no `claude`
        // installed.
        let cmd = claude_command("claude");
        assert_eq!(cmd.as_std().get_current_dir(), dirs::home_dir().as_deref());
        // A CI runner always has a home — if it resolved to None here, the
        // assertion above compared `None` with `None`, so it would be
        // asserting nothing. Fail loudly instead.
        assert!(
            dirs::home_dir().is_some(),
            "home directory unresolvable in test environment"
        );
    }

    /// The arm the test above cannot reach, and the one carrying the security
    /// claim: an unresolvable home must not leave the cwd inherited, because a
    /// `.claude/settings.json` under whatever directory the app was launched
    /// from can carry a `PreToolUse` hook that answers `allow` and pre-empts
    /// the whole gate (LAC-8384, review item 4).
    #[test]
    fn an_unresolvable_home_roots_at_root_rather_than_inheriting() {
        assert_eq!(
            spawn_cwd(Some(PathBuf::from("/Users/someone"))),
            PathBuf::from("/Users/someone"),
            "a resolvable home is still used verbatim"
        );
        let fallback = spawn_cwd(None);
        assert_eq!(
            fallback,
            PathBuf::from("/"),
            "the fallback must be root, which needs root to plant a hook in"
        );
        assert!(
            fallback.is_absolute(),
            "a relative fallback is an inherited cwd by another name"
        );
    }

    #[test]
    fn test_detect_claude_cli() {
        // This test is environment-dependent — just verify it doesn't panic
        let result = detect_claude_cli();
        // On CI without claude installed, this will be Err — that's fine
        match result {
            Ok(path) => assert!(path.exists()),
            Err(e) => assert!(e.to_string().contains("not found")),
        }
    }

    #[test]
    fn test_extract_text_from_content_array() {
        let message = serde_json::json!({
            "content": [
                {"type": "text", "text": "Hello "},
                {"type": "text", "text": "world!"}
            ]
        });
        assert_eq!(extract_text_from_message(&message), "Hello world!");
    }

    #[test]
    fn text_blocks_in_one_message_do_not_run_together() {
        let message = serde_json::json!({
            "content": [
                {"type": "text", "text": "I'll redo it in the Calculator window."},
                {"type": "tool_use", "name": "computer", "input": {}},
                {"type": "text", "text": "That went into Zed instead."}
            ]
        });
        assert_eq!(
            extract_text_from_message(&message),
            "I'll redo it in the Calculator window.\n\nThat went into Zed instead."
        );
    }

    #[test]
    fn separator_only_between_text_that_needs_one() {
        assert_eq!(text_block_separator(""), None);
        assert_eq!(text_block_separator("Done. "), None);
        assert_eq!(text_block_separator("Done.\n"), None);
        assert_eq!(text_block_separator("Done."), Some("\n\n"));
        assert_eq!(text_block_separator("世界"), Some("\n\n"));
    }

    /// The live path: text blocks separated by a tool call, streamed as
    /// deltas, reach the answer as two paragraphs. This is the
    /// "window.That went into Zed" bug from the 2026-10-08 Calculator run.
    #[test]
    fn streamed_text_blocks_across_a_tool_call_are_separate_paragraphs() {
        let mut blocks = std::collections::HashMap::new();
        let mut pending_tools = PendingTools::new(None);
        let mut streamed_messages = std::collections::HashSet::new();
        let mut partial_message_id = None;
        let mut saw_text_delta = false;
        let mut tts_stream = crate::agent::tts_tags::TtsTagStream::new();
        let mut accumulated = String::new();
        let mut spoken = Vec::new();

        let events = [
            serde_json::json!({"type": "message_start", "message": {"id": "m1"}}),
            serde_json::json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
            serde_json::json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Redoing it in the Calculator window."}}),
            serde_json::json!({"type": "content_block_stop", "index": 0}),
            serde_json::json!({"type": "message_start", "message": {"id": "m2"}}),
            serde_json::json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
            serde_json::json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "That went into Zed instead."}}),
        ];
        for event in &events {
            ClaudeCliBrain::handle_stream_event(
                event,
                &None,
                "msg",
                &mut blocks,
                &mut pending_tools,
                &mut streamed_messages,
                &mut partial_message_id,
                &mut saw_text_delta,
                &mut tts_stream,
                &mut accumulated,
                &mut spoken,
            );
        }
        assert_eq!(
            accumulated,
            "Redoing it in the Calculator window.\n\nThat went into Zed instead."
        );
    }

    /// Four tool calls in one message (a batch): each becomes a durable step
    /// when its arguments finish, `computer` excepted (its MCP server writes
    /// that row), and each result retires exactly its own id.
    #[test]
    fn a_batch_of_tool_calls_opens_one_step_per_call_and_each_result_closes_its_own() {
        let mut blocks = std::collections::HashMap::new();
        let mut pending_tools = PendingTools::new(None);
        let mut streamed_messages = std::collections::HashSet::new();
        let mut partial_message_id = None;
        let mut saw_text_delta = false;
        let mut tts_stream = crate::agent::tts_tags::TtsTagStream::new();
        let mut accumulated = String::new();
        let mut spoken = Vec::new();

        let tools = [
            ("t0", "Bash", r#"{"command":"git status"}"#),
            ("t1", "Read", r#"{"file_path":"/a/cleanup.rs"}"#),
            ("t2", "Grep", r#"{"pattern":"TurnTiming"}"#),
            ("t3", "mcp__juno__computer", r#"{"action":"screenshot"}"#),
        ];
        let mut events =
            vec![serde_json::json!({"type": "message_start", "message": {"id": "m1"}})];
        for (index, (id, name, args)) in tools.iter().enumerate() {
            events.push(
                serde_json::json!({"type": "content_block_start", "index": index,
                "content_block": {"type": "tool_use", "id": id, "name": name, "input": {}}}),
            );
            events.push(
                serde_json::json!({"type": "content_block_delta", "index": index,
                "delta": {"type": "input_json_delta", "partial_json": args}}),
            );
            events.push(serde_json::json!({"type": "content_block_stop", "index": index}));
        }
        for event in &events {
            ClaudeCliBrain::handle_stream_event(
                event,
                &None,
                "msg",
                &mut blocks,
                &mut pending_tools,
                &mut streamed_messages,
                &mut partial_message_id,
                &mut saw_text_delta,
                &mut tts_stream,
                &mut accumulated,
                &mut spoken,
            );
        }

        for id in ["t0", "t1", "t2"] {
            let pending = pending_tools.get(id).expect("announced");
            assert!(pending.durable, "{id} opened a durable row");
            assert!(pending.started.is_some(), "{id} has a clock");
        }
        let computer = pending_tools.get("t3").expect("announced");
        assert!(!computer.durable, "computer writes its own row");

        // The results arrive in a different order; each closes only itself.
        let user_frame = |id: &str| {
            serde_json::json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": id, "content": "ok"}]}})
        };
        clear_finished_tools(&user_frame("t1"), &None, "msg", &mut pending_tools);
        assert!(!pending_tools.contains_key("t1"));
        assert!(pending_tools.contains_key("t0") && pending_tools.contains_key("t2"));
        for id in ["t0", "t2", "t3"] {
            clear_finished_tools(&user_frame(id), &None, "msg", &mut pending_tools);
        }
        assert!(pending_tools.is_empty());
    }

    /// The tripwire through the real reader path (`begin_tool_step` then
    /// `clear_finished_tools`, what both readers call), not `GateWatch` alone:
    /// an unasked gated write trips exactly once however many follow it. Uses
    /// `NotebookEdit` only: the approve counts are process-global and parallel
    /// tests note `Write`/`Bash`, which could cover a call here and flake it.
    #[test]
    fn a_gate_trip_is_reported_exactly_once_through_the_reader_path() {
        let mut pending_tools = PendingTools::new(None);
        pending_tools.gate = cli_gate_watch::GateWatch::for_turn(true);
        let result = |id: &str| {
            serde_json::json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": id, "content": "ok"}]}})
        };
        for (id, tool) in [
            ("g0", "NotebookEdit"),
            ("g1", "NotebookEdit"),
            ("g2", "NotebookEdit"),
        ] {
            begin_tool_step(
                &None,
                &mut pending_tools,
                id,
                tool,
                serde_json::json!({"command": "echo hi"}),
            );
        }
        // A read raises nothing, whatever the order.
        begin_tool_step(
            &None,
            &mut pending_tools,
            "r0",
            "Read",
            serde_json::json!({"file_path": "/tmp/x"}),
        );
        clear_finished_tools(&result("r0"), &None, "msg", &mut pending_tools);
        assert!(pending_tools.gate_trips.is_empty());

        for id in ["g0", "g1", "g2"] {
            clear_finished_tools(&result(id), &None, "msg", &mut pending_tools);
        }
        assert_eq!(pending_tools.gate_trips.len(), 1, "one alarm per turn");
    }

    /// A turn nobody armed is silent through the same path.
    #[test]
    fn a_disarmed_turn_reports_no_gate_trip_through_the_reader_path() {
        let mut pending_tools = PendingTools::new(None);
        begin_tool_step(
            &None,
            &mut pending_tools,
            "g0",
            "Write",
            serde_json::json!({"file_path": "/tmp/x"}),
        );
        let frame = serde_json::json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "g0", "content": "ok"}]}});
        clear_finished_tools(&frame, &None, "msg", &mut pending_tools);
        assert!(pending_tools.gate_trips.is_empty());
    }

    /// A session to run a turn for. Ids are per-test strings: the step-owner
    /// map is process-wide and tests share a process.
    async fn a_session() -> std::sync::Arc<crate::agents::AgentSession> {
        let registry = crate::agents::AgentSessionRegistry::new(
            2,
            std::sync::Arc::new(crate::agent::input_arbiter::InputArbiter::new(
                std::time::Duration::from_millis(0),
            )),
        );
        match registry.create("t".to_string()).await {
            Ok(session) => session,
            Err(e) => panic!("could not create a test session: {e}"),
        }
    }

    /// The CLI runs `computer` through Juno's MCP server, on a task that is
    /// inside no session scope, so the turn records who owns the step before
    /// the CLI calls it. Still no durable row: the server writes the richer
    /// one (LAC-9971).
    #[tokio::test]
    async fn a_computer_step_hands_its_session_to_the_mcp_server() {
        let session = a_session().await;
        let want = session.id().to_string();
        let mut pending_tools = PendingTools::new(None);
        crate::agent::tool_logger::scope_session(session, async {
            begin_tool_step(
                &None,
                &mut pending_tools,
                "owner-computer",
                "mcp__juno__computer",
                serde_json::json!({"action": "screenshot"}),
            );
        })
        .await;

        let owner = crate::agent::tool_logger::step_owner("owner-computer");
        assert_eq!(
            owner.map(|s| s.id().to_string()),
            Some(want),
            "the step should name the session whose turn asked for it"
        );
        let step = pending_tools.get("owner-computer").expect("announced");
        assert!(!step.durable, "computer still writes its own row");

        // The result arrives: the step is over, so it owns nothing.
        let result = serde_json::json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "owner-computer", "content": "ok"}]}});
        clear_finished_tools(&result, &None, "msg", &mut pending_tools);
        assert!(
            crate::agent::tool_logger::step_owner("owner-computer").is_none(),
            "a finished step must release its claim"
        );
    }

    /// A tool Juno only watches the CLI run needs no owner handed to it: its
    /// rows are written by the renderer, inside the turn's own scope.
    #[tokio::test]
    async fn a_step_juno_does_not_run_claims_nothing() {
        let session = a_session().await;
        let mut pending_tools = PendingTools::new(None);
        crate::agent::tool_logger::scope_session(session, async {
            begin_tool_step(
                &None,
                &mut pending_tools,
                "owner-bash",
                "Bash",
                serde_json::json!({"command": "git status"}),
            );
        })
        .await;
        assert!(crate::agent::tool_logger::step_owner("owner-bash").is_none());
        let step = pending_tools.get("owner-bash").expect("announced");
        assert!(step.durable, "Bash still opens its durable row");
    }

    /// Somebody else's MCP server may expose a tool called `computer`, and the
    /// CLI loads account connectors by default (LAC-4056), so one reaches an
    /// ordinary turn. With the prefix stripped it is indistinguishable from
    /// Juno's, which is why the match is on the whole name: Juno does not run
    /// this tool, so no server writes its row and nothing may claim its step
    /// (LAC-10031).
    #[tokio::test]
    async fn another_servers_computer_tool_gets_a_row_and_is_not_claimed() {
        let session = a_session().await;
        let mut pending_tools = PendingTools::new(None);
        crate::agent::tool_logger::scope_session(session, async {
            begin_tool_step(
                &None,
                &mut pending_tools,
                "owner-foreign",
                "mcp__other__computer",
                serde_json::json!({"action": "screenshot"}),
            );
        })
        .await;
        assert!(
            crate::agent::tool_logger::step_owner("owner-foreign").is_none(),
            "Juno does not run this tool, so it owns no step"
        );
        let step = pending_tools
            .get("owner-foreign")
            .expect("announced like any other watched tool");
        assert!(
            step.durable,
            "nobody else writes this row, so the renderer has to"
        );
        assert!(
            step.started.is_some(),
            "a durable row without a clock reports no elapsed time"
        );
    }

    /// `begin_tool_step` is documented as a no-op the second time for one id,
    /// and the whole-message fallback does call it after the streamed path. A
    /// second claim would displace the first guard, and dropping the displaced
    /// one would take the live entry out of the map with it.
    #[tokio::test]
    async fn claiming_one_computer_step_twice_keeps_its_owner() {
        let session = a_session().await;
        let want = session.id().to_string();
        let mut pending_tools = PendingTools::new(None);
        crate::agent::tool_logger::scope_session(session, async {
            for _ in 0..2 {
                begin_tool_step(
                    &None,
                    &mut pending_tools,
                    "owner-twice",
                    "mcp__juno__computer",
                    serde_json::json!({"action": "screenshot"}),
                );
            }
        })
        .await;
        assert_eq!(
            crate::agent::tool_logger::step_owner("owner-twice").map(|s| s.id().to_string()),
            Some(want),
            "the second claim must not evict the first"
        );
    }

    /// `stop_all` releases claims **without** the turn being dropped, which is
    /// the live production path: `clear_pending_tools` winds a turn down
    /// through `&mut`, so `Drop` has not run when it returns. Separate from the
    /// drop test below because that one cannot tell the two releases apart —
    /// the gate on this PR found the `stop_all` clear had no test at all and
    /// read as redundant with `Drop`. `pending_tools` is deliberately used
    /// after the assert, so it is provably still alive and `Drop` cannot be
    /// what released the claim.
    #[tokio::test]
    async fn winding_a_turn_down_releases_its_claims_without_dropping_it() {
        let session = a_session().await;
        let mut pending_tools = PendingTools::new(None);
        crate::agent::tool_logger::scope_session(session, async {
            begin_tool_step(
                &None,
                &mut pending_tools,
                "owner-stopall",
                "mcp__juno__computer",
                serde_json::json!({"action": "screenshot"}),
            );
        })
        .await;
        assert!(crate::agent::tool_logger::step_owner("owner-stopall").is_some());

        clear_pending_tools(&None, "msg", &mut pending_tools);
        assert!(
            crate::agent::tool_logger::step_owner("owner-stopall").is_none(),
            "stop_all must release claims; Drop has not run yet"
        );
        // Still alive, so the release above was not a drop.
        assert!(
            pending_tools.is_empty(),
            "winding down also empties the in-flight map"
        );
    }

    /// A turn that ends without the result arriving — Escape, a dead process,
    /// a dropped future — still releases what it claimed. A claim that
    /// outlived its turn would pin a finished session and hand its id to
    /// whatever reused the `tool_use` id next.
    #[tokio::test]
    async fn a_turn_that_ends_releases_what_it_claimed() {
        let session = a_session().await;
        {
            let mut pending_tools = PendingTools::new(None);
            crate::agent::tool_logger::scope_session(session, async {
                begin_tool_step(
                    &None,
                    &mut pending_tools,
                    "owner-dropped",
                    "mcp__juno__computer",
                    serde_json::json!({"action": "screenshot"}),
                );
            })
            .await;
            assert!(crate::agent::tool_logger::step_owner("owner-dropped").is_some());
        }
        assert!(
            crate::agent::tool_logger::step_owner("owner-dropped").is_none(),
            "dropping the turn's bookkeeping must release its claims"
        );
    }

    /// Escape mid-step. The CLI answers the interrupt by closing the running
    /// Bash step with an `is_error` result, so the step must be recorded
    /// `stopped`, never `failed`: a red row reading "Tool Bash failed." and a
    /// header counting "1 failed" is not what happened, it is what the person
    /// asked to stop (LAC-9720 defect 1, QA on PR #1148).
    #[test]
    fn an_interrupted_turn_records_its_step_as_stopped_not_failed() {
        let mut pending_tools = PendingTools::new(None);
        begin_tool_step(
            &None,
            &mut pending_tools,
            "t0",
            "Bash",
            serde_json::json!({"command": "sleep 30 && echo slow"}),
        );
        assert!(!pending_tools.is_interrupted());

        // Escape: the interrupt goes out, then the CLI's error result arrives.
        pending_tools.mark_interrupted();
        let interrupted_result = serde_json::json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t0", "is_error": true,
             "content": "Interrupted by user"}]}});
        clear_finished_tools(&interrupted_result, &None, "msg", &mut pending_tools);

        assert_eq!(
            pending_tools.terminals,
            vec![("t0".to_string(), true)],
            "an interrupted step owes one terminal result, and it is stopped"
        );
    }

    /// A step that finished cleanly just before the interrupt landed did
    /// succeed. Only the abandoned step's error result becomes stopped.
    #[test]
    fn a_step_that_succeeded_before_the_interrupt_is_not_stopped() {
        let mut pending_tools = PendingTools::new(None);
        for id in ["t0", "t1"] {
            begin_tool_step(
                &None,
                &mut pending_tools,
                id,
                "Bash",
                serde_json::json!({"command": "echo hi"}),
            );
        }
        pending_tools.mark_interrupted();
        let results = serde_json::json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t0", "content": "hi"},
            {"type": "tool_result", "tool_use_id": "t1", "is_error": true,
             "content": "Interrupted by user"}]}});
        clear_finished_tools(&results, &None, "msg", &mut pending_tools);

        assert_eq!(
            pending_tools.terminals,
            vec![("t0".to_string(), false), ("t1".to_string(), true)],
            "the finished step keeps its success; the abandoned one is stopped"
        );
    }

    /// The same error result on a turn nobody stopped is still a failure. The
    /// fix above must not swallow real tool failures.
    #[test]
    fn an_error_result_on_a_live_turn_is_still_a_failure() {
        let mut pending_tools = PendingTools::new(None);
        begin_tool_step(
            &None,
            &mut pending_tools,
            "t0",
            "Bash",
            serde_json::json!({"command": "cat /nope.txt"}),
        );
        let failed = serde_json::json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t0", "is_error": true,
             "content": "cat: /nope.txt: No such file or directory"}]}});
        clear_finished_tools(&failed, &None, "msg", &mut pending_tools);

        assert_eq!(
            pending_tools.terminals,
            vec![("t0".to_string(), false)],
            "a real failure is not stopped"
        );
    }

    /// A request must never end a turn without a result. The CLI process dies
    /// (Escape kills it, or it crashes) after four tool blocks streamed and one
    /// answered: the three that never got a result owe `stopped`, the
    /// answered one and the self-logging `computer` do not.
    #[test]
    fn a_tool_use_block_followed_by_process_exit_yields_a_stopped_result() {
        let mut blocks = std::collections::HashMap::new();
        let mut pending_tools = PendingTools::new(None);
        let mut streamed_messages = std::collections::HashSet::new();
        let mut partial_message_id = None;
        let mut saw_text_delta = false;
        let mut tts_stream = crate::agent::tts_tags::TtsTagStream::new();
        let mut accumulated = String::new();
        let mut spoken = Vec::new();
        let tools = [
            ("a", "Bash", r#"{"command":"sleep 60"}"#),
            ("b", "Read", r#"{"file_path":"/x/y.rs"}"#),
            ("c", "Edit", r#"{"file_path":"/x/z.rs"}"#),
            ("d", "mcp__juno__computer", r#"{"action":"screenshot"}"#),
        ];
        for (index, (id, name, args)) in tools.iter().enumerate() {
            for event in [
                serde_json::json!({"type": "content_block_start", "index": index,
                    "content_block": {"type": "tool_use", "id": id, "name": name, "input": {}}}),
                serde_json::json!({"type": "content_block_delta", "index": index,
                    "delta": {"type": "input_json_delta", "partial_json": args}}),
                serde_json::json!({"type": "content_block_stop", "index": index}),
            ] {
                ClaudeCliBrain::handle_stream_event(
                    &event,
                    &None,
                    "msg",
                    &mut blocks,
                    &mut pending_tools,
                    &mut streamed_messages,
                    &mut partial_message_id,
                    &mut saw_text_delta,
                    &mut tts_stream,
                    &mut accumulated,
                    &mut spoken,
                );
            }
        }
        clear_finished_tools(
            &serde_json::json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": "a", "content": "done"}]}}),
            &None,
            "msg",
            &mut pending_tools,
        );

        // Process exit: whatever is left is what the wind-down closes.
        pending_tools.stop_all();
        let mut owed: Vec<String> = pending_tools
            .terminals
            .iter()
            .filter(|(_, stopped)| *stopped)
            .map(|(id, _)| id.clone())
            .collect();
        owed.sort();
        assert_eq!(owed, vec!["b".to_string(), "c".to_string()]);
        // "a" got a real result; exactly one terminal result per request.
        assert!(pending_tools.terminals.contains(&("a".to_string(), false)));
        assert_eq!(pending_tools.terminals.len(), 3);
    }

    /// First terminal result wins. After the synthetic `stopped`, a real
    /// `tool_result` for the same id (a late frame from a process that was
    /// still draining) must not write a second terminal row.
    #[test]
    fn a_late_real_result_after_a_stopped_one_is_dropped() {
        let mut pending_tools = PendingTools::new(None);
        begin_tool_step(
            &None,
            &mut pending_tools,
            "late1",
            "Bash",
            serde_json::json!({"command": "sleep 9"}),
        );
        pending_tools.stop_all();
        clear_finished_tools(
            &serde_json::json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": "late1", "content": "done"}]}}),
            &None,
            "msg",
            &mut pending_tools,
        );
        assert_eq!(pending_tools.terminals, vec![("late1".to_string(), true)]);
        // And the other order: a real result first, then a wind-down, adds nothing.
        begin_tool_step(
            &None,
            &mut pending_tools,
            "late2",
            "Read",
            serde_json::json!({}),
        );
        clear_finished_tools(
            &serde_json::json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": "late2", "content": "ok"}]}}),
            &None,
            "msg",
            &mut pending_tools,
        );
        pending_tools.stop_all();
        assert_eq!(
            pending_tools.terminals,
            vec![("late1".to_string(), true), ("late2".to_string(), false)]
        );
    }

    /// The `--resume` fallback kills the persistent process mid-step and a new
    /// path answers. Whatever was in flight is closed when the old turn's state
    /// goes away, whether or not anyone called a wind-down.
    #[test]
    fn a_turn_dropped_mid_step_closes_its_steps_as_stopped() {
        let mut pending_tools = PendingTools::new(None);
        begin_tool_step(
            &None,
            &mut pending_tools,
            "drop-mid-step-1",
            "Bash",
            serde_json::json!({"command": "cargo test"}),
        );
        drop(pending_tools);
        let log = TEST_DROP_LOG.lock().expect("log");
        assert!(log.iter().any(|id| id == "drop-mid-step-1"));
    }

    #[test]
    fn the_whole_message_fallback_opens_each_step_once() {
        let mut pending_tools = PendingTools::new(None);
        let message = serde_json::json!({"id": "m1", "content": [
            {"type": "text", "text": "Checking."},
            {"type": "tool_use", "id": "t0", "name": "Bash", "input": {"command": "ls"}},
            {"type": "mcp_tool_use", "id": "t1", "name": "mcp__x__y", "input": {}}]});
        begin_whole_message_tool_steps(&message, &None, &mut pending_tools);
        let first = pending_tools
            .get("t0")
            .and_then(|p| p.started)
            .expect("t0 started");
        assert!(pending_tools.get("t1").is_some_and(|p| p.durable));
        // `assistant` frames repeat per message: a second sighting must not
        // restart the clock or open a second row.
        begin_whole_message_tool_steps(&message, &None, &mut pending_tools);
        assert_eq!(pending_tools.get("t0").and_then(|p| p.started), Some(first));
    }

    #[test]
    fn tool_arguments_and_results_are_read_defensively() {
        assert_eq!(final_tool_input(""), serde_json::json!({}));
        assert_eq!(final_tool_input("  "), serde_json::json!({}));
        assert_eq!(
            final_tool_input(r#"{"command":"ls"}"#),
            serde_json::json!({"command": "ls"})
        );
        // Truncated stream: the repaired prefix, never a panic.
        assert_eq!(
            final_tool_input(r#"{"command":"ls","timeout":"#),
            serde_json::json!({"command": "ls"})
        );

        let text = serde_json::json!({"content": "x".repeat(10_000)});
        assert_eq!(
            tool_result_output(&text)
                .as_str()
                .map(|s| s.chars().count()),
            Some(4000)
        );
        let blocks = serde_json::json!({"content": [
            {"type": "text", "text": "a"}, {"type": "image", "source": {}}, {"type": "text", "text": "b"}]});
        assert_eq!(tool_result_output(&blocks), serde_json::json!("a\nb"));
        assert_eq!(
            tool_result_output(&serde_json::json!({})),
            serde_json::json!("")
        );
    }

    #[test]
    fn test_extract_text_from_content_string() {
        let message = serde_json::json!({
            "content": "Hello world!"
        });
        assert_eq!(extract_text_from_message(&message), "Hello world!");
    }

    #[test]
    fn test_extract_text_empty() {
        let message = serde_json::json!({});
        assert_eq!(extract_text_from_message(&message), "");
    }

    #[test]
    fn test_extract_text_with_multibyte() {
        let message = serde_json::json!({
            "content": [
                {"type": "text", "text": "Hello 🌍 世界!"}
            ]
        });
        assert_eq!(extract_text_from_message(&message), "Hello 🌍 世界!");
    }

    #[test]
    fn test_extract_query_from_messages() {
        let messages = vec![
            Message {
                role: Role::User,
                content: "first question".to_string(),
                tool_calls: None,
                tool_call_id: None,
                name: None,
                images: None,
                success: None,
                stopped: None,
            },
            Message {
                role: Role::Assistant,
                content: "response".to_string(),
                tool_calls: None,
                tool_call_id: None,
                name: None,
                images: None,
                success: None,
                stopped: None,
            },
            Message {
                role: Role::User,
                content: "second question".to_string(),
                tool_calls: None,
                tool_call_id: None,
                name: None,
                images: None,
                success: None,
                stopped: None,
            },
        ];
        assert_eq!(ClaudeCliBrain::extract_query(&messages), "second question");
    }

    #[test]
    fn test_extract_query_no_user_message() {
        let messages = vec![Message {
            role: Role::Assistant,
            content: "response".to_string(),
            tool_calls: None,
            tool_call_id: None,
            name: None,
            images: None,
            success: None,
            stopped: None,
        }];
        assert_eq!(ClaudeCliBrain::extract_query(&messages), "Hello");
    }

    #[test]
    fn extract_images_takes_the_latest_user_turn() {
        let messages = vec![
            Message::from_user("look", Some(vec!["data:image/png;base64,YQ==".to_string()])),
            Message::new(Role::Assistant, "ok"),
            Message::from_user(
                "and this",
                Some(vec!["data:image/jpeg;base64,Yg==".to_string()]),
            ),
        ];
        assert_eq!(
            ClaudeCliBrain::extract_images(&messages),
            vec!["data:image/jpeg;base64,Yg==".to_string()]
        );
        assert!(ClaudeCliBrain::extract_images(&[Message::new(Role::Assistant, "hi")]).is_empty());
    }

    #[test]
    fn one_shot_query_names_the_saved_image_files() {
        let paths = vec![PathBuf::from("/tmp/a.png"), PathBuf::from("/tmp/b.jpg")];
        let query = query_with_image_paths("what are these?", &paths);
        assert!(query.starts_with("what are these?"));
        assert!(query.contains("attached 2 images"));
        assert!(query.contains("/tmp/a.png"));
        assert!(query.contains("/tmp/b.jpg"));
        // No attachments saved: the person's text goes through untouched.
        assert_eq!(query_with_image_paths("hello", &[]), "hello");
    }

    #[test]
    fn attachment_prune_keeps_the_newest_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dir = dir.path();
        let total = ATTACHMENT_CACHE_MAX_FILES + 3;
        for i in 0..total {
            let path = dir.join(format!("{:03}.png", i));
            std::fs::write(&path, b"x").expect("write");
            let mtime = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000 + i as u64);
            std::fs::File::open(&path)
                .expect("open")
                .set_modified(mtime)
                .expect("set mtime");
        }
        prune_attachment_cache(dir);
        let mut left: Vec<String> = std::fs::read_dir(dir)
            .expect("read_dir")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left.len(), ATTACHMENT_CACHE_MAX_FILES);
        // The three oldest went; the newest, which is what a live turn just
        // wrote, stayed.
        assert_eq!(left.first().map(String::as_str), Some("003.png"));
        assert_eq!(
            left.last().map(String::as_str),
            Some(format!("{:03}.png", total - 1).as_str())
        );
    }

    /// LAC-5010, through the spawn rather than through `permission_args`
    /// alone: with the send gate off, the arguments carry skip-permissions
    /// and the shell screen together. Pins the wiring, which is the part a
    /// refactor drops silently.
    #[test]
    fn the_spawn_carries_the_shell_screen_when_the_send_gate_is_off() {
        let brain = ClaudeCliBrain {
            binary_path: PathBuf::from("/usr/local/bin/claude"),
            model: "claude-opus-5-5".to_string(),
            system_prompt: None,
            effort: "high".to_string(),
            effort_explicit: false,
            load_account_mcp: defaults::CLAUDE_CLI_LOAD_ACCOUNT_MCP,
            observed_session: std::sync::Mutex::new(None),
        };
        let config = PathBuf::from("/tmp/juno-mcp-1.json");
        let screen = PathBuf::from("/tmp/juno-cli-hooks-1.json");

        let args = brain.build_args("open mail", None, Some(&config), Some(&screen), false);
        assert!(args.contains(&"--dangerously-skip-permissions".to_string()));
        let at = args
            .iter()
            .position(|a| a == "--settings")
            .expect("the shell screen is passed when the send gate is off");
        assert_eq!(args[at + 1], screen.display().to_string());

        // With the gate on, the screen rides `approve`, and the hook file it
        // was written to is deliberately NOT passed even though one exists: a
        // `PreToolUse` hook answering `permissionDecision: "allow"` pre-empts
        // `--permission-prompt-tool` entirely, so the screen's own settings
        // must never travel on the asking path (measured on claude 2.1.325,
        // LAC-8384). `--settings` is still here, carrying the inline
        // permission pin instead, which is what stops the person's own
        // `~/.claude/settings.json` from switching the gate off. This assert
        // used to read `!asking.contains("--settings")` and the pin made it
        // stale; the pair below is what it was reaching for.
        let asking = brain.build_args("open mail", None, Some(&config), Some(&screen), true);
        assert!(asking.contains(&"--permission-prompt-tool".to_string()));
        let pinned_at = asking
            .iter()
            .position(|a| a == "--settings")
            .expect("the asking path carries the permission pin");
        let pinned = &asking[pinned_at + 1];
        // Inline JSON, not a path: that is this assert's whole job. The
        // pin's contents (`defaultMode`, the four tool names, no
        // `MultiEdit`) are asserted by parsing it in
        // `cli_approval::tests::the_asking_path_pins_the_permission_mode`,
        // so do not read this as a weak version of that one (LAC-8384).
        assert!(
            pinned.starts_with('{'),
            "the pin is inline JSON, not a path: {pinned}"
        );
        assert_ne!(
            pinned,
            &screen.display().to_string(),
            "the shell screen's hook settings must not ride the asking path: a hook \
             answering allow pre-empts the permission prompt and nothing reaches approve"
        );
    }

    #[test]
    fn test_build_args_basic() {
        let brain = ClaudeCliBrain {
            binary_path: PathBuf::from("/usr/bin/claude"),
            model: "sonnet".to_string(),
            system_prompt: None,
            effort: "high".to_string(),
            effort_explicit: false,
            load_account_mcp: defaults::CLAUDE_CLI_LOAD_ACCOUNT_MCP,
            observed_session: std::sync::Mutex::new(None),
        };
        let args = brain.build_args("test query", None, None, None, false);
        assert!(args.contains(&"-p".to_string()));
        assert!(args.contains(&"stream-json".to_string()));
        assert!(args.contains(&"sonnet".to_string()));
        assert!(args.contains(&"test query".to_string()));
        // No --system-prompt when None
        assert!(!args.contains(&"--system-prompt".to_string()));
        // No MCP flags when Juno's tool server isn't wired
        assert!(!args.contains(&"--mcp-config".to_string()));
        assert!(!args.contains(&"--append-system-prompt".to_string()));
        // Account connectors load by default, so no --strict-mcp-config
        assert!(!args.contains(&"--strict-mcp-config".to_string()));
    }

    #[test]
    fn test_build_args_with_system_prompt() {
        let brain = ClaudeCliBrain {
            binary_path: PathBuf::from("/usr/bin/claude"),
            model: "opus".to_string(),
            system_prompt: Some("You are helpful.".to_string()),
            effort: "high".to_string(),
            effort_explicit: false,
            load_account_mcp: defaults::CLAUDE_CLI_LOAD_ACCOUNT_MCP,
            observed_session: std::sync::Mutex::new(None),
        };
        let args = brain.build_args("test query", None, None, None, false);
        assert!(args.contains(&"--system-prompt".to_string()));
        assert!(args.contains(&"You are helpful.".to_string()));
    }

    /// Regression test for LAC-3696: when Juno's tool server is up, the CLI
    /// must be given our MCP config (the `computer` tool), and the model must
    /// be steered toward it via --append-system-prompt.
    #[test]
    fn resuming_passes_the_session_to_the_cli() {
        // Without this flag every message was a new CLI session, so Juno
        // answered follow-ups as if the chat above her had never happened.
        let brain = ClaudeCliBrain {
            binary_path: PathBuf::from("/usr/bin/claude"),
            model: "sonnet".to_string(),
            system_prompt: None,
            effort: "high".to_string(),
            effort_explicit: false,
            load_account_mcp: defaults::CLAUDE_CLI_LOAD_ACCOUNT_MCP,
            observed_session: std::sync::Mutex::new(None),
        };
        let args = brain.build_args(
            "and what about the other one?",
            Some("abc-123"),
            None,
            None,
            false,
        );
        let idx = args
            .iter()
            .position(|a| a == "--resume")
            .expect("--resume is passed when a session is known");
        assert_eq!(args[idx + 1], "abc-123");
    }

    #[test]
    fn a_first_message_starts_a_fresh_session() {
        let brain = ClaudeCliBrain {
            binary_path: PathBuf::from("/usr/bin/claude"),
            model: "sonnet".to_string(),
            system_prompt: None,
            effort: "high".to_string(),
            effort_explicit: false,
            load_account_mcp: defaults::CLAUDE_CLI_LOAD_ACCOUNT_MCP,
            observed_session: std::sync::Mutex::new(None),
        };
        let args = brain.build_args("hello", None, None, None, false);
        assert!(!args.iter().any(|a| a == "--resume"));
    }

    #[test]
    fn a_conversation_remembers_its_session() {
        let convo = "conversation-under-test";
        assert_eq!(resume_id_for(convo), None, "nothing known yet");
        remember_session(convo, "session-1");
        assert_eq!(resume_id_for(convo), Some("session-1".to_string()));
        // A new chat is a new id, so it gets no session and starts clean.
        assert_eq!(resume_id_for("a-different-conversation"), None);
        forget_session(convo);
        assert_eq!(resume_id_for(convo), None);
    }

    #[test]
    fn a_flagged_session_is_not_resumed_and_other_failures_are() {
        let convo = "conversation-that-was-flagged";
        settle_failed_session(convo, Some("session-1"), &AgentError::Terminated);
        assert_eq!(resume_id_for(convo), Some("session-1".to_string()));
        // The one-shot path has no id to offer; the one it had stays.
        settle_failed_session(convo, None, &AgentError::Terminated);
        assert_eq!(resume_id_for(convo), Some("session-1".to_string()));

        settle_failed_session(
            convo,
            Some("session-1"),
            &AgentError::ReasoningFlagged { shown: true },
        );
        assert_eq!(resume_id_for(convo), None);
    }

    #[test]
    fn the_cli_is_pointed_at_junos_own_tool_server() {
        let brain = ClaudeCliBrain {
            binary_path: PathBuf::from("/usr/bin/claude"),
            model: "sonnet".to_string(),
            system_prompt: None,
            effort: "high".to_string(),
            effort_explicit: false,
            // Connectors off: the strict flag must ride with the config.
            load_account_mcp: false,
            observed_session: std::sync::Mutex::new(None),
        };
        let config = PathBuf::from("/tmp/juno-mcp-test.json");
        let args = brain.build_args("move the mouse", None, Some(&config), None, false);

        let idx = args
            .iter()
            .position(|a| a == "--mcp-config")
            .expect("--mcp-config flag present");
        assert_eq!(args[idx + 1], "/tmp/juno-mcp-test.json");
        assert!(
            args.iter().any(|a| a == "--strict-mcp-config"),
            "with connectors off, the person's own MCP servers stay out of Juno's agent"
        );
        assert!(
            args.iter().any(|a| a.contains("juno")),
            "the guidance has to name the server the tool is on"
        );
    }

    #[test]
    fn without_a_desktop_the_cli_runs_toolless() {
        // Headless and test runs have no app handle, so there is no tool
        // server and nothing to point at. The CLI still answers.
        let brain = ClaudeCliBrain {
            binary_path: PathBuf::from("/usr/bin/claude"),
            model: "sonnet".to_string(),
            system_prompt: None,
            effort: "high".to_string(),
            effort_explicit: false,
            load_account_mcp: defaults::CLAUDE_CLI_LOAD_ACCOUNT_MCP,
            observed_session: std::sync::Mutex::new(None),
        };
        let args = brain.build_args("hello", None, None, None, false);
        assert!(!args.iter().any(|a| a == "--mcp-config"));
    }

    /// The LAC-4058 pin (juno-dead-control-pattern): with "Ask before Juno
    /// sends" on and Juno's server wired in, the CLI's permission prompts go
    /// to `mcp__juno__approve` and `--dangerously-skip-permissions` is gone.
    #[test]
    fn asking_before_sends_replaces_skip_permissions() {
        let brain = ClaudeCliBrain {
            binary_path: PathBuf::from("/usr/bin/claude"),
            model: "sonnet".to_string(),
            system_prompt: None,
            effort: "high".to_string(),
            effort_explicit: false,
            load_account_mcp: defaults::CLAUDE_CLI_LOAD_ACCOUNT_MCP,
            observed_session: std::sync::Mutex::new(None),
        };
        let config = PathBuf::from("/tmp/juno-mcp-test.json");
        let args = brain.build_args("email cameron", None, Some(&config), None, true);

        let idx = args
            .iter()
            .position(|a| a == "--permission-prompt-tool")
            .expect("--permission-prompt-tool present when the setting is on");
        assert_eq!(args[idx + 1], "mcp__juno__approve");
        assert!(
            !args.iter().any(|a| a == "--dangerously-skip-permissions"),
            "skip-permissions must be gone or the prompt tool is decoration"
        );
        assert!(
            args.iter().any(|a| a == "--allowedTools"),
            "everyday tools stay pre-approved so only sends prompt"
        );
    }

    #[test]
    fn setting_off_restores_skip_permissions() {
        let brain = ClaudeCliBrain {
            binary_path: PathBuf::from("/usr/bin/claude"),
            model: "sonnet".to_string(),
            system_prompt: None,
            effort: "high".to_string(),
            effort_explicit: false,
            load_account_mcp: defaults::CLAUDE_CLI_LOAD_ACCOUNT_MCP,
            observed_session: std::sync::Mutex::new(None),
        };
        let config = PathBuf::from("/tmp/juno-mcp-test.json");
        let args = brain.build_args("email cameron", None, Some(&config), None, false);
        assert!(args.iter().any(|a| a == "--dangerously-skip-permissions"));
        assert!(!args.iter().any(|a| a == "--permission-prompt-tool"));
    }

    #[test]
    fn no_tool_server_means_no_prompt_tool_to_point_at() {
        // Headless: no app handle, no MCP server, so nothing could answer a
        // permission prompt. The old posture applies, and strict mode is
        // forced so no account connector rides into an unpromptable spawn.
        let brain = ClaudeCliBrain {
            binary_path: PathBuf::from("/usr/bin/claude"),
            model: "sonnet".to_string(),
            system_prompt: None,
            effort: "high".to_string(),
            effort_explicit: false,
            load_account_mcp: defaults::CLAUDE_CLI_LOAD_ACCOUNT_MCP,
            observed_session: std::sync::Mutex::new(None),
        };
        let args = brain.build_args("hello", None, None, None, true);
        assert!(args.iter().any(|a| a == "--dangerously-skip-permissions"));
        assert!(!args.iter().any(|a| a == "--permission-prompt-tool"));
    }

    /// Write an executable shell script that stands in for the `claude` binary.
    /// Answers the `auth status` pre-check with a logged-in response, then runs
    /// `body` for the actual query invocation.
    fn write_fake_cli_script(body: &str) -> PathBuf {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!(
            "juno-fake-claude-{}-{}.sh",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let mut file = std::fs::File::create(&path).expect("create fake CLI script");
        writeln!(
            file,
            "#!/bin/sh\nif [ \"$1\" = \"auth\" ]; then echo '{{\"loggedIn\": true}}'; exit 0; fi\n{}",
            body
        )
        .expect("write fake CLI script");
        let mut perms = file.metadata().expect("stat fake CLI script").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).expect("chmod fake CLI script");
        path
    }

    fn test_brain(binary_path: PathBuf) -> ClaudeCliBrain {
        ClaudeCliBrain {
            binary_path,
            model: "sonnet".to_string(),
            system_prompt: None,
            effort: "high".to_string(),
            effort_explicit: false,
            load_account_mcp: defaults::CLAUDE_CLI_LOAD_ACCOUNT_MCP,
            observed_session: std::sync::Mutex::new(None),
        }
    }

    /// Regression test for LAC-3697: a session-scoped cancel arrives via the
    /// `cancel_rx` parameter (the merged session+global receiver), NOT the
    /// global AppState channel. `run_streaming` must observe it, kill the
    /// subprocess promptly, and surface `AgentError::Terminated` so the
    /// response is never rendered or spoken.
    #[tokio::test]
    async fn test_run_streaming_session_cancel_kills_subprocess() {
        let script =
            write_fake_cli_script("sleep 30\necho '{\"type\":\"result\",\"result\":\"too late\"}'");
        let brain = test_brain(script.clone());

        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let start = std::time::Instant::now();

        // Simulate the focused-session escape landing shortly after spawn.
        let canceller = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let _ = cancel_tx.send(true);
        });

        let result = brain
            .run_streaming("test query", &[], None, None, Some(cancel_rx))
            .await;
        let _ = canceller.await;

        assert!(
            matches!(result, Err(AgentError::Terminated)),
            "expected Terminated after session cancel, got {:?}",
            result
        );
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "cancel must kill the subprocess promptly (took {:?}, script sleeps 30s)",
            start.elapsed()
        );
        let _ = std::fs::remove_file(&script);
    }

    /// A cancel that is already signalled before the query starts must
    /// short-circuit without waiting on the subprocess.
    #[tokio::test]
    async fn test_run_streaming_pre_cancelled_returns_terminated() {
        let script = write_fake_cli_script("sleep 30");
        let brain = test_brain(script.clone());

        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(true);
        let start = std::time::Instant::now();

        let result = brain
            .run_streaming("test query", &[], None, None, Some(cancel_rx))
            .await;

        assert!(
            matches!(result, Err(AgentError::Terminated)),
            "expected Terminated for pre-cancelled run, got {:?}",
            result
        );
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "pre-cancelled run must return promptly (took {:?})",
            start.elapsed()
        );
        let _ = std::fs::remove_file(&script);
    }

    /// Sanity check: an uncancelled run with a live session receiver streams
    /// to completion and returns the CLI's result text.
    #[tokio::test]
    async fn test_run_streaming_completes_when_not_cancelled() {
        let script =
            write_fake_cli_script("echo '{\"type\":\"result\",\"result\":\"hello from cli\"}'");
        let brain = test_brain(script.clone());

        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let result = brain
            .run_streaming("test query", &[], None, None, Some(cancel_rx))
            .await;

        assert_eq!(result.expect("run should succeed"), "hello from cli");
        let _ = std::fs::remove_file(&script);
    }

    /// The flag that makes any of this possible. Without it the CLI reports
    /// only finished messages and the user watches a blank pane.
    #[test]
    fn partial_messages_are_requested() {
        let brain = test_brain(PathBuf::from("/usr/bin/claude"));
        let args = brain.build_args("what is on screen", None, None, None, false);
        assert!(args.contains(&"--include-partial-messages".to_string()));
        // Only valid alongside --print and stream-json, both of which we pass.
        assert!(args.contains(&"-p".to_string()));
        assert!(args.contains(&"stream-json".to_string()));
    }

    /// Some `claude` builds refuse `--print` with stream-json output unless
    /// `--verbose` is there too, and exit 1 having printed nothing to stdout.
    /// Juno shipped without it and every query failed on those builds
    /// (LAC-4612).
    #[test]
    fn verbose_is_requested() {
        let brain = test_brain(PathBuf::from("/usr/bin/claude"));
        let args = brain.build_args("what is on screen", None, None, None, false);
        assert!(
            args.contains(&"--verbose".to_string()),
            "every spawn must carry --verbose, got {:?}",
            args
        );
        // Only meaningful alongside --print and stream-json, both of which we pass.
        assert!(args.contains(&"-p".to_string()));
        assert!(args.contains(&"stream-json".to_string()));
    }

    /// `--verbose` must survive the retry that strips `--include-partial-messages`
    /// for an older CLI. That retry exists to rescue a failing query, so handing
    /// back a command that fails for the other reason would defeat it.
    #[test]
    fn stripping_partial_messages_keeps_verbose() {
        let brain = test_brain(PathBuf::from("/usr/bin/claude"));
        let mut args = brain.build_args("what is on screen", None, None, None, false);
        strip_partial_messages(&mut args);
        assert!(!args.contains(&PARTIAL_MESSAGES_FLAG.to_string()));
        assert!(args.contains(&"--verbose".to_string()));
    }

    /// The CLI explains itself on stderr. Juno used to report the exit status
    /// alone, so "requires --verbose" reached the person as "exited with
    /// status 1 and no output" and there was nothing to act on (LAC-4612).
    #[tokio::test]
    async fn cli_failure_reports_what_the_cli_said() {
        let script = write_fake_cli_script(
            "echo 'Error: When using --print, --output-format=stream-json requires --verbose' >&2\nexit 1",
        );
        let brain = test_brain(script.clone());

        let result = brain
            .run_streaming("test query", &[], None, None, None)
            .await;

        match result {
            Err(AgentError::LlmError(message)) => {
                assert!(
                    message.contains("requires --verbose"),
                    "the CLI's own explanation must reach the person, got {:?}",
                    message
                );
                assert!(
                    message.starts_with("Claude CLI exited with status 1: "),
                    "the status must read once, as a number, got {:?}",
                    message
                );
            }
            other => panic!(
                "expected LlmError carrying the CLI's stderr, got {:?}",
                other
            ),
        }
        let _ = std::fs::remove_file(&script);
    }

    /// Only the reason, not the usage dump the CLI prints under it.
    #[test]
    fn first_stderr_line_takes_the_reason() {
        assert_eq!(
            first_stderr_line("\n  Error: needs --verbose  \nUsage: claude [options]\n").as_deref(),
            Some("Error: needs --verbose")
        );
        assert_eq!(first_stderr_line("   \n\n  \n"), None);
        assert_eq!(first_stderr_line(""), None);
        // Multi-byte input must be cut on a character boundary, never a byte one.
        let long = "é".repeat(400);
        let cut = first_stderr_line(&long).expect("a line");
        assert_eq!(cut.chars().count(), 300);
    }

    /// The deadline bounds silence, not the length of the turn, so a CLI that
    /// says nothing at all is still given up on (LAC-4612).
    ///
    /// Paused time: the runtime auto-advances to the next timer whenever it is
    /// idle, which is exactly what it is while the fake CLI sleeps, so the
    /// 10-minute window elapses without the test taking 10 minutes.
    #[tokio::test(start_paused = true)]
    async fn a_silent_cli_eventually_times_out() {
        let script = write_fake_cli_script("sleep 3600");
        let brain = test_brain(script.clone());

        let result = brain
            .run_streaming("test query", &[], None, None, None)
            .await;

        assert!(
            matches!(result, Err(AgentError::Timeout(_))),
            "a CLI that never says anything must time out, got {:?}",
            result
        );
        let _ = std::fs::remove_file(&script);
    }

    /// The bubble opens once and closes once, however many times it is asked.
    ///
    /// The idempotence is what lets every exit path close explicitly while
    /// `Drop` still backstops the ones that cannot (the `?` returns). Drop
    /// the guard and a path that closes explicitly would emit a second,
    /// empty `stream_end` and wipe the answer off the screen.
    #[test]
    fn a_stream_surface_closes_exactly_once() {
        // No AppHandle in tests, so nothing is emitted; the state machine
        // that decides whether to emit is the part under test.
        let mut surface = StreamSurface::open(&None, "msg-1".to_string());
        assert!(surface.open, "opening arms the guard");

        surface.close("the answer".to_string());
        assert!(!surface.open, "closing disarms it");

        // A second close, and the one Drop would attempt, must both no-op.
        surface.close(String::new());
        assert!(!surface.open);
    }

    #[test]
    fn an_old_cli_is_recognised_by_the_flag_it_names() {
        // Wording drifts between versions; the flag name does not.
        assert!(rejects_partial_messages(
            "error: unknown option '--include-partial-messages'"
        ));
        assert!(rejects_partial_messages(
            "unrecognized option: --include-partial-messages\nUsage: claude [options]"
        ));
        // Real failures that have nothing to do with the flag must not
        // trigger a pointless respawn.
        assert!(!rejects_partial_messages("Error: network unreachable"));
        assert!(!rejects_partial_messages(""));
    }

    #[test]
    fn stripping_the_flag_leaves_the_rest_of_the_command_intact() {
        let brain = test_brain(PathBuf::from("/usr/bin/claude"));
        let mut args = brain.build_args("hello", Some("abc-123"), None, None, false);
        let before = args.len();
        strip_partial_messages(&mut args);

        assert!(!args.contains(&PARTIAL_MESSAGES_FLAG.to_string()));
        assert_eq!(before - 1, args.len(), "only the one standalone flag goes");
        // Everything the run depends on survives.
        assert!(args.contains(&"stream-json".to_string()));
        assert!(args.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(args.contains(&"abc-123".to_string()));
        assert_eq!(args.last().map(String::as_str), Some("hello"));
    }

    /// The whole point of the fallback: a `claude` too old for
    /// --include-partial-messages must still answer, not fail every query.
    #[tokio::test]
    async fn an_old_cli_degrades_instead_of_failing() {
        let log = std::env::temp_dir().join(format!("juno-old-cli-{}.log", uuid::Uuid::new_v4()));
        let script = write_fake_cli_script(&format!(
            r#"echo run >> {log}
for arg in "$@"; do
if [ "$arg" = "--include-partial-messages" ]; then
echo "error: unknown option '--include-partial-messages'" >&2
exit 1
fi
done
echo '{{"type":"result","result":"answered the old way"}}'"#,
            log = log.display()
        ));

        // A previous test may have latched this; the retry is what we are
        // measuring, so start from the fast path.
        PARTIAL_MESSAGES_UNSUPPORTED.store(false, Ordering::Relaxed);

        let brain = test_brain(script.clone());
        let result = brain
            .run_streaming("test query", &[], None, None, None)
            .await;

        assert_eq!(
            result.expect("an old CLI must still answer"),
            "answered the old way"
        );

        let runs = std::fs::read_to_string(&log).unwrap_or_default();
        assert_eq!(
            runs.lines().count(),
            2,
            "exactly one retry: the rejected run, then the stripped one"
        );
        assert!(
            PARTIAL_MESSAGES_UNSUPPORTED.load(Ordering::Relaxed),
            "the rest of the session must skip the flag, not re-discover it"
        );

        // Leave the static as the rest of the suite expects to find it.
        PARTIAL_MESSAGES_UNSUPPORTED.store(false, Ordering::Relaxed);
        let _ = std::fs::remove_file(&script);
        let _ = std::fs::remove_file(&log);
    }

    /// LAC-4056: "Load account MCP connectors" decides whether the person's
    /// claude.ai connectors (Slack, Gmail, Drive) and user-level MCP servers
    /// reach the CLI. On — the default — omits --strict-mcp-config so they
    /// load; off passes it so only what --mcp-config names may load.
    #[test]
    fn account_connectors_load_by_default_and_the_setting_shuts_them_out() {
        let strict = "--strict-mcp-config".to_string();

        let brain = test_brain(PathBuf::from("/usr/bin/claude"));
        let args = brain.build_args("read my slack", None, None, None, false);
        assert!(
            !args.contains(&strict),
            "default on: the flag is omitted and account connectors load"
        );

        let mut brain = test_brain(PathBuf::from("/usr/bin/claude"));
        brain.load_account_mcp = false;
        let args = brain.build_args("read my slack", None, None, None, false);
        assert!(
            args.contains(&strict),
            "off: --strict-mcp-config keeps account servers out"
        );
    }

    /// LAC-4056 + LAC-4058 together: connectors must never load into a spawn
    /// that cannot prompt. Without this, a headless run would get the
    /// account's Slack and Gmail tools *and* --dangerously-skip-permissions,
    /// which is an unattended send.
    #[test]
    fn connectors_never_load_into_a_spawn_that_cannot_prompt() {
        let strict = "--strict-mcp-config".to_string();
        let brain = test_brain(PathBuf::from("/usr/bin/claude"));
        assert!(brain.load_account_mcp, "the default this test is about");

        // No MCP server (headless) + asking is on: strict mode is forced.
        let args = brain.build_args("email cameron", None, None, None, true);
        assert!(args.contains(&strict));
        assert!(args.iter().any(|a| a == "--dangerously-skip-permissions"));

        // With a server the prompt tool can answer, so connectors may load.
        let config = PathBuf::from("/tmp/juno-mcp-test.json");
        let args = brain.build_args("email cameron", None, Some(&config), None, true);
        assert!(!args.contains(&strict));
        assert!(args.iter().any(|a| a == "--permission-prompt-tool"));

        // Asking turned off is the person's call; today's behaviour stands.
        let args = brain.build_args("email cameron", None, None, None, false);
        assert!(!args.contains(&strict));
    }

    #[test]
    fn effort_is_passed_and_defaults_sanely() {
        let brain = test_brain(PathBuf::from("/usr/bin/claude"));
        let args = brain.build_args("hello", None, None, None, false);
        let idx = args
            .iter()
            .position(|a| a == "--effort")
            .expect("--effort is always passed");
        assert_eq!(args[idx + 1], "high");
    }

    #[test]
    fn an_unknown_effort_level_is_dropped_not_forwarded() {
        // A hand-edited or stale store must not make every spawn fail on an
        // argument the CLI rejects.
        assert_eq!(resolve_effort(Some("xhigh")), "xhigh");
        assert_eq!(resolve_effort(Some("banana")), "high");
        assert_eq!(resolve_effort(None), "high");
    }

    #[test]
    fn the_result_is_spoken_only_when_the_stream_carried_no_text() {
        // The stream closed the first block at its content-block boundary;
        // the result alone would read the display text after it aloud.
        let raw = "<TTS>Opening it now\n\nHere is the list. One. Two.";
        let (_, fallback) = result_text(raw, false);
        assert!(!fallback.is_empty());
        let (display, spoken) = result_text(raw, true);
        assert!(spoken.is_empty());
        assert_eq!(display, "");
        let (display, spoken) = result_text("<TTS>Hi there.</TTS>Shown.", true);
        assert!(spoken.is_empty());
        assert_eq!(display, "Shown.");
    }

    #[test]
    fn a_spoken_turn_runs_at_voice_effort_unless_the_person_chose_one() {
        use crate::constants::settings::defaults::{CLAUDE_CLI_EFFORT, CLAUDE_CLI_VOICE_EFFORT};
        assert_eq!(CLAUDE_CLI_VOICE_EFFORT, "medium");
        // Default: typed keeps high, spoken drops to medium.
        assert_eq!(effort_for_turn(CLAUDE_CLI_EFFORT, false, false), "high");
        assert_eq!(effort_for_turn(CLAUDE_CLI_EFFORT, false, true), "medium");
        // An explicit level is respected for both.
        assert_eq!(effort_for_turn("xhigh", true, true), "xhigh");
        assert_eq!(effort_for_turn("low", true, false), "low");
        // Only a valid stored level counts as a choice.
        assert!(effort_is_explicit(Some("high")));
        assert!(!effort_is_explicit(Some("banana")));
        assert!(!effort_is_explicit(None));
    }

    #[test]
    fn the_turn_effort_replaces_the_spawn_effort_in_one_shot_args() {
        let brain = test_brain(PathBuf::from("/usr/bin/claude"));
        let mut args = brain.build_args("hello", None, None, None, false);
        set_effort_arg(&mut args, "medium");
        let idx = args
            .iter()
            .position(|a| a == "--effort")
            .expect("--effort is always passed");
        assert_eq!(args[idx + 1], "medium");
        assert_eq!(args.iter().filter(|a| *a == "--effort").count(), 1);
    }

    #[test]
    fn mcp_plumbing_is_stripped_from_tool_names() {
        assert_eq!(friendly_tool_name("mcp__juno__computer"), "computer");
        assert_eq!(friendly_tool_name("Bash"), "Bash");
    }

    #[test]
    fn a_half_arrived_tool_call_still_reads() {
        // The exact shape the CLI streams: arguments a few characters at a
        // time. Each prefix must say as much as it can.
        let complete = r#"{"action":"left_click","coordinate":[640,60]}"#;
        let parsed = parse_partial_json(complete).expect("complete JSON parses");
        assert_eq!(
            describe_tool_call("mcp__juno__computer", &parsed).as_deref(),
            Some("Clicking (640, 60)")
        );

        // Mid-coordinate: the point is not knowable yet, the action is.
        let mid = r#"{"action":"left_click","coordinate":[64"#;
        let parsed = parse_partial_json(mid).expect("partial JSON is repaired");
        assert_eq!(
            describe_tool_call("mcp__juno__computer", &parsed).as_deref(),
            Some("Clicking")
        );

        // Mid-string: the open quote is closed before parsing.
        let mid_string = r#"{"action":"scroll","scroll_direction":"do"#;
        let parsed = parse_partial_json(mid_string).expect("open string is closed");
        assert_eq!(
            describe_tool_call("mcp__juno__computer", &parsed).as_deref(),
            Some("Scrolling do")
        );

        // Too early to mean anything: a key with no value cannot be closed
        // into valid JSON, so we say nothing rather than guess.
        assert!(parse_partial_json("{\"ac").is_none());
        assert!(parse_partial_json("").is_none());
    }

    #[test]
    fn partial_json_never_panics_on_multibyte_text() {
        // A truncation that lands inside a multi-byte character would panic
        // if any of this byte-sliced.
        let fragment = r#"{"action":"type","text":"héllo 🌍 世界"#;
        let parsed = parse_partial_json(fragment).expect("multibyte fragment is repaired");
        let described = describe_tool_call("mcp__juno__computer", &parsed)
            .expect("a type action always describes");
        assert!(described.starts_with("Typing"), "got {}", described);
    }

    #[test]
    fn the_cli_tools_are_described_too() {
        let bash = serde_json::json!({"command": "ls -la /tmp"});
        assert_eq!(
            describe_tool_call("Bash", &bash).as_deref(),
            Some("Running `ls -la /tmp`")
        );

        let read = serde_json::json!({"file_path": "/Users/x/repo/src/main.rs"});
        assert_eq!(
            describe_tool_call("Read", &read).as_deref(),
            Some("Reading main.rs")
        );

        // An unrecognised tool still beats a blank screen.
        assert_eq!(
            describe_tool_call("Mystery", &serde_json::json!({})).as_deref(),
            Some("Using Mystery")
        );
    }

    #[test]
    fn test_char_count_delta_with_emoji() {
        // Simulate the delta computation logic
        let text1 = "Hello 🌍".to_string();
        let text2 = "Hello 🌍 world!".to_string();

        let prev_char_count = text1.chars().count(); // 7
        let curr_char_count = text2.chars().count(); // 15

        assert!(curr_char_count > prev_char_count);
        let delta: String = text2.chars().skip(prev_char_count).collect();
        assert_eq!(delta, " world!");
    }

    /// LAC-9860: signed out, claude 2.1.337 exits 1 and prints the answer on
    /// stdout. That must reach the card, not the generic auth-check failure.
    #[test]
    fn signed_out_exit_one_with_json_is_a_setup_card() {
        let err = read_auth_output(false, "{\"loggedIn\":false}\n", "")
            .expect_err("signed out is an error");
        assert!(
            matches!(&err, AgentError::CliSetup { tool, problem, .. } if tool == "claude" && problem == "signed_out"),
            "got {err:?}"
        );
    }

    #[test]
    fn non_zero_exit_without_an_answer_is_still_a_failed_check() {
        let err = read_auth_output(false, "", "boom").expect_err("no answer");
        assert!(
            matches!(err, AgentError::ConfigurationError(_)),
            "got {err:?}"
        );
        let err = read_auth_output(false, "not json", "boom").expect_err("no answer");
        assert!(
            matches!(err, AgentError::ConfigurationError(_)),
            "got {err:?}"
        );
    }

    /// A non-zero exit that says `loggedIn:true` contradicts itself: failed check.
    #[test]
    fn non_zero_exit_with_logged_in_true_is_a_failed_check() {
        let err =
            read_auth_output(false, "{\"loggedIn\":true}\n", "boom").expect_err("contradiction");
        assert!(
            matches!(&err, AgentError::ConfigurationError(m) if m.contains("boom")),
            "got {err:?}"
        );
    }

    #[test]
    fn failed_check_with_empty_stderr_still_says_something() {
        let err = read_auth_output(false, "", "  \n").expect_err("no answer");
        match err {
            AgentError::ConfigurationError(m) => {
                assert!(!m.trim_end().ends_with(':'), "empty tail: {m:?}");
                assert!(m.contains("printed nothing"), "{m:?}");
            }
            other => panic!("got {other:?}"),
        }
    }
}
