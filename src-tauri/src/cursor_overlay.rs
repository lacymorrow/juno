//! Juno's cursor on screen.
//!
//! Every computer action that lands on a point ends here, and this module
//! decides everything the `desktop-cursor-overlay` window then draws: which
//! display the overlay covers, whether Juno moved the person's real cursor
//! (draw a glow behind it) or worked in the background (draw a ghost cursor
//! where it acted), and which color the glow is. The overlay page only renders
//! what it is told.
//!
//! Why the old ring was never seen, for the record, because each of these
//! alone was enough:
//!   1. The overlay window had no capability (`capabilities/*.json` listed
//!      every other window but not this one), so Tauri refused its
//!      `event.listen` and every window call. The page never heard a single
//!      `agent-cursor-update`. Pinned by
//!      `every_declared_window_has_a_capability_that_can_listen`.
//!   2. The page sized itself to the union of all displays. With "Displays
//!      have separate Spaces" (the macOS default) a window that spans displays
//!      is drawn on one of them only, and the page drew global coordinates
//!      without subtracting the window origin. The overlay now covers exactly
//!      the display Juno is acting on, and every update carries that origin.
//!   3. A window rebuilt by `create_or_show_window` came back at the floating
//!      level with no Spaces behaviour, so it sat under full-screen apps. The
//!      level and collection behaviour are now reapplied on every show.

use crate::agents::{AgentSessionInfo, AgentSessionStatus};
use crate::state::{AgentCursorState, AppState, CursorLabel};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

/// How long the overlay page takes to fade a cursor out. The window is hidden
/// only after this, so a release is seen as a fade, not a cut.
pub const FADE_OUT_MS: u64 = 260;

/// The real cursor's shape often changes a moment after it arrives (a link
/// turns it into a hand once hover lands), so the shape is read twice.
const SHAPE_SETTLE_MS: u64 = 150;

/// A display, in global logical points with the origin at the top left of the
/// primary display (the space computer-use coordinates are in).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl DisplayRect {
    fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }

    fn distance_sq(&self, x: f64, y: f64) -> f64 {
        let dx = (self.x - x).max(0.0).max(x - (self.x + self.width));
        let dy = (self.y - y).max(0.0).max(y - (self.y + self.height));
        dx * dx + dy * dy
    }
}

/// The display a point is on. A point in a gap between displays (or just off
/// an edge) gets the nearest one, so the cursor is never drawn nowhere.
pub fn display_for_point(x: f64, y: f64, displays: &[DisplayRect]) -> Option<DisplayRect> {
    if let Some(found) = displays.iter().find(|d| d.contains(x, y)) {
        return Some(*found);
    }
    displays.iter().copied().min_by(|a, b| {
        a.distance_sq(x, y)
            .partial_cmp(&b.distance_sq(x, y))
            .unwrap_or(std::cmp::Ordering::Equal)
    })
}

/// Whether the action moved the person's real cursor.
///
/// Every background-capable action reports `foreground` in its result. The few
/// that do not (a plain move with background mode off) took the real cursor
/// exactly when background mode is off.
pub fn takes_real_cursor(result: &Value, background_mode: bool) -> bool {
    result
        .get("foreground")
        .and_then(Value::as_bool)
        .unwrap_or(!background_mode)
}

/// The color a cursor is drawn in: its session's, always (LAC-9902), so the
/// cursor, its tag and the session's island dot agree. The first session's
/// color is the one chosen in Settings (`agents::session_palette`). A cursor
/// with no color of its own wears that first color too.
pub fn cursor_color(identity_color: &str) -> String {
    if identity_color.is_empty() {
        crate::agents::color_for_slot(0).to_string()
    } else {
        identity_color.to_string()
    }
}

/// The name used for a session that has no task name yet.
pub const UNNAMED_SESSION: &str = "Juno";

/// What a session's cursor tag says: its name, its current step, and whether
/// it is waiting on the person.
pub fn cursor_label(
    title: Option<String>,
    step: Option<String>,
    status: AgentSessionStatus,
) -> CursorLabel {
    let needs_you = status == AgentSessionStatus::NeedsInput;
    let step = step.filter(|s| !s.trim().is_empty());
    CursorLabel {
        name: title
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| UNNAMED_SESSION.to_string()),
        // "Stripe needs you: sign in" reads as one sentence on the solid tag.
        step: if needs_you {
            Some(match step {
                Some(s) => format!("needs you: {}", lowercase_first(&s)),
                None => "needs you".to_string(),
            })
        } else {
            step
        },
        needs_you,
    }
}

/// "Sign in" becomes "sign in", to follow "needs you:" mid-sentence.
fn lowercase_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The overlay state named by an action.
pub fn cursor_state_for_action(action: &str) -> &'static str {
    match action {
        "left_click" | "right_click" | "middle_click" | "double_click" | "triple_click"
        | "left_mouse_down" => "clicking",
        "mouse_move" | "left_click_drag" => "moving",
        _ => "idle",
    }
}

/// The display the overlay currently covers; `None` while it is hidden.
static OVERLAY_FRAME: Mutex<Option<DisplayRect>> = Mutex::new(None);

/// Cursors that belong to a run with no session (a single run, the Claude
/// CLI), with when each last acted. Nothing drops them the way a session drops
/// its own, so a query ending releases them (see [`release_transient`]).
static TRANSIENT_CURSORS: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

/// The id prefix every Claude CLI connection's cursor carries
/// (`claude-cli`, `claude-cli:<connection>`), shared with the MCP server that
/// mints them so the two cannot drift. Those cursors belong to a CLI process
/// that outlives any one query, so a query ending is not proof theirs is done.
const CLI_CURSOR_PREFIX: &str = crate::agent::providers::juno_mcp::CLI_CURSOR_ID;

/// How often the deferred sweep looks again at a spared CLI cursor.
const TRANSIENT_SWEEP_EVERY: Duration = Duration::from_secs(5);

/// True while a deferred sweep task is running (at most one).
static TRANSIENT_SWEEP_ARMED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// A CLI cursor that has been still this long is released when any query ends.
/// Longer than the pause between two actions of a live session (the model
/// thinks in between), shorter than a ghost anyone would notice lingering.
const CLI_CURSOR_IDLE_RELEASE: Duration = Duration::from_secs(20);

fn note_transient(agent_id: &str) {
    if let Ok(mut guard) = TRANSIENT_CURSORS.lock() {
        guard
            .get_or_insert_with(HashMap::new)
            .insert(agent_id.to_string(), Instant::now());
    }
}

/// Whether a query ending should release this transient cursor.
///
/// A run with no session owns its cursor outright: release it. A CLI
/// connection's cursor is only let go once it has been idle, so one CLI query
/// ending does not drop another live CLI session's cursor.
fn releasable_at_query_end(agent_id: &str, idle: Duration) -> bool {
    !is_cli_cursor(agent_id) || idle >= CLI_CURSOR_IDLE_RELEASE
}

/// Whether this cursor belongs to a Claude CLI connection. The overlay's one
/// test for it: every rule that treats CLI cursors differently asks here, and
/// `juno_mcp` checks that every id it mints passes.
pub(crate) fn is_cli_cursor(agent_id: &str) -> bool {
    agent_id.starts_with(CLI_CURSOR_PREFIX)
}

/// What a computer action did, as far as the overlay is concerned.
pub struct CursorAction<'a> {
    pub agent_id: &'a str,
    pub identity_color: &'a str,
    /// Global logical point the action landed on.
    pub x: f64,
    pub y: f64,
    pub action: &'a str,
    pub foreground: bool,
    /// True when no session owns this cursor (see [`release_transient`]).
    pub transient: bool,
}

/// Juno acted at a point: put its cursor there.
pub async fn take(app: &AppHandle, act: CursorAction<'_>) {
    refresh_chosen_color(app).await;
    // The session this step runs for names the cursor and colors it. The CLI's
    // MCP task runs inside its owning session's scope (LAC-9971), so it is
    // covered here too, whatever color its caller passed.
    let session = crate::agent::tool_logger::current_session();
    let (color, label) = match &session {
        Some(s) => (
            s.display_color().to_string(),
            Some(cursor_label(
                s.title(),
                s.current_action(),
                s.status().await,
            )),
        ),
        None => (cursor_color(act.identity_color), None),
    };
    if act.transient {
        note_transient(act.agent_id);
    }

    let origin = place_overlay(app, act.x, act.y);
    let cursor = AgentCursorState {
        agent_id: act.agent_id.to_string(),
        x: act.x,
        y: act.y,
        state: cursor_state_for_action(act.action).to_string(),
        color,
        foreground: act.foreground,
        origin_x: origin.x,
        origin_y: origin.y,
        label,
        label_only: false,
        owner_session: session.as_ref().map(|s| s.id().to_string()),
    };
    if let Some(state) = app.try_state::<AppState>() {
        state.update_agent_cursor(cursor.clone());
    }

    show_overlay(app);

    // Someone is driving another application, so the floating bar is where the
    // work shows and the only place it can be stopped. Cheap to repeat.
    crate::bar_stacking::note_agent_driving(app, true);

    if let Err(e) = app.emit(crate::constants::events::ui::AGENT_CURSOR_UPDATE, &cursor) {
        tracing::debug!("agent cursor update emit failed: {}", e);
    }

    // The glow is drawn in the real cursor's outline, so read it, but only
    // when it is Juno's to read: in the background the real cursor belongs to
    // the person and the ghost wears its own arrow.
    if act.foreground {
        crate::platform::system_cursor::refresh(app);
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(SHAPE_SETTLE_MS)).await;
            crate::platform::system_cursor::refresh(&app);
        });
    }
}

/// Bring each session cursor's tag up to date with its session, and return
/// the cursors whose tag changed (LAC-10122). `take` builds the tag only when
/// the cursor moves, and a session waiting on approval does not move, so
/// without this the solid "needs you" tag never appeared. Only cursors that
/// already exist are touched: a session that has not acted yet has no cursor
/// to label.
pub fn relabel(
    cursors: &mut HashMap<String, AgentCursorState>,
    sessions: &[AgentSessionInfo],
) -> Vec<AgentCursorState> {
    let mut changed = Vec::new();
    for session in sessions {
        let label = cursor_label(
            session.title.clone(),
            session.current_action.clone(),
            session.status,
        );
        // A cursor belongs to a session by its own id (in-app runs) or by the
        // owner it was drawn for (a CLI step is `claude-cli:<8 chars>`), so
        // match both (LAC-10402).
        for cursor in cursors.values_mut().filter(|c| {
            c.agent_id == session.id || c.owner_session.as_deref() == Some(session.id.as_str())
        }) {
            // The session's color is live (a Settings change recolors session 1),
            // so a parked cursor takes it here too, not only on its next move.
            let recolored = !cursor.color.eq_ignore_ascii_case(&session.display_color);
            if cursor.label.as_ref() == Some(&label) && !recolored {
                continue;
            }
            cursor.color = session.display_color.clone();
            // The glow rides the real cursor and fades 1.2 s after Juno's last
            // move, so a full re-send for a new step would flash it back at a
            // stale point. Only the needs-you flip is worth showing it again for.
            // Every other change still reaches the screen, as a label-only update
            // the page applies without redrawing anything (LAC-10398).
            let was_waiting = cursor.label.as_ref().is_some_and(|l| l.needs_you);
            let redraw = !cursor.foreground || label.needs_you || was_waiting;
            cursor.label = Some(label.clone());
            if redraw {
                // A new tag is not a new click: sending "clicking" again would pulse.
                cursor.state = "idle".to_string();
                changed.push(cursor.clone());
            } else {
                let mut update = cursor.clone();
                update.label_only = true;
                changed.push(update);
            }
        }
    }
    changed
}

/// Re-send the cursors whose session changed status, step or color. Called
/// with every session-list broadcast, which fires on all three.
pub fn relabel_session_cursors(app: &AppHandle, sessions: &[AgentSessionInfo]) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    // Emitted after the lock is released, so nothing listening can deadlock
    // on the cursor map.
    let changed = state
        .with_agent_cursors(|cursors| relabel(cursors, sessions))
        .unwrap_or_default();
    for cursor in changed {
        if let Err(e) = app.emit(crate::constants::events::ui::AGENT_CURSOR_UPDATE, &cursor) {
            tracing::debug!("agent cursor relabel emit failed: {}", e);
        }
    }
}

/// Re-read the color chosen in Settings, Appearance. The read itself records
/// it as the first session's color (`SettingsManager`), so a run that started
/// before anything else read the section still draws the right color.
async fn refresh_chosen_color(app: &AppHandle) {
    if let Ok(manager) = crate::settings::manager::SettingsManager::new(app.clone()) {
        if let Err(e) = manager.get_floating_bar_settings().await {
            tracing::debug!("cursor color: could not read the setting: {}", e);
        }
    }
}

/// The displays, in global logical points.
fn displays(app: &AppHandle) -> Vec<DisplayRect> {
    let Ok(monitors) = app.available_monitors() else {
        return Vec::new();
    };
    monitors
        .iter()
        .map(|m| {
            let scale = m.scale_factor();
            let pos = m.position().to_logical::<f64>(scale);
            let size = m.size().to_logical::<f64>(scale);
            DisplayRect {
                x: pos.x,
                y: pos.y,
                width: size.width,
                height: size.height,
            }
        })
        .collect()
}

/// Cover the display the point is on, and return that display's origin, which
/// the page subtracts to draw in window coordinates.
fn place_overlay(app: &AppHandle, x: f64, y: f64) -> DisplayRect {
    let fallback = DisplayRect {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    };
    let Some(target) = display_for_point(x, y, &displays(app)) else {
        return fallback;
    };
    let current = OVERLAY_FRAME.lock().ok().and_then(|g| *g);
    if current == Some(target) {
        return target;
    }
    let Some(window) =
        app.get_webview_window(crate::window_management::DESKTOP_CURSOR_OVERLAY_LABEL)
    else {
        return target;
    };
    if let Err(e) = window.set_size(tauri::LogicalSize::new(target.width, target.height)) {
        tracing::debug!("Could not size the cursor overlay: {}", e);
    }
    if let Err(e) = window.set_position(tauri::LogicalPosition::new(target.x, target.y)) {
        tracing::debug!("Could not place the cursor overlay: {}", e);
    }
    if let Ok(mut guard) = OVERLAY_FRAME.lock() {
        *guard = Some(target);
    }
    target
}

/// Bring up the click-through overlay. Cheap when it is already up.
fn show_overlay(app: &AppHandle) {
    if let Some(window) =
        app.get_webview_window(crate::window_management::DESKTOP_CURSOR_OVERLAY_LABEL)
    {
        if window.is_visible().unwrap_or(false) {
            return;
        }
        // Level, Spaces and click-through are reapplied on every show: a
        // rebuilt window comes back without them.
        style_overlay(app, &window);
        if let Err(e) = window.show() {
            tracing::warn!("Could not show the cursor overlay: {}", e);
        }
        return;
    }

    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = crate::window_management::open_desktop_cursor_overlay(app.clone()).await {
            tracing::warn!("Could not open the cursor overlay: {}", e);
            return;
        }
        if let Some(window) =
            app.get_webview_window(crate::window_management::DESKTOP_CURSOR_OVERLAY_LABEL)
        {
            style_overlay(&app, &window);
        }
    });
}

#[cfg(target_os = "macos")]
fn style_overlay(app: &AppHandle, window: &tauri::WebviewWindow) {
    crate::platform::macos::style_cursor_overlay(app, window);
}

#[cfg(not(target_os = "macos"))]
fn style_overlay(_app: &AppHandle, _window: &tauri::WebviewWindow) {}

/// Juno let go of a cursor: fade it out, and take the overlay away once
/// nobody is left. Called when a session ends, on every end path.
pub fn release(app: &AppHandle, agent_id: &str) {
    if let Some(state) = app.try_state::<AppState>() {
        state.remove_agent_cursor(agent_id);
    }
    if let Ok(mut guard) = TRANSIENT_CURSORS.lock() {
        if let Some(map) = guard.as_mut() {
            map.remove(agent_id);
        }
    }
    let payload = serde_json::json!({ "agent_id": agent_id });
    if let Err(e) = app.emit(crate::constants::events::ui::AGENT_CURSOR_REMOVE, &payload) {
        tracing::debug!("agent cursor remove emit failed: {}", e);
    }

    if !nobody_driving(app) {
        return;
    }
    // A run that pressed the button and ended before releasing it (stopped,
    // failed, or the model simply never sent `left_mouse_up`) would leave the
    // app mid-drag and the person's pointer with the button down.
    #[cfg(target_os = "macos")]
    computer_use_ai_sdk::platforms::macos::interaction::release_held_left_button();
    // Nobody is driving any more, so the bar goes back to whatever the rest of
    // the situation asks for.
    crate::bar_stacking::note_agent_driving(app, false);

    // Hide only after the page's fade, and only if nobody took a cursor in
    // the meantime.
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(FADE_OUT_MS)).await;
        if !nobody_driving(&app) {
            return;
        }
        if let Some(window) =
            app.get_webview_window(crate::window_management::DESKTOP_CURSOR_OVERLAY_LABEL)
        {
            if let Err(e) = window.hide() {
                tracing::debug!("Could not hide the cursor overlay: {}", e);
            }
        }
        if let Ok(mut guard) = OVERLAY_FRAME.lock() {
            *guard = None;
        }
    });
}

/// Release the cursors no session owns that this query ending can speak for.
/// Called when a query ends; see [`releasable_at_query_end`] for which.
///
/// A CLI cursor that is spared because it is still fresh is not forgotten: a
/// sweep re-checks it until it goes idle, and its `release` is what runs the
/// teardown (held button, bar stacking, overlay hide) once nobody is left.
///
/// A query that panics never gets here; the next query end reaps what it left.
pub fn release_transient(app: &AppHandle) {
    if release_where(app, releasable_at_query_end) {
        arm_transient_sweep(app);
    }
}

/// Release every transient cursor `releasable` accepts (given its id and how
/// long it has been idle). Returns whether any cursor was left standing.
fn release_where(app: &AppHandle, releasable: fn(&str, Duration) -> bool) -> bool {
    let (ids, spared) = TRANSIENT_CURSORS
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|m| split_releasable(m, releasable)))
        .unwrap_or_default();
    for id in ids {
        release(app, &id);
    }
    spared
}

/// Which of `cursors` to release now, and whether any is left standing.
fn split_releasable(
    cursors: &HashMap<String, Instant>,
    releasable: fn(&str, Duration) -> bool,
) -> (Vec<String>, bool) {
    let ids: Vec<String> = cursors
        .iter()
        .filter(|(id, at)| releasable(id, at.elapsed()))
        .map(|(id, _)| id.clone())
        .collect();
    let spared = cursors.len() > ids.len();
    (ids, spared)
}

/// What the sweep may release: only a CLI cursor gone idle. A sessionless API
/// run's cursor belongs to its query, which is still running or already ended.
fn releasable_by_sweep(agent_id: &str, idle: Duration) -> bool {
    is_cli_cursor(agent_id) && idle >= CLI_CURSOR_IDLE_RELEASE
}

/// Whether the sweep still has work: a CLI cursor, the only kind it releases.
/// Any other transient cursor goes when its own query ends, since
/// [`releasable_at_query_end`] lets go of every non-CLI cursor unconditionally.
fn sweep_has_work(cursors: &HashMap<String, Instant>) -> bool {
    cursors.keys().any(|id| is_cli_cursor(id))
}

/// [`sweep_has_work`] on the live map; false if it is unset or the lock is poisoned.
fn sweep_has_work_now() -> bool {
    TRANSIENT_CURSORS
        .lock()
        .map(|g| g.as_ref().is_some_and(sweep_has_work))
        .unwrap_or(false)
}

/// Keep looking at the spared CLI cursors until none is left. One task at a time.
fn arm_transient_sweep(app: &AppHandle) {
    use std::sync::atomic::Ordering;
    if TRANSIENT_SWEEP_ARMED.swap(true, Ordering::AcqRel) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(TRANSIENT_SWEEP_EVERY).await;
            release_where(&app, releasable_by_sweep);
            if !sweep_has_work_now() {
                TRANSIENT_SWEEP_ARMED.store(false, Ordering::Release);
                // A CLI cursor spared between the check and the store would
                // have found the flag still set; look once more.
                let raced = sweep_has_work_now();
                if raced && !TRANSIENT_SWEEP_ARMED.swap(true, Ordering::AcqRel) {
                    continue;
                }
                return;
            }
        }
    });
}

fn nobody_driving(app: &AppHandle) -> bool {
    app.try_state::<AppState>()
        .map(|state| state.agent_cursors_is_empty())
        .unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashSet;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> DisplayRect {
        DisplayRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn a_point_picks_the_display_it_is_on() {
        let laptop = rect(0.0, 0.0, 1512.0, 982.0);
        // An external display to the left of and above the primary: negative
        // origin, which the old union-window drawing got wrong.
        let external = rect(-2560.0, -458.0, 2560.0, 1440.0);
        let displays = [laptop, external];

        assert_eq!(display_for_point(700.0, 400.0, &displays), Some(laptop));
        assert_eq!(display_for_point(-10.0, 10.0, &displays), Some(external));
        assert_eq!(
            display_for_point(-2560.0, -458.0, &displays),
            Some(external)
        );
    }

    #[test]
    fn a_point_off_every_display_gets_the_nearest() {
        let laptop = rect(0.0, 0.0, 1512.0, 982.0);
        let right = rect(1512.0, 0.0, 1920.0, 1080.0);
        // Below the laptop, which is shorter than its neighbour.
        assert_eq!(
            display_for_point(200.0, 1000.0, &[laptop, right]),
            Some(laptop)
        );
        assert_eq!(
            display_for_point(5000.0, 10.0, &[laptop, right]),
            Some(right)
        );
        assert_eq!(display_for_point(1.0, 1.0, &[]), None);
    }

    #[test]
    fn the_result_says_who_moved_the_cursor() {
        let bg = json!({ "success": true, "input_tier": "process_targeted", "foreground": false });
        let fg = json!({ "success": true, "input_tier": "physical", "foreground": true });
        assert!(!takes_real_cursor(&bg, false));
        assert!(takes_real_cursor(&fg, true));
        // No tier reported: the real cursor moved exactly when background mode
        // is off.
        let bare = json!({ "success": true });
        assert!(takes_real_cursor(&bare, false));
        assert!(!takes_real_cursor(&bare, true));
    }

    #[test]
    fn a_cursor_wears_its_session_color() {
        // Whatever the slot, the cursor is the session's color: no slot is
        // swapped for the Settings color any more (that is slot 0's color).
        for slot in crate::agents::SESSION_COLOR_SLOTS {
            assert_eq!(cursor_color(slot), slot);
        }
        assert_eq!(cursor_color("#ff375f"), "#ff375f");
        // No color of its own: the first session's color.
        assert_eq!(cursor_color(""), crate::agents::color_for_slot(0));
    }

    #[test]
    fn the_tag_names_the_session_and_its_step() {
        let label = cursor_label(
            Some("Figma export".into()),
            Some("Clicking Export".into()),
            AgentSessionStatus::Running,
        );
        assert_eq!(label.name, "Figma export");
        assert_eq!(label.step.as_deref(), Some("Clicking Export"));
        assert!(!label.needs_you);

        // A session with no task name yet, and no step, still says whose it is.
        let bare = cursor_label(
            Some("  ".into()),
            Some(String::new()),
            AgentSessionStatus::Running,
        );
        assert_eq!(bare.name, UNNAMED_SESSION);
        assert_eq!(bare.step, None);

        // Waiting on the person turns the tag solid and says so.
        let waiting = cursor_label(
            Some("Stripe".into()),
            Some("Sign in".into()),
            AgentSessionStatus::NeedsInput,
        );
        assert!(waiting.needs_you);
        assert_eq!(waiting.step.as_deref(), Some("needs you: sign in"));
        let bare_wait = cursor_label(None, None, AgentSessionStatus::NeedsInput);
        assert_eq!(bare_wait.step.as_deref(), Some("needs you"));
    }

    #[test]
    fn clicks_pulse_and_moves_glide() {
        for a in [
            "left_click",
            "double_click",
            "right_click",
            "left_mouse_down",
        ] {
            assert_eq!(cursor_state_for_action(a), "clicking");
        }
        assert_eq!(cursor_state_for_action("mouse_move"), "moving");
        assert_eq!(cursor_state_for_action("scroll"), "idle");
    }

    /// The payload the overlay page reads. Field names are the contract with
    /// `src/lib/agentCursor.ts`; renaming one silently blanks the overlay.
    #[test]
    fn an_update_carries_what_the_page_draws_with() {
        let cursor = AgentCursorState {
            agent_id: "s1".into(),
            x: -100.0,
            y: 20.0,
            state: "clicking".into(),
            color: crate::constants::ui::agent_cursor_colors::BLUE_HEX.into(),
            foreground: false,
            origin_x: -2560.0,
            origin_y: -458.0,
            label: Some(cursor_label(
                Some("Figma export".into()),
                Some("Clicking Export".into()),
                AgentSessionStatus::NeedsInput,
            )),
            label_only: false,
            owner_session: None,
        };
        let v = serde_json::to_value(cursor).unwrap();
        for key in [
            "agent_id",
            "x",
            "y",
            "state",
            "color",
            "foreground",
            "origin_x",
            "origin_y",
            "label",
        ] {
            assert!(v.get(key).is_some(), "update is missing {key}");
        }
        assert_eq!(v["origin_x"], json!(-2560.0));
        assert_eq!(
            v["label"],
            json!({ "name": "Figma export", "step": "needs you: clicking Export", "needs_you": true })
        );
    }

    #[test]
    fn the_last_cursor_out_lets_go_of_a_held_button() {
        // Every end path of a run comes through `release`; a button pressed
        // and never released must come up there, once nobody is driving.
        let source = include_str!("cursor_overlay.rs");
        let body = &source[source.find("pub fn release(").expect("release exists")..];
        let body = &body[..body.find("\npub fn ").unwrap_or(body.len())];
        let gate = body
            .find("if !nobody_driving(app)")
            .expect("release waits for the last cursor");
        let let_go = body
            .find("release_held_left_button()")
            .expect("release lets go of a held button");
        assert!(gate < let_go);
    }

    #[test]
    fn transient_cursors_are_remembered_once() {
        note_transient("agent-test-1");
        note_transient("agent-test-1");
        let held = TRANSIENT_CURSORS
            .lock()
            .unwrap()
            .as_ref()
            .map(|m| m.keys().filter(|id| *id == "agent-test-1").count())
            .unwrap_or(0);
        assert_eq!(held, 1);
    }

    #[test]
    fn a_query_ending_spares_a_live_cli_cursor_but_not_a_stale_one() {
        let fresh = Duration::from_secs(1);
        let stale = CLI_CURSOR_IDLE_RELEASE + Duration::from_secs(1);
        // A sessionless API run's cursor goes with its query.
        assert!(releasable_at_query_end("agent-1", fresh));
        // Another CLI connection's cursor survives while it is active.
        assert!(!releasable_at_query_end("claude-cli:aaaaaaaa", fresh));
        assert!(!releasable_at_query_end("claude-cli", fresh));
        // Once idle, it is let go.
        assert!(releasable_at_query_end("claude-cli:aaaaaaaa", stale));
        // The sweep never touches a sessionless API cursor, even a stale one.
        assert!(!releasable_by_sweep("agent-1", stale));
        assert!(!releasable_by_sweep("claude-cli", fresh));
        assert!(releasable_by_sweep("claude-cli", stale));
    }

    #[test]
    fn a_fresh_cli_cursor_is_reported_as_spared() {
        let now = Instant::now();
        let both: HashMap<String, Instant> = [
            ("agent-1".to_string(), now),
            ("claude-cli:aaaaaaaa".to_string(), now),
        ]
        .into();
        let (ids, spared) = split_releasable(&both, releasable_at_query_end);
        assert_eq!(ids, vec!["agent-1".to_string()], "only the API cursor goes");
        assert!(spared, "a fresh CLI cursor left standing must be reported");

        let api_only: HashMap<String, Instant> = [("agent-1".to_string(), now)].into();
        let (_, spared) = split_releasable(&api_only, releasable_at_query_end);
        assert!(!spared, "nothing left standing, nothing to report");
    }

    /// The defect PR #1214 fixed: a spared CLI cursor kept `nobody_driving()`
    /// false, and `release()` is the only route to the held-button guard, bar
    /// stacking and the overlay hide. Only the sweep reaches `release()` for
    /// it later, so a query end that spares a cursor must arm the sweep.
    ///
    /// Anchors on the code of `release_transient` with `//` comments cut,
    /// every whitespace character removed and a trailing argument comma
    /// dropped (what `cargo fmt` adds if it ever wraps the call), so reflowing
    /// cannot move it out from under the assertion, and a call that survives
    /// only in a comment does not count.
    #[test]
    fn a_query_end_that_spares_a_cursor_arms_the_sweep() {
        let source = include_str!("cursor_overlay.rs");
        let body = &source[source
            .find("pub fn release_transient(")
            .expect("release_transient exists")..];
        // Assumes `release_transient` is a top-level fn, so its closing brace
        // is the first `}` at column 0 after its signature.
        let body = &body[..body.find("\n}\n").expect("release_transient ends")];
        let code: String = body
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .flat_map(str::chars)
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .replace(",)", ")");
        assert!(
            code.contains(
                "ifrelease_where(app,releasable_at_query_end){arm_transient_sweep(app);}"
            ),
            "release_transient must arm the sweep whenever it spares a cursor: {code}"
        );
    }

    #[test]
    fn the_sweep_stops_once_no_cli_cursor_is_left() {
        let now = Instant::now();
        let api_only: HashMap<String, Instant> = [("agent-1".to_string(), now)].into();
        assert!(
            !sweep_has_work(&api_only),
            "a sessionless API cursor goes with its own query, not the sweep"
        );
        let with_cli: HashMap<String, Instant> = [
            ("agent-1".to_string(), now),
            ("claude-cli:aaaaaaaa".to_string(), now),
        ]
        .into();
        assert!(
            sweep_has_work(&with_cli),
            "a spared CLI cursor keeps it going"
        );
    }

    /// Root cause of the never-seen ring: a window no capability names cannot
    /// listen for events, so the overlay never heard an update. Every window
    /// Juno declares must be granted `core:event:default` by some capability.
    #[test]
    fn every_declared_window_has_a_capability_that_can_listen() {
        let manifest = env!("CARGO_MANIFEST_DIR");
        let conf: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let declared: Vec<String> = conf["app"]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|w| w["label"].as_str().map(String::from))
            .collect();

        let mut listening: HashSet<String> = HashSet::new();
        let dir = std::path::Path::new(manifest).join("capabilities");
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let cap: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap())
                .unwrap_or_else(|e| panic!("{} is not JSON: {e}", path.display()));
            let grants_listen = cap["permissions"]
                .as_array()
                .map(|perms| {
                    perms.iter().any(|p| {
                        matches!(
                            p.as_str(),
                            Some("core:default" | "core:event:default" | "core:event:allow-listen")
                        )
                    })
                })
                .unwrap_or(false);
            if !grants_listen {
                continue;
            }
            for w in cap["windows"].as_array().into_iter().flatten() {
                if let Some(label) = w.as_str() {
                    listening.insert(label.to_string());
                }
            }
        }

        for label in &declared {
            assert!(
                listening.contains(label),
                "window '{label}' is declared but no capability lets it listen for events"
            );
        }
        assert!(listening.contains(crate::window_management::DESKTOP_CURSOR_OVERLAY_LABEL));
    }

    /// The overlay must be able to place itself and stay click-through, which
    /// are window permissions `core:window:default` does not include.
    #[test]
    fn the_overlay_capability_grants_what_the_page_calls() {
        let cap: Value =
            serde_json::from_str(include_str!("../capabilities/overlays.json")).unwrap();
        let windows: Vec<&str> = cap["windows"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(windows.contains(&crate::window_management::DESKTOP_CURSOR_OVERLAY_LABEL));
        let perms: Vec<&str> = cap["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        for needed in [
            "core:event:default",
            "core:window:allow-set-ignore-cursor-events",
        ] {
            assert!(perms.contains(&needed), "overlays.json lacks {needed}");
        }
    }
}
