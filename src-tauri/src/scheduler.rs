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
//!   orchestrator the cloud connector uses, through
//!   `anthropic::run_unattended_query`.
//! - While an approval is waiting, or the run that asked for one is still
//!   going, nothing fires: the run stays due and the next tick tries again,
//!   under the same grace window as any late run. It also stays due while a
//!   held timer is taking its turn. An automation's text never answers an
//!   approval.
//! - A run that comes due late (the computer was asleep, or Juno was closed) still
//!   fires once if a scheduled slot falls inside the automation's grace window,
//!   otherwise it is skipped (`late_run_decision`).
//! - A schedule that has run out (a year-limited cron) disables the automation
//!   and leaves `last_result` alone: finishing is not failing.
//! - `last_result` records how the run ended, not that it was submitted: a
//!   failed run is `error: ...`, a stopped or replaced one `cancelled`
//!   ([`report_firing`]).
//! - Cron parsing uses the `cron` crate (6/7-field expressions with seconds).
//!   Standard 5-field expressions are accepted and normalized by prepending `0 `.
//! - Every "next run" is an instant strictly later than the moment it was
//!   computed from, and every preview is strictly increasing. Both come from
//!   [`first_slot_after`] rather than from the `cron` iterator, which during
//!   the DST fall-back hour yields only one reading of each repeated wall
//!   clock (the later one, under `chrono::Local`) and so is neither sorted nor
//!   complete (LAC-9440, LAC-9449).
//! - On fall-back day both passes of the repeated hour run: `*/15` fires 8
//!   times in it. A fixed time inside it (a daily 01:30) is reachable twice,
//!   at 01:30 EDT and again at 01:30 EST. One extra run is accepted over a
//!   dropped one (LAC-9442). Spring forward is unchanged: the missing hour
//!   stays missing.
//!
//! Used by: `commands/scheduled_tasks.rs` (user CRUD), `agent/tools/schedule_tools.rs`
//! (agent self-scheduling from natural language).

use chrono::{DateTime, Local, Offset, TimeZone};
use cron::Schedule;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::sync::{Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_store::StoreExt;
use tokio::sync::Mutex as TokioMutex;
use tracing::{info, warn};

use crate::anthropic::QueryOutcome;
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
/// Starts every failed `last_result`; Settings reads it for its failure badge.
pub const ERROR_PREFIX: &str = "error: ";
/// `last_result` of a run that was stopped or replaced by a newer query.
const CANCELLED_RESULT: &str = "cancelled";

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

/// How long each automation has been waiting on a busy unattended lane, and how
/// many times it has said so. Keyed by automation id, and cleared by
/// [`StaysDueGuard`] on any pass over the automation that does not end in
/// "the lane is busy", so every wait is timed from its own start.
///
/// An automation *deleted* while it waits is the one entry that lingers: the
/// tick stops seeing it, so nothing passes over it to clear it. One small
/// entry until the next launch is cheaper than re-reading the store to prune.
static STAYS_DUE: OnceLock<StdMutex<HashMap<String, (Instant, u32)>>> = OnceLock::new();

fn stays_due() -> &'static StdMutex<HashMap<String, (Instant, u32)>> {
    STAYS_DUE.get_or_init(|| StdMutex::new(HashMap::new()))
}

/// Say that an automation is still waiting for the lane: on the first tick it
/// stays due, then once every [`crate::state::HELD_REPORT_EVERY`].
///
/// A missed line here is a silent skipped automation (LAC-9597) and a line per
/// tick is 120 an hour per automation (LAC-10471), so this is the one branch
/// where the cadence matters more than the wording.
///
/// This names the automation where the timer equivalent in `timer_handlers.rs`
/// deliberately prints only an id, and the difference is on purpose. A timer
/// description is model-written prose from what somebody asked for; an
/// automation name is a label they typed into Settings. More to the point, a
/// timer always has its id and description logged together once by
/// `handle_timer_expired`, so an id alone stays readable. An automation has no
/// such line: every `name` + `id` pairing in this file (`skip_if_too_late`,
/// `fire_automation`) needs the automation to have fired or been skipped
/// already, which is exactly what one held from its first tick never does. An
/// id alone here would make the only diagnostic this line carries unreadable.
fn report_stays_due(name: &str, id: &str) {
    let mut waits = stays_due().lock().unwrap_or_else(|p| p.into_inner());
    let wait = waits
        .entry(id.to_string())
        .or_insert_with(|| (Instant::now(), 0));
    let waited = wait.0.elapsed();
    if !crate::state::held_wait_should_report(waited, wait.1) {
        return;
    }
    wait.1 = wait.1.saturating_add(1);
    info!(
        "Automation '{}' ({}) stays due after {}s: other unattended work holds the lane",
        name,
        id,
        waited.as_secs()
    );
}

/// Forget an automation's wait, so a later one counts from its own start.
fn forget_stays_due(id: &str) {
    stays_due()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(id);
}

/// Clears an automation's [`stays_due`] entry on every way out of one pass over
/// it that did not end in "the lane is busy", so a later wait is timed from its
/// own start. [`StaysDueGuard::keep`] disarms it on the one path that has to
/// carry a wait into the next tick.
///
/// A guard rather than a `forget_stays_due` call per exit, because the
/// invariant is one-sided: of the nine ways a pass over an automation can end
/// (paused, no next run, not yet due, already firing, past its grace window,
/// no longer due, lane busy, fired, fire failed) exactly one -- the lane being
/// busy -- carries the wait forward. Spelling the rest out as eight calls
/// leaves a ninth, added later, silently inheriting a stale entry, and the
/// commonest of them is a plain pause.
///
/// A leftover entry is not only a wrong number of seconds in the log: with a
/// gap shorter than [`crate::state::HELD_REPORT_EVERY`] the carried-over count
/// also suppresses the next wait's first line, which is the line LAC-9597
/// added (LAC-10471).
struct StaysDueGuard {
    id: String,
    forget: bool,
}

impl StaysDueGuard {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_string(),
            forget: true,
        }
    }

    /// Still waiting for the lane: carry this wait into the next tick.
    fn keep(&mut self) {
        self.forget = false;
    }
}

impl Drop for StaysDueGuard {
    fn drop(&mut self) {
        if self.forget {
            forget_stays_due(&self.id);
        }
    }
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

/// How far either offset of a repeated wall clock can sit from `from`'s own
/// offset. Real DST shifts are an hour, with a couple of two-hour outliers, so
/// four hours is generous; it only sizes the look-behind and the stop test in
/// [`first_slot_after`].
const FOLD_SKEW_SECS: i64 = 4 * 60 * 60;

/// Hard stop on candidate wall clocks examined by one [`first_slot_after`]
/// call. The real worst case is a per-second cron: the walk covers the
/// [`FOLD_SKEW_SECS`] look-behind plus the skew-sized stop window, about 14k
/// wall clocks, well under the cap. The cap exists so a zone that misreports
/// its own wall clocks ends the search instead of hanging it.
const MAX_CANDIDATES: usize = 100_000;

/// How many times [`first_slot_after`] restarts a replaying `cron` iterator.
/// One restart per fold boundary is all a real schedule needs.
const MAX_RESTARTS: usize = 8;

/// The first slot of `schedule` that is a real instant strictly after `from`,
/// counting **both** readings of a repeated wall clock (LAC-9449).
///
/// The `cron` iterator walks wall-clock fields and resolves each candidate
/// through the zone, yielding only the **first arm** of chrono's
/// `MappedLocalTime::Ambiguous` and stashing the second for a later call
/// (`cron-0.17.0`, `schedule.rs:466` and `:555`). chrono 0.4.45's `Local`
/// orders that pair by smaller UTC offset first, which is the *later* instant
/// (`offset/local/tz_info/timezone.rs:252-256`; `rule.rs:268`, `:280`, `:305`,
/// `:333`), contradicting the `(earliest, latest)` its own docs promise. Taken
/// as the answer, that arm skips the whole first pass of the fall-back hour:
/// `*/15` asked at 00:45 EDT answered 01:00 EST, seventy-five minutes later.
///
/// So this uses the iterator only for *which wall clocks match* and resolves
/// each one itself:
///
/// 1. Start the walk [`FOLD_SKEW_SECS`] before `from`. The iterator never
///    walks backwards in wall-clock time, and from 01:45 EDT the next
///    reading, 01:00 EST, is an earlier wall clock than `from` shows.
/// 2. For each distinct wall clock, take every arm of the zone's answer and
///    keep the earliest instant strictly after `from`.
/// 3. Stop once no later wall clock can beat the best answer.
///
/// **Each ambiguous arm is round-tripped.** `chrono::Local`'s fold window is
/// inclusive at both ends, so the wall clock 02:00 on fall-back day is
/// `Ambiguous` with a second arm that is really 01:00 EST. Taking the earlier
/// arm there would schedule an hour early, so an arm counts only if it renders
/// as the wall clock asked about. A `Single` answer is taken as given, which
/// keeps spring-forward unchanged: a wall clock in the missing hour is `None`
/// and skipped, and the exclusive gap boundaries resolve as before.
///
/// Candidates must strictly increase in wall-clock time; a repeat is skipped,
/// which both drops the stashed second arm (already covered) and keeps the
/// walk moving if a zone ever yields a `DateTime` whose wall clock is not the
/// one requested. [`MAX_CANDIDATES`] caps it regardless.
///
/// **A fixed daily time in the repeated hour can now run twice**: a 01:30 job
/// fires at 01:30 EDT and, rescheduled from there, again at 01:30 EST. The
/// wall clock happens twice and so do the runs; LAC-9442 accepted one extra
/// run as better than dropping one. Every reschedule is still strictly later
/// than the last, so it cannot loop.
///
/// Works under either arm order: the answer is a function of the set of
/// readings, not of which one the zone lists first.
fn first_slot_after<Z: TimeZone>(schedule: &Schedule, from: &DateTime<Z>) -> Option<u64> {
    let from_ts = from.timestamp();
    let from_offset = i64::from(from.offset().fix().local_minus_utc());
    let start = from
        .clone()
        .checked_sub_signed(chrono::Duration::seconds(FOLD_SKEW_SECS))?;

    let mut best: Option<i64> = None;
    let mut last_wall: Option<chrono::NaiveDateTime> = None;
    // A real reading of `last_wall`, to restart the iterator from.
    let mut anchor: Option<DateTime<Z>> = None;
    let mut rewound = false;
    let mut restarts = 0;
    let mut iter = schedule.after(&start);
    for _ in 0..MAX_CANDIDATES {
        let Some(slot) = iter.next() else {
            break;
        };
        let wall = slot.naive_local();
        match last_wall {
            // The stashed second arm of a wall clock already handled.
            Some(last) if wall == last => continue,
            Some(last) if wall < last => {
                // The iterator resumed from the 02:00 fold boundary's bogus
                // arm (really 01:00 EST) and is walking the fold again. One
                // such yield is noise; two in a row mean it is replaying and
                // would never leave the fold, so restart it from a real
                // reading of `last`.
                if rewound {
                    restarts += 1;
                    let Some(from_anchor) = anchor.as_ref().filter(|_| restarts <= MAX_RESTARTS)
                    else {
                        break;
                    };
                    iter = schedule.after(from_anchor);
                    rewound = false;
                } else {
                    rewound = true;
                }
                continue;
            }
            _ => rewound = false,
        }
        last_wall = Some(wall);

        // Earliest instant any reading of this or a later wall clock can have.
        let earliest_possible = wall.and_utc().timestamp() - from_offset - FOLD_SKEW_SECS;
        if best.is_some_and(|b| b <= earliest_possible) {
            break;
        }

        // (instant, whether it must render as `wall`). Only an ambiguous arm
        // needs the round trip: an arm that does not render as `wall` is
        // another wall clock's instant (the 02:00 fold boundary). A `Single`
        // is taken as given, which keeps the spring-forward boundaries as they
        // were: 02:00 resolves to the instant that renders as 03:00.
        let zone = slot.timezone();
        let readings = match zone.from_local_datetime(&wall) {
            chrono::MappedLocalTime::Single(dt) => [Some((dt, false)), None],
            chrono::MappedLocalTime::Ambiguous(a, b) => [Some((a, true)), Some((b, true))],
            chrono::MappedLocalTime::None => [None, None],
        };
        for (dt, round_trip) in readings.into_iter().flatten() {
            // `dt.naive_local()` would be a tautology: chrono builds each arm
            // from (utc, offset), so it always shows the requested wall clock.
            // Re-render the instant through the zone to see what it really is.
            if round_trip && zone.from_utc_datetime(&dt.naive_utc()).naive_local() != wall {
                continue;
            }
            // Past the round trip, so a real reading of `wall`.
            anchor = Some(dt.clone());
            let ts = dt.timestamp();
            if ts > from_ts {
                best = Some(best.map_or(ts, |b| b.min(ts)));
            }
        }
    }
    best.map(|ts| ts.max(0) as u64)
}

/// The next run time (Unix seconds) for `expr` strictly after `after`, reading
/// cron slots as wall-clock times in `zone`.
///
/// "Strictly after" is a real guarantee and it is asserted here rather than
/// assumed of the `cron` crate: it is delivered by [`first_slot_after`]. On
/// chrono 0.4.45 the crate happens to satisfy it unaided, so this is insurance
/// and not a bug fix, which is the correction LAC-9442 asked for. The
/// guarantee is worth asserting because every caller leans on it: `tick`
/// stores the result as `next_run_at` and fires when that time arrives, so an
/// answer behind the clock is a run that fires immediately and keeps firing.
///
/// Taking `after` as an argument rather than reading the clock is what makes
/// rescheduling testable: the answer is a function of the arguments alone.
fn next_run_after<Z: TimeZone>(expr: &str, after: u64, zone: &Z) -> Result<u64, NoNextRun> {
    let schedule = parse_cron(expr).map_err(NoNextRun::Unparseable)?;
    zone_time(zone, after)
        .and_then(|from| first_slot_after(&schedule, &from))
        .ok_or(NoNextRun::Finished)
}

/// Computes the next run time (Unix seconds, local timezone) for a cron expression.
pub fn compute_next_run(expr: &str) -> Result<u64, String> {
    next_run_after(expr, now_secs(), &Local).map_err(|e| e.message(expr))
}

/// The next `count` run times for `expr` after `after`, read in `zone`.
///
/// Chained through [`first_slot_after`] rather than read off the `cron` crate's
/// own iterator, so this is the very sequence the scheduler will walk: each
/// entry is where the tick loop lands having just run the one before it. One
/// definition of "the next run", shared by the loop and the preview.
///
/// **This is the live half of LAC-9440.** The crate's iterator yields *both*
/// readings of every repeated wall clock, on alternating calls, so a sequence
/// read straight off it zig-zags by an hour. Measured against real
/// `chrono::Local` under `TZ=America/New_York`, `*/15` asked from 00:50 EDT on
/// 2026-11-01 gave 01:00 EST, 01:00 EDT, 01:15 EST, 01:15 EDT, 01:30 EST:
/// every second entry an hour behind the one before it. That made
/// `validate_cron_interval` read the backwards step as a gap, `saturating_sub`
/// it to `0`, and reject a perfectly legal fifteen-minute schedule as "runs
/// too often" for the whole repeated hour. Chaining fixes it under either arm
/// order, because every entry is required to be strictly greater than the one
/// it was computed from.
///
/// The preview is also the only place a user can see this, which is why the
/// fix is worth having even though the single-reschedule guard in
/// [`first_slot_after`] is latent.
///
/// Fewer than `count` entries means the schedule ran out (a year-limited cron).
fn runs_after<Z: TimeZone>(
    expr: &str,
    after: u64,
    count: usize,
    zone: &Z,
) -> Result<Vec<u64>, String> {
    let schedule = parse_cron(expr)?;
    let mut runs = Vec::with_capacity(count);
    let mut from = after;
    for _ in 0..count {
        let Some(next) = zone_time(zone, from).and_then(|dt| first_slot_after(&schedule, &dt))
        else {
            break;
        };
        runs.push(next);
        from = next;
    }
    Ok(runs)
}

/// Returns the next `count` run times for a cron expression (for UI preview).
pub fn preview_next_runs(expr: &str, count: usize) -> Result<Vec<u64>, String> {
    runs_after(expr, now_secs(), count, &Local)
}

/// Whether consecutive entries of `runs` are at least `MIN_INTERVAL_SECS`
/// apart. Split from the clock so a test can hand it a sequence directly.
fn runs_are_far_enough_apart(runs: &[u64]) -> bool {
    runs.windows(2)
        .all(|pair| pair[1].saturating_sub(pair[0]) >= MIN_INTERVAL_SECS)
}

/// Rejects cron expressions whose upcoming runs are closer together than
/// `MIN_INTERVAL_SECS`. Checked at create/update time by both the user CRUD
/// commands and the agent tool.
pub fn validate_cron_interval(expr: &str) -> Result<(), String> {
    if runs_are_far_enough_apart(&preview_next_runs(expr, 3)?) {
        Ok(())
    } else {
        Err(format!(
            "That schedule runs too often. Runs need to be at least {} seconds apart.",
            MIN_INTERVAL_SECS
        ))
    }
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
///
/// The closure returns `(value, dirty)`: `value` is handed back to the caller,
/// and the list is persisted and an `automations-changed` event emitted only
/// when `dirty` is true. Reporting `false` after mutating the list silently
/// discards the change.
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
        Err(NoNextRun::Unparseable(e)) => {
            MissingNextRun::Disable(Some(format!("{ERROR_PREFIX}{e}")))
        }
        Err(NoNextRun::Finished) => MissingNextRun::Disable(None),
    }
}

/// Whether `automation` still needs healing, and how. `None` means leave it be.
///
/// Read from the **stored** record under the store lock, never from the
/// snapshot at the top of the tick. A tick can sit for minutes inside an
/// earlier automation's agent run, and in that window the user may fix this
/// one in Settings. Deciding on the snapshot judged a record that no longer
/// existed in that state, and wrote the verdict anyway: a corrected cron was
/// disabled for the fault in the expression it replaced, and because a
/// finished schedule writes no note (`Disable(None)`, LAC-9385) it was
/// disabled with nothing on screen to say why.
///
/// The two conditions are the arm's own preconditions, so re-reading them is
/// what makes the decision and the write agree on one snapshot of the world.
fn heal_decision<Z: TimeZone>(
    automation: &ScheduledAutomation,
    now: u64,
    zone: &Z,
) -> Option<MissingNextRun> {
    (automation.enabled && automation.next_run_at.is_none())
        .then(|| heal_missing_next_run(&automation.cron, now, zone))
}

/// What a heal wrote, read back off the record it was written to so the log
/// names what the store holds rather than the tick's snapshot of it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Healed {
    outcome: MissingNextRun,
    name: String,
    cron: String,
}

/// Heals the automation with `id` in `automations`, in place. `None` means
/// nothing was written, and is the answer in all three of the cases that make
/// this worth being a function: the record is gone, the user gave it a next
/// run, or the user disabled it.
///
/// A function rather than a closure inside `tick` so the tests reach it. A
/// test against `heal_decision` alone passes whether the tick hands it the
/// stored record or its own stale snapshot, which is the entire defect, so the
/// lookup and the write have to be inside what a test can call (LAC-9442).
fn heal_stored<Z: TimeZone>(
    automations: &mut [ScheduledAutomation],
    id: &str,
    now: u64,
    zone: &Z,
) -> Option<Healed> {
    let stored = automations.iter_mut().find(|a| a.id == id)?;
    let outcome = heal_decision(stored, now, zone)?;
    let healed = Healed {
        outcome: outcome.clone(),
        name: stored.name.clone(),
        cron: stored.cron.clone(),
    };
    outcome.apply(stored);
    Some(healed)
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
        // Declared before the first `continue`, not inside the due arm: the
        // check below is itself one of the ways a waiting automation stops
        // being due (someone paused it), so a guard further down would miss
        // the commonest case it exists for.
        let mut wait = StaysDueGuard::new(&automation.id);

        if !automation.enabled {
            continue;
        }

        match automation.next_run_at {
            None => {
                // Heal automations persisted without a next run (e.g. older
                // versions), or left without one by a finished schedule.
                //
                // Decided against the stored record inside the store lock, so
                // the decision and the write see one snapshot of the world;
                // see `heal_decision` for what deciding on the tick's snapshot
                // cost. Reported from what was written rather than from the
                // snapshot too, so a rename made meanwhile is what the log
                // names.
                let healed = with_automations(app, |automations| {
                    let healed = heal_stored(automations, &automation.id, now_secs(), &Local);
                    let wrote = healed.is_some();
                    Ok((healed, wrote))
                })
                .await?;
                if let Some(Healed {
                    outcome: MissingNextRun::Disable(note),
                    name,
                    cron,
                }) = healed
                {
                    match note {
                        Some(error) => {
                            warn!(
                                "Disabling automation '{}' with unparseable cron: {}",
                                name, error
                            )
                        }
                        None => info!(
                            "Disabling finished automation '{}': cron '{}' has no occurrences left",
                            name, cron
                        ),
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
                // Held timers go one at a time; so does this.
                let Some(_lane) = app.state::<crate::state::AppState>().try_unattended_lane()
                else {
                    // Still due, so a later tick runs it. Said out loud because
                    // otherwise this is the one branch of the tick that skips an
                    // automation and leaves no trace: in the log it reads as a
                    // tick that found nothing due, and a run that starts a tick
                    // late looks like a scheduling fault rather than a queue
                    // (LAC-9597). Said on the first tick and then every five
                    // minutes rather than every tick, because every tick is 120
                    // identical lines an hour per automation in a log kept a
                    // week and pasted into public bug reports (LAC-10471).
                    wait.keep();
                    report_stays_due(&fired.name, &fired.id);
                    continue;
                };
                // It has the lane, so any later wait is a fresh one. The
                // guard would clear this at the end of the pass anyway; said
                // here because this is the moment the wait ends, and
                // `fire_automation` below can take minutes.
                forget_stays_due(&fired.id);
                if !fire_automation(app, &mut fired).await {
                    // Still due, so the next tick tries again.
                    continue;
                }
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

/// What one firing leaves behind.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FireReport {
    last_result: String,
    /// `None` for a stopped or replaced run: there is nothing to announce.
    announcement: Option<Announcement>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Announcement {
    /// Why the run failed, if it did.
    error: Option<String>,
    /// Body of the system notification for a `notify` automation.
    notification: String,
}

/// Turns how a firing ended into what is stored and what is said. `Err` is a
/// query that was never accepted; `Failed` is one that ran and did not work.
/// `None` means nothing ran, so there is nothing to record.
fn report_firing(result: &Result<QueryOutcome, String>, query: &str) -> Option<FireReport> {
    let failed = |reason: &str, lead: &str| FireReport {
        last_result: format!("{ERROR_PREFIX}{reason}"),
        announcement: Some(Announcement {
            error: Some(reason.to_string()),
            notification: format!("{lead}: {reason}"),
        }),
    };
    Some(match result {
        Ok(QueryOutcome::Deferred) => return None,
        Ok(QueryOutcome::Completed) => FireReport {
            last_result: "submitted".to_string(),
            announcement: Some(Announcement {
                error: None,
                notification: format!("Running: {query}"),
            }),
        },
        Ok(QueryOutcome::Cancelled) => FireReport {
            last_result: CANCELLED_RESULT.to_string(),
            announcement: None,
        },
        Ok(QueryOutcome::Failed(reason)) => failed(reason, "Failed"),
        Err(e) => failed(e, "Failed to start"),
    })
}

/// Fires a single automation: runs its query through the orchestrator, records
/// how it ended, emits a frontend event, and (optionally) shows a system
/// notification.
///
/// Returns `false`, leaving `automation` untouched, when it could not run yet
/// because of an approval.
pub async fn fire_automation(app: &AppHandle, automation: &mut ScheduledAutomation) -> bool {
    info!(
        "Firing scheduled automation '{}' ({})",
        automation.name, automation.id
    );

    let state = app.state::<crate::state::AppState>();
    let result =
        crate::anthropic::run_unattended_query(automation.query.clone(), state, app.clone()).await;
    let Some(report) = report_firing(&result, &automation.query) else {
        info!(
            "Automation '{}' ({}) is waiting for an approval and its task to finish",
            automation.name, automation.id
        );
        return false;
    };

    automation.last_run_at = Some(now_secs());
    automation.last_result = Some(report.last_result);

    let Some(Announcement {
        error,
        notification,
    }) = report.announcement
    else {
        return true;
    };

    let payload = json!({
        "id": automation.id,
        "name": automation.name,
        "query": automation.query,
        "success": error.is_none(),
        "error": error,
    });
    if let Err(e) = app.emit(events::scheduler::AUTOMATION_FIRED, payload) {
        warn!("Failed to emit automation-fired event: {}", e);
    }

    if automation.notify {
        crate::commands::notifications::notify(
            app,
            &format!("Juno automation: {}", automation.name),
            &notification.chars().take(200).collect::<String>(),
        );
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reported(result: &Result<QueryOutcome, String>) -> FireReport {
        report_firing(result, "check mail").expect("a run that happened is reported")
    }

    /// LAC-9486: a held run did not happen, so it must not be stored as
    /// "submitted" or announced.
    #[test]
    fn a_run_held_for_an_approval_records_nothing() {
        assert_eq!(
            report_firing(&Ok(QueryOutcome::Deferred), "check mail"),
            None
        );
    }

    /// LAC-9465: Settings shows "Last run failed" only for `error: `, so a
    /// failed run recorded as "submitted" looked healthy forever.
    #[test]
    fn a_failed_run_is_stored_and_announced_as_a_failure() {
        let report = reported(&Ok(QueryOutcome::Failed("No luck.".into())));
        assert_eq!(report.last_result, "error: No luck.");
        assert_eq!(
            report.announcement,
            Some(Announcement {
                error: Some("No luck.".into()),
                notification: "Failed: No luck.".into(),
            })
        );
    }

    #[test]
    fn a_rejected_run_failed_to_start() {
        let report = reported(&Err("Too many requests".into()));
        assert_eq!(report.last_result, "error: Too many requests");
        assert_eq!(
            report.announcement.map(|a| a.notification).as_deref(),
            Some("Failed to start: Too many requests")
        );
    }

    #[test]
    fn a_cancelled_run_is_not_a_failure_and_says_nothing() {
        let report = reported(&Ok(QueryOutcome::Cancelled));
        assert_eq!(report.last_result, "cancelled");
        assert!(!report.last_result.starts_with("error"));
        assert_eq!(report.announcement, None);
    }

    #[test]
    fn a_completed_run_is_stored_as_submitted() {
        let report = reported(&Ok(QueryOutcome::Completed));
        assert_eq!(report.last_result, "submitted");
        assert_eq!(report.announcement.and_then(|a| a.error), None);
    }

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
    fn skipped_result_keeps_the_prefix_settings_matches_on() {
        // `skipReason` in `src/components/settings/sections/AutomationsSettings.tsx`
        // reads a skip by this prefix. Its tests hardcode the sentence, so a reword
        // that drops the colon would pass both suites and blank the row.
        assert!(SKIPPED_RESULT.starts_with("skipped:"));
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

    fn is_waiting(id: &str) -> bool {
        stays_due()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(id)
    }

    /// A wait belongs to one unbroken run of lane-busy passes. An automation
    /// that stops being due (paused, rescheduled, deleted) and comes back must
    /// be timed from its own start, or the log reports a wait that never
    /// happened -- and, with a gap under `HELD_REPORT_EVERY`, the carried-over
    /// count suppresses the next wait's first line entirely (LAC-10471).
    ///
    /// Pins the guard, not its placement: `tick` needs an `AppHandle` and fires
    /// real agent turns, so that it is constructed before the first `continue`
    /// is carried by the comment at the declaration, not by a test.
    #[test]
    fn a_wait_ends_with_its_pass_unless_the_lane_was_busy() {
        // STAYS_DUE is global and tests share a process, so these ids are
        // unique to this test rather than reused from the fixtures above.
        let busy = "test-lane-was-busy";
        let ended = "test-pass-ended-otherwise";

        // The one ending that carries the wait into the next tick.
        {
            let mut wait = StaysDueGuard::new(busy);
            report_stays_due("busy", busy);
            wait.keep();
        }
        assert!(
            is_waiting(busy),
            "a reported wait must survive the pass that reported it, or every \
             tick restarts the clock and the elapsed figure never grows"
        );

        // Every other ending.
        {
            let _wait = StaysDueGuard::new(ended);
            report_stays_due("ended", ended);
        }
        assert!(
            !is_waiting(ended),
            "a wait whose pass ended any other way must not outlive it"
        );

        forget_stays_due(busy);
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

    // ---- Two zones with DST (LAC-9385, re-scoped by LAC-9442) ----
    //
    // The cases above all run in UTC, where no wall-clock time is missing or
    // repeated. These use zones where both happen, because the cron iterator
    // walks local wall-clock fields: `next_after` builds each candidate with
    // `with_ymd_and_hms` and acts on the `MappedLocalTime` it gets back.
    //
    // There are **two** of them, and which one a case uses is the whole of
    // what LAC-9442 corrected. A fold hands back two instants for one wall
    // clock, the `cron` iterator takes whichever arm comes first, and chrono's
    // documentation and chrono's code disagree about which that is. A fixture
    // can only model one of them, so modelling the documentation makes every
    // case built on it a statement about a chrono that does not exist.
    //
    // - [`EasternAsLocal2026`] is what `chrono::Local` really does. Any case
    //   claiming production behaviour belongs here.
    // - [`Eastern2026`] is the order `MappedLocalTime::Ambiguous`'s own docs
    //   promise. Cases on it describe a chrono that could exist tomorrow, and
    //   say so.
    //
    // They share one window arithmetic and differ by one line, so the
    // difference stays legible: see [`eastern_arms`].

    /// The offset of the Eastern test zones: -05:00 standard, -04:00 daylight.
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

    /// A UTC wall clock as a `NaiveDateTime`, for the transition instants.
    fn utc_naive(year: i32, month: u32, day: u32, hour: u32) -> chrono::NaiveDateTime {
        chrono::NaiveDate::from_ymd_opt(year, month, day)
            .and_then(|date| date.and_hms_opt(hour, 0, 0))
            .expect("a real date")
    }

    /// 2026-03-08 02:00 EST (07:00 UTC), when clocks jump to 03:00 EDT.
    fn spring_forward() -> chrono::NaiveDateTime {
        utc_naive(2026, 3, 8, 7)
    }

    /// 2026-11-01 02:00 EDT (06:00 UTC), when clocks fall back to 01:00 EST.
    fn fall_back() -> chrono::NaiveDateTime {
        utc_naive(2026, 11, 1, 6)
    }

    /// The local wall clocks a transition makes ambiguous or impossible, as a
    /// pair of seconds-since-epoch readings of the wall clock itself.
    ///
    /// Both ends are the same instant read through the two offsets, which is
    /// how chrono derives them (`transition_start` and `transition_end` in
    /// `tz_info/timezone.rs`).
    fn transition_wall_clocks(at: chrono::NaiveDateTime) -> (i64, i64) {
        let utc = at.and_utc().timestamp();
        (utc + i64::from(STANDARD), utc + i64::from(DAYLIGHT))
    }

    /// Which offsets a local wall clock can be read in, transcribed from
    /// chrono 0.4.45 rather than reasoned out, boundaries included.
    ///
    /// `later_first` is the one thing the two zones disagree about. Everything
    /// below it is shared, which is deliberate: the arm order has to be the
    /// only variable, or a case that behaves differently between the zones
    /// tells you nothing about why.
    ///
    /// Three details are chrono's and not obvious, and all three are asserted
    /// by [`the_local_shaped_zone_matches_chrono`]:
    ///
    /// 1. The fold is **inclusive at both ends**
    ///    (`timezone.rs:247-249`), so 02:00 on fall-back day is ambiguous
    ///    even though it happens once. Its second arm is 02:00 read at the
    ///    daylight offset, an instant whose wall clock is really 01:00
    ///    standard. chrono offers a reading that does not name the wall clock
    ///    asked about, and anything walking both arms has to allow for it.
    /// 2. The gap is **exclusive at both ends** (`timezone.rs:274-280`), so
    ///    02:00 on spring-forward day resolves, at the standard offset.
    /// 3. 02:00 standard and 03:00 daylight on spring-forward day are the
    ///    same instant, and chrono returns that instant for both wall clocks.
    ///
    /// The offset is derived from where the wall clock sits, never by
    /// resolving a guess and checking it. A check that can reject its own
    /// guess can hand back a `DateTime` whose rendered wall clock is not the
    /// one requested, and the `cron` iterator then walks from a time it never
    /// asked for and can fail to terminate.
    fn eastern_arms(
        local: &chrono::NaiveDateTime,
        later_first: bool,
    ) -> chrono::MappedLocalTime<EasternOffset> {
        let wall = local.and_utc().timestamp();
        let (fold_lo, fold_hi) = transition_wall_clocks(fall_back());
        let (gap_lo, gap_hi) = transition_wall_clocks(spring_forward());

        if (fold_lo..=fold_hi).contains(&wall) {
            let (standard, daylight) = (eastern_offset(STANDARD), eastern_offset(DAYLIGHT));
            // The one line the two zones differ by. `standard` is the later
            // instant: the further-west offset puts the same wall clock later
            // in UTC.
            return if later_first {
                chrono::MappedLocalTime::Ambiguous(standard, daylight)
            } else {
                chrono::MappedLocalTime::Ambiguous(daylight, standard)
            };
        }
        if wall > gap_lo && wall < gap_hi {
            return chrono::MappedLocalTime::None;
        }
        let seconds_east = if wall <= gap_lo || wall > fold_hi {
            STANDARD
        } else {
            DAYLIGHT
        };
        chrono::MappedLocalTime::Single(eastern_offset(seconds_east))
    }

    fn eastern_offset_from_utc(utc: &chrono::NaiveDateTime) -> EasternOffset {
        if *utc >= spring_forward() && *utc < fall_back() {
            eastern_offset(DAYLIGHT)
        } else {
            eastern_offset(STANDARD)
        }
    }

    /// Declares the two zones. Only [`eastern_arms`]'s `later_first` differs,
    /// and a `TimeZone` impl is five methods, so writing it twice by hand
    /// would bury the one line that matters in forty that do not.
    macro_rules! eastern_zone {
        ($(#[$doc:meta])* $name:ident, $later_first:expr) => {
            $(#[$doc])*
            #[derive(Debug, Clone, Copy)]
            struct $name;

            impl TimeZone for $name {
                type Offset = EasternOffset;

                fn from_offset(_: &EasternOffset) -> Self {
                    $name
                }

                fn offset_from_local_date(
                    &self,
                    local: &chrono::NaiveDate,
                ) -> chrono::MappedLocalTime<EasternOffset> {
                    self.offset_from_local_datetime(
                        &local.and_hms_opt(0, 0, 0).expect("midnight exists"),
                    )
                }

                fn offset_from_local_datetime(
                    &self,
                    local: &chrono::NaiveDateTime,
                ) -> chrono::MappedLocalTime<EasternOffset> {
                    eastern_arms(local, $later_first)
                }

                fn offset_from_utc_date(&self, utc: &chrono::NaiveDate) -> EasternOffset {
                    eastern_offset_from_utc(&utc.and_hms_opt(0, 0, 0).expect("midnight exists"))
                }

                fn offset_from_utc_datetime(&self, utc: &chrono::NaiveDateTime) -> EasternOffset {
                    eastern_offset_from_utc(utc)
                }
            }
        };
    }

    eastern_zone!(
        /// US Eastern's 2026 transitions with the fold arms in the order
        /// `MappedLocalTime::Ambiguous`'s docs promise, `(earliest, latest)`.
        ///
        /// **Not what `chrono::Local` does today.** This is the chrono the
        /// docs describe, kept because it is the order a fix would move chrono
        /// to, and under it `first_slot_after` is the difference between a next
        /// run in the future and one forty-five minutes in the past. Every
        /// case on this zone says in its own words that it describes that
        /// chrono and not this one.
        Eastern2026,
        false
    );

    eastern_zone!(
        /// The same zone with the fold arms in the order `chrono::Local`
        /// really hands them back, `(later, earlier)`.
        ///
        /// Production shape. `chrono::Local` orders the pair by smaller UTC
        /// offset on both of its implementations
        /// (`offset/local/tz_info/timezone.rs:252-256` and `rule.rs:268`,
        /// `:280`, `:305`, `:333`), which is the later instant first,
        /// contradicting the documented order. Verified against real
        /// `chrono::Local` under `TZ=America/New_York`: 7,688 comparisons
        /// across both 2026 transitions, every 30s for three hours either
        /// side, four cron expressions, four operations each, and no
        /// differences.
        ///
        /// It cannot be verified that way in CI, because `Local` is whatever
        /// the runner's `TZ` says and no test may depend on that. What CI can
        /// check is that this zone's arms are ordered the way chrono's source
        /// orders them, which is `the_local_shaped_zone_matches_chrono`.
        EasternAsLocal2026,
        true
    );

    /// Both zones have the gap and the fold, and agree on everything except
    /// the arm order. If this fails, nothing else in this section means
    /// anything.
    #[test]
    fn the_test_zones_have_a_gap_and_a_fold() {
        for name in ["documented", "as-local"] {
            // 02:30 on spring-forward day never happens.
            let gap = chrono::NaiveDate::from_ymd_opt(2026, 3, 8)
                .and_then(|d| d.and_hms_opt(2, 30, 0))
                .expect("a real date");
            assert!(
                matches!(
                    eastern_arms(&gap, name == "as-local"),
                    chrono::MappedLocalTime::None
                ),
                "{name}: 02:30 on spring-forward day should not exist"
            );
            // An ordinary winter day resolves once, at the standard offset.
            let winter = chrono::NaiveDate::from_ymd_opt(2026, 1, 5)
                .and_then(|d| d.and_hms_opt(9, 0, 0))
                .expect("a real date");
            assert_eq!(
                eastern_arms(&winter, name == "as-local").single(),
                Some(eastern_offset(STANDARD)),
                "{name}: an ordinary winter morning is unambiguous"
            );
        }

        // 01:30 on fall-back day happens twice, an hour apart, and the two
        // zones hand the pair back in opposite orders.
        let chrono::MappedLocalTime::Ambiguous(first, second) =
            Eastern2026.with_ymd_and_hms(2026, 11, 1, 1, 30, 0)
        else {
            panic!("01:30 on fall-back day should be ambiguous");
        };
        assert_eq!(first.timestamp() as u64, utc_secs(2026, 11, 1, 5, 30));
        assert_eq!(second.timestamp() as u64, utc_secs(2026, 11, 1, 6, 30));

        let chrono::MappedLocalTime::Ambiguous(first, second) =
            EasternAsLocal2026.with_ymd_and_hms(2026, 11, 1, 1, 30, 0)
        else {
            panic!("01:30 on fall-back day should be ambiguous");
        };
        assert_eq!(first.timestamp() as u64, utc_secs(2026, 11, 1, 6, 30));
        assert_eq!(second.timestamp() as u64, utc_secs(2026, 11, 1, 5, 30));
    }

    /// The fidelity check: [`EasternAsLocal2026`] is ordered the way chrono
    /// 0.4.45 orders a fold, and the three boundary behaviours in
    /// [`eastern_arms`]'s docs are chrono's and not conveniences.
    ///
    /// This is the test the previous round of LAC-9440 did not have, and its
    /// absence is why four cases shipped describing behaviour production does
    /// not have. It asserts a property of the fixture, not of the scheduler,
    /// because the fixture is what was wrong.
    #[test]
    fn the_local_shaped_zone_matches_chrono() {
        // Ordered by smaller UTC offset, which is the later instant. That is
        // the rule both of chrono's `Local` paths apply, in both hemispheres
        // and for negative DST, and it is the reverse of the documented
        // `(earliest, latest)`.
        let chrono::MappedLocalTime::Ambiguous(first, second) =
            EasternAsLocal2026.with_ymd_and_hms(2026, 11, 1, 1, 15, 0)
        else {
            panic!("01:15 on fall-back day should be ambiguous");
        };
        assert!(
            first > second,
            "chrono::Local yields the later arm first, whatever its docs say"
        );
        assert!(
            first.offset().0.local_minus_utc() < second.offset().0.local_minus_utc(),
            "and it is the smaller offset that comes first"
        );

        // 1. The fold is inclusive at both ends, so 02:00 is ambiguous even
        //    though it happens once, and its second arm names 01:00 EST.
        let chrono::MappedLocalTime::Ambiguous(first, second) =
            EasternAsLocal2026.with_ymd_and_hms(2026, 11, 1, 2, 0, 0)
        else {
            panic!("chrono treats 02:00 on fall-back day as ambiguous");
        };
        assert_eq!(first.timestamp() as u64, utc_secs(2026, 11, 1, 7, 0)); // 02:00 EST
        assert_eq!(
            second.timestamp() as u64,
            utc_secs(2026, 11, 1, 6, 0),
            "the second arm is really 01:00 EST, an hour before the wall clock asked about"
        );

        // 2. The gap is exclusive at both ends.
        assert_eq!(
            EasternAsLocal2026
                .with_ymd_and_hms(2026, 3, 8, 2, 0, 0)
                .single()
                .map(|dt| dt.timestamp() as u64),
            Some(utc_secs(2026, 3, 8, 7, 0)),
            "02:00 on spring-forward day resolves, at the standard offset"
        );
        assert!(matches!(
            EasternAsLocal2026.with_ymd_and_hms(2026, 3, 8, 2, 0, 1),
            chrono::MappedLocalTime::None
        ));
        assert!(matches!(
            EasternAsLocal2026.with_ymd_and_hms(2026, 3, 8, 2, 59, 59),
            chrono::MappedLocalTime::None
        ));

        // 3. And those two boundary wall clocks are the same instant.
        assert_eq!(
            EasternAsLocal2026
                .with_ymd_and_hms(2026, 3, 8, 3, 0, 0)
                .single()
                .map(|dt| dt.timestamp() as u64),
            Some(utc_secs(2026, 3, 8, 7, 0))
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

    // ---- The fall-back fold (LAC-9440, re-scoped by LAC-9442) ----
    //
    // Three separate things happen in the repeated hour, and the first round
    // of this work ran them together and described all three as one defect.
    // Kept apart here, each on the zone that actually exhibits it:
    //
    // 1. **Live, fixed.** The preview stepped an hour backwards on every other
    //    entry, which made `validate_cron_interval` reject a legal schedule.
    //    Happens under either arm order. Cases on [`EasternAsLocal2026`].
    // 2. **Latent, guarded.** A single reschedule answering into the past.
    //    Needs the arm order chrono documents but does not implement, so it
    //    cannot happen today. Cases on [`Eastern2026`], each saying so.
    // 3. **Live, fixed in LAC-9449.** The whole first pass of the repeated
    //    hour was skipped. Both passes are walked now, with the 02:00 trap
    //    (an ambiguous arm that is really 01:00) round-tripped away.

    /// Walks `0 */15 * * * *` from `from` until the answers pass `end`,
    /// asserting every step advances, and returns the slots.
    ///
    /// **The step cap is the point.** The walk is driven by the `cron`
    /// iterator through the zone, and a zone that can hand back a `DateTime`
    /// whose rendered wall clock is not the one requested makes that iterator
    /// walk from a time it never asked for, which can stop the walk ever
    /// reaching `end`. Both test zones round-trip exactly, so neither does
    /// this. A plain `while at < end` loop would then hang a CI job for its
    /// whole timeout and report nothing; measured, by making
    /// [`eastern_arms`]'s fold window exclusive at the top. With the cap the
    /// same mistake is a named failure in milliseconds.
    ///
    /// Thirty-two is roughly twice the slots between the fold and `end`.
    fn walk_until<Z: TimeZone>(end: u64, from: u64, zone: &Z) -> Vec<u64> {
        const MAX_STEPS: usize = 32;
        let mut at = from;
        let mut slots = Vec::new();
        for step in 0..=MAX_STEPS {
            assert!(step < MAX_STEPS, "walk did not reach {end}: {slots:?}");
            let next = next_run_after("0 */15 * * * *", at, zone).expect("a slot");
            assert!(next > at, "{next} did not advance past {at}");
            slots.push(next);
            at = next;
            if at >= end {
                break;
            }
        }
        slots
    }

    /// The live defect, and the regression test for it (Rule 27).
    ///
    /// `preview_next_runs` used to read the `cron` iterator directly. That
    /// iterator yields both readings of a repeated wall clock on alternating
    /// calls, so its sequence zig-zags by an hour, and the interval check reads
    /// a backwards step as a gap of zero through `saturating_sub`. A user
    /// creating a perfectly legal `*/15` automation during the repeated hour
    /// was told "that schedule runs too often".
    ///
    /// The raw sequence is asserted here as a negative control rather than
    /// described, so this case cannot pass vacuously if the crate's ordering
    /// ever changes: if the iterator stops zig-zagging, the first half of this
    /// test fails and says so.
    #[test]
    fn the_preview_stepped_backwards_in_the_fold_and_no_longer_does() {
        let from = utc_secs(2026, 11, 1, 4, 50); // 00:50 EDT, before the fold

        // What the crate's own iterator produces, which is what shipped.
        let schedule = parse_cron("0 */15 * * * *").expect("a schedule");
        let start = zone_time(&EasternAsLocal2026, from).expect("a real instant");
        let raw: Vec<u64> = schedule
            .after(&start)
            .take(5)
            .map(|dt| dt.timestamp().max(0) as u64)
            .collect();
        assert_eq!(
            raw,
            vec![
                utc_secs(2026, 11, 1, 6, 0),  // 01:00 EST
                utc_secs(2026, 11, 1, 5, 0),  // 01:00 EDT, an hour back
                utc_secs(2026, 11, 1, 6, 15), // 01:15 EST
                utc_secs(2026, 11, 1, 5, 15), // 01:15 EDT, an hour back
                utc_secs(2026, 11, 1, 6, 30), // 01:30 EST
            ],
            "the crate's iterator alternates between the two readings"
        );
        assert!(!raw.windows(2).all(|w| w[0] < w[1]), "and so is not sorted");
        assert!(
            !runs_are_far_enough_apart(&raw),
            "which the interval check reads as runs zero seconds apart"
        );

        // What chaining through `first_slot_after` produces instead.
        let chained = runs_after("0 */15 * * * *", from, 5, &EasternAsLocal2026).expect("slots");
        assert_eq!(
            chained,
            vec![
                utc_secs(2026, 11, 1, 5, 0),  // 01:00 EDT
                utc_secs(2026, 11, 1, 5, 15), // 01:15 EDT
                utc_secs(2026, 11, 1, 5, 30), // 01:30 EDT
                utc_secs(2026, 11, 1, 5, 45), // 01:45 EDT
                utc_secs(2026, 11, 1, 6, 0),  // 01:00 EST, the hour again
            ]
        );
        assert!(chained.windows(2).all(|w| w[0] < w[1]));
        assert!(
            runs_are_far_enough_apart(&chained),
            "and a legal schedule is accepted: {:?}",
            chained
        );
    }

    /// The same defect through the public entry point rather than the helper,
    /// because what the user met was an error message.
    ///
    /// `validate_cron_interval` reads the real clock, so it cannot be pointed
    /// at the fold. What it can do is prove the rejection comes from
    /// `runs_are_far_enough_apart` over a preview sequence, which is the path
    /// the fold used to poison. The fold itself is the case above.
    #[test]
    fn the_interval_check_rejects_only_a_short_gap() {
        // The shape the fold produced: a step backwards, read as zero.
        let fold = utc_secs(2026, 11, 1, 6, 15); // 01:15 EST
        assert!(!runs_are_far_enough_apart(&[fold, fold - HOUR + 900]));
        // A legal quarter-hourly schedule, and a sub-minute one.
        assert!(runs_are_far_enough_apart(&[fold, fold + 900, fold + 1800]));
        assert!(!runs_are_far_enough_apart(&[fold, fold + 30]));
        // A gap of exactly the minimum is allowed.
        assert!(runs_are_far_enough_apart(&[fold, fold + MIN_INTERVAL_SECS]));
        assert!(validate_cron_interval("0 */15 * * * *").is_ok());
        assert!(validate_cron_interval("*/30 * * * * *").is_err());
    }

    /// A single reschedule inside the fold is **already** forward under the
    /// arm order `chrono::Local` really uses, so [`first_slot_after`] changes
    /// no answer here.
    ///
    /// Recorded rather than left implicit: the first round of LAC-9440 claimed
    /// this case re-fired an automation every tick, and it does not. Measured
    /// against real `chrono::Local` under `TZ=America/New_York`, across both
    /// 2026 transitions every 30s for three hours either side and four cron
    /// expressions, `.next()` and `.find` never disagreed and `.next()` never
    /// answered at or before the question.
    #[test]
    fn rescheduling_in_the_fold_is_already_forward_under_the_real_arm_order() {
        let from = utc_secs(2026, 11, 1, 6, 0) + 30; // 01:00:30 EST, second pass

        // The arm the iterator offers first is the later one, so it is ahead
        // of the question before anything skips anything.
        let chrono::MappedLocalTime::Ambiguous(offered, _) =
            EasternAsLocal2026.with_ymd_and_hms(2026, 11, 1, 1, 15, 0)
        else {
            panic!("01:15 on fall-back day should be ambiguous");
        };
        assert_eq!(offered.timestamp() as u64, utc_secs(2026, 11, 1, 6, 15));
        assert!(offered.timestamp() as u64 > from);

        assert_eq!(
            next_run_after("0 */15 * * * *", from, &EasternAsLocal2026),
            Ok(utc_secs(2026, 11, 1, 6, 15)),
            "01:15 EST, and the guard did not have to reject anything"
        );
    }

    /// Walking the chain the tick loop walks leaves the repeated hour rather
    /// than circling inside it, and every gap respects the minimum interval.
    ///
    /// `MIN_INTERVAL_SECS` is the invariant a backwards answer would break,
    /// and not by making the schedule too frequent: by making consecutive
    /// answers equal or backwards, which no check at create time can see.
    #[test]
    fn rescheduling_through_the_fold_always_moves_forward() {
        let end = utc_secs(2026, 11, 1, 8, 0); // 03:00 EST, well clear of the fold
        let from = utc_secs(2026, 11, 1, 6, 0) + 30; // 01:00:30 EST, second pass
        let slots = walk_until(end, from, &EasternAsLocal2026);
        assert!(
            *slots.last().expect("at least one slot") >= end,
            "the walk left the repeated hour rather than circling inside it"
        );
        // `walk_until` proves the sequence is strictly increasing, so
        // distinctness is already covered. The interval check says more,
        // because `> 0` and `>= MIN_INTERVAL_SECS` are different claims.
        assert!(
            runs_are_far_enough_apart(&slots),
            "every gap respects the minimum interval: {:?}",
            slots
        );
    }

    /// A daily 01:30 job is reachable **twice** on fall-back day: 01:30 EDT
    /// first, then 01:30 EST. At most twice (LAC-9449, accepted in LAC-9442).
    ///
    /// The wall clock really happens twice, so a run per occurrence is what a
    /// user who set "01:30" can defend, and the alternative was an hour-late
    /// first run. The ceiling holds: from 01:30 EST the answer is tomorrow.
    #[test]
    fn a_daily_job_can_run_twice_in_the_fold_but_no_more() {
        let edt = utc_secs(2026, 11, 1, 5, 30); // 01:30 EDT
        let est = utc_secs(2026, 11, 1, 6, 30); // 01:30 EST
        let tomorrow = utc_secs(2026, 11, 2, 6, 30); // 01:30 EST on the 2nd

        // From before the fold, the first reading comes first.
        assert_eq!(
            next_run_after(
                "0 30 1 * * *",
                utc_secs(2026, 11, 1, 4, 0), // 00:00 EDT
                &EasternAsLocal2026
            ),
            Ok(edt)
        );
        // Having fired at 01:30 EDT, the reschedule takes the second reading.
        assert_eq!(
            next_run_after("0 30 1 * * *", edt, &EasternAsLocal2026),
            Ok(est)
        );
        // From inside the repeated hour's second pass, the same.
        assert_eq!(
            next_run_after(
                "0 30 1 * * *",
                utc_secs(2026, 11, 1, 6, 0) + 30,
                &EasternAsLocal2026
            ),
            Ok(est)
        );
        // And from just after it, tomorrow. Twice is the ceiling.
        assert_eq!(
            next_run_after("0 30 1 * * *", est, &EasternAsLocal2026),
            Ok(tomorrow)
        );
    }

    /// A run that came due before the fold is still skipped, because the scan
    /// looks forwards.
    ///
    /// The first round pinned this as a case where the fold made the grace
    /// window lenient by an hour. It does not, under the real arm order: the
    /// only 01:30 the scan is offered is the EST one, which is ahead of `now`.
    /// The lenient case needs the documented order and is pinned there.
    ///
    /// The grace has to be short for the two readings to straddle the window,
    /// which is why this uses five minutes rather than the default.
    #[test]
    fn a_stale_run_is_skipped_in_the_fold() {
        let grace = 5 * 60;
        let now = utc_secs(2026, 11, 1, 6, 20); // 01:20 EST, the second pass
        let window_start = now - grace; // 01:15 EST
        assert_eq!(window_start, utc_secs(2026, 11, 1, 6, 15));

        let slot =
            next_run_after("0 30 1 * * *", window_start - 1, &EasternAsLocal2026).expect("a slot");
        assert_eq!(slot, utc_secs(2026, 11, 1, 6, 30)); // 01:30 EST
        assert!(slot > window_start - 1, "a scan must look forwards");
        assert!(slot > now, "and it is not due yet, so nothing fires");

        // Due the previous day, far outside the five-minute grace, so the
        // early return cannot be what decides this.
        let due = utc_secs(2026, 10, 31, 5, 30); // 01:30 EDT on the 31st
        assert!(due < window_start);
        assert_eq!(
            late_run_decision("0 30 1 * * *", due, grace, now, &EasternAsLocal2026),
            DueRun::Skip
        );
    }

    /// LAC-9449, fixed: the first pass of the repeated hour is walked.
    ///
    /// `*/15` from 00:45 EDT used to jump to 01:00 EST, seventy-five minutes
    /// on, firing four times in the hour instead of eight.
    #[test]
    fn the_first_pass_of_the_repeated_hour_is_walked_lac_9449() {
        let before = utc_secs(2026, 11, 1, 4, 45); // 00:45 EDT, first pass
        let runs = runs_after("0 */15 * * * *", before, 10, &EasternAsLocal2026).expect("slots");
        assert_eq!(
            runs,
            vec![
                utc_secs(2026, 11, 1, 5, 0),  // 01:00 EDT
                utc_secs(2026, 11, 1, 5, 15), // 01:15 EDT
                utc_secs(2026, 11, 1, 5, 30), // 01:30 EDT
                utc_secs(2026, 11, 1, 5, 45), // 01:45 EDT
                utc_secs(2026, 11, 1, 6, 0),  // 01:00 EST
                utc_secs(2026, 11, 1, 6, 15), // 01:15 EST
                utc_secs(2026, 11, 1, 6, 30), // 01:30 EST
                utc_secs(2026, 11, 1, 6, 45), // 01:45 EST
                utc_secs(2026, 11, 1, 7, 0),  // 02:00 EST
                utc_secs(2026, 11, 1, 7, 15), // 02:15 EST
            ]
        );
        assert_eq!(
            runs[0] - before,
            15 * 60,
            "fifteen minutes, not seventy-five"
        );
        assert!(runs.windows(2).all(|w| w[0] < w[1]), "strictly increasing");
        assert!(runs_are_far_enough_apart(&runs));

        // From inside the first pass, the next answer is fifteen minutes on.
        assert_eq!(
            next_run_after(
                "0 */15 * * * *",
                utc_secs(2026, 11, 1, 5, 0), // 01:00 EDT
                &EasternAsLocal2026
            ),
            Ok(utc_secs(2026, 11, 1, 5, 15)), // 01:15 EDT
        );
        // And from the end of the first pass, the second pass begins.
        assert_eq!(
            next_run_after(
                "0 */15 * * * *",
                utc_secs(2026, 11, 1, 5, 45), // 01:45 EDT
                &EasternAsLocal2026
            ),
            Ok(utc_secs(2026, 11, 1, 6, 0)), // 01:00 EST
        );
    }

    /// The 02:00 trap from LAC-9449: `chrono::Local` calls 02:00 on fall-back
    /// day ambiguous, and its second arm is really 01:00 EST. A naive earliest
    /// arm would schedule a `0 0 2` job an hour early.
    #[test]
    fn the_two_oclock_fold_boundary_is_not_scheduled_an_hour_early() {
        assert_eq!(
            next_run_after(
                "0 0 2 * * *",
                utc_secs(2026, 11, 1, 4, 0), // 00:00 EDT
                &EasternAsLocal2026
            ),
            Ok(utc_secs(2026, 11, 1, 7, 0)), // 02:00 EST, not 01:00 EST
        );
    }

    /// Spring forward is unchanged by LAC-9449: the missing hour stays
    /// missing on the production-shaped zone too.
    #[test]
    fn spring_forward_is_unchanged_on_the_production_shaped_zone() {
        let seventh = utc_secs(2026, 3, 7, 7, 30); // 02:30 EST
        assert_eq!(
            next_run_after("0 30 2 * * *", seventh - 1, &EasternAsLocal2026),
            Ok(seventh)
        );
        assert_eq!(
            next_run_after("0 30 2 * * *", seventh, &EasternAsLocal2026),
            Ok(utc_secs(2026, 3, 9, 6, 30)), // 02:30 EDT, the 9th
        );
        // The boundary wall clock keeps resolving to its one instant.
        assert_eq!(
            next_run_after(
                "0 0 2 * * *",
                utc_secs(2026, 3, 8, 5, 0), // 00:00 EST
                &EasternAsLocal2026
            ),
            Ok(utc_secs(2026, 3, 8, 7, 0)),
        );
    }

    // ---- The same hour under the arm order chrono documents ----
    //
    // Every case below runs on [`Eastern2026`], whose fold arms are ordered
    // `(earliest, latest)` as `MappedLocalTime::Ambiguous`'s docs promise and
    // as `chrono::Local` does not. **None of them describes Juno's behaviour
    // today.** They describe what happens if chrono is changed to match its
    // own documentation, which is the likelier direction of any fix, and they
    // are what [`first_slot_after`] exists for.

    /// Under the documented arm order, taking the iterator's first answer
    /// reschedules into the past, and [`first_slot_after`] is what stops it.
    ///
    /// Asked at 01:00:30 EST for the next `*/15`, the iterator offers 01:15
    /// EDT, forty-five minutes behind the question. Stored as `next_run_at`
    /// that is instantly due, so the tick loop would fire an unattended agent
    /// turn every cycle until the local clock passed the repeated hour, with
    /// `MIN_INTERVAL_SECS` powerless because the schedule was never too
    /// frequent.
    #[test]
    fn under_the_documented_arm_order_the_fold_would_reschedule_into_the_past() {
        let from = utc_secs(2026, 11, 1, 6, 0) + 30; // 01:00:30 EST, second pass

        // The arm the iterator would take first, proven present rather than
        // described.
        let chrono::MappedLocalTime::Ambiguous(offered, other) =
            Eastern2026.with_ymd_and_hms(2026, 11, 1, 1, 15, 0)
        else {
            panic!("01:15 on fall-back day should be ambiguous");
        };
        assert_eq!(offered.timestamp() as u64, utc_secs(2026, 11, 1, 5, 15));
        assert!(
            (offered.timestamp() as u64) < from,
            "the first arm is forty-five minutes behind the question"
        );

        // And the answer the guard gives instead: the only reading still ahead.
        assert_eq!(
            next_run_after("0 */15 * * * *", from, &Eastern2026),
            Ok(utc_secs(2026, 11, 1, 6, 15))
        );
        assert_eq!(other.timestamp() as u64, utc_secs(2026, 11, 1, 6, 15));
    }

    /// With the guard in place, the documented order also walks forward out of
    /// the fold, so the fix holds under both orders rather than only the one
    /// it was written against.
    #[test]
    fn under_the_documented_arm_order_rescheduling_still_moves_forward() {
        let end = utc_secs(2026, 11, 1, 8, 0); // 03:00 EST
        let from = utc_secs(2026, 11, 1, 6, 0) + 30; // 01:00:30 EST
        let slots = walk_until(end, from, &Eastern2026);
        assert!(runs_are_far_enough_apart(&slots), "{:?}", slots);
        assert!(
            *slots.last().expect("at least one slot") >= end,
            "the walk left the fold"
        );
    }

    /// Under the documented order the repeated hour **is** replayed when the
    /// walk starts in the first pass, which is the opposite of what Juno does
    /// today (see `the_first_pass_of_the_repeated_hour_is_walked_lac_9449`).
    ///
    /// The first round of this work asserted the skip on this zone and called
    /// it production behaviour. It is neither: on this zone the hour replays,
    /// and the skip is on the other one.
    #[test]
    fn under_the_documented_arm_order_the_repeated_hour_is_replayed() {
        let runs = runs_after(
            "0 */15 * * * *",
            utc_secs(2026, 11, 1, 5, 0), // 01:00 EDT, first pass
            5,
            &Eastern2026,
        )
        .expect("slots");
        assert_eq!(
            runs,
            vec![
                utc_secs(2026, 11, 1, 5, 15), // 01:15 EDT
                utc_secs(2026, 11, 1, 5, 30), // 01:30 EDT
                utc_secs(2026, 11, 1, 5, 45), // 01:45 EDT
                utc_secs(2026, 11, 1, 6, 0),  // 01:00 EST, the hour again
                utc_secs(2026, 11, 1, 6, 15), // 01:15 EST
            ]
        );
        assert!(runs.windows(2).all(|w| w[0] < w[1]), "and still sorted");
    }

    /// Under the documented order a daily 01:30 job becomes reachable twice on
    /// fall-back day, and at most twice.
    ///
    /// The same ceiling `a_daily_job_can_run_twice_in_the_fold_but_no_more`
    /// pins on the production-shaped zone (LAC-9449). 01:30 genuinely
    /// happens twice, so a second run needs the reschedule to land inside the
    /// repeated hour before 01:30 EST: a wake, a launch, a long run ending
    /// there, or a save in Settings. Accepted, because the alternative is
    /// dropping a run the user asked for, and bounded, because from 01:30 EST
    /// the next answer is tomorrow.
    #[test]
    fn under_the_documented_arm_order_a_daily_job_can_run_twice_but_no_more() {
        let edt = utc_secs(2026, 11, 1, 5, 30); // 01:30 EDT
        let est = utc_secs(2026, 11, 1, 6, 30); // 01:30 EST, an hour later
        let tomorrow = utc_secs(2026, 11, 2, 6, 30);

        // Firing at 01:30 EDT and rescheduling takes the second reading.
        assert_eq!(
            next_run_after("0 30 1 * * *", edt + 5, &Eastern2026),
            Ok(est)
        );
        // Rescheduling from earlier in the repeated hour takes the second one.
        assert_eq!(
            next_run_after(
                "0 30 1 * * *",
                utc_secs(2026, 11, 1, 6, 0) + 30,
                &Eastern2026
            ),
            Ok(est)
        );
        // And from there it is tomorrow, so twice is the ceiling.
        assert_eq!(
            next_run_after("0 30 1 * * *", est + 5, &Eastern2026),
            Ok(tomorrow)
        );
    }

    /// Under the documented order the fold would make the grace window lenient
    /// by an hour, and the guard is what keeps it honest.
    ///
    /// The scan asks for the first slot after the window opened. The iterator
    /// offers 01:30 EDT, forty-five minutes *before* the window it was
    /// scanning, so a run due the previous day would fire against a
    /// five-minute grace. Taking the other reading gives 01:30 EST, ten
    /// minutes ahead of `now`, so nothing falls inside the window.
    #[test]
    fn under_the_documented_arm_order_the_grace_window_would_be_lenient() {
        let grace = 5 * 60;
        let now = utc_secs(2026, 11, 1, 6, 20); // 01:20 EST
        let window_start = now - grace; // 01:15 EST

        let chrono::MappedLocalTime::Ambiguous(offered, _) =
            Eastern2026.with_ymd_and_hms(2026, 11, 1, 1, 30, 0)
        else {
            panic!("01:30 on fall-back day should be ambiguous");
        };
        assert_eq!(offered.timestamp() as u64, utc_secs(2026, 11, 1, 5, 30));
        assert!(
            (offered.timestamp() as u64) < window_start,
            "the offered slot predates the window being scanned"
        );

        let slot = next_run_after("0 30 1 * * *", window_start - 1, &Eastern2026).expect("a slot");
        assert_eq!(slot, utc_secs(2026, 11, 1, 6, 30));
        assert!(slot > now);

        let due = utc_secs(2026, 10, 31, 5, 30); // 01:30 EDT on the 31st
        assert_eq!(
            late_run_decision("0 30 1 * * *", due, grace, now, &Eastern2026),
            DueRun::Skip
        );
    }

    /// The preview defect is not an artefact of one arm order: the crate's
    /// iterator is unsorted under the documented order too, just with
    /// different entries, and chaining fixes both.
    #[test]
    fn under_the_documented_arm_order_the_preview_is_also_unsorted() {
        let from = utc_secs(2026, 11, 1, 4, 50); // 00:50 EDT
        let schedule = parse_cron("0 */15 * * * *").expect("a schedule");
        let start = zone_time(&Eastern2026, from).expect("a real instant");
        let raw: Vec<u64> = schedule
            .after(&start)
            .take(3)
            .map(|dt| dt.timestamp().max(0) as u64)
            .collect();
        assert_eq!(
            raw,
            vec![
                utc_secs(2026, 11, 1, 5, 0),  // 01:00 EDT
                utc_secs(2026, 11, 1, 6, 0),  // 01:00 EST
                utc_secs(2026, 11, 1, 5, 15), // 01:15 EDT, back again
            ]
        );
        assert!(!raw.windows(2).all(|w| w[0] < w[1]));

        let chained = runs_after("0 */15 * * * *", from, 3, &Eastern2026).expect("slots");
        assert!(chained.windows(2).all(|w| w[0] < w[1]), "{:?}", chained);
        assert!(runs_are_far_enough_apart(&chained));
    }

    /// A finite schedule still ends rather than repeating its last slot.
    #[test]
    fn a_finished_schedule_runs_out_of_preview_entries() {
        let runs = runs_after(FINISHED_CRON, NINE_AM - 1, 3, &chrono::Utc).expect("slots");
        assert_eq!(runs, vec![NINE_AM], "one slot, and no more");
    }

    // ---- Healing decided on the stored record (LAC-9440) ----

    /// The heal arm re-reads its own preconditions, so an edit that landed
    /// while an earlier automation in the same tick was running wins.
    #[test]
    fn healing_skips_an_automation_that_no_longer_needs_it() {
        let now = NINE_AM + HOUR;
        assert_eq!(
            heal_decision(&automation(true, None), now, &chrono::Utc),
            Some(MissingNextRun::Reschedule(NINE_AM + DAY)),
            "enabled with no next run is the arm's own case"
        );
        assert_eq!(
            heal_decision(&automation(true, Some(NINE_AM + DAY)), now, &chrono::Utc),
            None,
            "the user gave it a next run meanwhile"
        );
        assert_eq!(
            heal_decision(&automation(false, None), now, &chrono::Utc),
            None,
            "the user disabled it meanwhile"
        );
    }

    /// The case that bit, in full. A finished schedule disables *without* a
    /// note (`Disable(None)`, LAC-9385), so a verdict reached on the tick's
    /// stale snapshot and applied minutes later turned off an automation the
    /// user had just fixed, with nothing on screen to explain it.
    #[test]
    fn healing_does_not_silently_disable_an_automation_the_user_just_fixed() {
        let now = NINE_AM + HOUR;

        // The snapshot taken at the top of the tick: a year-limited cron that
        // has run out. On its own it reads as finished, and finished is silent.
        let mut stale = automation(true, None);
        stale.cron = FINISHED_CRON.into();
        assert_eq!(
            heal_decision(&stale, now, &chrono::Utc),
            Some(MissingNextRun::Disable(None))
        );

        // What the store actually holds by the time the tick takes the lock:
        // the user replaced the expression, and it has runs left.
        let mut fixed = stale.clone();
        fixed.cron = "0 9 * * *".into();
        fixed.next_run_at = Some(NINE_AM + DAY);
        assert_eq!(heal_decision(&fixed, now, &chrono::Utc), None);

        // Applying the snapshot's verdict anyway is the defect, in three lines.
        let mut clobbered = fixed.clone();
        MissingNextRun::Disable(None).apply(&mut clobbered);
        assert!(!clobbered.enabled, "disabled despite being fixed");
        assert_eq!(clobbered.last_result, None, "and nothing says why");
    }

    /// The stale cron is read too, not just the stale state: a corrected
    /// expression was disabled for the fault in the one it replaced, and that
    /// fault *is* reported, so the note named an expression no longer stored.
    #[test]
    fn healing_reads_the_stored_cron_not_the_snapshot() {
        let mut stored = automation(true, None);
        stored.cron = "0 9 * * *".into();
        assert_eq!(
            heal_decision(&stored, NINE_AM, &chrono::Utc),
            Some(MissingNextRun::Reschedule(NINE_AM + DAY)),
            "the stored expression is live and gets rescheduled"
        );
        // The snapshot's expression would have disabled it instead.
        assert!(matches!(
            heal_missing_next_run("not a cron", NINE_AM, &chrono::Utc),
            MissingNextRun::Disable(Some(_))
        ));
    }

    /// The wiring, which the cases above cannot reach (LAC-9442).
    ///
    /// Every assertion above calls `heal_decision` directly, so all of them
    /// pass whether `tick` hands it the stored record or its own stale
    /// snapshot. That is the entire defect. `heal_stored` is the lookup and
    /// the write together, which is what `tick` now calls and what these pin:
    /// the record is found by id, the decision is read off *that* record, and
    /// the write lands on it.
    #[test]
    fn heal_stored_writes_to_the_record_it_decided_on() {
        let now = NINE_AM + HOUR;
        let mut stored = vec![automation(true, None)];
        let id = stored[0].id.clone();

        let healed = heal_stored(&mut stored, &id, now, &chrono::Utc).expect("a heal");
        assert_eq!(healed.outcome, MissingNextRun::Reschedule(NINE_AM + DAY));
        assert_eq!(healed.name, stored[0].name, "reported from the record");
        assert_eq!(healed.cron, stored[0].cron);
        assert_eq!(
            stored[0].next_run_at,
            Some(NINE_AM + DAY),
            "and the write landed on it"
        );

        // Idempotent: it now has a next run, so there is nothing left to do.
        assert_eq!(heal_stored(&mut stored, &id, now, &chrono::Utc), None);
    }

    /// An edit that landed while the tick was inside an earlier automation's
    /// agent run is respected, and nothing is written.
    #[test]
    fn heal_stored_leaves_an_edited_record_alone() {
        let now = NINE_AM + HOUR;

        // The user replaced a finished expression and gave it a next run.
        let mut stale = automation(true, None);
        stale.cron = FINISHED_CRON.into();
        let id = stale.id.clone();
        let mut stored = vec![stale.clone()];
        stored[0].cron = "0 9 * * *".into();
        stored[0].next_run_at = Some(NINE_AM + DAY);

        assert_eq!(heal_stored(&mut stored, &id, now, &chrono::Utc), None);
        assert!(stored[0].enabled, "not disabled for the old expression");
        assert_eq!(stored[0].next_run_at, Some(NINE_AM + DAY));
        assert_eq!(stored[0].last_result, None);

        // The tick's own snapshot still says to disable it, silently, which is
        // what makes deciding on the stored record load-bearing rather than
        // tidy.
        assert_eq!(
            heal_decision(&stale, now, &chrono::Utc),
            Some(MissingNextRun::Disable(None))
        );

        // The user disabling it instead is also a no-write.
        let mut disabled = vec![automation(false, None)];
        let disabled_id = disabled[0].id.clone();
        assert_eq!(
            heal_stored(&mut disabled, &disabled_id, now, &chrono::Utc),
            None
        );
        assert_eq!(disabled[0].next_run_at, None);
    }

    /// A record deleted in Settings while the tick was running is not
    /// resurrected, and the tick is told nothing was written.
    #[test]
    fn heal_stored_ignores_a_deleted_record() {
        let mut stored = vec![automation(true, None)];
        let gone = format!("{}-deleted", stored[0].id);
        assert_eq!(
            heal_stored(&mut stored, &gone, NINE_AM + HOUR, &chrono::Utc),
            None
        );
        assert_eq!(stored[0].next_run_at, None, "the survivor is untouched");

        // And an empty store is not a panic.
        let mut empty: Vec<ScheduledAutomation> = Vec::new();
        assert_eq!(heal_stored(&mut empty, &gone, NINE_AM, &chrono::Utc), None);
    }
}
