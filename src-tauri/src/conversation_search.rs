//! # Search across saved conversations (LAC-9322, CH-42)
//!
//! History used to list and delete only. This answers "which chat was that?"
//! by title and message text. The matching is pure (`search_docs`); the cache
//! keeps each conversation's searchable text in memory, keyed by `updated_at`,
//! so a keystroke scans RAM instead of reading 500 files from disk. The cache
//! warms in the background when History lists, so the first query is as fast
//! as the rest. A conversation whose `updated_at` moved is re-read on demand.

use serde::Serialize;
use std::borrow::Borrow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use tauri::AppHandle;
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

use crate::conversation_history::{self, ConversationMeta};

/// Characters of context kept on each side of the match in a snippet.
const SNIPPET_CONTEXT: usize = 40;
/// A hit list longer than this is noise; the person types more instead.
const MAX_HITS: usize = 50;

/// One visible message line, with a folded (case and accent) copy for matching.
#[derive(Debug, Clone)]
pub struct SearchLine {
    /// Ordinal among user and assistant messages. An ordinal, not a row index:
    /// the loader adds "stopped" rows that would shift a row index.
    pub ordinal: usize,
    pub text: String,
    /// `fold` of every char of `text`: same length, so an index into it is an
    /// index into `text`.
    folded: Vec<char>,
}

impl SearchLine {
    pub fn new(ordinal: usize, text: String) -> Self {
        let folded = fold_chars(&text);
        Self {
            ordinal,
            text,
            folded,
        }
    }
}

/// One searchable conversation: a title plus its visible message lines.
#[derive(Debug, Clone)]
pub struct SearchDoc {
    pub meta: ConversationMeta,
    pub lines: Vec<SearchLine>,
}

/// A conversation that matched. Mirrored by `SearchHit` in HistoryView.tsx.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SearchHit {
    pub id: String,
    pub title: String,
    pub updated_at: u64,
    pub message_count: usize,
    /// The matching line, trimmed around the match. Empty for a title-only hit.
    pub snippet: String,
    /// Char range of the match inside `snippet`, for highlighting.
    pub match_start: usize,
    pub match_len: usize,
    /// Ordinal of the matching message among user and assistant messages
    /// (the loader turns it into a row); `None` for a
    /// title-only hit (the chat then opens at the newest message as usual).
    pub message_index: Option<usize>,
}

fn cache() -> &'static Mutex<HashMap<String, Arc<SearchDoc>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<SearchDoc>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Fold one char for matching without changing the char count, so indices
/// into the folded text are indices into the original: accents come off
/// (`é` to `e`, so `resume` finds `Résumé`), then case folds. A lowercase
/// form longer than one char is left as it is.
fn fold(c: char) -> char {
    let mut lower = strip_accents(c).to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(one), None) => one,
        _ => c,
    }
}

/// The base letter of a precomposed char (`é` to `e`, `İ` to `I`), or `c`
/// itself when its canonical decomposition is not one char followed only by
/// combining marks (Hangul syllables, `ø`, `ß`). One char in, one char out.
fn strip_accents(c: char) -> char {
    if c.is_ascii() {
        return c;
    }
    let mut parts = std::iter::once(c).nfd();
    match parts.next() {
        Some(base) if parts.all(is_combining_mark) => base,
        _ => c,
    }
}

fn fold_chars(text: &str) -> Vec<char> {
    text.chars().map(fold).collect()
}

/// Char index of `needle` in `hay`; both already folded.
fn find_folded(hay: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// A trimmed window of `line` around the char range `at..at + len`, and where
/// the match starts inside it. Every bound is clamped to the line.
fn snippet_around(line: &str, at: usize, len: usize) -> (String, usize) {
    let chars: Vec<char> = line.chars().collect();
    let at = at.min(chars.len());
    let start = at.saturating_sub(SNIPPET_CONTEXT);
    let end = at
        .saturating_add(len)
        .saturating_add(SNIPPET_CONTEXT)
        .min(chars.len());
    let mut s: String = chars
        .iter()
        .skip(start)
        .take(end.saturating_sub(start))
        .collect();
    s = s.replace('\n', " ");
    let mut offset = at - start;
    if start > 0 {
        s.insert(0, '…');
        offset += 1;
    }
    if end < chars.len() {
        s.push('…');
    }
    (s, offset)
}

/// Pure matcher. Title hits and message hits both count; the newest
/// conversation comes first. Empty query: no hits (the caller shows the list).
pub fn search_docs<D: Borrow<SearchDoc>>(docs: &[D], query: &str) -> Vec<SearchHit> {
    let q: Vec<char> = fold_chars(query.trim());
    if q.is_empty() {
        return Vec::new();
    }
    let qlen = q.len();
    let mut hits: Vec<SearchHit> = Vec::new();
    for doc in docs {
        let doc: &SearchDoc = doc.borrow();
        let line_hit = doc.lines.iter().find_map(|l| {
            find_folded(&l.folded, &q).map(|at| (l.ordinal, snippet_around(&l.text, at, qlen)))
        });
        let title_hit = find_folded(&fold_chars(&doc.meta.title), &q).is_some();
        if line_hit.is_none() && !title_hit {
            continue;
        }
        let (snippet, match_start, match_len, message_index) = match line_hit {
            Some((i, (s, off))) => (s, off, qlen, Some(i)),
            None => (String::new(), 0, 0, None),
        };
        hits.push(SearchHit {
            id: doc.meta.id.clone(),
            title: doc.meta.title.clone(),
            updated_at: doc.meta.updated_at,
            message_count: doc.meta.message_count,
            snippet,
            match_start,
            match_len,
            message_index,
        });
    }
    hits.sort_by_key(|h| std::cmp::Reverse(h.updated_at));
    hits.truncate(MAX_HITS);
    hits
}

fn build_doc(app: &AppHandle, meta: &ConversationMeta) -> Arc<SearchDoc> {
    let messages = conversation_history::load_messages(app, &meta.id).unwrap_or_default();
    let lines = conversation_history::to_ui_messages(&messages)
        .iter()
        .filter(|row| conversation_history::is_spoken_row(row))
        .enumerate()
        .filter_map(|(ordinal, row)| {
            let text = row.get("content")?.as_str()?.trim();
            (!text.is_empty()).then(|| SearchLine::new(ordinal, text.to_string()))
        })
        .collect();
    Arc::new(SearchDoc {
        meta: meta.clone(),
        lines,
    })
}

/// Docs for every saved conversation, reading only what the cache lacks or
/// has gone stale on. Also drops cache entries for deleted conversations.
fn current_docs(app: &AppHandle) -> Vec<Arc<SearchDoc>> {
    let metas = conversation_history::list(app);
    let mut docs = Vec::with_capacity(metas.len());
    for meta in &metas {
        let cached = cache()
            .lock()
            .ok()
            .and_then(|c| c.get(&meta.id).cloned())
            .filter(|d| d.meta.updated_at == meta.updated_at);
        let doc = cached.unwrap_or_else(|| {
            let fresh = build_doc(app, meta);
            if let Ok(mut c) = cache().lock() {
                c.insert(meta.id.clone(), Arc::clone(&fresh));
            }
            fresh
        });
        docs.push(doc);
    }
    if let Ok(mut c) = cache().lock() {
        c.retain(|id, _| metas.iter().any(|m| &m.id == id));
    }
    docs
}

pub fn search(app: &AppHandle, query: &str) -> Vec<SearchHit> {
    search_docs(&current_docs(app), query)
}

/// Fill the cache off the UI path.
pub fn warm(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = tokio::task::spawn_blocking(move || {
            current_docs(&app);
        })
        .await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(id: &str, title: &str, updated_at: u64, lines: &[&str]) -> SearchDoc {
        SearchDoc {
            meta: ConversationMeta {
                id: id.into(),
                title: title.into(),
                created_at: 0,
                updated_at,
                message_count: lines.len(),
            },
            lines: lines
                .iter()
                .enumerate()
                .map(|(i, s)| SearchLine::new(i * 2, s.to_string()))
                .collect(),
        }
    }

    #[test]
    fn empty_query_has_no_hits() {
        let docs = [doc("a", "Hello", 1, &["hi"])];
        assert!(search_docs(&docs, "   ").is_empty());
    }

    #[test]
    fn matches_message_text_case_insensitively_with_snippet() {
        let docs = [doc("a", "Trip", 1, &["book the Lisbon flight for May"])];
        let hits = search_docs(&docs, "LISBON");
        assert_eq!(hits.len(), 1);
        let h = &hits[0];
        assert_eq!(h.message_index, Some(0));
        let shown: String = h
            .snippet
            .chars()
            .skip(h.match_start)
            .take(h.match_len)
            .collect();
        assert_eq!(shown.to_lowercase(), "lisbon");
    }

    #[test]
    fn title_only_hit_has_no_snippet() {
        let docs = [doc("a", "Tax return", 1, &["numbers"])];
        let hits = search_docs(&docs, "tax");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].snippet, "");
        assert_eq!(hits[0].message_index, None);
    }

    #[test]
    fn newest_first_and_multibyte_safe() {
        let docs = [
            doc("old", "a", 1, &["café plans"]),
            doc("new", "b", 9, &["más café"]),
        ];
        let ids: Vec<_> = search_docs(&docs, "café")
            .into_iter()
            .map(|h| h.id)
            .collect();
        assert_eq!(ids, vec!["new", "old"]);
    }

    #[test]
    fn five_hundred_conversations_scan_fast() {
        let docs: Vec<_> = (0..500)
            .map(|i| {
                let lines: Vec<SearchLine> = (0..40)
                    .map(|j| {
                        SearchLine::new(
                            j,
                            format!("message {j} of chat {i} about nothing in particular at all"),
                        )
                    })
                    .collect();
                SearchDoc {
                    meta: ConversationMeta {
                        id: i.to_string(),
                        title: format!("chat {i}"),
                        created_at: 0,
                        updated_at: i,
                        message_count: 40,
                    },
                    lines,
                }
            })
            .collect();
        let t = std::time::Instant::now();
        let _ = search_docs(&docs, "zebra");
        // Generous bound: debug build on a loaded CI runner.
        assert!(t.elapsed().as_millis() < 1000);
    }

    fn shown(h: &SearchHit) -> String {
        h.snippet
            .chars()
            .skip(h.match_start)
            .take(h.match_len)
            .collect()
    }

    #[test]
    fn dotted_capital_i_does_not_shift_the_match() {
        // `İ` lowercases to two chars; a match after it must still line up.
        let docs = [doc("a", "t", 1, &["İİİ İstanbul trip İİ notes"])];
        let hits = search_docs(&docs, "trip");
        assert_eq!(hits.len(), 1);
        assert_eq!(shown(&hits[0]), "trip");
    }

    #[test]
    fn dotted_capital_i_near_the_end_does_not_panic() {
        let docs = [doc("a", "t", 1, &["İİİİİİİİİİİİİİİİİİİİ", "x İ"])];
        assert!(search_docs(&docs, "i").len() <= 1);
        assert!(search_docs(&docs, "İ").len() == 1);
    }

    #[test]
    fn sharp_s_stays_aligned() {
        let docs = [doc("a", "t", 1, &["Straße ßß then the Lisbon flight"])];
        let hits = search_docs(&docs, "lisbon");
        assert_eq!(hits.len(), 1);
        assert_eq!(shown(&hits[0]), "Lisbon");
        assert_eq!(search_docs(&docs, "straße").len(), 1);
    }

    #[test]
    fn unaccented_query_finds_accented_text() {
        // LAC-10164: people type `resume`, not `résumé`.
        let docs = [doc("a", "t", 1, &["Notes: Résumé d'un café à Paris"])];
        let hits = search_docs(&docs, "resume");
        assert_eq!(hits.len(), 1);
        assert_eq!(shown(&hits[0]), "Résumé");
        assert_eq!(
            shown(&search_docs(&docs, "cafe a paris")[0]),
            "café à Paris"
        );
        // And the reverse: an accented query still finds it.
        assert_eq!(shown(&search_docs(&docs, "RÉSUMÉ")[0]), "Résumé");
    }

    #[test]
    fn unaccented_query_finds_accented_title() {
        let docs = [doc("a", "Résumé d'un café à Paris", 1, &["hello"])];
        assert_eq!(search_docs(&docs, "resume").len(), 1);
        // Folding is not fuzzy: an unrelated word still misses.
        assert_eq!(search_docs(&docs, "senor").len(), 0);
        let docs = [doc("b", "Señor Ñandú", 1, &["hello"])];
        assert_eq!(search_docs(&docs, "senor nandu").len(), 1);
    }

    #[test]
    fn accent_folding_keeps_one_char_per_char() {
        // The invariant the snippet highlight depends on: the folded text is
        // exactly as long as the original, whatever is in it.
        for s in [
            "é",
            "İ",
            "ß",
            "ø",
            "ǅ",
            "한국",
            "ﬁ",
            "e\u{301}",
            "\u{301}",
            "Ångström",
        ] {
            assert_eq!(fold_chars(s).len(), s.chars().count(), "{s:?}");
        }
        assert_eq!(strip_accents('é'), 'e');
        assert_eq!(strip_accents('ø'), 'ø');
        assert_eq!(strip_accents('한'), '한');
    }

    #[test]
    fn plain_i_finds_dotted_capital_i() {
        // `İ` used to stay `İ` (its lowercase is two chars); it now folds to
        // `i`, so `istanbul` finds `İstanbul`.
        assert_eq!(strip_accents('İ'), 'I');
        let docs = [doc("a", "t", 1, &["trip to İstanbul"])];
        assert_eq!(shown(&search_docs(&docs, "istanbul")[0]), "İstanbul");
    }

    #[test]
    fn snippet_bounds_are_clamped() {
        let (s, off) = snippet_around("abc", 99, 5);
        assert_eq!(s, "abc");
        assert_eq!(off, 3);
    }
}
