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
//! - A schedule that has run out (a year-limited cron) disables the automation
//!   and leaves `last_result` alone: finishing is not failing.
//! - Cron parsing uses the `cron` crate (6/7-field expressions with seconds).
//!   Standard 5-field expressions are accepted and normalized by prepending `0 `.
//!
//! Used by: `commands/scheduled_tasks.rs` (user CRUD), `agent/tools/schedule_tools.rs`
//! (agent self-scheduling from natural language).

use chrono::{DateTime, Local, TimeZone};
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

/// Why a cron expression has no run after some instant. Two different facts
/// that used to collapse into one error string, which is what let a finished
/// schedule be reported as a failure (LAC-9385).
#[derive(Debug, Clone, PartialEq, Eq)]
enum NoNextRun {
    /// The expression could not be parsed. A real fault, worth surfacing.
    Unparseable(String),
    /// The expression parsed but has no occurrences left: a year-limited cron
    /// (`0 0 9 * * MON 2026`) that has run out. Not a fault — it is finished.
    Finished,
}

impl NoNextRun {
    /// The user-facing message. Worded exactly as before, because it reaches
    /// the user through the CRUD commands and the agent tool.
    fn message(&self, expr: &str) -> String {
        match self {
            NoNextRun::Unparseable(e) => e.clone(),
            NoNextRun::Finished => {
                format!("Cron expression '{}' has no future occurrences", expr)
            }
        }
    }
}

/// A Unix timestamp as a `zone`-local datetime. Total, not fallible: a Unix
/// timestamp names a UTC instant, and every UTC instant has exactly one local
/// spelling in every zone, DST transitions included. (The other direction — a
/// wall-clock time to an instant — is what DST makes ambiguous or impossible,
/// and that is the cron iterator's problem, not ours.) `None` only for a
/// timestamp outside chrono's representable range.
fn zone_time<Z: TimeZone>(zone: &Z, secs: u64) -> Option<DateTime<Z>> {
    DateTime::from_timestamp(i64::try_from(secs).ok()?, 0).map(|utc| utc.with_timezone(zone))
}

/// The next run time (Unix seconds) for `expr` strictly after `after`, reading
/// cron slots as wall-clock times in `zone`.
///
/// Taking `after` as an argument rather than reading the clock is what makes
/// rescheduling testable: the answer is a function of the arguments alone.
fn next_run_after<Z: TimeZone>(expr: &str, after: u64, zone: &Z) -> Result<u64, NoNextRun> {
    let schedule = parse_cron(expr).map_err(NoNextRun::Unparseable)?;
    zone_time(zone, after)
        .and_then(|from| schedule.after(&from).next())
        .map(|dt| dt.timestamp().max(0) as u64)
        .ok_or(NoNextRun::Finished)
}

/// Computes the next run time (Unix seconds, local timezone) for a cron expression.
pub fn compute_next_run(expr: &str) -> Result<u64, String> {
    next_run_after(expr, now_secs(), &Local).map_err(|e| e.message(expr))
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
    let newer_slot_in_window =
        next_run_after(cron, window_start.saturating_sub(1), zone).is_ok_and(|slot| slot <= now);
    if newer_slot_in_window {
        DueRun::Fire
    } else {
        DueRun::Skip
    }
}

/// Skips `automation`'s due run if it is too late to start: notes that in
/// `last_result` and moves on to the next slot, leaving `last_run_at` alone
/// because nothing ran. Returns whether it skipped.
///
/// A finite schedule with no slot left leaves `next_run_at` at `None`, which
/// the next tick heals through [`heal_missing_next_run`] — by disabling the
/// automation and keeping the note written here.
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
    // Rescheduled from `now` and in `zone`, not from the wall clock in the
    // local zone, so the next slot is a function of the arguments alone and a
    // test can name it exactly.
    automation.next_run_at = next_run_after(&automation.cron, now, zone).ok();
    true
}

/// What a tick should do with an enabled automation that has no `next_run_at`:
/// one persisted by an older version, or one left behind by a skip whose
/// schedule has since run out.
#[derive(Debug, Clone, PartialEq, Eq)]
enum MissingNextRun {
    /// Store this as the next run.
    Reschedule(u64),
    /// Disable the automation. `Some` is a `last_result` to write; `None`
    /// means leave `last_result` exactly as it stands.
    Disable(Option<String>),
}

impl MissingNextRun {
    /// Applies the decision to a stored automation. `tick` and the tests share
    /// this, so a test exercises the write rather than a copy of it.
    fn apply(self, automation: &mut ScheduledAutomation) {
        match self {
            MissingNextRun::Reschedule(next) => automation.next_run_at = Some(next),
            MissingNextRun::Disable(note) => {
                automation.enabled = false;
                // A finished schedule keeps whatever `last_result` already
                // says: the last run's outcome, or the note from a run skipped
                // as too late (LAC-9326). Overwriting it with an error made a
                // clean finish read "Last run failed" in Settings (LAC-9385).
                if let Some(note) = note {
                    automation.last_result = Some(note);
                }
            }
        }
    }
}

/// Decides how to heal an enabled automation with no next run.
fn heal_missing_next_run<Z: TimeZone>(cron: &str, now: u64, zone: &Z) -> MissingNextRun {
    match next_run_after(cron, now, zone) {
        Ok(next) => MissingNextRun::Reschedule(next),
        // The `error: ` prefix is what Settings reads for its failure badge.
        Err(NoNextRun::Unparseable(e)) => MissingNextRun::Disable(Some(format!("error: {}", e))),
        Err(NoNextRun::Finished) => MissingNextRun::Disable(None),
    }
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
                // Heal automations persisted without a next run (e.g. older
                // versions), or left without one by a finished schedule.
                let outcome = heal_missing_next_run(&automation.cron, now_secs(), &Local);
                if let MissingNextRun::Disable(note) = &outcome {
                    match note {
                        Some(error) => warn!(
                            "Disabling automation '{}' with unparseable cron: {}",
                            automation.name, error
                        ),
                        None => info!(
                            "Disabling finished automation '{}': cron '{}' has no occurrences left",
                            automation.name, automation.cron
                        ),
                    }
                }
                update_automation(app, &automation.id, |a| outcome.apply(a)).await?;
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
                //
                // `now_secs()` here, not the tick's `now`: the snapshot at the
                // top of the tick can be minutes old, so a tick that spans a
                // long sleep must judge this run against the clock as it is
                // now and still skip it. Accepted limit: a sibling automation
                // whose run outlasts the grace window makes this one look too
                // late and skips it too. Do not swap this for a tick-start
                // timestamp — that fires unattended agent turns hours late.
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

    /// A UTC wall clock as Unix seconds.
    fn utc_secs(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> u64 {
        chrono::NaiveDate::from_ymd_opt(year, month, day)
            .and_then(|date| date.and_hms_opt(hour, minute, 0))
            .map(|dt| dt.and_utc().timestamp() as u64)
            .expect("a real date")
    }

    /// `late_run_decision` in UTC, for the cases that do not turn on the zone.
    fn decide(cron: &str, next_run_at: u64, grace_secs: u64, now: u64) -> DueRun {
        late_run_decision(cron, next_run_at, grace_secs, now, &chrono::Utc)
    }

    /// The daily 09:00 schedule, due at [`NINE_AM`] and still unhandled.
    fn decide_daily(now: u64) -> DueRun {
        decide("0 9 * * *", NINE_AM, DEFAULT_MISSED_RUN_GRACE_SECS, now)
    }

    /// Guards the arithmetic every case below is built on.
    #[test]
    fn the_nine_am_fixture_is_a_slot_of_the_daily_schedule() {
        assert_eq!(NINE_AM, utc_secs(2026, 1, 5, 9, 0));
        assert_eq!(
            next_run_after("0 9 * * *", NINE_AM - 1, &chrono::Utc).expect("a slot"),
            NINE_AM
        );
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
        // Rescheduled from `now` (22:00), so tomorrow's 09:00 — not whatever
        // slot the wall clock happens to be in front of.
        assert_eq!(a.next_run_at, Some(NINE_AM + DAY));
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

    // ---- The early return: a stored next run that is not a slot (LAC-9385) ----

    /// `next_run_at >= window_start` is the only thing that fires a run whose
    /// stored time is not a slot of the current schedule — after a time zone
    /// change, or an edited cron. Then no slot need fall inside the grace
    /// window at all, and lateness can only be measured from the stored time.
    ///
    /// All three cases share one `now`: 08:00, with the daily 09:00 slot still
    /// an hour away, so the window [20:00 yesterday, 08:00] holds no slot of
    /// `0 9 * * *` and the fallback scan can only answer Skip.
    #[test]
    fn a_stored_next_run_that_is_not_a_slot_fires_on_its_own_lateness() {
        let grace = DEFAULT_MISSED_RUN_GRACE_SECS;
        let now = NINE_AM - HOUR;
        assert_eq!(
            next_run_after("0 9 * * *", now - grace - 1, &chrono::Utc).expect("a slot"),
            NINE_AM,
            "the fallback scan's only candidate must be later than `now`"
        );

        // Stored 23:30 yesterday: 8.5 hours late, well inside the grace.
        assert_eq!(
            decide("0 9 * * *", utc_secs(2026, 1, 4, 23, 30), grace, now),
            DueRun::Fire
        );
        // Exactly `grace_secs` old: the boundary `>=` holds and `>` would drop.
        assert_eq!(decide("0 9 * * *", now - grace, grace, now), DueRun::Fire);
        // One second older, and with no slot in the window it is skipped. The
        // negative control for the two above.
        assert_eq!(
            decide("0 9 * * *", now - grace - 1, grace, now),
            DueRun::Skip
        );
    }

    // ---- A finished schedule (LAC-9385) ----

    /// A cron pinned to one year: 09:00 on 2026-01-05 and never again.
    const FINISHED_CRON: &str = "0 0 9 5 1 * 2026";

    #[test]
    fn a_finished_schedule_is_told_apart_from_a_broken_one() {
        assert_eq!(
            next_run_after(FINISHED_CRON, NINE_AM - 1, &chrono::Utc),
            Ok(NINE_AM),
            "the fixture must have exactly one slot, at NINE_AM"
        );
        assert_eq!(
            next_run_after(FINISHED_CRON, NINE_AM, &chrono::Utc),
            Err(NoNextRun::Finished)
        );
        assert!(matches!(
            next_run_after("not a cron", NINE_AM, &chrono::Utc),
            Err(NoNextRun::Unparseable(_))
        ));
        // The public wording both reach the user through is unchanged.
        assert_eq!(
            NoNextRun::Finished.message("0 9 * * *"),
            "Cron expression '0 9 * * *' has no future occurrences"
        );
    }

    /// The sequence LAC-9385 describes: the last slot of a finite schedule is
    /// missed, the skip note is written, and the tick that then finds no next
    /// run disables the automation **without** replacing that note. It used to
    /// overwrite it with `error: ... has no future occurrences`, so Settings
    /// showed "Last run failed" for a schedule that had simply finished.
    #[test]
    fn a_finished_schedule_disables_without_overwriting_the_last_result() {
        let mut a = automation(true, Some(NINE_AM));
        a.cron = FINISHED_CRON.into();
        let now = NINE_AM + 13 * HOUR;

        assert!(skip_if_too_late(&mut a, now, &chrono::Utc));
        assert_eq!(a.last_result.as_deref(), Some(SKIPPED_RESULT));
        // No slot left, so the skip leaves no next run behind.
        assert_eq!(a.next_run_at, None);

        let outcome = heal_missing_next_run(&a.cron, now, &chrono::Utc);
        assert_eq!(outcome, MissingNextRun::Disable(None));
        outcome.apply(&mut a);
        assert!(!a.enabled);
        assert_eq!(a.last_result.as_deref(), Some(SKIPPED_RESULT));
        assert_eq!(a.next_run_at, None);
    }

    /// The same arm with a real fault still reports it, with the `error: `
    /// prefix Settings reads for its failure badge.
    #[test]
    fn an_unparseable_cron_is_disabled_and_reported() {
        let mut a = automation(true, None);
        a.cron = "not a cron".into();
        a.last_result = Some("submitted".into());

        let outcome = heal_missing_next_run(&a.cron, NINE_AM, &chrono::Utc);
        outcome.apply(&mut a);
        assert!(!a.enabled);
        let note = a.last_result.as_deref().expect("a reported fault");
        assert!(note.starts_with("error: "), "unexpected note: {}", note);
    }

    /// A live schedule is healed, not disabled.
    #[test]
    fn a_missing_next_run_on_a_live_schedule_is_rescheduled() {
        let mut a = automation(true, None);
        heal_missing_next_run(&a.cron, NINE_AM, &chrono::Utc).apply(&mut a);
        assert!(a.enabled);
        assert_eq!(a.next_run_at, Some(NINE_AM + DAY));
    }

    // ---- A zone with DST (LAC-9385) ----
    //
    // The cases above all run in UTC, where no wall-clock time is missing or
    // repeated. These use a zone where both happen, because the cron iterator
    // walks local wall-clock fields: `next_after` builds each candidate with
    // `with_ymd_and_hms` and acts on the `MappedLocalTime` it gets back.

    /// The offset of [`Eastern2026`]: -05:00 standard, -04:00 daylight.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct EasternOffset(chrono::FixedOffset);

    impl chrono::Offset for EasternOffset {
        fn fix(&self) -> chrono::FixedOffset {
            self.0
        }
    }

    impl std::fmt::Display for EasternOffset {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{}", self.0)
        }
    }

    const STANDARD: i32 = -5 * HOUR as i32;
    const DAYLIGHT: i32 = -4 * HOUR as i32;

    fn eastern_offset(seconds_east: i32) -> EasternOffset {
        EasternOffset(chrono::FixedOffset::east_opt(seconds_east).expect("a real offset"))
    }

    /// A zone carrying US Eastern's two 2026 transitions, so these cases need
    /// no tzdata dependency. Only what they turn on is modelled, and
    /// `the_test_zone_has_a_gap_and_a_fold` asserts both halves: 02:00–03:00
    /// on 2026-03-08 never happens, and 01:00–02:00 on 2026-11-01 happens
    /// twice. If that test fails, nothing else in this section means anything.
    #[derive(Debug, Clone, Copy)]
    struct Eastern2026;

    /// A UTC wall clock as a `NaiveDateTime`, for the transition instants.
    fn utc_naive(year: i32, month: u32, day: u32, hour: u32) -> chrono::NaiveDateTime {
        chrono::NaiveDate::from_ymd_opt(year, month, day)
            .and_then(|date| date.and_hms_opt(hour, 0, 0))
            .expect("a real date")
    }

    impl Eastern2026 {
        /// 2026-03-08 02:00 EST (07:00 UTC), when clocks jump to 03:00 EDT.
        fn spring_forward() -> chrono::NaiveDateTime {
            utc_naive(2026, 3, 8, 7)
        }

        /// 2026-11-01 02:00 EDT (06:00 UTC), when clocks fall back to 01:00 EST.
        fn fall_back() -> chrono::NaiveDateTime {
            utc_naive(2026, 11, 1, 6)
        }
    }

    impl TimeZone for Eastern2026 {
        type Offset = EasternOffset;

        fn from_offset(_: &EasternOffset) -> Self {
            Eastern2026
        }

        fn offset_from_local_date(
            &self,
            local: &chrono::NaiveDate,
        ) -> chrono::MappedLocalTime<EasternOffset> {
            self.offset_from_local_datetime(&local.and_hms_opt(0, 0, 0).expect("midnight exists"))
        }

        fn offset_from_local_datetime(
            &self,
            local: &chrono::NaiveDateTime,
        ) -> chrono::MappedLocalTime<EasternOffset> {
            // A wall clock names an instant only if that instant really is in
            // the offset we assumed. That single rule is what makes the
            // spring-forward hour impossible and the fall-back hour double.
            let candidate = |seconds_east: i32| -> Option<EasternOffset> {
                let utc = local
                    .checked_sub_signed(chrono::TimeDelta::seconds(i64::from(seconds_east)))?;
                (self.offset_from_utc_datetime(&utc).0.local_minus_utc() == seconds_east)
                    .then(|| eastern_offset(seconds_east))
            };
            match (candidate(DAYLIGHT), candidate(STANDARD)) {
                // For one wall clock, -04:00 is the earlier instant, and
                // chrono wants `Ambiguous(earliest, latest)`.
                (Some(daylight), Some(standard)) => {
                    chrono::MappedLocalTime::Ambiguous(daylight, standard)
                }
                (Some(only), None) | (None, Some(only)) => chrono::MappedLocalTime::Single(only),
                (None, None) => chrono::MappedLocalTime::None,
            }
        }

        fn offset_from_utc_date(&self, utc: &chrono::NaiveDate) -> EasternOffset {
            self.offset_from_utc_datetime(&utc.and_hms_opt(0, 0, 0).expect("midnight exists"))
        }

        fn offset_from_utc_datetime(&self, utc: &chrono::NaiveDateTime) -> EasternOffset {
            if *utc >= Self::spring_forward() && *utc < Self::fall_back() {
                eastern_offset(DAYLIGHT)
            } else {
                eastern_offset(STANDARD)
            }
        }
    }

    #[test]
    fn the_test_zone_has_a_gap_and_a_fold() {
        // 02:30 on spring-forward day never happens.
        assert!(matches!(
            Eastern2026.with_ymd_and_hms(2026, 3, 8, 2, 30, 0),
            chrono::MappedLocalTime::None
        ));
        // 01:30 on fall-back day happens twice, an hour apart, earlier first.
        let chrono::MappedLocalTime::Ambiguous(earlier, later) =
            Eastern2026.with_ymd_and_hms(2026, 11, 1, 1, 30, 0)
        else {
            panic!("01:30 on fall-back day should be ambiguous");
        };
        assert_eq!(earlier.timestamp() as u64, utc_secs(2026, 11, 1, 5, 30));
        assert_eq!(later.timestamp() as u64, utc_secs(2026, 11, 1, 6, 30));
        // An ordinary winter day resolves once, at the standard offset.
        assert_eq!(
            Eastern2026
                .with_ymd_and_hms(2026, 1, 5, 9, 0, 0)
                .single()
                .map(|dt| dt.timestamp() as u64),
            Some(utc_secs(2026, 1, 5, 14, 0))
        );
    }

    /// Cron slots are wall-clock times in the zone handed in, so the same
    /// expression and the same `after` give different instants per zone.
    #[test]
    fn slots_are_read_in_the_given_zone() {
        let nine_eastern = utc_secs(2026, 1, 5, 14, 0); // 09:00 EST
        assert_eq!(
            next_run_after("0 9 * * *", nine_eastern - 1, &Eastern2026).expect("a slot"),
            nine_eastern
        );
        // The same reading in UTC is five hours earlier, and already past, so
        // the next slot there is tomorrow's.
        assert_eq!(
            next_run_after("0 9 * * *", nine_eastern - 1, &chrono::Utc).expect("a slot"),
            utc_secs(2026, 1, 6, 9, 0)
        );
        // Eleven hours late in New York is still inside the twelve-hour grace.
        assert_eq!(
            late_run_decision(
                "0 9 * * *",
                nine_eastern,
                DEFAULT_MISSED_RUN_GRACE_SECS,
                nine_eastern + 11 * HOUR,
                &Eastern2026,
            ),
            DueRun::Fire
        );
    }

    /// A daily 02:30 run has no slot at all on spring-forward day: the
    /// iterator's candidate for that wall clock is `None`, so it moves on.
    #[test]
    fn spring_forward_skips_the_hour_that_does_not_exist() {
        let seventh = next_run_after("0 30 2 * * *", utc_secs(2026, 3, 6, 12, 0), &Eastern2026)
            .expect("a slot");
        assert_eq!(seventh, utc_secs(2026, 3, 7, 7, 30)); // 02:30 EST
        let next = next_run_after("0 30 2 * * *", seventh, &Eastern2026).expect("a slot");
        assert_eq!(next, utc_secs(2026, 3, 9, 6, 30)); // 02:30 EDT, the 9th
    }

    /// Consequence for a missed run: due at 02:30 on the 7th and awake at
    /// 09:00 on the 8th, the next real slot is a day away, so there is nothing
    /// inside the grace window and the run is skipped rather than fired late.
    #[test]
    fn a_run_missed_across_spring_forward_is_skipped() {
        assert_eq!(
            late_run_decision(
                "0 30 2 * * *",
                utc_secs(2026, 3, 7, 7, 30),
                DEFAULT_MISSED_RUN_GRACE_SECS,
                utc_secs(2026, 3, 8, 13, 0),
                &Eastern2026,
            ),
            DueRun::Skip
        );
    }

    /// The fall-back fold is lenient, and this pins how much.
    ///
    /// Asked for the first slot after 01:15 EST, the iterator reads the wall
    /// clock, finds 01:30 that same day, and hands back the **ambiguous
    /// earlier** instant — 01:30 EDT, forty-five minutes *before* the time
    /// asked about. So a slot up to an hour older than the grace window can
    /// still fire. Once a year, in the lenient direction, and accepted: a red
    /// here means the `cron` crate changed, not that Juno broke.
    ///
    /// The grace has to be short for the two instants to straddle the window,
    /// which is why this case uses five minutes rather than the default.
    #[test]
    fn the_fall_back_fold_can_fire_a_slot_older_than_the_grace() {
        let grace = 5 * 60;
        let now = utc_secs(2026, 11, 1, 6, 20); // 01:20 EST, the second pass
        let window_start = now - grace; // 01:15 EST
        assert_eq!(window_start, utc_secs(2026, 11, 1, 6, 15));

        // The slot the scan hands back predates the window it was scanning.
        let slot = next_run_after("0 30 1 * * *", window_start - 1, &Eastern2026).expect("a slot");
        assert_eq!(slot, utc_secs(2026, 11, 1, 5, 30)); // 01:30 EDT
        assert!(
            slot < window_start - 1,
            "the fold hands back an earlier instant"
        );
        // Strictly, the only 01:30 after the window opens is 01:30 EST, which
        // is still ten minutes away — a strict iterator would skip.
        assert!(utc_secs(2026, 11, 1, 6, 30) > now);

        // Due yesterday, far outside the grace, so the early return cannot be
        // what fires this.
        let due = utc_secs(2026, 10, 31, 5, 30); // 01:30 EDT on the 31st
        assert!(due < window_start);
        assert_eq!(
            late_run_decision("0 30 1 * * *", due, grace, now, &Eastern2026),
            DueRun::Fire
        );
    }
}
