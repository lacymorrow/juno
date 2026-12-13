//! A provider that has run out of plan, and when it comes back (LAC-9323).
//!
//! Every provider says the same thing in its own words: the Claude CLI prints
//! "You've hit your limit · resets 3pm", Codex "try again at 4:32 PM" or "try
//! again in 2 hours", the API a 429 with a `retry-after`, a prepaid account
//! "credit balance is too low". None of that is a failure Juno or the person
//! can fix, so none of it should read like one. A provider turns its reply
//! into a [`UsageLimit`] at the source; the turn ends in
//! `AgentError::UsageLimit`, and `anthropic.rs` answers with one plain line and
//! a Continue button ([`reply`]).
//!
//! The reset time is only ever read from the provider's reply by the fixed
//! patterns below. A reply that carries none gets no time: the line says to try
//! again later and invents nothing. Nothing here continues a turn on its own.
//!
//! The reading is pure (`now` and the local offset come in), so every pattern
//! is a unit test with a fixed clock.

use std::sync::LazyLock;

use chrono::{DateTime, Datelike, Duration, FixedOffset, Local, NaiveDate, TimeZone, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent::local_intents::Reply;
use crate::connectivity::{unanswered_reply_labeled, Answerer};

/// Which allowance ran out. Each is worded differently, because what the
/// person can do about it differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LimitKind {
    /// The short window (the Claude "5-hour" limit, Codex's session).
    Session,
    /// The weekly allowance.
    Weekly,
    /// Prepaid credit or an API spend cap: only the person adding credit helps.
    Credit,
    /// The provider said a limit, and not which.
    Unspecified,
}

/// A usage limit as read from a provider's reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageLimit {
    pub kind: LimitKind,
    /// When it resets, as Unix seconds, only when the reply said so.
    pub resets_at: Option<i64>,
}

/// A `retry-after` shorter than this is ordinary rate limiting, not a plan
/// window, and shows no reset time.
const RETRY_AFTER_FLOOR_SECS: u64 = 60;

/// A fixed pattern. One that failed to compile (a typo the first test would
/// catch) matches nothing, so production never panics on it.
struct Pat(Option<Regex>);

impl Pat {
    fn is_match(&self, text: &str) -> bool {
        self.0.as_ref().is_some_and(|r| r.is_match(text))
    }
    fn captures<'t>(&self, text: &'t str) -> Option<regex::Captures<'t>> {
        self.0.as_ref().and_then(|r| r.captures(text))
    }
    fn find<'t>(&self, text: &'t str) -> Option<regex::Match<'t>> {
        self.0.as_ref().and_then(|r| r.find(text))
    }
    fn captures_all<'t>(&self, text: &'t str) -> Vec<regex::Captures<'t>> {
        self.0
            .as_ref()
            .map(|r| r.captures_iter(text).collect())
            .unwrap_or_default()
    }
}

fn regex(pattern: &str) -> Pat {
    Pat(Regex::new(pattern).ok())
}

/// The words that say a limit was hit. Deliberately narrow: an ordinary
/// "rate limit, slow down" (a 429 that clears in seconds) is not this.
static LIMIT_WORDS: LazyLock<Pat> = LazyLock::new(|| {
    regex(
        r"(?i)(hit your (?:\w+ )?limit|(?:usage|session|weekly|5-hour|five-hour|7-day|daily|monthly) limit (?:reached|exceeded|hit)|reached your (?:\w+ )?(?:usage )?limits?|reached your specified api usage limits?|exceeded your (?:\w+ )?(?:usage )?(?:quota|limit)|out of (?:extra )?usage|credit balance is too low|insufficient[_ ]quota|billing_error|you(?:'ve| have) run out of)",
    )
});

static WEEKLY: LazyLock<Pat> =
    LazyLock::new(|| regex(r"(?i)(weekly|7[- ]day|seven_day|this week\b|week(?:ly)? limit)"));
/// A per-minute or per-second quota clears on its own in moments: never a plan
/// that ran out, even when the body says "quota exceeded" (Gemini's 429).
///
/// The spaced prose "rate limit" vetoes, the identifier `rate_limit_error`
/// does not: Anthropic types EVERY 429 that way, plan limits included, so the
/// type name says nothing about how long the wait is (LAC-9774).
static TRANSIENT: LazyLock<Pat> = LazyLock::new(|| {
    regex(r"(?i)(per[ -]?(?:minute|second)|requests? per|tokens? per|rate[ -]limit)")
});
static CREDIT: LazyLock<Pat> = LazyLock::new(|| {
    regex(
        r"(?i)(credit balance|insufficient[_ ]quota|billing[_ ]error|billing hard limit|out of credits?|credits? (?:have )?run out|spend(?:ing)? limit|specified api usage limits)",
    )
});
static SESSION: LazyLock<Pat> =
    LazyLock::new(|| regex(r"(?i)(5[- ]hour|five[_ -]hour|session limit|hourly|current session)"));

/// `Claude AI usage limit reached|1733000000`: the older CLI form.
static PIPE_EPOCH: LazyLock<Pat> = LazyLock::new(|| regex(r"\|\s*(\d{10})\b"));
/// What follows the words that introduce a reset.
static AFTER_TRIGGER: LazyLock<Pat> = LazyLock::new(|| {
    regex(
        r"(?i)(?:resets?|try again|retry|regain access|available again|will be available|renews?)\s*(?:at|on|in|after|by)?\s*(.{1,80})",
    )
});
static RELATIVE_PART: LazyLock<Pat> = LazyLock::new(|| {
    regex(r"(?i)(\d+)\s*(days?|d|hours?|hrs?|h|minutes?|mins?|m|seconds?|secs?|s)\b")
});
static ISO_STAMP: LazyLock<Pat> = LazyLock::new(|| {
    regex(
        r"(\d{4})-(\d{2})-(\d{2})(?:T|\s+at\s+|\s+)(\d{2}):(\d{2})(?::\d{2})?(?:\.\d+)?\s*(Z|UTC)?",
    )
});
static CLOCK: LazyLock<Pat> = LazyLock::new(|| {
    regex(
        r"(?i)(?:(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?\s+(\d{1,2})(?:st|nd|rd|th)?,?\s*(?:(\d{4}),?\s*)?(?:at\s+)?)?(\d{1,2})(?::(\d{2}))?\s*([ap])\.?m\b\.?",
    )
});

/// Whether a reply is a limit message, and which kind. `None` for anything
/// else, so an ordinary error never becomes one.
fn classify(text: &str) -> Option<LimitKind> {
    if !LIMIT_WORDS.is_match(text) || TRANSIENT.is_match(text) {
        return None;
    }
    // Credit first: "specified API usage limits" is a spend cap, and a
    // prepaid "credit balance" is never a weekly allowance.
    Some(if CREDIT.is_match(text) {
        LimitKind::Credit
    } else if WEEKLY.is_match(text) {
        LimitKind::Weekly
    } else if SESSION.is_match(text) {
        LimitKind::Session
    } else {
        LimitKind::Unspecified
    })
}

fn month_number(abbrev: &str) -> Option<u32> {
    let months = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let lowered = abbrev.to_lowercase();
    months
        .iter()
        .position(|m| lowered.starts_with(m))
        .map(|i| i as u32 + 1)
}

/// The reset moment in Unix seconds, read from the text after "resets",
/// "try again" and the like. Zone names in the reply ("(America/New_York)")
/// are not converted: the provider prints them in the person's own zone, so a
/// bare clock time is read as the Mac's local time.
fn reset_from_text(text: &str, now: DateTime<Utc>, local: FixedOffset) -> Option<i64> {
    if let Some(caps) = PIPE_EPOCH.captures(text) {
        let secs = caps.get(1)?.as_str().parse::<i64>().ok()?;
        return (secs > now.timestamp()).then_some(secs);
    }

    let tail = AFTER_TRIGGER.captures(text)?.get(1)?.as_str();

    // "Monday at 3pm" names a day this reader does not resolve. No time is
    // better than the wrong day.
    let lowered = tail.trim_start().to_lowercase();
    if ["mon", "tue", "wed", "thu", "fri", "sat", "sun", "tomorrow"]
        .iter()
        .any(|d| lowered.starts_with(d))
    {
        return None;
    }

    // "in 2 hours 5 minutes". Only when it leads the tail, so a clock time
    // such as "at 5 m..." cannot be misread as a duration.
    let leads_with_number = tail
        .trim_start()
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit());
    let is_clock = CLOCK
        .find(tail)
        .is_some_and(|m| tail[..m.start()].trim().is_empty());
    if leads_with_number && !is_clock && !ISO_STAMP.is_match(tail) {
        let mut seconds: i64 = 0;
        let mut found = false;
        for caps in RELATIVE_PART.captures_all(tail) {
            let n = caps.get(1)?.as_str().parse::<i64>().ok()?;
            let unit = caps.get(2)?.as_str().to_lowercase();
            let per = match unit.chars().next()? {
                'd' => 86_400,
                'h' => 3_600,
                'm' => 60,
                _ => 1,
            };
            seconds = seconds.saturating_add(n.saturating_mul(per));
            found = true;
        }
        return (found && seconds > 0).then(|| now.timestamp().saturating_add(seconds));
    }

    if let Some(caps) = ISO_STAMP.captures(tail) {
        let year: i32 = caps.get(1)?.as_str().parse().ok()?;
        let month: u32 = caps.get(2)?.as_str().parse().ok()?;
        let day: u32 = caps.get(3)?.as_str().parse().ok()?;
        let hour: u32 = caps.get(4)?.as_str().parse().ok()?;
        let minute: u32 = caps.get(5)?.as_str().parse().ok()?;
        let naive = NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(hour, minute, 0)?;
        let utc = caps.get(6).is_some();
        let at = if utc {
            Utc.from_utc_datetime(&naive).timestamp()
        } else {
            local.from_local_datetime(&naive).single()?.timestamp()
        };
        return (at > now.timestamp()).then_some(at);
    }

    // The clock has to lead the tail. A time further along ("resets soon,
    // support opens at 9am") belongs to some other sentence.
    let lead = CLOCK.find(tail)?;
    if !tail[..lead.start()].trim().is_empty() {
        return None;
    }
    let caps = CLOCK.captures(tail)?;
    let mut hour: u32 = caps.get(4)?.as_str().parse().ok()?;
    let minute: u32 = caps.get(5).map_or(Some(0), |m| m.as_str().parse().ok())?;
    if !(1..=12).contains(&hour) || minute > 59 {
        return None;
    }
    let pm = caps.get(6)?.as_str().eq_ignore_ascii_case("p");
    hour = (hour % 12) + if pm { 12 } else { 0 };

    let now_local = now.with_timezone(&local);
    let at = match (caps.get(1), caps.get(2)) {
        (Some(month), Some(day)) => {
            let month = month_number(month.as_str())?;
            let day: u32 = day.as_str().parse().ok()?;
            let year: i32 = match caps.get(3) {
                Some(y) => y.as_str().parse().ok()?,
                None => now_local.year(),
            };
            let mut naive =
                NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(hour, minute, 0)?;
            let mut at = local.from_local_datetime(&naive).single()?.timestamp();
            if at <= now.timestamp() && caps.get(3).is_none() {
                // "Jan 3" read in December means next January.
                naive =
                    NaiveDate::from_ymd_opt(year + 1, month, day)?.and_hms_opt(hour, minute, 0)?;
                at = local.from_local_datetime(&naive).single()?.timestamp();
            }
            at
        }
        _ => {
            // A bare clock time is the next time the clock reads that.
            let today = now_local.date_naive().and_hms_opt(hour, minute, 0)?;
            let mut at = local.from_local_datetime(&today).single()?.timestamp();
            if at <= now.timestamp() {
                at += Duration::days(1).num_seconds();
            }
            at
        }
    };
    (at > now.timestamp()).then_some(at)
}

impl UsageLimit {
    /// Read a provider's reply. `None` when it is not a usage limit.
    pub fn from_reply(text: &str) -> Option<Self> {
        let now = Utc::now();
        let local = *Local::now().offset();
        Self::from_reply_at(text, now, local)
    }

    pub fn from_reply_at(text: &str, now: DateTime<Utc>, local: FixedOffset) -> Option<Self> {
        let kind = classify(text)?;
        Some(Self {
            kind,
            resets_at: reset_from_text(text, now, local),
        })
    }

    /// A limit whose reset the provider gave as seconds from now (a 429's
    /// `retry-after`). Only waits long enough to be a plan window count: a
    /// retry-after of seconds is ordinary rate limiting, already retried.
    pub fn with_retry_after(self, seconds: Option<u64>) -> Self {
        self.with_retry_after_at(seconds, Utc::now())
    }

    pub fn with_retry_after_at(mut self, seconds: Option<u64>, now: DateTime<Utc>) -> Self {
        if self.resets_at.is_none() {
            if let Some(secs) = seconds.filter(|s| *s >= RETRY_AFTER_FLOOR_SECS) {
                let secs = i64::try_from(secs).unwrap_or(i64::MAX / 2);
                self.resets_at = Some(now.timestamp().saturating_add(secs));
            }
        }
        self
    }

    /// A limit from an HTTP error answer. Only the statuses providers use for
    /// this, and only when the body says a limit, so an ordinary 400 or a
    /// brief 429 is never taken for one.
    pub fn from_http(status: u16, body: &str, retry_after: Option<u64>) -> Option<Self> {
        if !matches!(status, 400 | 402 | 403 | 429) {
            return None;
        }
        let limit = Self::from_reply(body)?;
        // 400 and 403 carry every kind of ordinary error. Only a spent
        // balance or spend cap is a limit there.
        if matches!(status, 400 | 403) && limit.kind != LimitKind::Credit {
            return None;
        }
        Some(limit.with_retry_after(retry_after))
    }

    /// Read the limit out of one Claude CLI stream frame, if the frame is the
    /// CLI saying so: a synthetic assistant message tagged with an `error`
    /// field, or an `is_error` result. An ordinary answer that merely mentions
    /// a limit is never taken for one.
    pub fn from_cli_frame(frame: &Value) -> Option<Self> {
        let kind = frame.get("type").and_then(Value::as_str)?;
        let text = match kind {
            "assistant" => {
                frame.get("error").and_then(Value::as_str)?;
                frame
                    .pointer("/message/content")
                    .and_then(Value::as_array)?
                    .iter()
                    .filter_map(|b| b.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join(" ")
            }
            "result" => {
                if frame.get("is_error").and_then(Value::as_bool) != Some(true) {
                    return None;
                }
                frame.get("result").and_then(Value::as_str)?.to_string()
            }
            _ => return None,
        };
        let limit = Self::from_reply(&text)?;
        let info = frame.get("rate_limit_info").unwrap_or(frame);
        Some(limit.with_structured(info, Utc::now()))
    }

    /// The CLI's separate `rate_limit_event` frame. It only counts when its
    /// `status` is `rejected`: `allowed` and `allowed_warning` frames arrive on
    /// healthy turns. It never starts a limit by itself (the turn's error does);
    /// it enriches one with [`UsageLimit::with_event`].
    pub fn from_rate_limit_event(frame: &Value) -> Option<Self> {
        if frame.get("type").and_then(Value::as_str) != Some("rate_limit_event") {
            return None;
        }
        let info = frame.get("rate_limit_info")?;
        if info.get("status").and_then(Value::as_str) != Some("rejected") {
            return None;
        }
        Some(
            Self {
                kind: LimitKind::Unspecified,
                resets_at: None,
            }
            .with_structured(info, Utc::now()),
        )
    }

    /// Fold in a `rate_limit_event` read earlier in the same turn: its fields
    /// beat prose, the way a result frame's own `rate_limit_info` does.
    pub fn with_event(mut self, event: Option<&UsageLimit>) -> Self {
        if let Some(event) = event {
            if event.resets_at.is_some() {
                self.resets_at = event.resets_at;
            }
            if event.kind != LimitKind::Unspecified {
                self.kind = event.kind;
            }
        }
        self
    }

    /// Prefer what the CLI says in fields (`resetsAt`, `rateLimitType`) over
    /// what we read from its prose. Absent fields change nothing, and a
    /// `resetsAt` that is already past is ignored so the prose reading (or no
    /// time) stands instead of a reset that "already happened".
    fn with_structured(mut self, info: &Value, now: DateTime<Utc>) -> Self {
        if let Some(at) = info.get("resetsAt").and_then(Value::as_i64) {
            // Seconds, or milliseconds from a build that sends them.
            let secs = if at > 1_000_000_000_000 {
                at / 1000
            } else {
                at
            };
            if secs > now.timestamp() {
                self.resets_at = Some(secs);
            }
        }
        match info.get("rateLimitType").and_then(Value::as_str) {
            Some("five_hour") => self.kind = LimitKind::Session,
            Some(t) if t.starts_with("seven_day") => self.kind = LimitKind::Weekly,
            _ => {}
        }
        self
    }

    /// The plain line, for callers with no UI to put a button on.
    pub fn plain_line(&self, answerer: Answerer) -> String {
        reply_line(self, answerer, Utc::now(), *Local::now().offset())
    }
}

/// "3:00 PM", "tomorrow at 3:00 PM", or "Fri, Dec 4 at 3:00 PM".
fn when_phrase(resets_at: i64, now: DateTime<Utc>, local: FixedOffset) -> Option<String> {
    let at = Utc
        .timestamp_opt(resets_at, 0)
        .single()?
        .with_timezone(&local);
    let today = now.with_timezone(&local).date_naive();
    let clock = at.format("%-I:%M %p").to_string();
    let days = (at.date_naive() - today).num_days();
    Some(match days {
        0 => format!("at {clock}"),
        1 => format!("tomorrow at {clock}"),
        _ => format!("on {} at {clock}", at.format("%a, %b %-d")),
    })
}

/// The one plain line for a turn that ended on a limit.
pub fn reply_line(
    limit: &UsageLimit,
    answerer: Answerer,
    now: DateTime<Utc>,
    local: FixedOffset,
) -> String {
    let name = answerer.name();
    let when = limit.resets_at.and_then(|at| when_phrase(at, now, local));
    match (limit.kind, when) {
        (LimitKind::Session, Some(when)) => format!(
            "You've used up your {name} limit for this session, so I stopped there. It resets {when}."
        ),
        (LimitKind::Session, None) => format!(
            "You've used up your {name} limit for this session, so I stopped there. Try again later."
        ),
        (LimitKind::Weekly, Some(when)) => format!(
            "You've used up your {name} limit for this week, so I stopped there. It resets {when}."
        ),
        (LimitKind::Weekly, None) => format!(
            "You've used up your {name} limit for this week, so I stopped there. Try again later."
        ),
        (LimitKind::Credit, Some(when)) => format!(
            "Your {name} credit has run out, so I stopped there. It's available again {when}."
        ),
        (LimitKind::Credit, None) => format!(
            "Your {name} credit has run out, so I stopped there. Add more credit, or try again later."
        ),
        (LimitKind::Unspecified, Some(when)) => format!(
            "You've reached your {name} usage limit, so I stopped there. It resets {when}."
        ),
        (LimitKind::Unspecified, None) => format!(
            "You've reached your {name} usage limit, so I stopped there. Try again later."
        ),
    }
}

/// The reply: the line, spoken as-is, and a Continue button that sends the
/// same message again. The person presses it; nothing continues by itself.
pub fn reply(limit: &UsageLimit, answerer: Answerer, query: &str, had_images: bool) -> Reply {
    let now = Utc::now();
    let local = *Local::now().offset();
    let line = reply_line(limit, answerer, now, local);
    unanswered_reply_labeled(&line, query, had_images, "Continue")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn est() -> FixedOffset {
        FixedOffset::west_opt(5 * 3600).expect("offset")
    }

    /// 2026-12-01 12:00 in the fixed zone (17:00 UTC).
    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 1, 17, 0, 0)
            .single()
            .expect("time")
    }

    fn read(text: &str) -> Option<UsageLimit> {
        UsageLimit::from_reply_at(text, now(), est())
    }

    fn local_ts(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> i64 {
        est()
            .with_ymd_and_hms(y, mo, d, h, mi, 0)
            .single()
            .expect("time")
            .timestamp()
    }

    #[test]
    fn claude_cli_clock_time_later_today() {
        let got = read("You've hit your limit · resets 3pm (America/New_York)").expect("limit");
        assert_eq!(got.kind, LimitKind::Unspecified);
        assert_eq!(got.resets_at, Some(local_ts(2026, 12, 1, 15, 0)));
    }

    #[test]
    fn a_clock_time_already_past_means_tomorrow() {
        let got = read("5-hour limit reached ∙ resets 9am").expect("limit");
        assert_eq!(got.kind, LimitKind::Session);
        assert_eq!(got.resets_at, Some(local_ts(2026, 12, 2, 9, 0)));
    }

    #[test]
    fn weekly_with_a_date() {
        let got = read("Weekly limit reached ∙ resets Dec 4, 1pm").expect("limit");
        assert_eq!(got.kind, LimitKind::Weekly);
        assert_eq!(got.resets_at, Some(local_ts(2026, 12, 4, 13, 0)));
    }

    #[test]
    fn a_month_already_behind_means_next_year() {
        let got = read("You've hit your weekly limit · resets Jan 3, 2am").expect("limit");
        assert_eq!(got.resets_at, Some(local_ts(2027, 1, 3, 2, 0)));
    }

    #[test]
    fn older_cli_epoch_after_a_pipe() {
        let epoch = now().timestamp() + 7200;
        let got = read(&format!("Claude AI usage limit reached|{epoch}")).expect("limit");
        assert_eq!(got.resets_at, Some(epoch));
    }

    #[test]
    fn codex_try_again_at() {
        let got = read("You've hit your usage limit. Try again at 4:32 PM.").expect("limit");
        assert_eq!(got.resets_at, Some(local_ts(2026, 12, 1, 16, 32)));
    }

    #[test]
    fn codex_try_again_in_a_duration() {
        let got = read("You've hit your usage limit. Try again in 2 days 3 hours 5 minutes.")
            .expect("limit");
        assert_eq!(
            got.resets_at,
            Some(now().timestamp() + 2 * 86_400 + 3 * 3_600 + 5 * 60)
        );
    }

    #[test]
    fn api_spend_cap_with_a_utc_stamp_is_credit() {
        let got = read(
            "You have reached your specified API usage limits. You will regain access on 2026-12-05 at 00:00 UTC.",
        )
        .expect("limit");
        assert_eq!(got.kind, LimitKind::Credit);
        assert_eq!(
            got.resets_at,
            Some(
                Utc.with_ymd_and_hms(2026, 12, 5, 0, 0, 0)
                    .single()
                    .expect("t")
                    .timestamp()
            )
        );
    }

    #[test]
    fn credit_balance_has_no_reset_and_none_is_invented() {
        let got = read("Your credit balance is too low to access the API.").expect("limit");
        assert_eq!(got.kind, LimitKind::Credit);
        assert_eq!(got.resets_at, None);
    }

    #[test]
    fn a_limit_with_no_time_gets_none() {
        let got = read("You've hit your limit").expect("limit");
        assert_eq!(got.resets_at, None);
    }

    #[test]
    fn ordinary_errors_and_answers_are_not_limits() {
        assert_eq!(
            read("Claude is busy right now. Try again in a moment."),
            None
        );
        assert_eq!(read("The file was not found."), None);
        assert_eq!(read("Rate limit, slow down"), None);
        assert_eq!(read("Network error: connection reset"), None);
    }

    #[test]
    fn a_named_weekday_gets_no_guessed_time() {
        let got = read("You've hit your weekly limit · resets Monday at 3pm").expect("limit");
        assert_eq!(got.resets_at, None);
    }

    #[test]
    fn retry_after_fills_only_a_missing_time() {
        let none = UsageLimit {
            kind: LimitKind::Session,
            resets_at: None,
        };
        assert!(none
            .clone()
            .with_retry_after(Some(3600))
            .resets_at
            .is_some());
        assert_eq!(none.with_retry_after(None).resets_at, None);
        let known = UsageLimit {
            kind: LimitKind::Session,
            resets_at: Some(5),
        };
        assert_eq!(known.with_retry_after(Some(3600)).resets_at, Some(5));
    }

    #[test]
    fn cli_frames_count_only_when_the_cli_says_error() {
        let synthetic = serde_json::json!({
            "type": "assistant", "error": "rate_limit",
            "message": { "content": [{ "type": "text", "text": "You've hit your limit · resets 3pm" }] }
        });
        assert!(UsageLimit::from_cli_frame(&synthetic).is_some());

        let result = serde_json::json!({
            "type": "result", "is_error": true, "result": "You've hit your limit · resets 3pm"
        });
        assert!(UsageLimit::from_cli_frame(&result).is_some());

        let answer = serde_json::json!({
            "type": "assistant",
            "message": { "content": [{ "type": "text", "text": "Plans often say you've hit your limit." }] }
        });
        assert_eq!(UsageLimit::from_cli_frame(&answer), None);
        let fine =
            serde_json::json!({ "type": "result", "is_error": false, "result": "hit your limit" });
        assert_eq!(UsageLimit::from_cli_frame(&fine), None);
    }

    #[test]
    fn the_line_names_the_limit_and_the_time() {
        let limit = UsageLimit {
            kind: LimitKind::Session,
            resets_at: Some(local_ts(2026, 12, 1, 15, 0)),
        };
        let line = reply_line(&limit, Answerer::Claude, now(), est());
        assert!(line.contains("session"), "{line}");
        assert!(line.contains("at 3:00 PM"), "{line}");

        let weekly = UsageLimit {
            kind: LimitKind::Weekly,
            resets_at: Some(local_ts(2026, 12, 4, 13, 0)),
        };
        let line = reply_line(&weekly, Answerer::Claude, now(), est());
        assert!(line.contains("this week"), "{line}");
        assert!(line.contains("on Fri, Dec 4 at 1:00 PM"), "{line}");

        let tomorrow = UsageLimit {
            kind: LimitKind::Unspecified,
            resets_at: Some(local_ts(2026, 12, 2, 9, 0)),
        };
        assert!(
            reply_line(&tomorrow, Answerer::Claude, now(), est()).contains("tomorrow at 9:00 AM")
        );
    }

    #[test]
    fn no_time_means_try_again_later_and_never_a_made_up_one() {
        for kind in [
            LimitKind::Session,
            LimitKind::Weekly,
            LimitKind::Unspecified,
        ] {
            let line = reply_line(
                &UsageLimit {
                    kind,
                    resets_at: None,
                },
                Answerer::Claude,
                now(),
                est(),
            );
            assert!(line.contains("Try again later"), "{line}");
            assert!(!line.contains("resets"), "{line}");
        }
        let credit = reply_line(
            &UsageLimit {
                kind: LimitKind::Credit,
                resets_at: None,
            },
            Answerer::Claude,
            now(),
            est(),
        );
        assert!(credit.contains("Add more credit"), "{credit}");
    }

    #[test]
    fn retry_after_under_a_minute_is_rate_limiting() {
        let limit = UsageLimit {
            kind: LimitKind::Unspecified,
            resets_at: None,
        };
        assert_eq!(
            limit.clone().with_retry_after_at(Some(5), now()).resets_at,
            None
        );
        assert_eq!(
            limit.clone().with_retry_after_at(Some(59), now()).resets_at,
            None
        );
        assert_eq!(
            limit.with_retry_after_at(Some(60), now()).resets_at,
            Some(now().timestamp() + 60)
        );
    }

    #[test]
    fn ordinary_400s_and_per_minute_quotas_are_not_limits() {
        let bodies = [
            (
                400,
                r#"{"error":{"type":"invalid_request_error","message":"messages.0.content: usage limit of 5 images exceeded for this request"}}"#,
            ),
            (
                400,
                r#"{"error":{"message":"max_tokens: 99999 > 8192, the maximum limit reached"}}"#,
            ),
            (
                403,
                r#"{"error":{"message":"Your usage limit setting for this key forbids model access"}}"#,
            ),
            (
                429,
                r#"{"error":{"code":429,"message":"Quota exceeded for quota metric 'Generate Content API requests per minute' and limit 'GenerateContent request limit per minute'","status":"RESOURCE_EXHAUSTED"}}"#,
            ),
            (
                429,
                r#"{"error":{"type":"rate_limit_error","message":"Number of request tokens has exceeded your per-minute rate limit"}}"#,
            ),
        ];
        for (status, body) in bodies {
            assert_eq!(
                UsageLimit::from_http(status, body, Some(30)),
                None,
                "{body}"
            );
        }
    }

    #[test]
    fn from_http_gates_on_status_and_kind() {
        let credit = r#"{"error":{"message":"Your credit balance is too low to access the Anthropic API."}}"#;
        assert_eq!(
            UsageLimit::from_http(400, credit, None).map(|l| l.kind),
            Some(LimitKind::Credit)
        );
        assert_eq!(UsageLimit::from_http(500, credit, None), None);
        assert_eq!(UsageLimit::from_http(404, credit, None), None);
        // A session limit in a 400 body is not trusted as one.
        assert_eq!(
            UsageLimit::from_http(400, "5-hour limit reached", None),
            None
        );
        assert!(UsageLimit::from_http(429, "5-hour limit reached", None).is_some());
    }

    #[test]
    fn a_plain_429_is_not_a_limit() {
        assert_eq!(
            UsageLimit::from_http(429, "Too Many Requests", Some(2)),
            None
        );
        assert_eq!(UsageLimit::from_http(429, "", None), None);
    }

    #[test]
    fn a_clock_later_in_the_tail_is_not_the_reset() {
        let got =
            read("You've hit your limit. Resets soon; support is open until 9am").expect("limit");
        assert_eq!(got.resets_at, None);
        let got = read("You've hit your limit. Try again later, or at 9am").expect("limit");
        assert_eq!(got.resets_at, None);
        // "3 a month" is not 3 am.
        let got = read("You've hit your limit. Resets 3 a month").expect("limit");
        assert_eq!(got.resets_at, None);
    }

    #[test]
    fn the_zone_in_the_reply_is_not_converted() {
        // Pinned assumption: the CLI prints the person's own zone, so a bare
        // clock is read on the Mac's clock whatever zone name follows.
        let a = read("You've hit your limit · resets 3pm (America/Los_Angeles)").expect("limit");
        let b = read("You've hit your limit · resets 3pm").expect("limit");
        assert_eq!(a.resets_at, b.resets_at);
        assert_eq!(a.resets_at, Some(local_ts(2026, 12, 1, 15, 0)));
    }

    #[test]
    fn structured_cli_fields_beat_the_prose() {
        let at = now().timestamp() + 5 * 3600;
        let frame = serde_json::json!({
            "type": "result", "is_error": true,
            "result": "You've hit your limit · resets 3pm",
            "rate_limit_info": { "resetsAt": at, "rateLimitType": "seven_day" }
        });
        let got = UsageLimit::from_cli_frame(&frame).expect("limit");
        assert_eq!(got.resets_at, Some(at));
        assert_eq!(got.kind, LimitKind::Weekly);
    }

    #[test]
    fn a_structured_reset_already_past_falls_back_to_prose() {
        let past = Utc::now().timestamp() - 3600;
        let frame = serde_json::json!({
            "type": "result", "is_error": true,
            "result": "You've hit your limit · resets 3pm",
            "rate_limit_info": { "resetsAt": past, "rateLimitType": "five_hour" }
        });
        let got = UsageLimit::from_cli_frame(&frame).expect("limit");
        // The stale field is dropped; the prose reading (a clock time, which
        // is always in the future) stands, and the kind still applies.
        assert_ne!(got.resets_at, Some(past));
        assert!(got.resets_at.is_some_and(|t| t > Utc::now().timestamp()));
        assert_eq!(got.kind, LimitKind::Session);

        // And with no prose time at all, no time rather than a past one.
        let bare = serde_json::json!({
            "type": "result", "is_error": true,
            "result": "You've hit your limit",
            "rate_limit_info": { "resetsAt": past }
        });
        assert_eq!(
            UsageLimit::from_cli_frame(&bare).expect("limit").resets_at,
            None
        );
    }

    #[test]
    fn a_plan_429_typed_rate_limit_error_is_still_a_limit() {
        // Anthropic types every 429 `rate_limit_error`, plan limits included.
        let body = r#"{"type":"error","error":{"type":"rate_limit_error","message":"You've hit your limit. Usage limit reached for your 5-hour window."}}"#;
        let got = UsageLimit::from_http(429, body, Some(3600)).expect("limit");
        assert_eq!(got.kind, LimitKind::Session);
        assert!(got.resets_at.is_some());
        // The spaced prose still vetoes, so a per-minute 429 stays an error.
        assert_eq!(
            UsageLimit::from_http(
                429,
                "Rate limit exceeded: usage limit reached, slow down",
                None
            ),
            None
        );
    }

    #[test]
    fn the_rate_limit_event_frame_enriches_a_limit() {
        let at = Utc::now().timestamp() + 2 * 3600;
        let rejected = serde_json::json!({
            "type": "rate_limit_event",
            "rate_limit_info": { "status": "rejected", "resetsAt": at, "rateLimitType": "seven_day" }
        });
        let event = UsageLimit::from_rate_limit_event(&rejected).expect("event");
        assert_eq!(event.kind, LimitKind::Weekly);
        assert_eq!(event.resets_at, Some(at));

        // Healthy frames and other frame types are never limits.
        let allowed = serde_json::json!({
            "type": "rate_limit_event",
            "rate_limit_info": { "status": "allowed", "resetsAt": at }
        });
        assert_eq!(UsageLimit::from_rate_limit_event(&allowed), None);
        let other =
            serde_json::json!({ "type": "result", "rate_limit_info": { "status": "rejected" } });
        assert_eq!(UsageLimit::from_rate_limit_event(&other), None);

        let prose = UsageLimit {
            kind: LimitKind::Unspecified,
            resets_at: None,
        };
        let merged = prose.clone().with_event(Some(&event));
        assert_eq!(merged.kind, LimitKind::Weekly);
        assert_eq!(merged.resets_at, Some(at));
        assert_eq!(prose.clone().with_event(None), prose);
    }

    #[test]
    fn bare_week_and_billing_do_not_set_the_kind() {
        let got = read("You've hit your limit. It was a long week.").expect("limit");
        assert_eq!(got.kind, LimitKind::Unspecified);
        let got = read("You've hit your limit. See the billing page.").expect("limit");
        assert_eq!(got.kind, LimitKind::Unspecified);
        assert_eq!(
            read("billing_error: card declined").map(|l| l.kind),
            Some(LimitKind::Credit)
        );
    }

    #[test]
    fn december_to_january_rolls_the_year() {
        let late = Utc
            .with_ymd_and_hms(2026, 12, 31, 20, 0, 0)
            .single()
            .expect("t");
        let got = UsageLimit::from_reply_at(
            "You've hit your weekly limit · resets Jan 2, 9am",
            late,
            est(),
        )
        .expect("limit");
        assert_eq!(got.resets_at, Some(local_ts(2027, 1, 2, 9, 0)));
    }

    #[test]
    fn midnight_and_noon_read_correctly() {
        let am = read("You've hit your limit · resets 12am").expect("limit");
        assert_eq!(am.resets_at, Some(local_ts(2026, 12, 2, 0, 0)));
        let pm = read("You've hit your limit · resets 12:30pm").expect("limit");
        // now is 12:00, so 12:30 is later today.
        assert_eq!(pm.resets_at, Some(local_ts(2026, 12, 1, 12, 30)));
    }

    #[test]
    fn the_headless_line_is_the_plain_one() {
        let line = UsageLimit {
            kind: LimitKind::Credit,
            resets_at: None,
        }
        .plain_line(Answerer::Claude);
        assert!(line.contains("Add more credit"), "{line}");
    }
}
