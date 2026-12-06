//! # Stable element numbers, and only what changed
//!
//! An agent presses a control by the number it was listed under. Numbering by
//! position renames every control after an inserted row, so the next press
//! lands on a neighbour, and it forces the whole list to be sent again to say
//! so. Here an element keeps its number for as long as its accessibility
//! identity exists, numbers are never handed to a second element, and a
//! repeat listing says only what changed.
//!
//! A listing counts as heard the moment it is described. If a result is then
//! lost (trimmed from the agent's context, say), later changes build on lines
//! it never saw, until the next full listing: at most [`MAX_BASELINE_AGE`]
//! later, or as soon as the agent asks for one.
//!
//! One [`Ledger`] belongs to one agent. Nothing here touches the platform, and
//! the module uses only `std`, so `rustc --test` on this file alone runs its
//! tests.
//!
//! Adapted from Orca (<https://github.com/stablyai/orca>, commit 9d0b6406),
//! `StableElementIndexes.swift` and `computer-snapshot-tree-diff.ts`,
//! MIT License, Copyright (c) 2026 Lovecast Inc. See
//! `THIRD_PARTY_NOTICES.md`.

use std::time::{Duration, Instant};

/// Windows remembered at once. The least recently listed is forgotten first.
pub const MAX_WINDOWS: usize = 32;

/// How long after a full listing later ones may describe only what changed.
/// Counted from the full listing, not the latest diff, so an agent whose older
/// messages have been trimmed is never more than this far from a full one.
pub const MAX_BASELINE_AGE: Duration = Duration::from_secs(2 * 60);

/// A process and one of its windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowKey {
    pub pid: i32,
    pub window_id: u32,
}

/// What makes two listed items the same element.
pub trait Identity {
    fn same_element(&self, other: &Self) -> bool;
}

/// What a listing has to say, given what the agent has already been told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// Send every line.
    Full,
    /// Every line reads as it did.
    NoChange,
    /// Only these differ.
    Changes {
        /// Positions, in the new listing, of the lines that read differently.
        changed: Vec<usize>,
        /// Ids that are gone, as ranges: `e3-e5, e9`.
        removed: Option<String>,
    },
}

/// Why a number cannot be acted on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Nothing has been listed since the task began.
    NothingListed,
    /// The number belongs to a window other than the one in question.
    OtherWindow { listed: u32, current: u32 },
    /// The element left the window after it was listed.
    Removed,
    /// No listing ever gave out this number.
    NeverListed,
}

impl Refusal {
    /// The reason, as the agent reads it.
    pub fn reason(&self, id: &str) -> String {
        match self {
            Refusal::NothingListed => {
                "No elements have been listed yet. List the window's elements first".to_string()
            }
            Refusal::OtherWindow { listed, current } => format!(
                "{id} belongs to window {listed}, not window {current}, so nothing was done. \
                 List window {listed} again before using its ids"
            ),
            Refusal::Removed => format!(
                "{id} is no longer listed: its control was removed, or that window's listing \
                 was dropped. Nothing was done. List the elements again"
            ),
            Refusal::NeverListed => {
                format!("There is no {id} in any listing. List the elements again")
            }
        }
    }
}

/// `e7` for number 7.
pub fn element_id(number: u32) -> String {
    format!("e{number}")
}

/// The number an id names. Accepts `e12`, `E12` and a bare `12`: at most one
/// prefix letter, so `eee5` names nothing.
pub fn parse_element_id(id: &str) -> Option<u32> {
    let id = id.trim();
    let digits = id.strip_prefix(['e', 'E']).unwrap_or(id);
    digits.parse::<u32>().ok().filter(|n| *n > 0)
}

struct Baseline {
    lines: Vec<(u32, String)>,
    full_at: Instant,
}

struct Window<T> {
    key: WindowKey,
    items: Vec<(u32, T)>,
    baseline: Option<Baseline>,
}

/// Everything one agent has been told about the windows it listed.
pub struct Ledger<T> {
    /// The highest number handed out. Never goes back, so a number from an old
    /// listing can only ever mean the element it was first given to.
    last_number: u32,
    /// Least recently listed first.
    windows: Vec<Window<T>>,
    /// The window of the latest listing, the only one whose ids are accepted.
    current: Option<WindowKey>,
}

impl<T> Default for Ledger<T> {
    fn default() -> Self {
        Self {
            last_number: 0,
            windows: Vec::new(),
            current: None,
        }
    }
}

impl<T: Identity> Ledger<T> {
    /// Record a fresh read of a window, make it the current listing, and
    /// return each item's number, in the order given. An item that was in the
    /// window's previous read keeps its number.
    pub fn record(&mut self, key: WindowKey, items: Vec<T>) -> Vec<u32> {
        let (previous, baseline) = match self.windows.iter().position(|w| w.key == key) {
            Some(at) => {
                let window = self.windows.remove(at);
                (window.items, window.baseline)
            }
            None => (Vec::new(), None),
        };
        let mut claimed = vec![false; previous.len()];
        let mut numbered = Vec::with_capacity(items.len());
        for item in items {
            let kept = previous
                .iter()
                .enumerate()
                .find(|(i, (_, old))| !claimed[*i] && old.same_element(&item))
                .map(|(i, (number, _))| (i, *number));
            let number = match kept {
                Some((i, number)) => {
                    claimed[i] = true;
                    number
                }
                None => {
                    self.last_number = self.last_number.saturating_add(1);
                    self.last_number
                }
            };
            numbered.push((number, item));
        }
        let numbers = numbered.iter().map(|(n, _)| *n).collect();
        self.windows.push(Window {
            key,
            items: numbered,
            baseline,
        });
        if self.windows.len() > MAX_WINDOWS {
            self.windows.remove(0);
        }
        self.current = Some(key);
        numbers
    }

    /// Decide how to describe a window just recorded, whose listing reads as
    /// `lines` (number and rendered text, in listing order), and remember it as
    /// what the agent now knows. `want_full` forces every line.
    pub fn report(
        &mut self,
        key: WindowKey,
        lines: Vec<(u32, String)>,
        want_full: bool,
        now: Instant,
    ) -> Report {
        let Some(window) = self.windows.iter_mut().find(|w| w.key == key) else {
            return Report::Full;
        };
        let previous = window
            .baseline
            .take()
            .filter(|b| !want_full && fresh(b, now));
        let (report, full_at) = match previous {
            Some(base) => match diff(&base.lines, &lines) {
                Report::Full => (Report::Full, now),
                delta => (delta, base.full_at),
            },
            None => (Report::Full, now),
        };
        window.baseline = Some(Baseline { lines, full_at });
        report
    }

    /// Whether a new listing of this window could be told as changes.
    pub fn has_baseline(&self, key: WindowKey, now: Instant) -> bool {
        self.windows
            .iter()
            .find(|w| w.key == key)
            .and_then(|w| w.baseline.as_ref())
            .is_some_and(|b| fresh(b, now))
    }

    /// The element a number names in the current listing. `named` is the
    /// window the caller said it meant, when it said one.
    pub fn resolve(&self, number: u32, named: Option<u32>) -> Result<(WindowKey, &T), Refusal> {
        let current = self.current.ok_or(Refusal::NothingListed)?;
        let holder = self.windows.iter().find_map(|w| {
            w.items
                .iter()
                .find(|(n, _)| *n == number)
                .map(|(_, item)| (w.key, item))
        });
        match holder {
            Some((key, item)) => {
                let meant = named.unwrap_or(current.window_id);
                if key.window_id != meant {
                    return Err(Refusal::OtherWindow {
                        listed: key.window_id,
                        current: meant,
                    });
                }
                if key != current {
                    return Err(Refusal::OtherWindow {
                        listed: key.window_id,
                        current: current.window_id,
                    });
                }
                Ok((key, item))
            }
            None if number <= self.last_number => Err(Refusal::Removed),
            None => Err(Refusal::NeverListed),
        }
    }

    /// Stop assuming the agent remembers any earlier listing: the next one of
    /// each window is sent in full. Numbers are unaffected.
    pub fn forget_baselines(&mut self) {
        for window in &mut self.windows {
            window.baseline = None;
        }
    }

    /// A new task: no id is accepted until something is listed again, and the
    /// first listing of each window is full. Elements still keep their numbers.
    pub fn new_task(&mut self) {
        self.current = None;
        self.forget_baselines();
    }
}

fn fresh(baseline: &Baseline, now: Instant) -> bool {
    now.saturating_duration_since(baseline.full_at) <= MAX_BASELINE_AGE
}

/// What changed between two listings of one window. [`Report::Full`] when an
/// element was added or moved (leaving lines out would hide where it is), or
/// when the changes are more than half the size of the whole listing.
fn diff(before: &[(u32, String)], after: &[(u32, String)]) -> Report {
    if before.is_empty() || after.is_empty() {
        return Report::Full;
    }
    let remaining: std::collections::HashSet<u32> = after.iter().map(|(n, _)| *n).collect();
    let mut retained = before.iter().filter(|(n, _)| remaining.contains(n));
    let mut changed = Vec::new();
    let mut changed_size = 0;
    for (position, (number, line)) in after.iter().enumerate() {
        match retained.next() {
            Some((old_number, old_line)) if old_number == number => {
                if old_line != line {
                    changed.push(position);
                    changed_size += line.len();
                }
            }
            _ => return Report::Full,
        }
    }
    let gone: Vec<u32> = before
        .iter()
        .map(|(n, _)| *n)
        .filter(|n| !remaining.contains(n))
        .collect();
    let removed = (!gone.is_empty()).then(|| ranges(gone));
    if changed.is_empty() && removed.is_none() {
        return Report::NoChange;
    }
    let delta_size = changed_size + removed.as_ref().map_or(0, String::len);
    let full_size: usize = after.iter().map(|(_, line)| line.len()).sum();
    if delta_size * 2 > full_size {
        return Report::Full;
    }
    Report::Changes { changed, removed }
}

/// `[3, 4, 5, 9]` -> `e3-e5, e9`.
fn ranges(mut numbers: Vec<u32>) -> String {
    numbers.sort_unstable();
    let mut spans: Vec<(u32, u32)> = Vec::new();
    for n in numbers {
        match spans.last_mut() {
            Some((_, end)) if end.checked_add(1) == Some(n) => *end = n,
            _ => spans.push((n, n)),
        }
    }
    spans
        .iter()
        .map(|&(start, end)| {
            if start == end {
                element_id(start)
            } else {
                format!("{}-{}", element_id(start), element_id(end))
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An element: its accessibility identity and the text it shows.
    #[derive(Clone)]
    struct El(u32, &'static str);

    impl Identity for El {
        fn same_element(&self, other: &Self) -> bool {
            self.0 == other.0
        }
    }

    const A: WindowKey = WindowKey {
        pid: 1,
        window_id: 10,
    };
    const B: WindowKey = WindowKey {
        pid: 2,
        window_id: 20,
    };

    fn list(
        ledger: &mut Ledger<El>,
        key: WindowKey,
        els: &[El],
        now: Instant,
    ) -> (Vec<u32>, Report) {
        let numbers = ledger.record(key, els.to_vec());
        let lines = numbers
            .iter()
            .zip(els)
            .map(|(n, el)| (*n, format!("{} {}", element_id(*n), el.1)))
            .collect();
        let report = ledger.report(key, lines, false, now);
        (numbers, report)
    }

    fn keypad() -> Vec<El> {
        vec![
            El(100, "text 0"),
            El(101, "button 1"),
            El(102, "button 2"),
            El(103, "button 3"),
            El(104, "button add"),
        ]
    }

    #[test]
    fn an_element_keeps_its_number_when_one_before_it_goes_or_arrives() {
        let mut ledger = Ledger::default();
        let now = Instant::now();
        let (first, _) = list(&mut ledger, A, &keypad(), now);
        assert_eq!(first, vec![1, 2, 3, 4, 5]);

        let mut changed = keypad();
        changed.remove(1);
        changed.insert(0, El(200, "button new"));
        let (second, report) = list(&mut ledger, A, &changed, now);
        assert_eq!(second, vec![6, 1, 3, 4, 5]);
        assert_eq!(report, Report::Full);
    }

    #[test]
    fn a_number_is_never_given_to_a_second_element() {
        let mut ledger = Ledger::default();
        let now = Instant::now();
        list(&mut ledger, A, &[El(1, "a"), El(2, "b")], now);
        list(&mut ledger, A, &[El(1, "a")], now);
        let (numbers, _) = list(&mut ledger, A, &[El(1, "a"), El(3, "c")], now);
        assert_eq!(numbers, vec![1, 3]);
        assert_eq!(ledger.resolve(2, None).err(), Some(Refusal::Removed));
        assert_eq!(ledger.resolve(9, None).err(), Some(Refusal::NeverListed));
    }

    #[test]
    fn one_identity_listed_twice_gets_two_numbers() {
        let mut ledger = Ledger::default();
        let now = Instant::now();
        list(&mut ledger, A, &[El(1, "a")], now);
        let (numbers, _) = list(&mut ledger, A, &[El(1, "a"), El(1, "a")], now);
        assert_eq!(numbers, vec![1, 2]);
    }

    #[test]
    fn a_repeat_listing_says_no_change() {
        let mut ledger = Ledger::default();
        let now = Instant::now();
        assert_eq!(list(&mut ledger, A, &keypad(), now).1, Report::Full);
        assert_eq!(list(&mut ledger, A, &keypad(), now).1, Report::NoChange);
    }

    #[test]
    fn only_changed_lines_and_removed_ranges_are_reported() {
        let mut ledger = Ledger::default();
        let now = Instant::now();
        let mut els = keypad();
        els.extend((0..10).map(|i| El(300 + i, "button spare")));
        list(&mut ledger, A, &els, now);

        els[0].1 = "text 12";
        els.drain(2..4);
        els.pop();
        assert_eq!(
            list(&mut ledger, A, &els, now).1,
            Report::Changes {
                changed: vec![0],
                removed: Some("e3-e4, e15".to_string()),
            }
        );
    }

    #[test]
    fn a_moved_element_sends_the_whole_listing() {
        let mut ledger = Ledger::default();
        let now = Instant::now();
        list(&mut ledger, A, &keypad(), now);
        let mut swapped = keypad();
        swapped.swap(1, 2);
        assert_eq!(list(&mut ledger, A, &swapped, now).1, Report::Full);
    }

    #[test]
    fn a_change_to_most_of_the_window_sends_the_whole_listing() {
        let mut ledger = Ledger::default();
        let now = Instant::now();
        list(&mut ledger, A, &keypad(), now);
        let mut most = keypad();
        for el in most.iter_mut().take(4) {
            el.1 = "something else";
        }
        assert_eq!(list(&mut ledger, A, &most, now).1, Report::Full);
    }

    #[test]
    fn a_baseline_expires_two_minutes_after_the_full_listing() {
        let mut ledger = Ledger::default();
        let start = Instant::now();
        list(&mut ledger, A, &keypad(), start);
        let later = start + Duration::from_secs(90);
        assert_eq!(list(&mut ledger, A, &keypad(), later).1, Report::NoChange);
        // The diff above did not renew it.
        let expired = start + MAX_BASELINE_AGE + Duration::from_secs(1);
        assert!(!ledger.has_baseline(A, expired));
        assert_eq!(list(&mut ledger, A, &keypad(), expired).1, Report::Full);
        assert!(ledger.has_baseline(A, expired));
    }

    #[test]
    fn each_window_has_its_own_baseline_and_numbers() {
        let mut ledger = Ledger::default();
        let now = Instant::now();
        let (a, _) = list(&mut ledger, A, &keypad(), now);
        let (b, report) = list(&mut ledger, B, &keypad(), now);
        assert_eq!(report, Report::Full);
        assert!(b.iter().all(|n| !a.contains(n)));
        let (again, report) = list(&mut ledger, A, &keypad(), now);
        assert_eq!(again, a);
        assert_eq!(report, Report::NoChange);
    }

    #[test]
    fn a_number_from_another_window_is_refused_with_the_reason() {
        let mut ledger = Ledger::default();
        let now = Instant::now();
        list(&mut ledger, A, &keypad(), now);
        list(&mut ledger, B, &keypad(), now);
        let refusal = ledger.resolve(2, None).err();
        assert_eq!(
            refusal,
            Some(Refusal::OtherWindow {
                listed: 10,
                current: 20
            })
        );
        let reason = refusal.map(|r| r.reason("e2")).unwrap_or_default();
        assert!(reason.contains("window 10"), "{reason}");
        // The current window's own number, aimed at a different window.
        assert_eq!(
            ledger.resolve(7, Some(10)).err(),
            Some(Refusal::OtherWindow {
                listed: 20,
                current: 10
            })
        );
        assert!(ledger.resolve(7, Some(20)).is_ok());
    }

    #[test]
    fn a_new_task_keeps_numbers_but_accepts_none_until_listed() {
        let mut ledger = Ledger::default();
        let now = Instant::now();
        let (first, _) = list(&mut ledger, A, &keypad(), now);
        ledger.new_task();
        assert_eq!(ledger.resolve(1, None).err(), Some(Refusal::NothingListed));
        let (second, report) = list(&mut ledger, A, &keypad(), now);
        assert_eq!(second, first);
        assert_eq!(report, Report::Full);
    }

    #[test]
    fn asking_for_everything_gets_everything() {
        let mut ledger = Ledger::default();
        let now = Instant::now();
        list(&mut ledger, A, &keypad(), now);
        let numbers = ledger.record(A, keypad());
        let lines = numbers.iter().map(|n| (*n, element_id(*n))).collect();
        assert_eq!(ledger.report(A, lines, true, now), Report::Full);
    }

    #[test]
    fn only_so_many_windows_are_remembered() {
        let mut ledger = Ledger::default();
        let now = Instant::now();
        for window_id in 0..=MAX_WINDOWS as u32 {
            list(&mut ledger, WindowKey { pid: 1, window_id }, &keypad(), now);
        }
        let oldest = WindowKey {
            pid: 1,
            window_id: 0,
        };
        assert!(!ledger.has_baseline(oldest, now));
        assert_eq!(ledger.windows.len(), MAX_WINDOWS);
    }

    #[test]
    fn a_baseline_is_still_good_at_exactly_two_minutes_and_gone_a_moment_after() {
        let mut ledger = Ledger::default();
        let start = Instant::now();
        list(&mut ledger, A, &keypad(), start);
        assert!(ledger.has_baseline(A, start + MAX_BASELINE_AGE));
        assert!(!ledger.has_baseline(A, start + MAX_BASELINE_AGE + Duration::from_millis(1)));
    }

    #[test]
    fn changes_of_exactly_half_the_listing_are_still_sent_as_changes() {
        let line = |n: u32, text: &str| (n, text.to_string());
        let before = [line(1, "aaaaaaaaaa"), line(2, "bbbbbbbbbb")];
        // 10 of 20 bytes changed: half is allowed.
        let half = [line(1, "xxxxxxxxxx"), line(2, "bbbbbbbbbb")];
        assert_eq!(
            diff(&before, &half),
            Report::Changes {
                changed: vec![0],
                removed: None
            }
        );
        // 11 of 21: more than half, so the whole listing.
        let over = [line(1, "xxxxxxxxxxx"), line(2, "bbbbbbbbbb")];
        assert_eq!(diff(&before, &over), Report::Full);
    }

    #[test]
    fn a_small_listing_with_only_a_changed_control_reports_just_it() {
        let mut ledger = Ledger::default();
        let now = Instant::now();
        let mut els = keypad();
        els.extend((0..10).map(|i| El(300 + i, "button spare")));
        list(&mut ledger, A, &els, now);
        els[0].1 = "text 7";
        assert_eq!(
            list(&mut ledger, A, &els, now).1,
            Report::Changes {
                changed: vec![0],
                removed: None
            }
        );
    }

    #[test]
    fn a_small_listing_with_only_a_removed_control_reports_just_its_id() {
        let mut ledger = Ledger::default();
        let now = Instant::now();
        let mut els = keypad();
        els.extend((0..10).map(|i| El(300 + i, "button spare")));
        list(&mut ledger, A, &els, now);
        els.pop();
        assert_eq!(
            list(&mut ledger, A, &els, now).1,
            Report::Changes {
                changed: vec![],
                removed: Some("e15".to_string())
            }
        );
    }

    #[test]
    fn ids_round_trip() {
        assert_eq!(element_id(1), "e1");
        assert_eq!(parse_element_id("E12"), Some(12));
        assert_eq!(parse_element_id(" 3 "), Some(3));
        assert_eq!(parse_element_id("e0"), None);
        assert_eq!(parse_element_id("button"), None);
        assert_eq!(parse_element_id("eee5"), None);
        assert_eq!(parse_element_id("ee5"), None);
        assert_eq!(parse_element_id("e"), None);
    }
}
