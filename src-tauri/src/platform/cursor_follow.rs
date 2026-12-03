//! # Cursor-display follow
//!
//! Keeps the floating bar on whichever display the cursor is on, so it is always
//! where the user is looking instead of stranded on another monitor (the
//! behavior Wispr Flow has). Spaces on one display are already covered by the
//! bar's `CanJoinAllSpaces` collection behavior; this handles physical displays.
//!
//! A single background task polls Tauri's own cursor position (no unsafe Cocoa,
//! no accessibility permission) and, only when the containing display changes,
//! emits `cursor-display-changed` with the cursor's position in global points
//! (see `platform::desktop_points`; tao's raw cursor and monitor numbers are in
//! different scales on a mixed-density desk, which made this miss the second
//! display or pick the wrong one). The
//! frontend owns the well math, so it re-homes the bar to the same drag-well
//! slot on the new display. The task runs for the app's life and is gated by an
//! atomic flag mirroring the user's setting, so toggling never spawns a second
//! task.
//!
//! ## The displays themselves changing
//!
//! The same poll already reads the display list, so it also notices when that
//! list changes: a monitor plugged in or pulled, the arrangement or a
//! resolution changed, the lid closed. Nothing used to. The bar kept the frame
//! and the display index it had worked out for the old desk, so it could be
//! left on a display that was gone, or believe it was already on the display
//! the cursor moved to and never come. It stayed lost until the tray's
//! "Center Floating Bar". `bar-displays-changed` tells the bar to put itself
//! back in its well on a display that exists. This half runs whatever the
//! follow setting says: a bar nobody can reach is wrong either way.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};

use crate::constants;
use crate::platform::desktop_points::{self, PointRect};
use crate::state::AppState;

/// Poll cadence. Fast enough that the bar is already there when the user looks,
/// cheap enough to ignore (a cursor read plus a monitor-bounds check).
const POLL_INTERVAL_MS: u64 = 120;

/// How many polls in a row a new display list has to hold before the bar is
/// told. macOS reconfigures in steps (a display appears, then the arrangement
/// lands, then windows are moved), and a bar re-homed against a half-way list
/// would be re-homed wrong.
const DISPLAYS_SETTLE_POLLS: u32 = 4;

/// Mirrors the user's "follow cursor display" setting.
static FOLLOW_ENABLED: AtomicBool = AtomicBool::new(false);
/// Guards against spawning more than one poll task.
static TASK_STARTED: AtomicBool = AtomicBool::new(false);

/// Turn cursor-follow on or off at runtime (from the setting).
pub fn set_enabled(enabled: bool) {
    FOLLOW_ENABLED.store(enabled, Ordering::Relaxed);
}

fn is_enabled() -> bool {
    FOLLOW_ENABLED.load(Ordering::Relaxed)
}

/// A monitor identity stable enough to detect a change: its top-left in
/// points. Distinct displays never share an origin in the global layout.
type MonitorKey = (i32, i32);

/// Every display's frame, rounded to whole points, in the order the system
/// lists them. The order is part of it: the page addresses displays by index.
type DisplayLayout = Vec<(i32, i32, i32, i32)>;

fn layout_of(monitors: &[PointRect]) -> DisplayLayout {
    monitors
        .iter()
        .map(|m| {
            (
                m.x.round() as i32,
                m.y.round() as i32,
                m.width.round() as i32,
                m.height.round() as i32,
            )
        })
        .collect()
}

/// Notices the display list changing, and waits for it to hold still.
#[derive(Debug, Default)]
struct DisplayWatch {
    /// The layout the bar was last placed against.
    settled: Option<DisplayLayout>,
    /// A different layout seen since, and for how many polls in a row.
    candidate: DisplayLayout,
    held: u32,
}

impl DisplayWatch {
    /// Feed one poll's layout. True once: when a layout different from the
    /// settled one has held for `DISPLAYS_SETTLE_POLLS` polls. The first
    /// layout seen is the baseline and reports nothing, and an empty list (the
    /// system mid-change) is never a layout.
    fn observe(&mut self, layout: DisplayLayout) -> bool {
        if layout.is_empty() {
            return false;
        }
        let Some(settled) = &self.settled else {
            self.settled = Some(layout);
            return false;
        };
        if *settled == layout {
            self.held = 0;
            return false;
        }
        if self.candidate == layout {
            self.held += 1;
        } else {
            self.candidate = layout;
            self.held = 1;
        }
        if self.held < DISPLAYS_SETTLE_POLLS {
            return false;
        }
        self.settled = Some(std::mem::take(&mut self.candidate));
        self.held = 0;
        true
    }
}

/// Start the single poll task. Safe to call once at setup; later calls no-op.
pub fn start(app: AppHandle) {
    if TASK_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let mut last_key: Option<MonitorKey> = None;
        let mut displays = DisplayWatch::default();
        loop {
            tokio::time::sleep(Duration::from_millis(POLL_INTERVAL_MS)).await;

            // Never yank the bar around during onboarding. The display watch
            // is not fed either, so a change made meanwhile is seen afterwards.
            if let Some(state) = app.try_state::<AppState>() {
                if state.is_onboarding_active() {
                    continue;
                }
            }

            let Some(window) = app.get_webview_window(constants::ui::window_labels::FLOATING_BAR)
            else {
                continue;
            };
            let monitors = desktop_points::monitors_in_points(&window);
            let pos = desktop_points::cursor_points(&app);
            let follow = is_enabled();

            if displays.observe(layout_of(&monitors)) {
                log::info!(
                    "[CursorFollow] the displays changed ({} now); asking the bar to re-home",
                    monitors.len()
                );
                let (x, y) = pos.unwrap_or((0.0, 0.0));
                if let Err(e) = app.emit(
                    constants::events::bar::DISPLAYS_CHANGED,
                    serde_json::json!({ "x": x, "y": y, "follow": follow && pos.is_some() }),
                ) {
                    log::warn!("[CursorFollow] failed to emit the displays change: {e}");
                }
                // The re-home has put the bar where the cursor is (when it
                // follows), so the display the cursor is on now is the new
                // baseline, not a hop to report on the next poll.
                last_key = None;
                continue;
            }

            if !follow {
                // Forget the last display so re-enabling doesn't fire a stale jump.
                last_key = None;
                continue;
            }

            let Some(pos) = pos else {
                continue;
            };

            // The display whose bounds contain the cursor.
            let Some(monitor) =
                desktop_points::monitor_index_at(&monitors, pos).and_then(|i| monitors.get(i))
            else {
                continue;
            };

            let key = (monitor.x.round() as i32, monitor.y.round() as i32);
            if last_key == Some(key) {
                continue;
            }
            // The first observation seeds the baseline without moving the bar, so
            // enabling the feature (or launch) never triggers a spurious jump.
            let seeding = last_key.is_none();
            last_key = Some(key);
            if seeding {
                continue;
            }

            if let Err(e) = app.emit(
                constants::events::bar::CURSOR_DISPLAY_CHANGED,
                serde_json::json!({ "x": pos.0, "y": pos.1 }),
            ) {
                log::warn!("[CursorFollow] failed to emit display change: {e}");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn laptop() -> DisplayLayout {
        vec![(0, 0, 1440, 900)]
    }

    fn docked() -> DisplayLayout {
        vec![(0, 0, 1920, 1200), (1920, 300, 1440, 900)]
    }

    #[test]
    fn the_first_layout_is_the_baseline_and_a_steady_desk_says_nothing() {
        let mut watch = DisplayWatch::default();
        for _ in 0..10 {
            assert!(!watch.observe(laptop()));
        }
    }

    #[test]
    fn a_new_layout_is_reported_once_after_it_has_held_still() {
        let mut watch = DisplayWatch::default();
        watch.observe(laptop());
        for _ in 1..DISPLAYS_SETTLE_POLLS {
            assert!(!watch.observe(docked()));
        }
        assert!(watch.observe(docked()));
        assert!(!watch.observe(docked()));
    }

    #[test]
    fn a_layout_still_changing_restarts_the_wait() {
        let mut watch = DisplayWatch::default();
        watch.observe(laptop());
        let halfway: DisplayLayout = vec![(0, 0, 1440, 900), (1440, 0, 1920, 1200)];
        for _ in 1..DISPLAYS_SETTLE_POLLS {
            assert!(!watch.observe(halfway.clone()));
        }
        for _ in 1..DISPLAYS_SETTLE_POLLS {
            assert!(!watch.observe(docked()));
        }
        assert!(watch.observe(docked()));
    }

    #[test]
    fn a_flicker_back_to_the_same_desk_is_not_a_change() {
        let mut watch = DisplayWatch::default();
        watch.observe(laptop());
        assert!(!watch.observe(docked()));
        assert!(!watch.observe(Vec::new()));
        for _ in 0..10 {
            assert!(!watch.observe(laptop()));
        }
    }

    #[test]
    fn the_same_displays_in_another_order_are_a_change() {
        // The page addresses displays by index, so a reorder moves every index.
        let mut watch = DisplayWatch::default();
        watch.observe(docked());
        let swapped: DisplayLayout = docked().into_iter().rev().collect();
        let mut reported = false;
        for _ in 0..DISPLAYS_SETTLE_POLLS {
            reported = watch.observe(swapped.clone());
        }
        assert!(reported);
    }
}
