//! # Scheduled Automations
//!
//! User-facing scheduled automations: persistent cron-based tasks that fire agent
//! queries on a schedule ("check my emails every morning", "remind me to review PRs
//! on Friday").
//!
//! ## Architecture
//! - Automations are persisted in the Tauri Store (`scheduled_automations.json`) —
//!   the store is the single source of truth; the tick loop reloads it each cycle so
//!   there is no in-memory cache to drift out of sync.
//! - A background loop (started from `lib.rs` setup) checks for due automations
//!   every `TICK_INTERVAL_SECS` and fires them sequentially through the same
//!   orchestrator entry point the cloud connector uses (`anthropic::submit_query`).
//! - A run that comes due late (the computer was asleep, or Juno was closed) still
//!   fires once if a scheduled slot falls inside the automation's grace window,
//!   otherwise it is skipped (`late_run_decision`).
//! - Cron parsing uses the `cron` crate (6/7-field expressions with seconds).
//!   Standard 5-field expressions are accepted and normalized by prepending `0 `.
//!
//! Used by: `commands/scheduled_tasks.rs` (user CRUD), `agent/tools/schedule_tools.rs`
//! (agent self-scheduling from natural language).

use chrono::{Local, TimeZone};
use cron::Schedule;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashSet;
use std::str::FromStr;
use std::sync::{Mutex as StdMutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_store::StoreExt;
use tokio::sync::Mutex as TokioMutex;
use tracing::{info, warn};

use crate::constants::events;

/// Store file holding all scheduled automations.
pub const STORE_FILE: &str = crate::constants::settings::store_files::SCHEDULED_AUTOMATIONS;
/// Key inside the store under which the automation list is saved.
pub const STORE_KEY: &str = "automations";
/// How often the scheduler checks for due automations.
const TICK_INTERVAL_SECS: u64 = 30;
/// Minimum allowed gap between consecutive runs of an automation. Each firing
/// is a full unattended agent run, so per-second cron schedules would burn
/// tokens continuously.
pub const MIN_INTERVAL_SECS: u64 = 60;
/// How late a missed run may still start, unless the automation says otherwise.
pub const DEFAULT_MISSED_RUN_GRACE_SECS: u64 = 12 * 60 * 60;
/// `last_result` of an automation whose missed run was skipped.
const SKIPPED_RESULT: &str = "skipped: too late to run after a missed schedule";

/// Serializes every load→mutate→save cycle on the automations store so
/// concurrent writers (CRUD commands, agent tools, the tick loop) cannot
/// clobber each other's changes with stale snapshots (lost updates).
static STORE_LOCK: OnceLock<TokioMutex<()>> = OnceLock::new();

/// Ids of automations currently firing — prevents the tick loop and a manual
/// "Run now" from double-firing the same automation concurrently.
static IN_FLIGHT: OnceLock<StdMutex<HashSet<String>>> = OnceLock::new();

fn in_flight() -> &'static StdMutex<HashSet<String>> {
    IN_FLIGHT.get_or_init(|| StdMutex::new(HashSet::new()))
}

/// RAII claim on a firing automation; releases the id when dropped, so every
/// exit path (success, error, panic unwind) frees the claim.
pub struct InFlightClaim(String);

impl Drop for InFlightClaim {
    fn drop(&mut self) {
        let mut set = in_flight().lock().unwrap_or_else(|p| p.into_inner());
        set.remove(&self.0);
    }
}

/// Claims `id` for firing. Returns `None` if that automation is already firing.
pub fn try_claim_firing(id: &str) -> Option<InFlightClaim> {
    let mut set = in_flight().lock().unwrap_or_else(|p| p.into_inner());
    if set.insert(id.to_string()) {
        Some(InFlightClaim(id.to_string()))
    } else {
        None
    }
}

/// A user-visible scheduled automation that fires an agent query on a cron schedule.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledAutomation {
    /// Unique identifier (UUID v4)
    pub id: String,
    /// Short human-readable name shown in the UI
    pub name: String,
    /// The agent query submitted to the orchestrator when the schedule fires
    pub query: String,
    /// Cron expression (6/7-field with seconds; 5-field input is normalized)
    pub cron: String,
    /// Original natural-language schedule ("every Monday at 9am") for display
    #[serde(default)]
    pub natural_language: Option<String>,
    /// Whether the automation is active
    pub enabled: bool,
    /// Whether to show a system notification when the automation runs
    pub notify: bool,
    /// Unix timestamp (seconds) when the automation was created
    pub created_at: u64,
    /// Unix timestamp of the most recent run, if any
    #[serde(default)]
    pub last_run_at: Option<u64>,
    /// Unix timestamp of the next scheduled run
    #[serde(default)]
    pub next_run_at: Option<u64>,
    /// Outcome of the most recent due run ("submitted", "error: ..." or
    /// "skipped: ...")
    #[serde(default)]
    pub last_result: Option<String>,
    /// How many seconds late a missed run may still start
    #[serde(default = "default_missed_run_grace_secs")]
    pub missed_run_grace_secs: u64,
}

fn default_missed_run_grace_secs() -> u64 {
    DEFAULT_MISSED_RUN_GRACE_SECS
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_else(|_| Duration::from_secs(0))
        .as_secs()
}

/// Normalizes a cron expression for the `cron` crate, which requires a seconds field.
/// Standard 5-field expressions ("0 9 * * MON") get a `0` seconds field prepended.
pub fn normalize_cron(expr: &str) -> String {
    let trimmed = expr.trim();
    if trimmed.split_whitespace().count() == 5 {
        format!("0 {}", trimmed)
    } else {
        trimmed.to_string()
    }
}

/// Parses a cron expression, returning a user-facing error on failure.
pub fn parse_cron(expr: &str) -> Result<Schedule, String> {
    Schedule::from_str(&normalize_cron(expr))
        .map_err(|e| format!("Invalid cron expression '{}': {}", expr, e))
}

/// Computes the next run time (Unix seconds, local timezone) for a cron expression.
pub fn compute_next_run(expr: &str) -> Result<u64, String> {
    parse_cron(expr)?
        .upcoming(Local)
        .next()
        .map(|dt| dt.timestamp().max(0) as u64)
        .ok_or_else(|| format!("Cron expression '{}' has no future occurrences", expr))
}

/// Returns the next `count` run times for a cron expression (for UI preview).
pub fn preview_next_runs(expr: &str, count: usize) -> Result<Vec<u64>, String> {
    Ok(parse_cron(expr)?
        .upcoming(Local)
        .take(count)
        .map(|dt| dt.timestamp().max(0) as u64)
        .collect())
}

/// Rejects cron expressions whose upcoming runs are closer together than
/// `MIN_INTERVAL_SECS`. Checked at create/update time by both the user CRUD
/// commands and the agent tool.
pub fn validate_cron_interval(expr: &str) -> Result<(), String> {
    let runs = preview_next_runs(expr, 3)?;
    for pair in runs.windows(2) {
        if pair[1].saturating_sub(pair[0]) < MIN_INTERVAL_SECS {
            return Err(format!(
                "That schedule runs too often. Runs need to be at least {} seconds apart.",
                MIN_INTERVAL_SECS
            ));
        }
    }
    Ok(())
}

/// Loads all automations from the Tauri Store.
pub fn load_automations(app: &AppHandle) -> Result<Vec<ScheduledAutomation>, String> {
    let store = app
        .store(STORE_FILE)
        .map_err(|e| format!("Failed to open automations store: {}", e))?;
    match store.get(STORE_KEY) {
        Some(value) => {
            let entries: Vec<serde_json::Value> = serde_json::from_value(value)
                .map_err(|e| format!("Failed to parse stored automations: {}", e))?;
            // Parse per-entry so one malformed record (crash mid-write, manual
            // edit, schema drift) degrades to a logged drop instead of failing
            // every CRUD call and permanently stalling the tick loop.
            Ok(entries
                .into_iter()
                .filter_map(|entry| match serde_json::from_value(entry) {
                    Ok(automation) => Some(automation),
                    Err(e) => {
                        warn!("Dropping malformed scheduled automation entry: {}", e);
                        None
                    }
                })
                .collect())
        }
        None => Ok(Vec::new()),
    }
}

/// Runs `mutate` against a freshly loaded automation list while holding the
/// store lock, saving only when the closure reports the list dirty. All
/// read-modify-write cycles on the store must go through this — a bare
/// `load_automations`/`save_automations` pair races with concurrent writers.
pub async fn with_automations<T, F>(app: &AppHandle, mutate: F) -> Result<T, String>
where
    F: FnOnce(&mut Vec<ScheduledAutomation>) -> Result<(T, bool), String>,
{
    let _guard = STORE_LOCK.get_or_init(|| TokioMutex::new(())).lock().await;
    let mut automations = load_automations(app)?;
    let (result, dirty) = mutate(&mut automations)?;
    if dirty {
        save_automations(app, &automations)?;
    }
    Ok(result)
}

/// Persists the automation list and notifies the frontend that it changed.
pub fn save_automations(
    app: &AppHandle,
    automations: &[ScheduledAutomation],
) -> Result<(), String> {
    let store = app
        .store(STORE_FILE)
        .map_err(|e| format!("Failed to open automations store: {}", e))?;
    let value = serde_json::to_value(automations)
        .map_err(|e| format!("Failed to serialize automations: {}", e))?;
    store.set(STORE_KEY, value);
    store
        .save()
        .map_err(|e| format!("Failed to save automations store: {}", e))?;
    if let Err(e) = app.emit(events::scheduler::AUTOMATIONS_CHANGED, ()) {
        warn!("Failed to emit automations-changed event: {}", e);
    }
    Ok(())
}

/// Applies `mutate` to the stored automation with `id` against a fresh reload of
/// the store, so edits the user made while an automation was running (which can
/// take minutes) are not clobbered by a stale snapshot. Returns `false` if the
/// automation no longer exists (deleted mid-run) — the update is dropped.
pub async fn update_automation<F: FnOnce(&mut ScheduledAutomation)>(
    app: &AppHandle,
    id: &str,
    mutate: F,
) -> Result<bool, String> {
    with_automations(app, |automations| {
        match automations.iter_mut().find(|a| a.id == id) {
            Some(automation) => {
                mutate(automation);
                Ok((true, true))
            }
            None => Ok((false, false)),
        }
    })
    .await
}

/// Starts the background scheduler loop. Called once from application setup.
pub fn start_scheduler(app_handle: AppHandle) {
    tauri::async_runtime::spawn(async move {
        info!(
            "Scheduled automations service started (tick every {}s)",
            TICK_INTERVAL_SECS
        );
        loop {
            tokio::time::sleep(Duration::from_secs(TICK_INTERVAL_SECS)).await;
            if let Err(e) = tick(&app_handle).await {
                warn!("Scheduled automations tick failed: {}", e);
            }
        }
    });
}

/// Whether a stored automation should fire at `now`.
fn is_due(automation: &ScheduledAutomation, now: u64) -> bool {
    automation.enabled && automation.next_run_at.is_some_and(|t| t <= now)
}

/// What to do with a run that has come due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DueRun {
    Fire,
    Skip,
}

/// Decides whether a due run is still worth starting at `now`.
///
/// `next_run_at` is the oldest slot not yet handled. After a long sleep, newer
/// slots may have passed since, and they all collapse into one run, so lateness
/// is measured from the newest of them: the run fires if any slot falls within
/// the last `grace_secs`. Cron slots are read in `zone`.
fn late_run_decision<Z: TimeZone>(
    cron: &str,
    next_run_at: u64,
    grace_secs: u64,
    now: u64,
    zone: &Z,
) -> DueRun {
    let window_start = now.saturating_sub(grace_secs);
    if next_run_at >= window_start {
        return DueRun::Fire;
    }
    // `after` is exclusive; step back a second so a slot exactly `grace_secs`
    // old still counts.
    let newer_slot_in_window = parse_cron(cron).ok().is_some_and(|schedule| {
        zone.timestamp_opt(window_start.saturating_sub(1) as i64, 0)
            .single()
            .and_then(|from| schedule.after(&from).next())
            .is_some_and(|slot| slot.timestamp() <= now as i64)
    });
    if newer_slot_in_window {
        DueRun::Fire
    } else {
        DueRun::Skip
    }
}

/// Skips `automation`'s due run if it is too late to start: notes that in
/// `last_result` and moves on to the next slot, leaving `last_run_at` alone
/// because nothing ran. Returns whether it skipped.
fn skip_if_too_late<Z: TimeZone>(automation: &mut ScheduledAutomation, now: u64, zone: &Z) -> bool {
    let Some(next_run) = automation.next_run_at else {
        return false;
    };
    if !is_due(automation, now) {
        return false;
    }
    let decision = late_run_decision(
        &automation.cron,
        next_run,
        automation.missed_run_grace_secs,
        now,
        zone,
    );
    if decision == DueRun::Fire {
        return false;
    }
    info!(
        "Skipping missed run of automation '{}' ({}): due {}s ago, grace is {}s",
        automation.name,
        automation.id,
        now.saturating_sub(next_run),
        automation.missed_run_grace_secs
    );
    automation.last_result = Some(SKIPPED_RESULT.to_string());
    automation.next_run_at = compute_next_run(&automation.cron).ok();
    true
}

/// One scheduler cycle: fire every enabled, due automation and reschedule it,
/// skipping runs that are past their grace window.
///
/// Automations fire sequentially on purpose — the orchestrator processes one
/// query at a time, and concurrent submissions would race on shared agent state.
///
/// Each result is written back via `update_automation` (reload + merge by id)
/// rather than bulk-saving the snapshot taken at the top of the tick: firing an
/// automation awaits the full agent run, and the user may edit or delete
/// automations in Settings while it is in flight.
async fn tick(app: &AppHandle) -> Result<(), String> {
    let automations = load_automations(app)?;
    let now = now_secs();

    for automation in automations {
        if !automation.enabled {
            continue;
        }

        match automation.next_run_at {
            None => {
                // Heal automations persisted without a next run (e.g. older versions)
                match compute_next_run(&automation.cron) {
                    Ok(t) => {
                        update_automation(app, &automation.id, |a| a.next_run_at = Some(t)).await?;
                    }
                    Err(e) => {
                        warn!(
                            "Disabling automation '{}' with unparseable cron: {}",
                            automation.name, e
                        );
                        update_automation(app, &automation.id, |a| {
                            a.enabled = false;
                            a.last_result = Some(format!("error: {}", e));
                        })
                        .await?;
                    }
                }
            }
            Some(next_run) if next_run <= now => {
                // Claim the id so a concurrent "Run now" (or a fire still in
                // flight) cannot double-fire this automation; skip this cycle
                // if it is already running.
                let Some(_claim) = try_claim_firing(&automation.id) else {
                    continue;
                };
                // Decided on the stored record under the store lock, so an
                // edit made since the top of the tick is respected.
                let skipped = with_automations(app, |automations| {
                    let skipped = automations
                        .iter_mut()
                        .find(|a| a.id == automation.id)
                        .is_some_and(|a| skip_if_too_late(a, now_secs(), &Local));
                    Ok((skipped, skipped))
                })
                .await?;
                if skipped {
                    continue;
                }
                // The snapshot at the top of the tick can be minutes old: an
                // earlier automation in this loop may have run the whole time.
                // Fire what is stored now, and only if it is still enabled and
                // due, so an automation deleted, paused or rescheduled in the
                // meantime does not run an unattended agent turn anyway.
                let Some(mut fired) = load_automations(app)?
                    .into_iter()
                    .find(|a| a.id == automation.id)
                    .filter(|a| is_due(a, now_secs()))
                else {
                    continue;
                };
                fire_automation(app, &mut fired).await;
                // Missed occurrences (e.g. the app was closed) collapse into the
                // single run above; reschedule from now rather than replaying
                // each missed slot. The cron is read from the stored record, not
                // the copy fired: an edit made while the run was going must keep
                // its own schedule, and a pause must stay paused.
                update_automation(app, &automation.id, |a| {
                    a.last_run_at = fired.last_run_at;
                    a.last_result = fired.last_result;
                    if a.enabled {
                        a.next_run_at = compute_next_run(&a.cron).ok();
                    }
                })
                .await?;
            }
            Some(_) => {}
        }
    }

    Ok(())
}

/// Fires a single automation: submits its query to the orchestrator, records the
/// outcome, emits a frontend event, and (optionally) shows a system notification.
pub async fn fire_automation(app: &AppHandle, automation: &mut ScheduledAutomation) {
    info!(
        "Firing scheduled automation '{}' ({})",
        automation.name, automation.id
    );

    let state = app.state::<crate::state::AppState>();
    let result =
        crate::anthropic::submit_query(automation.query.clone(), None, state, app.clone()).await;

    automation.last_run_at = Some(now_secs());
    automation.last_result = Some(match &result {
        Ok(()) => "submitted".to_string(),
        Err(e) => format!("error: {}", e),
    });

    let payload = json!({
        "id": automation.id,
        "name": automation.name,
        "query": automation.query,
        "success": result.is_ok(),
        "error": result.as_ref().err(),
    });
    if let Err(e) = app.emit(events::scheduler::AUTOMATION_FIRED, payload) {
        warn!("Failed to emit automation-fired event: {}", e);
    }

    if automation.notify {
        let body = match &result {
            Ok(()) => format!("Running: {}", automation.query),
            Err(e) => format!("Failed to start: {}", e),
        };
        crate::commands::notifications::notify(
            app,
            &format!("Juno automation: {}", automation.name),
            &body.chars().take(200).collect::<String>(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_five_field_cron() {
        assert_eq!(normalize_cron("0 9 * * MON"), "0 0 9 * * MON");
        assert_eq!(normalize_cron("  0 9 * * MON  "), "0 0 9 * * MON");
    }

    #[test]
    fn keeps_six_field_cron() {
        assert_eq!(normalize_cron("0 0 9 * * MON"), "0 0 9 * * MON");
    }

    #[test]
    fn computes_next_run_in_future() {
        let next = compute_next_run("0 9 * * MON").expect("valid cron");
        assert!(next > now_secs());
    }

    #[test]
    fn rejects_invalid_cron() {
        assert!(compute_next_run("not a cron").is_err());
        assert!(compute_next_run("99 99 99 * *").is_err());
    }

    #[test]
    fn preview_returns_requested_count() {
        let runs = preview_next_runs("0 * * * *", 3).expect("valid cron");
        assert_eq!(runs.len(), 3);
        assert!(runs[0] < runs[1] && runs[1] < runs[2]);
    }

    #[test]
    fn rejects_subminute_intervals() {
        assert!(validate_cron_interval("* * * * * *").is_err());
        assert!(validate_cron_interval("*/10 * * * * *").is_err());
        // Every minute is exactly MIN_INTERVAL_SECS — allowed
        assert!(validate_cron_interval("0 * * * * *").is_ok());
        assert!(validate_cron_interval("0 9 * * MON").is_ok());
    }

    fn automation(enabled: bool, next_run_at: Option<u64>) -> ScheduledAutomation {
        ScheduledAutomation {
            id: "a".into(),
            name: "n".into(),
            query: "q".into(),
            cron: "0 9 * * *".into(),
            natural_language: None,
            enabled,
            notify: false,
            created_at: 0,
            last_run_at: None,
            next_run_at,
            last_result: None,
            missed_run_grace_secs: DEFAULT_MISSED_RUN_GRACE_SECS,
        }
    }

    const HOUR: u64 = 3600;
    const DAY: u64 = 24 * HOUR;
    /// 2026-01-05 09:00:00 UTC, a slot of the daily "0 9 * * *" schedule.
    const NINE_AM: u64 = 1_767_603_600;

    fn decide_daily(now: u64) -> DueRun {
        late_run_decision(
            "0 9 * * *",
            NINE_AM,
            DEFAULT_MISSED_RUN_GRACE_SECS,
            now,
            &chrono::Utc,
        )
    }

    #[test]
    fn on_time_run_fires() {
        assert_eq!(decide_daily(NINE_AM), DueRun::Fire);
        assert_eq!(decide_daily(NINE_AM + 30), DueRun::Fire);
    }

    #[test]
    fn late_run_inside_grace_fires() {
        assert_eq!(decide_daily(NINE_AM + 11 * HOUR), DueRun::Fire);
        assert_eq!(decide_daily(NINE_AM + 12 * HOUR), DueRun::Fire);
    }

    #[test]
    fn late_run_outside_grace_is_skipped() {
        assert_eq!(decide_daily(NINE_AM + 12 * HOUR + 1), DueRun::Skip);
        // Several slots missed, and even the newest is too old.
        assert_eq!(decide_daily(NINE_AM + 3 * DAY + 13 * HOUR), DueRun::Skip);
    }

    /// Lateness counts from the newest missed slot: three days asleep and awake
    /// at 10:00 is one hour late for that day's run.
    #[test]
    fn several_missed_slots_fire_if_the_newest_is_inside_grace() {
        assert_eq!(decide_daily(NINE_AM + 3 * DAY + HOUR), DueRun::Fire);
        assert_eq!(decide_daily(NINE_AM + 3 * DAY + 12 * HOUR), DueRun::Fire);
        // Just before 9:00: the newest slot is yesterday's, 23 hours old.
        assert_eq!(decide_daily(NINE_AM + 3 * DAY - HOUR), DueRun::Skip);
    }

    #[test]
    fn skipping_notes_the_result_and_reschedules_without_recording_a_run() {
        let mut a = automation(true, Some(NINE_AM));
        a.last_run_at = Some(NINE_AM - DAY);

        assert!(skip_if_too_late(&mut a, NINE_AM + 13 * HOUR, &chrono::Utc));
        assert_eq!(a.last_result.as_deref(), Some(SKIPPED_RESULT));
        assert_eq!(a.last_run_at, Some(NINE_AM - DAY));
        assert!(a.next_run_at.is_some_and(|t| t > now_secs()));
    }

    #[test]
    fn nothing_is_skipped_when_the_run_should_fire_or_is_not_due() {
        let late = NINE_AM + 13 * HOUR;
        for mut a in [
            automation(false, Some(NINE_AM)),
            automation(true, Some(late + 1)),
            automation(true, None),
        ] {
            assert!(!skip_if_too_late(&mut a, late, &chrono::Utc));
            assert_eq!(a.last_result, None);
        }
        let mut a = automation(true, Some(NINE_AM));
        assert!(!skip_if_too_late(&mut a, NINE_AM + HOUR, &chrono::Utc));
        assert_eq!(a.next_run_at, Some(NINE_AM));
    }

    /// Records written before the grace window existed get the default.
    #[test]
    fn stored_automation_without_grace_defaults_to_twelve_hours() {
        let stored = json!({
            "id": "a", "name": "n", "query": "q", "cron": "0 9 * * *",
            "enabled": true, "notify": false, "created_at": 0,
        });
        let a: ScheduledAutomation = serde_json::from_value(stored).expect("valid record");
        assert_eq!(a.missed_run_grace_secs, 12 * HOUR);
    }

    /// Re-checked against the stored record just before firing: a pause or a
    /// reschedule made while an earlier automation ran must stop this one.
    #[test]
    fn only_an_enabled_due_automation_fires() {
        assert!(is_due(&automation(true, Some(100)), 100));
        assert!(!is_due(&automation(false, Some(100)), 100));
        assert!(!is_due(&automation(true, Some(101)), 100));
        assert!(!is_due(&automation(true, None), 100));
    }

    #[test]
    fn claim_prevents_concurrent_fire_and_releases_on_drop() {
        let claim = try_claim_firing("test-claim-id");
        assert!(claim.is_some());
        assert!(try_claim_firing("test-claim-id").is_none());
        drop(claim);
        assert!(try_claim_firing("test-claim-id").is_some());
    }
}
