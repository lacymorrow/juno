use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::{watch, Mutex as TokioMutex};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::agent::input_arbiter::InputArbiter;
use crate::constants::events;
use crate::constants::ui::agent_session_colors;

/// The session identity palette in start order (LAC-9902). Index = color
/// slot, before [`session_palette`] moves the Settings color to the front.
pub const SESSION_COLOR_SLOTS: [&str; 5] = [
    agent_session_colors::SLOT_0,
    agent_session_colors::SLOT_1,
    agent_session_colors::SLOT_2,
    agent_session_colors::SLOT_3,
    agent_session_colors::SLOT_4,
];

/// Which [`SESSION_COLOR_SLOTS`] entry the first session wears: the color
/// chosen in Settings, Appearance. Kept here, not read from the store, so a
/// session's color is a plain synchronous answer for the roster, the island
/// and the cursor alike. Refreshed by every read and write of the floating bar
/// settings (`SettingsManager`), so a change in Settings recolors live.
static FIRST_SESSION_COLOR: AtomicUsize = AtomicUsize::new(0);

/// Record the color chosen in Settings (an `agent_cursor_colors` id).
pub fn set_first_session_color(chosen_id: &str) {
    FIRST_SESSION_COLOR.store(palette_index(chosen_id), Ordering::Relaxed);
}

/// Record a color just saved in Settings, and re-send the session list so
/// every island dot and parked cursor wears it at once (LAC-9904). Reads use
/// [`set_first_session_color`]; only a write announces itself. It always
/// broadcasts: settings writes are rare, and an unchanged list is a no-op for
/// the cursors (`cursor_overlay::relabel`).
pub fn apply_first_session_color(app: &AppHandle, chosen_id: &str) {
    set_first_session_color(chosen_id);
    let Some(state) = app.try_state::<crate::state::AppState>() else {
        return;
    };
    let registry = state.agent_sessions();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        broadcast_sessions_updated(&app, &registry).await;
    });
}

/// Where a Settings color id sits in [`SESSION_COLOR_SLOTS`]. Unknown ids are
/// blue, as everywhere else the setting is read.
fn palette_index(chosen_id: &str) -> usize {
    let hex = crate::constants::ui::agent_cursor_colors::hex(chosen_id);
    SESSION_COLOR_SLOTS
        .iter()
        .position(|c| c.eq_ignore_ascii_case(hex))
        .unwrap_or(0)
}

/// The palette in the order sessions take it: the chosen color first, then
/// the rest in [`SESSION_COLOR_SLOTS`] order, skipping the chosen one, so no
/// two of the first five sessions ever share a color.
pub fn session_palette(first: usize) -> [&'static str; 5] {
    let first = first % SESSION_COLOR_SLOTS.len();
    let mut out = [SESSION_COLOR_SLOTS[first]; 5];
    let mut i = 1;
    for (index, color) in SESSION_COLOR_SLOTS.iter().enumerate() {
        if index != first {
            out[i] = *color;
            i += 1;
        }
    }
    out
}

/// Round-robin color slot allocator with slot reuse.
///
/// Freed slots are handed out before fresh ones so long-lived fleets keep
/// stable, distinct colors. If more sessions run than palette slots, slots
/// repeat — a visual collision, not a correctness issue (LAC-2830 spec).
#[derive(Default)]
struct ColorAllocator {
    next_slot: u8,
    freed: BTreeSet<u8>,
}

impl ColorAllocator {
    fn allocate(&mut self) -> u8 {
        if let Some(slot) = self.freed.iter().next().copied() {
            self.freed.remove(&slot);
            return slot;
        }
        let slot = self.next_slot;
        self.next_slot = (self.next_slot + 1) % SESSION_COLOR_SLOTS.len() as u8;
        slot
    }

    fn free(&mut self, slot: u8) {
        if (slot as usize) < SESSION_COLOR_SLOTS.len() {
            self.freed.insert(slot);
        }
    }
}

/// Hex color for a palette slot. Slot 0 is the color chosen in Settings.
pub fn color_for_slot(slot: u8) -> &'static str {
    session_palette(FIRST_SESSION_COLOR.load(Ordering::Relaxed))
        [slot as usize % SESSION_COLOR_SLOTS.len()]
}

/// The most words a session name keeps.
const TITLE_MAX_WORDS: usize = 4;
/// The most characters a session name keeps, so a tag stays a tag.
const TITLE_MAX_CHARS: usize = 28;

/// A short name for a session, from what the person asked: the first few words,
/// first letter capitalised, no trailing punctuation. "export the figma frames
/// to png please" is "Export the figma frames". `None` for an empty request.
pub fn task_title(request: &str) -> Option<String> {
    let mut words: Vec<&str> = request.split_whitespace().collect();
    // "Hey Juno, can you please ..." names nothing; the task starts after it.
    while let Some(first) = words.first() {
        let bare = first
            .trim_matches(|c: char| !c.is_alphanumeric())
            .to_lowercase();
        let filler = matches!(
            bare.as_str(),
            "hey" | "hi" | "ok" | "okay" | "juno" | "please" | "can" | "could" | "would" | "you"
        );
        if !filler || words.len() == 1 {
            break;
        }
        words.remove(0);
    }
    words.truncate(TITLE_MAX_WORDS);
    let joined = words.join(" ");
    let mut title: String = joined.chars().take(TITLE_MAX_CHARS).collect();
    let trimmed_len = title.trim_end_matches(|c: char| !c.is_alphanumeric()).len();
    title.truncate(trimmed_len);
    let mut chars = title.chars();
    let first = chars.next()?;
    Some(first.to_uppercase().chain(chars).collect())
}

/// Unique identifier for a parallel agent session.
///
/// Every parallel agent gets its own [`AgentSessionId`] so backend state
/// (memory, tool approvals, cancellation token, cursor overlay window)
/// stays isolated across simultaneous runs.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct AgentSessionId(String);

impl AgentSessionId {
    pub fn new() -> Self {
        Self(Uuid::new_v4().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for AgentSessionId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for AgentSessionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for AgentSessionId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

/// Lifecycle status of an agent session, surfaced to the switcher/status-bar UI.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSessionStatus {
    Starting,
    Running,
    NeedsInput,
    Cancelling,
    Cancelled,
    Finished,
    Failed,
}

impl AgentSessionStatus {
    /// Terminal states — the session is done and will be removed shortly.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Cancelled | Self::Finished | Self::Failed)
    }
}

/// Snapshot of a session's user-facing metadata.
///
/// Emitted to the frontend for the parallel-agents switcher and status bar.
/// This is intentionally serializable and free of any backend handles so it
/// can be sent through Tauri events without leaking Arc/Mutex internals.
#[derive(Clone, Debug, Serialize)]
pub struct AgentSessionInfo {
    pub id: String,
    pub agent_name: String,
    /// The session's name as people see it, taken from the task: "Export the
    /// Figma frames" (LAC-9902). `None` until the run knows its task.
    pub title: Option<String>,
    pub color_slot: u8,
    pub display_color: String,
    pub status: AgentSessionStatus,
    pub current_action: Option<String>,
    pub started_at_ms: u64,
    pub last_activity_ms: u64,
    pub focused: bool,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// One agent's private slice of session state.
///
/// Each session owns its own cancellation channel — escape or the switcher
/// UI can cancel a single agent without disturbing the others. Mutable
/// metadata (status, current action) lives behind a `TokioMutex` because
/// it is updated from the async execution loop and read from Tauri command
/// handlers that render the switcher.
pub struct AgentSession {
    id: AgentSessionId,
    agent_name: String,
    color_slot: u8,
    cancel_tx: watch::Sender<bool>,
    cancel_rx: watch::Receiver<bool>,
    started_at_ms: u64,
    /// What this session is doing right now, and how much is still running. A
    /// std mutex, never held across an await, so the synchronous event emitter
    /// can set and clear it (LAC-9898).
    action: std::sync::Mutex<CurrentAction>,
    /// When `action` last changed, so a step event still counts as activity.
    action_touched_ms: std::sync::atomic::AtomicU64,
    /// The name shown on this session's cursor tag and island dot (LAC-9902).
    title: std::sync::Mutex<Option<String>>,
    inner: TokioMutex<AgentSessionInner>,
}

/// The roster's view of one session, and the two counts that decide when it
/// goes blank (LAC-10028).
///
/// Both counts live under the one lock that owns `title`, so a reader never
/// sees a count that disagrees with what is on screen.
#[derive(Default)]
struct CurrentAction {
    /// The newest step to begin, shown until the last in-flight step ends.
    title: Option<String>,
    /// Steps that have begun and not yet ended.
    ///
    /// One assistant message can batch two `computer` calls. On the Claude CLI
    /// path each is a separate `tools/call`, served on its own axum task, so
    /// they genuinely overlap — and the first to finish must not blank a roster
    /// the second is still using while the pointer moves.
    /// Scopes with a step open, so the roster blanks only when none has one.
    ///
    /// One assistant message can batch two `computer` calls. On the Claude CLI
    /// path each is a separate `tools/call` with its own `scope_session`, served
    /// on its own axum task, so they genuinely overlap: the first to finish must
    /// not blank a roster the second is still using while the pointer moves.
    ///
    /// Scopes with a step, and not steps, because a step is not guaranteed to
    /// report its end. `execute_computer_tool` emits one request near the top
    /// and one result at the bottom with a dozen `return Ok(error_response)`
    /// paths in between (a blocked app, a refused action), and every one of
    /// those emits a request with no result. Counting steps, a single such
    /// return would leave the count above zero for the rest of the run, and no
    /// later step's result could ever blank the roster again. One scope can
    /// have at most one step open (nothing in Juno begins two steps at once on
    /// one task), so [`CurrentAction::scopes`] is a true ceiling, and clamping
    /// to it makes the next step's result absorb the leak.
    in_flight: usize,
    /// Live [`AgentSession::enter_action_scope`] guards.
    ///
    /// The last one out sweeps: however a run ended, returned, errored,
    /// cancelled, or its future dropped, no step is still current. Counted
    /// separately from `in_flight` rather than folded into it because a scope
    /// is not a step. On the CLI path the turn's scope stays open across every
    /// step in the turn, so one shared count would hold a finished step's
    /// title on screen until the turn ended.
    scopes: usize,
}

struct AgentSessionInner {
    status: AgentSessionStatus,
    last_activity_ms: u64,
    /// Approval cards still open while `NeedsInput`. The Claude CLI can have
    /// more than one up at once.
    input_waits: u32,
}

impl AgentSession {
    fn new_with_id(id: AgentSessionId, agent_name: String, color_slot: u8) -> Arc<Self> {
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let started_at_ms = now_ms();
        Arc::new(Self {
            id,
            agent_name,
            color_slot,
            cancel_tx,
            cancel_rx,
            started_at_ms,
            action: std::sync::Mutex::new(CurrentAction::default()),
            action_touched_ms: std::sync::atomic::AtomicU64::new(0),
            title: std::sync::Mutex::new(None),
            inner: TokioMutex::new(AgentSessionInner {
                status: AgentSessionStatus::Starting,
                last_activity_ms: started_at_ms,
                input_waits: 0,
            }),
        })
    }

    pub fn id(&self) -> &AgentSessionId {
        &self.id
    }

    pub fn agent_name(&self) -> &str {
        &self.agent_name
    }

    pub fn color_slot(&self) -> u8 {
        self.color_slot
    }

    pub fn display_color(&self) -> &'static str {
        color_for_slot(self.color_slot)
    }

    /// Clone the cancellation receiver so the agent's execution loop can
    /// observe cancellation requests without holding a lock on the registry.
    pub fn cancel_receiver(&self) -> watch::Receiver<bool> {
        self.cancel_rx.clone()
    }

    /// Signal cancellation for this session only. Idempotent.
    pub fn cancel(&self) {
        if let Err(e) = self.cancel_tx.send(true) {
            warn!(
                "Failed to signal cancellation for session {}: {}",
                self.id, e
            );
        }
    }

    pub fn is_cancelled(&self) -> bool {
        *self.cancel_rx.borrow()
    }

    pub async fn status(&self) -> AgentSessionStatus {
        self.inner.lock().await.status
    }

    pub async fn set_status(&self, status: AgentSessionStatus) {
        let mut guard = self.inner.lock().await;
        guard.status = status;
        guard.last_activity_ms = now_ms();
    }

    /// Count one more open approval card. False when the session is neither
    /// running nor already waiting.
    ///
    /// Invariant: `Running` is the only way into `NeedsInput` through here, so
    /// a session that is `Running` has no card open and the count restarts at
    /// one. That is what makes resetting (not adding) correct there: any count
    /// left over from a wait that a cancel cut short is stale by definition.
    async fn begin_input_wait(&self) -> bool {
        let mut guard = self.inner.lock().await;
        match guard.status {
            AgentSessionStatus::Running => guard.input_waits = 1,
            AgentSessionStatus::NeedsInput => {
                guard.input_waits = guard.input_waits.saturating_add(1)
            }
            _ => return false,
        }
        guard.status = AgentSessionStatus::NeedsInput;
        guard.last_activity_ms = now_ms();
        true
    }

    /// Close one approval card. True when it was the last and the session went
    /// back to running. A cancel mid-wait leaves the count behind; nothing reads
    /// it, and the next wait from `Running` starts again at one.
    async fn end_input_wait(&self) -> bool {
        let mut guard = self.inner.lock().await;
        if guard.status != AgentSessionStatus::NeedsInput {
            return false;
        }
        guard.input_waits = guard.input_waits.saturating_sub(1);
        if guard.input_waits > 0 {
            return false;
        }
        guard.status = AgentSessionStatus::Running;
        guard.last_activity_ms = now_ms();
        true
    }

    /// Show `title` without claiming a step, and count it as activity.
    ///
    /// For a caller that has no matching end: the computer-use path repaints
    /// the title of the step event it is about to emit. It must not count as
    /// in flight, or the step's own result would leave the count above zero
    /// and hold the title on screen (LAC-10028).
    pub async fn show_current_action(&self, title: String) {
        self.repaint_action(title);
        let mut guard = self.inner.lock().await;
        guard.last_activity_ms = now_ms();
    }

    /// The `action` lock is taken and released here, so the caller above can
    /// await afterwards without holding a std mutex across it.
    fn repaint_action(&self, title: String) {
        let mut guard = self.lock_action();
        guard.title = Some(title);
        self.touch_action();
    }

    /// A step has begun: show it, and count its scope as having one open.
    ///
    /// Clamped to the number of live scopes, which is what absorbs a step that
    /// never reported its end: see [`CurrentAction::in_flight`]. With no scope
    /// open at all (headless, tests) the count stays zero and a result clears
    /// the title, exactly as before any of this.
    pub fn begin_action(&self, title: String) {
        let mut guard = self.lock_action();
        guard.title = Some(title);
        guard.in_flight = guard.in_flight.saturating_add(1).min(guard.scopes);
        self.touch_action();
    }

    /// A step has ended. The roster goes blank only once nothing is left in
    /// flight, so the first of two batched `computer` calls to finish leaves
    /// the second one's title up (LAC-10028).
    pub fn end_action(&self) {
        let mut guard = self.lock_action();
        guard.in_flight = guard.in_flight.saturating_sub(1);
        if guard.in_flight == 0 {
            guard.title = None;
        }
        self.touch_action();
    }

    /// Mark this session as the owner of a run that is starting.
    ///
    /// Dropping the returned guard ends the scope, and the last scope out
    /// clears whatever is left showing. A guard rather than a pair of calls so
    /// a run whose future is dropped mid-await still sweeps: the clear used to
    /// sit after the `.await` in `scope_session`, where a dropped future never
    /// reaches it.
    pub fn enter_action_scope(&self) -> ActionScope<'_> {
        self.lock_action().scopes += 1;
        ActionScope(self)
    }

    fn exit_action_scope(&self) {
        let mut guard = self.lock_action();
        guard.scopes = guard.scopes.saturating_sub(1);
        if guard.scopes == 0 {
            // However the run ended, no step is still "current".
            guard.title = None;
            guard.in_flight = 0;
        } else {
            // A scope leaving lowers the ceiling with it.
            guard.in_flight = guard.in_flight.min(guard.scopes);
        }
        self.touch_action();
    }

    /// A poisoned lock is recovered: the value is a display string and two
    /// counts, and refusing to render the roster is worse than a stale count.
    fn lock_action(&self) -> std::sync::MutexGuard<'_, CurrentAction> {
        self.action.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn touch_action(&self) {
        self.action_touched_ms
            .store(now_ms(), std::sync::atomic::Ordering::Relaxed);
    }

    /// Name the session after its task. A poisoned lock is recovered: the
    /// value is a display string.
    pub fn set_title(&self, title: Option<String>) {
        *self.title.lock().unwrap_or_else(|e| e.into_inner()) = title;
    }

    pub fn title(&self) -> Option<String> {
        self.title.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn current_action(&self) -> Option<String> {
        self.lock_action().title.clone()
    }

    /// How many steps this session has in flight. Test-only: the roster reads
    /// `current_action`, which is what the count decides.
    #[cfg(test)]
    pub fn in_flight_actions(&self) -> usize {
        self.lock_action().in_flight
    }

    pub async fn snapshot(&self, focused: bool) -> AgentSessionInfo {
        let guard = self.inner.lock().await;
        AgentSessionInfo {
            id: self.id.0.clone(),
            agent_name: self.agent_name.clone(),
            title: self.title(),
            color_slot: self.color_slot,
            display_color: self.display_color().to_string(),
            status: guard.status,
            current_action: self.current_action(),
            started_at_ms: self.started_at_ms,
            last_activity_ms: guard.last_activity_ms.max(
                self.action_touched_ms
                    .load(std::sync::atomic::Ordering::Relaxed),
            ),
            focused,
        }
    }
}

/// One live run scope on a session, released when dropped.
///
/// Borrows rather than holding an `Arc`: `scope_session` keeps the guard beside
/// the `Arc` it clones into the task-local, so there is nothing to keep alive.
pub struct ActionScope<'a>(&'a AgentSession);

impl Drop for ActionScope<'_> {
    fn drop(&mut self) {
        self.0.exit_action_scope();
    }
}

/// Registry of every live agent session.
///
/// Owns the input arbiter shared by all sessions so coordinate-based
/// physical input is serialized across the fleet (macOS has one pointer).
/// AX-grounded actions do not touch the arbiter and run in parallel.
///
/// `sessions` uses a `TokioMutex` because `list()` calls `session.snapshot().await`
/// while iterating. `focused` uses a plain `StdMutex` — no async work happens
/// while holding it, so the lighter-weight lock is appropriate.
pub struct AgentSessionRegistry {
    sessions: TokioMutex<HashMap<AgentSessionId, Arc<AgentSession>>>,
    focused: StdMutex<Option<AgentSessionId>>,
    colors: StdMutex<ColorAllocator>,
    input_arbiter: Arc<InputArbiter>,
    max_parallel: usize,
}

impl AgentSessionRegistry {
    pub fn new(max_parallel: usize, input_arbiter: Arc<InputArbiter>) -> Self {
        Self {
            sessions: TokioMutex::new(HashMap::new()),
            focused: StdMutex::new(None),
            colors: StdMutex::new(ColorAllocator::default()),
            input_arbiter,
            max_parallel,
        }
    }

    pub fn max_parallel(&self) -> usize {
        self.max_parallel
    }

    pub fn input_arbiter(&self) -> Arc<InputArbiter> {
        self.input_arbiter.clone()
    }

    /// Create a new session and register it. Fails if the parallel cap is hit.
    ///
    /// Assigns the next free identity-color slot (LAC-2830 palette); the slot
    /// is returned to the allocator when the session is removed. The first
    /// session created becomes the focused session automatically; callers can
    /// override focus later via [`set_focused`].
    pub async fn create(&self, agent_name: String) -> Result<Arc<AgentSession>, String> {
        let mut sessions = self.sessions.lock().await;
        if sessions.len() >= self.max_parallel {
            return Err(format!(
                "Parallel session cap reached ({}); cancel or finish an existing session first",
                self.max_parallel
            ));
        }
        let color_slot = {
            let mut colors = self.colors.lock().unwrap_or_else(|e| e.into_inner());
            colors.allocate()
        };
        let id = AgentSessionId::new();
        let session = AgentSession::new_with_id(id.clone(), agent_name, color_slot);
        sessions.insert(id.clone(), session.clone());
        drop(sessions);

        // Auto-focus the first session so escape has an obvious target.
        let mut focused = self.focused.lock().unwrap_or_else(|e| e.into_inner());
        let is_focused = focused.is_none();
        if is_focused {
            *focused = Some(id.clone());
        }
        info!("Registered agent session {} (focused={})", id, is_focused);
        Ok(session)
    }

    pub async fn get(&self, id: &AgentSessionId) -> Option<Arc<AgentSession>> {
        self.sessions.lock().await.get(id).cloned()
    }

    pub async fn remove(&self, id: &AgentSessionId) {
        let mut sessions = self.sessions.lock().await;
        let removed = sessions.remove(id);
        // Reassign focus while still holding the sessions lock so a
        // concurrent remove() cannot delete the replacement candidate
        // between our map read and the focus write. `focused` is a std
        // mutex held only for this block with no await inside.
        {
            let mut focused = self.focused.lock().unwrap_or_else(|e| e.into_inner());
            if focused.as_ref() == Some(id) {
                *focused = sessions.keys().next().cloned();
            }
        }
        drop(sessions);

        if let Some(session) = removed {
            debug!("Removed agent session {} from registry", id);
            let mut colors = self.colors.lock().unwrap_or_else(|e| e.into_inner());
            colors.free(session.color_slot());
        }
    }

    pub async fn cancel(&self, id: &AgentSessionId) -> Result<(), String> {
        let session = self
            .get(id)
            .await
            .ok_or_else(|| format!("Session {} not found", id))?;
        session.set_status(AgentSessionStatus::Cancelling).await;
        session.cancel();
        Ok(())
    }

    /// Cancel the currently focused session, if any.
    ///
    /// Escape handling uses this so pressing escape only kills the agent
    /// the user is watching; background sessions keep running.
    pub async fn cancel_focused(&self) -> Result<bool, String> {
        let focused = self
            .focused
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match focused {
            Some(id) => {
                self.cancel(&id).await?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    pub async fn set_focused(&self, id: Option<AgentSessionId>) -> Result<(), String> {
        if let Some(ref candidate) = id {
            let sessions = self.sessions.lock().await;
            if !sessions.contains_key(candidate) {
                return Err(format!("Cannot focus unknown session {}", candidate));
            }
        }
        *self.focused.lock().unwrap_or_else(|e| e.into_inner()) = id;
        Ok(())
    }

    pub fn focused(&self) -> Option<AgentSessionId> {
        self.focused
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Mark a session as blocked on the user (a risky tool batch is waiting
    /// for approval). Only a `Running` or already waiting session can, so one
    /// that is cancelling or terminal never flips back into a waiting state.
    ///
    /// Returns the post-transition snapshot — `focused` is captured here, in
    /// the same call, so the caller's notify-if-background gate and the
    /// snapshot it emits cannot disagree. `None` when the session is unknown
    /// or neither running nor waiting.
    pub async fn begin_needs_input(&self, id: &AgentSessionId) -> Option<AgentSessionInfo> {
        let session = self.get(id).await?;
        if !session.begin_input_wait().await {
            return None;
        }
        let focused = self.focused().as_ref() == Some(id);
        Some(session.snapshot(focused).await)
    }

    /// Restore `Running` after the input wait resolves (approved, denied, or
    /// timed out) of the last open card. Guarded on `NeedsInput` so a
    /// cancellation that arrived mid-wait is not clobbered. Returns whether the
    /// status changed.
    pub async fn end_needs_input(&self, id: &AgentSessionId) -> bool {
        match self.get(id).await {
            Some(session) => session.end_input_wait().await,
            None => false,
        }
    }

    /// List a snapshot of every session for the switcher/status-bar UI.
    pub async fn list(&self) -> Vec<AgentSessionInfo> {
        let focused = self
            .focused
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let sessions = self.sessions.lock().await.clone();
        let mut out = Vec::with_capacity(sessions.len());
        for (id, session) in sessions.iter() {
            let is_focused = focused.as_ref() == Some(id);
            out.push(session.snapshot(is_focused).await);
        }
        out.sort_by_key(|info| info.started_at_ms);
        out
    }

    pub async fn len(&self) -> usize {
        self.sessions.lock().await.len()
    }

    pub async fn is_empty(&self) -> bool {
        self.sessions.lock().await.is_empty()
    }
}

/// Emit the current session list to the frontend.
///
/// Standalone helper so background tasks and RAII cleanup can broadcast
/// updates without needing a `State<AppState>` handle.
pub async fn broadcast_sessions_updated(app: &AppHandle, registry: &Arc<AgentSessionRegistry>) {
    let list = registry.list().await;
    if let Err(e) = app.emit(events::agent_sessions::UPDATED, &list) {
        warn!("Failed to emit agent-sessions-updated: {}", e);
    }
    // A status or step change does not move the cursor, so its tag would
    // keep the old words (and never say "needs you") without this (LAC-10122).
    crate::cursor_overlay::relabel_session_cursors(app, &list);
}

/// One open wait on the person. [`InputWait::end`] closes it; dropping it
/// unclosed does too, because the MCP request that is waiting can be abandoned
/// mid-card (Escape kills the CLI) and the session must not stay "needs you".
pub struct InputWait {
    app: AppHandle,
    id: AgentSessionId,
    open: bool,
}

impl InputWait {
    /// Flip a session to `NeedsInput` while a person is being asked something.
    /// Emits the needs-input lifecycle event, rebroadcasts the roster (which
    /// also turns the cursor's tag to "needs you"), and notifies when the
    /// session is in the background (LAC-1432 criterion 5b). `None` when the
    /// session cannot wait.
    pub async fn begin(app: &AppHandle, id: &AgentSessionId, description: &str) -> Option<Self> {
        let app_state = app.state::<crate::state::AppState>();
        let registry = app_state.agent_sessions();
        let snapshot = registry.begin_needs_input(id).await?;
        // Held from here, so a drop during the awaits below still closes it.
        let wait = Self {
            app: app.clone(),
            id: id.clone(),
            open: true,
        };

        if let Err(e) = app.emit(events::agent_sessions::NEEDS_INPUT, &snapshot) {
            warn!("Failed to emit agent-session-needs-input: {}", e);
        }
        broadcast_sessions_updated(app, &registry).await;

        // The focused session's approval dialog is already on screen;
        // notifying for it would be noise (same gate as terminal-state
        // notifications).
        if !snapshot.focused && !crate::cli::headless::is_headless_mode() {
            let data = crate::commands::notifications::NotificationData {
                title: format!("{} needs input", snapshot.agent_name),
                message: description.chars().take(140).collect::<String>(),
                level: "warning".to_string(),
                important: Some(true),
                timeout: None,
                // The click has to land on the session that is waiting.
                action: crate::commands::notifications::ClickAction::ShowSession {
                    session_id: id.as_str().to_string(),
                },
            };
            if let Err(e) = crate::commands::notifications::send_notification(
                app.clone(),
                app_state.clone(),
                data,
            )
            .await
            {
                warn!("Failed to send needs-input notification: {}", e);
            }
        }
        Some(wait)
    }

    pub async fn end(mut self) {
        // Its own task, so abandoning this future cannot stop the close half
        // way. `open` goes false first: `Drop` must never close a second card.
        self.open = false;
        let (app, id) = (self.app.clone(), self.id.clone());
        let close = tauri::async_runtime::spawn(async move { clear_needs_input(&app, &id).await });
        if let Err(e) = close.await {
            warn!("Failed to close the input wait: {}", e);
        }
    }

    /// Hand the close to the caller, who now owes a [`clear_needs_input`].
    fn disarm(mut self) {
        self.open = false;
    }
}

impl Drop for InputWait {
    fn drop(&mut self) {
        if self.open {
            let app = self.app.clone();
            let id = self.id.clone();
            tauri::async_runtime::spawn(async move { clear_needs_input(&app, &id).await });
        }
    }
}

/// [`InputWait::begin`] for a caller that handles every exit itself: returns
/// whether it owes a [`clear_needs_input`] once the wait resolves.
pub async fn mark_needs_input(app: &AppHandle, id: &AgentSessionId, description: &str) -> bool {
    match InputWait::begin(app, id, description).await {
        Some(wait) => {
            wait.disarm();
            true
        }
        None => false,
    }
}

/// Close one wait. Guarded by the registry, so a cancellation that landed
/// mid-wait is never overwritten.
pub async fn clear_needs_input(app: &AppHandle, id: &AgentSessionId) {
    let registry = app.state::<crate::state::AppState>().agent_sessions();
    if registry.end_needs_input(id).await {
        broadcast_sessions_updated(app, &registry).await;
    }
}

/// Register a new run in the parallel-session registry and announce it.
///
/// Shared entry sequence for every execution path that participates in the
/// session roster (`execute_agent_internal` and the orchestrated-query path,
/// LAC-3073): create the session, mark it `Running`, emit the discrete
/// `started` lifecycle event, and broadcast the roster snapshot. Returns the
/// RAII [`SessionHandle`] whose drop removes the row on any exit.
///
/// Returns `None` when the parallel cap is hit — callers proceed without
/// session tracking rather than failing the run, matching the pre-LAC-1432
/// behavior where the roster did not exist.
pub async fn begin_session_run(
    registry: &Arc<AgentSessionRegistry>,
    agent_name: &str,
    title: Option<String>,
    app_handle: &AppHandle,
) -> Option<SessionHandle> {
    match registry.create(agent_name.to_string()).await {
        Ok(session) => {
            session.set_title(title);
            session.set_status(AgentSessionStatus::Running).await;
            let handle = SessionHandle::new(registry.clone(), session, app_handle.clone());
            let focused = handle.is_focused();
            let snapshot = handle.session().snapshot(focused).await;
            if let Err(e) = app_handle.emit(events::agent_sessions::STARTED, &snapshot) {
                warn!("Failed to emit agent-session-started: {}", e);
            }
            broadcast_sessions_updated(app_handle, registry).await;
            Some(handle)
        }
        Err(e) => {
            warn!(
                "Failed to register agent session in parallel registry: {} — proceeding without session tracking",
                e
            );
            None
        }
    }
}

/// RAII guard that removes an agent session from the registry on drop.
///
/// `execute_agent_internal` has ~8 explicit `return Err` paths plus a
/// fall-through success path; threading manual `registry.remove()` calls
/// through every path is brittle. This guard removes the session on any
/// exit (including panic unwinds) and broadcasts an `agent-sessions-updated`
/// event so the switcher UI drops the row.
///
/// Registry mutation is async, so cleanup is scheduled on the Tauri async
/// runtime — `Drop` itself stays cheap and synchronous.
pub struct SessionHandle {
    registry: Arc<AgentSessionRegistry>,
    session: Arc<AgentSession>,
    app_handle: AppHandle,
    active: bool,
}

impl SessionHandle {
    pub fn new(
        registry: Arc<AgentSessionRegistry>,
        session: Arc<AgentSession>,
        app_handle: AppHandle,
    ) -> Self {
        Self {
            registry,
            session,
            app_handle,
            active: true,
        }
    }

    pub fn session(&self) -> &Arc<AgentSession> {
        &self.session
    }

    /// Mark the session as finished/failed/cancelled and broadcast the state
    /// before the RAII cleanup removes the row entirely. Callers that know
    /// whether the run succeeded or failed should call this to give the
    /// UI a final status snapshot instead of the row just disappearing.
    ///
    /// Also emits the discrete lifecycle event for the terminal state
    /// (completed / cancelled / failed) so the roster UI can play its
    /// pulse / shake animations and the backend can decide whether to fire
    /// a system notification.
    ///
    /// Returns whether the session was focused at the moment the terminal
    /// snapshot was taken. Callers gating notifications on focus must use
    /// this value rather than re-reading `is_focused()` — focus can change
    /// between the two reads, making the notification gate disagree with
    /// the emitted snapshot.
    pub async fn mark_terminal(&self, status: AgentSessionStatus) -> bool {
        self.session.set_status(status).await;
        let focused = self.registry.focused().as_ref() == Some(self.session.id());
        let snapshot = self.session.snapshot(focused).await;
        let event = match status {
            AgentSessionStatus::Cancelled => Some(events::agent_sessions::CANCELLED),
            AgentSessionStatus::Finished => Some(events::agent_sessions::COMPLETED),
            AgentSessionStatus::Failed => Some(events::agent_sessions::FAILED),
            _ => None,
        };
        if let Some(event) = event {
            if let Err(e) = self.app_handle.emit(event, &snapshot) {
                warn!(
                    "Failed to emit {} for session {}: {}",
                    event, snapshot.id, e
                );
            }
        }
        broadcast_sessions_updated(&self.app_handle, &self.registry).await;
        focused
    }

    /// True when this session is the currently focused one.
    pub fn is_focused(&self) -> bool {
        self.registry.focused().as_ref() == Some(self.session.id())
    }
}

/// Remove any cursor overlay identity left behind by a session.
///
/// The desktop cursor overlay renders one cursor slot per agent id; the
/// computer-use tool registers cursors under the session id (LAC-1432), so
/// clearing that id here guarantees the overlay cursor disappears on every
/// session end path — complete, cancel, or error.
fn cleanup_session_cursor(app_handle: &AppHandle, session_id: &str) {
    crate::cursor_overlay::release(app_handle, session_id);
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let registry = self.registry.clone();
        let session_id = self.session.id().clone();
        let app_handle = self.app_handle.clone();
        tauri::async_runtime::spawn(async move {
            cleanup_session_cursor(&app_handle, session_id.as_str());
            registry.remove(&session_id).await;
            broadcast_sessions_updated(&app_handle, &registry).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // These pin the assignment rule through the pure functions only: the
    // process-wide Settings color is never written from a test, so tests that
    // read `display_color()` in parallel see the default (blue) throughout.

    #[test]
    fn the_first_session_wears_the_settings_color_and_the_rest_skip_it() {
        use crate::constants::ui::agent_cursor_colors as chosen;
        // Default: blue, orange, green, pink, purple.
        assert_eq!(
            session_palette(palette_index(chosen::BLUE)),
            ["#0A84FF", "#FF9F0A", "#30D158", "#FF375F", "#BF5AF2"]
        );
        // Pink chosen: pink first, then the rest in order without pink.
        assert_eq!(
            session_palette(palette_index(chosen::PINK)),
            ["#FF375F", "#0A84FF", "#FF9F0A", "#30D158", "#BF5AF2"]
        );
        // Every choice gives five distinct colors with the choice first.
        for id in chosen::ALL {
            let palette = session_palette(palette_index(id));
            assert_eq!(palette[0], chosen::hex(id), "{id} is not first");
            let distinct: std::collections::HashSet<_> = palette.iter().collect();
            assert_eq!(distinct.len(), 5, "{id} repeats a color");
        }
        assert_eq!(palette_index("chartreuse"), 0, "unknown ids are blue");
    }

    #[test]
    fn the_session_palette_is_the_settings_palette() {
        // One color source: a session can only wear a color the Settings
        // swatch row offers, so the cursor, tag and island dot always agree.
        use crate::constants::ui::agent_cursor_colors as chosen;
        let mut offered: Vec<&str> = chosen::ALL.iter().map(|id| chosen::hex(id)).collect();
        let mut sessions = SESSION_COLOR_SLOTS.to_vec();
        offered.sort_unstable();
        sessions.sort_unstable();
        assert_eq!(offered, sessions);
    }

    #[test]
    fn a_session_is_named_after_its_task() {
        assert_eq!(
            task_title("export the figma frames to png please").as_deref(),
            Some("Export the figma frames")
        );
        assert_eq!(
            task_title("Hey Juno, can you sign in to Stripe?").as_deref(),
            Some("Sign in to Stripe")
        );
        assert_eq!(task_title("Juno").as_deref(), Some("Juno"));
        assert_eq!(task_title("   ").as_deref(), None);
        assert_eq!(task_title("?!").as_deref(), None);
        // Long words are cut on a character boundary, never a byte one.
        let long = task_title("ééééééééééééééééééééééééééééééééééé").unwrap_or_default();
        assert_eq!(long.chars().count(), 28);
    }

    fn arbiter() -> Arc<InputArbiter> {
        Arc::new(InputArbiter::new(Duration::from_millis(0)))
    }

    #[tokio::test]
    async fn a_sync_action_write_counts_as_activity_and_clears() {
        let registry = AgentSessionRegistry::new(4, arbiter());
        let s = registry.create("a".to_string()).await.unwrap();
        let _run = s.enter_action_scope();
        // Activity starts equal to the start time; wait so a write that
        // never touched the clock cannot pass.
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        s.begin_action("Reading a.rs".to_string());
        let snap = s.snapshot(false).await;
        assert_eq!(snap.current_action.as_deref(), Some("Reading a.rs"));
        assert!(snap.last_activity_ms > snap.started_at_ms);
        s.end_action();
        assert_eq!(s.snapshot(false).await.current_action, None);
    }

    /// The LAC-10028 defect, at the session. One assistant message batches two
    /// `computer` calls, each with its own scope; the first to finish must
    /// leave the second's title up.
    #[tokio::test]
    async fn the_first_of_two_batched_steps_to_end_does_not_blank_the_roster() {
        let registry = AgentSessionRegistry::new(4, arbiter());
        let s = registry.create("a".to_string()).await.unwrap();
        let _turn = s.enter_action_scope();

        let call_a = s.enter_action_scope();
        s.begin_action("Clicking Submit".to_string());
        let _call_b = s.enter_action_scope();
        s.begin_action("Typing a reply".to_string());
        assert_eq!(s.in_flight_actions(), 2);

        s.end_action();
        assert_eq!(
            s.current_action().as_deref(),
            Some("Typing a reply"),
            "one step of a batch ending must not blank a roster the other is still using"
        );
        drop(call_a);
        assert_eq!(
            s.current_action().as_deref(),
            Some("Typing a reply"),
            "nor does its scope exiting, while another scope is still open"
        );

        s.end_action();
        assert_eq!(
            s.current_action(),
            None,
            "the last step out clears the roster"
        );
    }

    /// A step that never reports its end must not pin the roster for the rest
    /// of the run. `execute_computer_tool` emits a request near the top and has
    /// a dozen `return Ok(error_response)` paths before the result at the
    /// bottom, so this is the ordinary error path, not an exotic one. Counting
    /// steps rather than scopes-with-a-step, the next step's result could never
    /// blank the roster again.
    #[tokio::test]
    async fn a_step_that_never_ends_is_absorbed_by_the_next_one() {
        let registry = AgentSessionRegistry::new(4, arbiter());
        let s = registry.create("a".to_string()).await.unwrap();
        // One scope for the whole run, as the in-process path has.
        let _run = s.enter_action_scope();

        // A blocked action: request emitted, early return, no result.
        s.begin_action("Clicking Submit".to_string());
        assert_eq!(s.in_flight_actions(), 1);

        // The next step runs to completion. Its result has to clear the roster.
        s.begin_action("Typing a reply".to_string());
        assert_eq!(
            s.in_flight_actions(),
            1,
            "one scope can have only one step open, so the leak is absorbed"
        );
        s.end_action();
        assert_eq!(
            s.current_action(),
            None,
            "a leaked step must not pin the roster for the rest of the run"
        );
    }

    /// A scope leaving lowers the ceiling with it, so a step that ends *after*
    /// it can still blank the roster. Without the clamp on exit the count would
    /// sit above the number of live scopes with no begin left to absorb it, and
    /// only the sweep at the end of the run could clear the roster.
    #[tokio::test]
    async fn a_scope_leaving_lowers_the_ceiling_for_a_later_result() {
        let registry = AgentSessionRegistry::new(4, arbiter());
        let s = registry.create("a".to_string()).await.unwrap();
        let _turn = s.enter_action_scope();

        // An MCP `computer` call that errors out early: request, no result.
        let call = s.enter_action_scope();
        s.begin_action("Clicking Submit".to_string());
        // A step of the turn's own, overlapping it, which does report its end.
        s.begin_action("Running git status".to_string());
        assert_eq!(s.in_flight_actions(), 2);

        drop(call);
        assert_eq!(
            s.in_flight_actions(),
            1,
            "the leaked step's scope is gone, so it cannot still hold the roster"
        );
        s.end_action();
        assert_eq!(
            s.current_action(),
            None,
            "the surviving step's result blanks the roster"
        );
    }

    /// A result with no matching request (a step wound down twice, a stop path
    /// reporting a step Juno never announced) must not drive the count below
    /// zero, where the next real step's end would be swallowed.
    #[tokio::test]
    async fn an_unmatched_end_cannot_push_the_count_negative() {
        let registry = AgentSessionRegistry::new(4, arbiter());
        let s = registry.create("a".to_string()).await.unwrap();
        let _run = s.enter_action_scope();

        s.end_action();
        s.end_action();
        assert_eq!(s.in_flight_actions(), 0);

        s.begin_action("Clicking Submit".to_string());
        s.end_action();
        assert_eq!(s.current_action(), None);
    }

    /// Nested and overlapping scopes: only the last one out sweeps. Before
    /// LAC-10028 every exit swept, so an inner scope ending blanked a roster
    /// the outer run was still using.
    #[tokio::test]
    async fn only_the_last_scope_out_sweeps() {
        let registry = AgentSessionRegistry::new(4, arbiter());
        let s = registry.create("a".to_string()).await.unwrap();

        let outer = s.enter_action_scope();
        let inner = s.enter_action_scope();
        s.begin_action("Clicking Submit".to_string());

        drop(inner);
        assert_eq!(
            s.current_action().as_deref(),
            Some("Clicking Submit"),
            "an inner scope ending must leave the outer run's step showing"
        );

        drop(outer);
        assert_eq!(
            s.current_action(),
            None,
            "the last scope out clears whatever is still showing"
        );
    }

    /// The sweep is what a step that never reported a result relies on: a
    /// dropped future, a dead CLI, Escape. Its title must not outlive the run.
    #[tokio::test]
    async fn the_sweep_clears_a_step_that_never_ended() {
        let registry = AgentSessionRegistry::new(4, arbiter());
        let s = registry.create("a".to_string()).await.unwrap();

        {
            let _scope = s.enter_action_scope();
            s.begin_action("Clicking Submit".to_string());
        }
        assert_eq!(
            s.current_action(),
            None,
            "the run ended, so no step is current"
        );
        assert_eq!(
            s.in_flight_actions(),
            0,
            "a leaked step must not count against the next run"
        );
    }

    /// A repaint has no matching end, so it must not count in flight — the
    /// computer-use path repaints the title of the step event it is about to
    /// emit, and that step's own result has to be able to clear the roster.
    #[tokio::test]
    async fn a_repaint_does_not_count_as_a_step_in_flight() {
        let registry = AgentSessionRegistry::new(4, arbiter());
        let s = registry.create("a".to_string()).await.unwrap();
        let _run = s.enter_action_scope();

        s.show_current_action("Clicking Submit".to_string()).await;
        assert_eq!(s.in_flight_actions(), 0);
        assert_eq!(s.current_action().as_deref(), Some("Clicking Submit"));

        // The step event for the same action, then its result.
        s.begin_action("Clicking Submit".to_string());
        s.end_action();
        assert_eq!(
            s.current_action(),
            None,
            "the repaint must not hold the title up after the step ends"
        );
    }

    #[tokio::test]
    async fn creates_and_lists_sessions() {
        let registry = AgentSessionRegistry::new(4, arbiter());
        let a = registry
            .create("desktop".into())
            .await
            .expect("first session created");
        let b = registry
            .create("browser".into())
            .await
            .expect("second session created");

        let listed = registry.list().await;
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().any(|s| s.id == a.id().to_string()));
        assert!(listed.iter().any(|s| s.id == b.id().to_string()));

        // First session auto-focused; snapshot exposes it.
        let focused_id = registry.focused().expect("focused set");
        assert_eq!(&focused_id, a.id());
        assert!(listed
            .iter()
            .any(|s| s.focused && s.id == a.id().to_string()));
    }

    #[tokio::test]
    async fn enforces_parallel_cap() {
        let registry = AgentSessionRegistry::new(1, arbiter());
        registry.create("first".into()).await.expect("first ok");
        let result = registry.create("second".into()).await;
        let err = match result {
            Ok(_) => panic!("expected second create to fail"),
            Err(e) => e,
        };
        assert!(err.contains("cap reached"), "unexpected error: {err}");
    }

    #[tokio::test]
    async fn cancel_focused_kills_only_focused_session() {
        let registry = AgentSessionRegistry::new(4, arbiter());
        let focused_session = registry
            .create("focused".into())
            .await
            .expect("focused created");
        let background = registry
            .create("background".into())
            .await
            .expect("background created");

        let mut focused_rx = focused_session.cancel_receiver();
        let background_rx = background.cancel_receiver();

        let cancelled = registry.cancel_focused().await.expect("cancel_focused ok");
        assert!(cancelled);

        // The focused session sees the cancel; the background session does not.
        assert!(focused_rx.has_changed().unwrap_or(false));
        focused_rx.borrow_and_update();
        assert!(*focused_rx.borrow());
        assert!(!*background_rx.borrow());
    }

    #[tokio::test]
    async fn remove_clears_and_reassigns_focus() {
        let registry = AgentSessionRegistry::new(4, arbiter());
        let a = registry.create("a".into()).await.unwrap();
        let b = registry.create("b".into()).await.unwrap();

        assert_eq!(registry.focused().as_ref(), Some(a.id()));
        registry.remove(a.id()).await;
        // Focus falls back to the remaining session.
        assert_eq!(registry.focused().as_ref(), Some(b.id()));

        registry.remove(b.id()).await;
        assert!(registry.focused().is_none());
        assert_eq!(registry.len().await, 0);
    }

    #[tokio::test]
    async fn color_slots_assigned_round_robin_and_freed_on_remove() {
        let registry = AgentSessionRegistry::new(12, arbiter());
        let a = registry.create("a".into()).await.unwrap();
        let b = registry.create("b".into()).await.unwrap();
        let c = registry.create("c".into()).await.unwrap();
        assert_eq!(a.color_slot(), 0);
        assert_eq!(b.color_slot(), 1);
        assert_eq!(c.color_slot(), 2);
        assert_eq!(a.display_color(), SESSION_COLOR_SLOTS[0]);

        // Removing a session frees its slot; the next session reuses the
        // lowest freed slot instead of advancing the round-robin counter.
        registry.remove(b.id()).await;
        let d = registry.create("d".into()).await.unwrap();
        assert_eq!(d.color_slot(), 1, "freed slot must be reused first");

        let e = registry.create("e".into()).await.unwrap();
        assert_eq!(e.color_slot(), 3, "fresh slots continue round-robin");
    }

    #[tokio::test]
    async fn set_focused_rejects_unknown_id() {
        let registry = AgentSessionRegistry::new(4, arbiter());
        let phantom = AgentSessionId::new();
        assert!(registry.set_focused(Some(phantom)).await.is_err());
    }

    #[tokio::test]
    async fn needs_input_transition_and_guarded_restore() {
        let registry = AgentSessionRegistry::new(4, arbiter());
        let session = registry.create("desktop".into()).await.expect("created");
        session.set_status(AgentSessionStatus::Running).await;

        let snapshot = registry
            .begin_needs_input(session.id())
            .await
            .expect("running session enters needs_input");
        assert_eq!(snapshot.status, AgentSessionStatus::NeedsInput);
        assert!(snapshot.focused, "first session is auto-focused");

        assert!(registry.end_needs_input(session.id()).await);
        let restored = session.snapshot(true).await;
        assert_eq!(restored.status, AgentSessionStatus::Running);

        // Restore is idempotent — a second call finds Running and no-ops.
        assert!(!registry.end_needs_input(session.id()).await);
    }

    #[tokio::test]
    async fn needs_input_reports_background_session_as_unfocused() {
        let registry = AgentSessionRegistry::new(4, arbiter());
        let focused = registry.create("focused".into()).await.expect("created");
        let background = registry.create("background".into()).await.expect("created");
        focused.set_status(AgentSessionStatus::Running).await;
        background.set_status(AgentSessionStatus::Running).await;

        let snapshot = registry
            .begin_needs_input(background.id())
            .await
            .expect("background session enters needs_input");
        assert!(
            !snapshot.focused,
            "background session must be reported unfocused so the caller notifies"
        );
    }

    #[tokio::test]
    async fn needs_input_restore_does_not_clobber_cancellation() {
        let registry = AgentSessionRegistry::new(4, arbiter());
        let session = registry.create("desktop".into()).await.expect("created");
        session.set_status(AgentSessionStatus::Running).await;

        registry
            .begin_needs_input(session.id())
            .await
            .expect("enters needs_input");

        // User cancels from the switcher while the approval prompt is open.
        registry.cancel(session.id()).await.expect("cancel ok");

        assert!(
            !registry.end_needs_input(session.id()).await,
            "restore must not overwrite Cancelling"
        );
        let after = session.snapshot(true).await;
        assert_eq!(after.status, AgentSessionStatus::Cancelling);
    }

    #[tokio::test]
    async fn begin_needs_input_requires_running_session() {
        let registry = AgentSessionRegistry::new(4, arbiter());
        let session = registry.create("desktop".into()).await.expect("created");

        // Still Starting — the run loop has not begun, so no approval wait
        // can be user-visible yet.
        assert!(registry.begin_needs_input(session.id()).await.is_none());

        session.set_status(AgentSessionStatus::Cancelling).await;
        assert!(registry.begin_needs_input(session.id()).await.is_none());

        // Unknown id after removal.
        registry.remove(session.id()).await;
        assert!(registry.begin_needs_input(session.id()).await.is_none());
        assert!(!registry.end_needs_input(session.id()).await);
    }

    /// LAC-10122: a session waiting on approval does not move its cursor, so
    /// the flip itself has to re-send the cursor with the "needs you" tag.
    #[tokio::test]
    async fn flipping_to_needs_input_resends_the_cursor_saying_needs_you() {
        use crate::cursor_overlay::relabel;
        use crate::state::AgentCursorState;

        let registry = AgentSessionRegistry::new(4, arbiter());
        let session = registry.create("desktop".into()).await.expect("created");
        session.set_title(Some("Figma export".into()));
        session.set_status(AgentSessionStatus::Running).await;
        session.begin_action("Clicking Export".into());

        let id = session.id().as_str().to_string();
        let mut cursors = HashMap::new();
        cursors.insert(
            id.clone(),
            AgentCursorState {
                agent_id: id.clone(),
                x: 10.0,
                y: 20.0,
                state: "clicking".into(),
                color: session.display_color().to_string(),
                foreground: false,
                origin_x: 0.0,
                origin_y: 0.0,
                label: None,
                session_id: None,
            },
        );
        // The running tag, as the cursor's last move would have drawn it.
        relabel(&mut cursors, &registry.list().await);

        assert!(registry.begin_needs_input(session.id()).await.is_some());
        let sent = relabel(&mut cursors, &registry.list().await);
        assert_eq!(sent.len(), 1, "the flip re-sends the cursor");
        let label = sent[0].label.clone().expect("a session cursor has a tag");
        assert!(label.needs_you);
        assert_eq!(label.step.as_deref(), Some("needs you: clicking Export"));
        assert_eq!(sent[0].state, "idle", "a relabel must not pulse a click");
        assert_eq!((sent[0].x, sent[0].y), (10.0, 20.0), "the cursor stays put");

        // Nothing changed, nothing is sent.
        assert!(relabel(&mut cursors, &registry.list().await).is_empty());

        assert!(registry.end_needs_input(session.id()).await);
        let sent = relabel(&mut cursors, &registry.list().await);
        assert_eq!(sent.len(), 1);
        let label = sent[0].label.clone().expect("tag");
        assert!(!label.needs_you);
        assert_eq!(label.step.as_deref(), Some("Clicking Export"));
    }

    /// The glow fades 1.2 s after Juno's last move; a new step must not flash
    /// it back at a stale point, but a needs-you flip must (LAC-9904).
    #[tokio::test]
    async fn a_glow_cursor_is_resent_only_for_needs_you() {
        use crate::cursor_overlay::relabel;
        use crate::state::AgentCursorState;
        use std::collections::HashMap;

        let registry = AgentSessionRegistry::new(4, arbiter());
        let session = registry.create("desktop".into()).await.expect("created");
        session.set_status(AgentSessionStatus::Running).await;
        session.begin_action("Clicking Export".into());
        let id = session.id().as_str().to_string();
        let mut cursors = HashMap::new();
        cursors.insert(
            id.clone(),
            AgentCursorState {
                agent_id: id.clone(),
                x: 10.0,
                y: 20.0,
                state: "clicking".into(),
                color: session.display_color().to_string(),
                foreground: true,
                origin_x: 0.0,
                origin_y: 0.0,
                label: None,
                session_id: None,
            },
        );

        // A new step updates the tag but sends nothing.
        assert!(relabel(&mut cursors, &registry.list().await).is_empty());
        session.begin_action("Typing".into());
        assert!(relabel(&mut cursors, &registry.list().await).is_empty());
        let kept = cursors[&id].label.clone().expect("tag kept current");
        assert_eq!(kept.step.as_deref(), Some("Typing"));

        // Waiting on the person, and the end of that wait, are both sent.
        assert!(registry.begin_needs_input(session.id()).await.is_some());
        assert_eq!(relabel(&mut cursors, &registry.list().await).len(), 1);
        assert!(registry.end_needs_input(session.id()).await);
        assert_eq!(relabel(&mut cursors, &registry.list().await).len(), 1);
    }

    /// A Settings color change reaches a parked cursor without it moving: a
    /// ghost is re-sent in the new color, a glow keeps it quietly (LAC-9904).
    #[tokio::test]
    async fn a_parked_cursor_takes_its_sessions_new_color() {
        use crate::cursor_overlay::relabel;
        use crate::state::AgentCursorState;
        use std::collections::HashMap;

        let registry = AgentSessionRegistry::new(4, arbiter());
        let session = registry.create("desktop".into()).await.expect("created");
        session.set_status(AgentSessionStatus::Running).await;
        let id = session.id().as_str().to_string();
        let parked = |foreground: bool| AgentCursorState {
            agent_id: id.clone(),
            x: 10.0,
            y: 20.0,
            state: "clicking".into(),
            color: session.display_color().to_string(),
            foreground,
            origin_x: 0.0,
            origin_y: 0.0,
            label: None,
            session_id: None,
        };
        // The color the cursor was drawn in before Settings changed. The
        // process-wide Settings color is never written from a test, so the
        // change is modelled on the cursor's side.
        let stale = "#123456";

        for foreground in [false, true] {
            let mut cursors = HashMap::new();
            cursors.insert(id.clone(), parked(foreground));
            relabel(&mut cursors, &registry.list().await);
            cursors.get_mut(&id).expect("cursor").color = stale.to_string();

            let sent = relabel(&mut cursors, &registry.list().await);
            assert_eq!(
                cursors[&id].color,
                session.display_color(),
                "fg={foreground}"
            );
            if foreground {
                assert!(sent.is_empty(), "a faded glow is not flashed back");
            } else {
                assert_eq!(sent.len(), 1, "the ghost is re-sent");
                assert_eq!(sent[0].color, session.display_color());
                assert_eq!(sent[0].state, "idle");
            }
            assert!(relabel(&mut cursors, &registry.list().await).is_empty());
        }
    }

    /// A session that has not acted yet has no cursor, and a relabel must not
    /// conjure one.
    #[tokio::test]
    async fn a_relabel_never_creates_a_cursor() {
        let registry = AgentSessionRegistry::new(4, arbiter());
        let session = registry.create("desktop".into()).await.expect("created");
        session.set_status(AgentSessionStatus::Running).await;
        assert!(registry.begin_needs_input(session.id()).await.is_some());

        let mut cursors = HashMap::new();
        assert!(crate::cursor_overlay::relabel(&mut cursors, &registry.list().await).is_empty());
        assert!(cursors.is_empty());
    }

    /// A Claude CLI cursor is keyed by its connection, so the tag, color and
    /// needs-you flip have to find it through the session it last acted for
    /// (LAC-10189).
    #[tokio::test]
    async fn a_cli_cursor_follows_the_session_it_acted_for() {
        use crate::cursor_overlay::relabel;
        use crate::state::AgentCursorState;
        use std::collections::HashMap;

        let registry = AgentSessionRegistry::new(4, arbiter());
        let session = registry.create("desktop".into()).await.expect("created");
        session.set_status(AgentSessionStatus::Running).await;
        session.begin_action("Clicking Export".into());

        let cursor_id = "claude-cli:aaaaaaaa".to_string();
        let mut cursors = HashMap::new();
        cursors.insert(
            cursor_id.clone(),
            AgentCursorState {
                agent_id: cursor_id.clone(),
                x: 10.0,
                y: 20.0,
                state: "clicking".into(),
                color: "#123456".into(),
                foreground: false,
                origin_x: 0.0,
                origin_y: 0.0,
                label: None,
                session_id: Some(session.id().as_str().to_string()),
            },
        );

        let sent = relabel(&mut cursors, &registry.list().await);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].agent_id, cursor_id);
        assert_eq!(sent[0].color, session.display_color());

        assert!(registry.begin_needs_input(session.id()).await.is_some());
        let sent = relabel(&mut cursors, &registry.list().await);
        assert_eq!(sent.len(), 1);
        assert!(sent[0].label.as_ref().is_some_and(|l| l.needs_you));
    }

    /// Two cards can be up for one CLI session; answering the first must not
    /// clear "needs you" while the second is still open.
    #[tokio::test]
    async fn needs_input_lasts_until_the_last_card_closes() {
        let registry = AgentSessionRegistry::new(4, arbiter());
        let session = registry.create("desktop".into()).await.expect("created");
        session.set_status(AgentSessionStatus::Running).await;

        assert!(registry.begin_needs_input(session.id()).await.is_some());
        assert!(registry.begin_needs_input(session.id()).await.is_some());

        assert!(!registry.end_needs_input(session.id()).await);
        assert_eq!(session.status().await, AgentSessionStatus::NeedsInput);
        assert!(registry.end_needs_input(session.id()).await);
        assert_eq!(session.status().await, AgentSessionStatus::Running);
    }
}
