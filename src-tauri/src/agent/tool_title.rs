//! The words for a tool call: one place, both providers.
//!
//! The Claude CLI provider and the API provider each emit a durable
//! `tool_call_request` row per tool call. The row carries a `title`, a verb
//! phrase with a target ("Reading cleanup.rs", "Running `git status`"), and the
//! frontend draws it as is. It never parses tool arguments into a sentence
//! (docs/plans/chat-activity.md, "Step title").
//!
//! **Redaction rule.** A title never carries typed text, file contents, env
//! values or tokens. What it may carry: a file *name*, a search pattern, a url
//! with no query string or credentials, a task description, and the Bash
//! command line (shown on purpose, first 60 characters, middle-truncated).
//! The tests at the bottom pin the table and the rule.

use regex::{Captures, Regex};
use serde_json::Value;
use std::sync::OnceLock;

/// How many characters of a Bash command a title shows.
const BASH_MAX: usize = 60;
/// File names, search patterns and web queries.
const SHORT_MAX: usize = 40;
/// Urls and task descriptions.
const LONG_MAX: usize = 60;

/// The tool as a person would say it. MCP tools reach the CLI as
/// `mcp__<server>__<tool>`; nobody needs to read the plumbing, they need to
/// read "computer".
pub fn friendly_tool_name(raw: &str) -> &str {
    raw.rsplit("__").next().unwrap_or(raw)
}

/// Is this Juno's own desktop tool, the one Juno *runs* rather than watches?
///
/// It arrives under two names and no others: bare `computer` from the API
/// provider, and [`CLI_COMPUTER_TOOL`] through Juno's MCP server on the Claude
/// CLI path. Ask this question here, in one place, and never by comparing
/// [`friendly_tool_name`] against `"computer"`: the prefix is what separates
/// Juno's tool from a `computer` tool on somebody else's MCP server, and the
/// CLI loads account connectors by default (LAC-4056), so such a tool reaches
/// an ordinary turn. Claiming one was wrong three ways — its title came out of
/// Juno's own action vocabulary, its durable row was left to a server that
/// writes none, and its step was booked to a session Juno never ran it in
/// (LAC-10031).
///
/// [`CLI_COMPUTER_TOOL`]: crate::agent::providers::juno_mcp::CLI_COMPUTER_TOOL
pub fn is_juno_computer_tool(raw: &str) -> bool {
    raw == "computer" || raw == crate::agent::providers::juno_mcp::CLI_COMPUTER_TOOL
}

/// Shorten text for a one-line indicator without ever byte-slicing it.
pub fn truncate_for_display(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    format!(
        "{}...",
        trimmed
            .chars()
            .take(max_chars.saturating_sub(3))
            .collect::<String>()
    )
}

/// Shorten from the middle, so the end of a name (its extension) survives.
/// Collapses runs of whitespace first, so a multi-line command is one line.
pub fn middle_truncate(text: &str, max_chars: usize) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = one_line.chars().count();
    if count <= max_chars || max_chars < 2 {
        return one_line;
    }
    let keep = max_chars - 1; // one char for the ellipsis
    let head = keep.div_ceil(2);
    let tail = keep - head;
    let start: String = one_line.chars().take(head).collect();
    let end: String = one_line.chars().skip(count - tail).collect();
    format!("{}…{}", start, end)
}

/// The last path segment of a file path, for a shorter indicator.
pub fn file_label(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    let name = if name.is_empty() { path } else { name };
    middle_truncate(name, SHORT_MAX)
}

struct Scrubber {
    /// Leading `KEY=value` words of a segment, after `sudo`/`env`/`export` and their flags.
    assignments: Regex,
    assignment_value: Regex,
    /// `Authorization:` plus an optional scheme (`Bearer`, `Basic`) and the credential.
    authorization: Regex,
    /// Other headers that carry credentials.
    credential_header: Regex,
    header_flag: Regex,
    userinfo: Regex,
    tokens: Vec<Regex>,
}

fn scrubber() -> Option<&'static Scrubber> {
    static SCRUBBER: OnceLock<Option<Scrubber>> = OnceLock::new();
    SCRUBBER
        .get_or_init(|| {
            // What may come right before `sk-` or `Bearer`. Same boundary as
            // `src/lib/forwardLogs.ts`: serialized text writes a newline as
            // backslash + `n`, and `%3D` can run straight into a key.
            let before = r"(^|[^A-Za-z0-9]|\\[nrtfb]|%[0-9A-Fa-f]{2})";
            let build = |pattern: &str| Regex::new(pattern).ok();
            let assign = r#"[A-Za-z_][A-Za-z0-9_]*=(?:"[^"]*"|'[^']*'|[^\s;&|]*)"#;
            Some(Scrubber {
                assignments: build(&format!(
                    r"^(\s*)((?:(?:sudo|env|export|command|nohup|time)(?:\s+-[A-Za-z-]+)*\s+)*)((?:{assign}\s*)+)"
                ))?,
                assignment_value: build(
                    r#"([A-Za-z_][A-Za-z0-9_]*)=(?:"[^"]*"|'[^']*'|[^\s;&|]*)"#,
                )?,
                authorization: build(
                    r#"(?i)\b((?:proxy-)?authorization:[ \t]*)(?:(?:bearer|basic|token|digest)[ \t]+)?[^\s"']+"#,
                )?,
                credential_header: build(
                    r#"(?i)\b((?:x-api-key|x-auth-token|set-cookie|cookie):[ \t]*)[^"'\r\n]*"#,
                )?,
                header_flag: build(r#"(-H|--[Hh]eader)(\s+|=)(?:"([^"]*)"|'([^']*)'|(\S+))"#)?,
                userinfo: build(r#"([A-Za-z][A-Za-z0-9+.-]*://)[^/\s@"']+@"#)?,
                tokens: vec![
                    build(&format!(r"(?i){before}Bearer(?:\s|\\[nrt])+[A-Za-z0-9._~+/=-]{{8,}}"))?,
                    build(r"(?:gh[pousr]_|github_pat_)[A-Za-z0-9_-]{8,}(?:\.[A-Za-z0-9_-]+)*")?,
                    build(&format!(r"{before}sk-[A-Za-z0-9_-]{{8,}}"))?,
                    build(r"sk_[A-Fa-f0-9]{32,}")?,
                    build(r"AIza[A-Za-z0-9_-]{20,}")?,
                    build(r"AKIA[0-9A-Z]{16}")?,
                ],
            })
        })
        .as_ref()
}

/// Replace each token-shaped match with `…`, keeping everything around it.
/// A backstop, not a guarantee (the `-p` rules in `redact_flag_values` cover
/// `mysql`, `sshpass` and `docker login` only). If the patterns cannot be
/// built, everything goes.
pub fn scrub_tokens(text: &str) -> String {
    let Some(scrubber) = scrubber() else {
        return "…".to_string();
    };
    scrubber.tokens.iter().fold(text.to_string(), |out, shape| {
        // Patterns with a boundary capture keep it; the rest are replaced whole.
        if shape.captures_len() > 1 {
            shape.replace_all(&out, "${1}…").into_owned()
        } else {
            shape.replace_all(&out, "…").into_owned()
        }
    })
}

/// The first word of a command, for when the scrubber cannot run. A word that
/// is itself an assignment or carries a url or `@` is not a safe thing to show.
fn first_word(command: &str) -> String {
    let word = command.split_whitespace().next().unwrap_or("");
    if word.is_empty() || word.contains(['=', '@', ':']) || word.contains("//") {
        return "command".to_string();
    }
    // A path shows as its last segment.
    word.rsplit('/')
        .find(|segment| !segment.is_empty())
        .unwrap_or("command")
        .to_string()
}

/// Split a line into command segments on `&&`, `||`, `;`, `|` and `&`, **outside
/// quotes**: a header or password holding a `;` or `|` must stay in one piece,
/// or its tail would miss the header step and a wrong split would not even read
/// as a parse failure. Returns each segment with the separator that follows it.
/// None when a quote or escape is left open, which is a parse failure.
fn split_segments(line: &str) -> Option<Vec<(String, String)>> {
    let chars: Vec<char> = line.chars().collect();
    let mut out = Vec::new();
    let mut segment = String::new();
    let mut quote: Option<char> = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match quote {
            Some(q) => {
                segment.push(c);
                if c == '\\' && q == '"' {
                    segment.push(*chars.get(i + 1)?);
                    i += 1;
                } else if c == q {
                    quote = None;
                }
            }
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    segment.push(c);
                }
                '\\' => {
                    segment.push(c);
                    segment.push(*chars.get(i + 1)?);
                    i += 1;
                }
                '&' | '|' | ';' => {
                    let mut separator = c.to_string();
                    if matches!(c, '&' | '|') && chars.get(i + 1) == Some(&c) {
                        separator.push(c);
                        i += 1;
                    }
                    out.push((std::mem::take(&mut segment), separator));
                }
                _ => segment.push(c),
            },
        }
        i += 1;
    }
    if quote.is_some() {
        return None;
    }
    out.push((segment, String::new()));
    Some(out)
}

/// Whitespace-separated words of a segment as byte spans, quote-aware, so a
/// quoted value with spaces is one word.
fn word_spans(segment: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start: Option<usize> = None;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (index, c) in segment.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match quote {
            Some(q) => {
                if c == '\\' && q == '"' {
                    escaped = true;
                } else if c == q {
                    quote = None;
                }
            }
            None if c.is_whitespace() => {
                if let Some(begin) = start.take() {
                    spans.push((begin, index));
                }
            }
            None => {
                if start.is_none() {
                    start = Some(index);
                }
                match c {
                    '\'' | '"' => quote = Some(c),
                    '\\' => escaped = true,
                    _ => {}
                }
            }
        }
    }
    if let Some(begin) = start {
        spans.push((begin, segment.len()));
    }
    spans
}

/// Flags whose name suggests the next word is a secret. Matched by substring
/// (`--api-key`, `--client-secret`, `--db-password`), not from a fixed list, so
/// it errs towards hiding a harmless word (`--keyboard-layout`, `--author`):
/// pinned in the tests as the intended false positives.
fn is_secret_flag(name: &str) -> bool {
    let name = name.trim_start_matches('-').to_ascii_lowercase();
    // `--no-auth`, `--skip-key-check` are switches, not carriers.
    const SWITCH_PREFIXES: [&str; 6] = ["no-", "skip-", "disable", "without-", "allow-", "enable"];
    if SWITCH_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
    {
        return false;
    }
    ["token", "secret", "passw", "key", "auth", "bearer"]
        .iter()
        .any(|needle| name.contains(needle))
}

/// Whether `-p` carries a password in this segment: (glued form `-pSECRET`,
/// separate form `-p SECRET`). `mysql` family: glued only, because a bare `-p`
/// there prompts. `sshpass` and `docker login`: both. Anything else (`mkdir -p`,
/// `ssh -p 22`, `psql -p 5432`) is a path or a port and stays as written.
fn password_p_commands(segment: &str, spans: &[(usize, usize)]) -> (bool, bool) {
    let word = |i: usize| -> &str { &segment[spans[i].0..spans[i].1] };
    const PREFIXES: [&str; 6] = ["sudo", "env", "command", "nohup", "time", "exec"];
    // `-S` is absent on purpose: `sudo -S` reads the password from stdin and takes no value.
    const PREFIX_VALUE_FLAGS: [&str; 7] = ["-u", "-g", "-C", "-D", "-R", "-T", "-U"];
    let mut index = 0;
    while index < spans.len() {
        let w = word(index);
        let is_prefix = PREFIXES.contains(&w);
        let is_leftover_assignment = !w.starts_with('-') && w.contains('=');
        if !(is_prefix || is_leftover_assignment || w.starts_with('-')) {
            break;
        }
        index += 1;
        // `sudo -u root mysql`: the flag's value is not the command.
        if PREFIX_VALUE_FLAGS.contains(&w) {
            index += 1;
        }
    }
    if index >= spans.len() {
        return (false, false);
    }
    let command = word(index).rsplit('/').next().unwrap_or("");
    match command {
        "mysql" | "mysqldump" | "mysqladmin" | "mysqlimport" | "mysqlpump" | "mariadb" => {
            (true, false)
        }
        "sshpass" => (true, true),
        "docker" | "podman" => {
            // `docker -H host login -p x`: skip global flags and their values.
            const GLOBAL_VALUE_FLAGS: [&str; 6] =
                ["-H", "--host", "-c", "--context", "-l", "--log-level"];
            let mut j = index + 1;
            while j < spans.len() && word(j).starts_with('-') {
                j += if GLOBAL_VALUE_FLAGS.contains(&word(j)) {
                    2
                } else {
                    1
                };
            }
            (false, j < spans.len() && word(j) == "login")
        }
        _ => (false, false),
    }
}

/// Blank the value of every secret-bearing flag in a segment: `--flag v`,
/// `--flag=v`, quoted values with spaces, and `-u` / `--user name:password`.
/// A value is only redacted when one follows and is not another flag. Short
/// flags other than `-u` are left alone: `mkdir -p`, `cp -p`, `ssh -p 22`,
/// except `-p` on `mysql`, `sshpass` and `docker login`, where it is a password.
fn redact_flag_values(segment: &str) -> String {
    let spans = word_spans(segment);
    let word = |i: usize| -> &str { &segment[spans[i].0..spans[i].1] };
    // Per word: Some(replacement) for the whole word.
    let mut replace: Vec<Option<String>> = vec![None; spans.len()];
    let (password_p_attached, password_p_separate) = password_p_commands(segment, &spans);
    let mut i = 0;
    while i < spans.len() {
        let w = word(i);
        let (name, inline) = match w.split_once('=') {
            Some((name, value)) if w.starts_with('-') => (name, Some(value)),
            _ => (w, None),
        };
        let is_user = name == "-u" || name == "--user";
        let carries =
            w.starts_with('-') && (is_user || (name.starts_with("--") && is_secret_flag(name)));
        if carries {
            match inline {
                Some(value) if !value.is_empty() => {
                    if !is_user || value.contains(':') {
                        replace[i] = Some(format!("{name}=…"));
                    }
                }
                Some(_) => {}
                None => {
                    if let Some(next) = (i + 1 < spans.len()).then(|| word(i + 1)) {
                        let looks_like_flag = next.starts_with('-');
                        // `-u user:pass` is a credential only with the colon.
                        let fits = !is_user || next.contains(':');
                        if !looks_like_flag && fits {
                            replace[i + 1] = Some("…".to_string());
                            i += 1;
                        }
                    }
                }
            }
        } else if let Some(attached) = w.strip_prefix("-p") {
            // `-p` is a port or `mkdir -p` almost everywhere, so only the
            // commands that read a password from it are touched (LAC-9658).
            if !attached.is_empty() {
                // `mysql -phunter2`: the value is glued on.
                if password_p_attached {
                    replace[i] = Some("-p…".to_string());
                }
            } else if password_p_separate && i + 1 < spans.len() && !word(i + 1).starts_with('-') {
                // `sshpass -p x`, `docker login -p x`.
                replace[i + 1] = Some("…".to_string());
                i += 1;
            }
        } else if let Some(attached) = w.strip_prefix("-u") {
            // `-uuser:pass`, attached.
            if !w.starts_with("--") && attached.contains(':') {
                replace[i] = Some("-u…".to_string());
            }
        }
        i += 1;
    }
    let mut out = String::with_capacity(segment.len());
    let mut cursor = 0;
    for (index, (start, end)) in spans.iter().enumerate() {
        out.push_str(&segment[cursor..*start]);
        match &replace[index] {
            Some(text) => out.push_str(text),
            None => out.push_str(&segment[*start..*end]),
        }
        cursor = *end;
    }
    out.push_str(&segment[cursor..]);
    out
}

/// Header, userinfo and flag steps for one segment, after its env prefix.
fn scrub_segment(scrubber: &Scrubber, segment: &str) -> String {
    let mut out = scrubber
        .assignments
        .replace_all(segment, |caps: &Captures| {
            let values = scrubber
                .assignment_value
                .replace_all(&caps[3], "${1}=…")
                .into_owned();
            format!("{}{}{}", &caps[1], &caps[2], values)
        })
        .into_owned();

    // Authorization first: its scheme and credential are two words, which the
    // generic header rule below cannot see across.
    out = scrubber
        .authorization
        .replace_all(&out, "${1}…")
        .into_owned();
    out = scrubber
        .credential_header
        .replace_all(&out, "${1}…")
        .into_owned();
    out = scrubber
        .header_flag
        .replace_all(&out, |caps: &Captures| {
            let header = caps
                .get(3)
                .or_else(|| caps.get(4))
                .or_else(|| caps.get(5))
                .map(|m| m.as_str())
                .unwrap_or("");
            // No colon, no header (`ls -h /tmp`, `grep -H x`); already
            // redacted by the rules above: leave it.
            let Some((name, value)) = header.split_once(':') else {
                return caps[0].to_string();
            };
            if value.trim().is_empty() || value.trim() == "…" {
                return caps[0].to_string();
            }
            let quote = if caps.get(3).is_some() {
                "\""
            } else if caps.get(4).is_some() {
                "'"
            } else {
                ""
            };
            format!("{}{}{quote}{}: …{quote}", &caps[1], &caps[2], name.trim())
        })
        .into_owned();

    out = scrubber.userinfo.replace_all(&out, "${1}…@").into_owned();
    redact_flag_values(&out)
}

/// A shell command made safe to show, **before** it is truncated (cutting first
/// could leave half a token that no pattern matches). The pipeline is ordered,
/// each step working on the output of the one before (docs/plans/chat-activity.md):
///
/// 1. first line only, so a heredoc body or a multi-line `export` never reaches a regex
/// 2. split into segments on `&&`, `||`, `;`, `|`, quote-aware; on every segment:
///    `KEY=value` prefixes (also after `sudo`/`env`), header values (`-H`,
///    `--header`, `--header=`, `Authorization:` Bearer or Basic), URL userinfo,
///    secret-bearing flags (by name substring) and `-u user:pass`
/// 3. bare token shapes, each match replaced by `…`, never the whole title
///
/// If the scrubber cannot run or the line does not parse (an open quote), the
/// title is the first word only: it fails closed. The full command stays in
/// `tool_args` behind the row disclosure and is never logged.
pub fn scrub_command(command: &str) -> String {
    let Some(scrubber) = scrubber() else {
        return first_word(command);
    };
    let line = command.lines().next().unwrap_or("");
    let Some(segments) = split_segments(line) else {
        return first_word(command);
    };
    let joined: String = segments
        .iter()
        .map(|(segment, separator)| format!("{}{}", scrub_segment(scrubber, segment), separator))
        .collect();
    scrub_tokens(&joined)
}

/// Host and path of a url: no scheme, no credentials, no query, no fragment.
/// Query strings are where tokens live.
fn url_label(url: &str) -> String {
    let without_scheme = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let without_query = without_scheme
        .split(['?', '#'])
        .next()
        .unwrap_or(without_scheme);
    let without_userinfo = match without_query.split_once('@') {
        // Only when the `@` is in the authority, not in a later path segment.
        Some((before, after)) if !before.contains('/') => after,
        _ => without_query,
    };
    middle_truncate(without_userinfo, LONG_MAX)
}

/// A code span in the title. Backticks inside would end it early.
fn code_span(text: &str) -> String {
    format!("`{}`", text.replace('`', "'"))
}

/// Say what a tool is about to do, in the words a person would use.
///
/// Returns None only when there is nothing useful to say yet, which leaves
/// whatever was announced at `content_block_start` standing.
pub fn describe_tool_call(tool_name: &str, input: &Value) -> Option<String> {
    let label = friendly_tool_name(tool_name);

    if is_juno_computer_tool(tool_name) {
        return describe_computer_action(input);
    }

    // Codex names the call `computer/<action>`, sometimes with stray brackets
    // (`computer/press_key()`), and carries the action in the name alone.
    if let Some(action) = slash_computer_action(label) {
        let mut merged = input.clone();
        if let Some(map) = merged.as_object_mut() {
            map.entry("action").or_insert(Value::String(action));
        } else {
            merged = serde_json::json!({ "action": action });
        }
        return describe_computer_action(&merged);
    }

    // Every argument is scrubbed for token shapes before it is shortened, so
    // a key in a search pattern or a url never reaches a title.
    fn field(input: &Value, key: &str) -> Option<String> {
        input.get(key).and_then(|v| v.as_str()).map(scrub_tokens)
    }

    let described = match label {
        "Bash" => input
            .get("command")
            .and_then(|v| v.as_str())
            .map(|command| {
                format!(
                    "Running {}",
                    code_span(&middle_truncate(&scrub_command(command), BASH_MAX))
                )
            }),
        "Read" => field(input, "file_path").map(|path| format!("Reading {}", file_label(&path))),
        "Write" => field(input, "file_path").map(|path| format!("Writing {}", file_label(&path))),
        "Edit" | "NotebookEdit" => {
            field(input, "file_path").map(|path| format!("Editing {}", file_label(&path)))
        }
        "Glob" | "Grep" => field(input, "pattern").map(|pattern| {
            format!(
                "Searching for {}",
                code_span(&middle_truncate(&pattern, SHORT_MAX))
            )
        }),
        "WebFetch" => field(input, "url").map(|url| format!("Fetching {}", url_label(&url))),
        "WebSearch" => field(input, "query").map(|query| {
            format!(
                "Searching the web for {}",
                middle_truncate(&query, SHORT_MAX)
            )
        }),
        "Task" => field(input, "description").map(|what| middle_truncate(&what, LONG_MAX)),
        _ => None,
    };

    // No recognised arguments is not nothing: the tool's own name is still
    // more than the blank screen this replaces.
    Some(described.unwrap_or_else(|| format!("Using {}", label.replace('_', " "))))
}

/// The final title for a durable `tool_call_request` row. Empty for Juno's own
/// `computer` tool on this pass: its AX title still comes from the frontend,
/// because the `ax_*` fields sit on the row it writes itself. Somebody else's
/// `computer` tool has no such row, so it gets an ordinary title.
pub fn step_title(tool_name: &str, input: &Value) -> String {
    if is_juno_computer_tool(tool_name) {
        return String::new();
    }
    describe_tool_call(tool_name, input).unwrap_or_default()
}

/// The action in a `computer/<action>` tool name, normalised to the API
/// vocabulary: `computer/press_key()` gives `key`, `computer/left_click` gives
/// `left_click`. None for any other name.
fn slash_computer_action(label: &str) -> Option<String> {
    let rest = label.strip_prefix("computer/")?;
    let action = rest.trim_end_matches("()").trim().replace([' ', '-'], "_");
    if action.is_empty() {
        return None;
    }
    Some(
        match action.as_str() {
            "press_key" => "key",
            "type_text" => "type",
            "click" => "left_click",
            other => other,
        }
        .to_string(),
    )
}

/// The key the desktop tool files a click's target under before it logs the
/// call: the name a person would read on the control ("Add to cart"). Not a
/// tool parameter; the model never sends it.
pub const TARGET_NAME_KEY: &str = "target_name";

/// The longest control name a title carries.
const TARGET_MAX: usize = 40;

/// The control a click is for, as one short line, or None when it has no name
/// worth reading. Scrubbed like every other argument: a control can be named
/// after what it holds.
fn target_name(input: &Value) -> Option<String> {
    let raw = input.get(TARGET_NAME_KEY)?.as_str()?;
    let line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return None;
    }
    Some(truncate_for_display(&scrub_tokens(&line), TARGET_MAX))
}

/// Say what Juno's own desktop tool is about to do. Action names match the
/// vocabulary in `agent::tools::anthropic_computer_use`.
fn describe_computer_action(input: &Value) -> Option<String> {
    let action = input.get("action").and_then(|v| v.as_str())?;

    // "Clicking Add to cart" when the control has a name a person would
    // read, plain "Clicking" when it has none. Never the point: "(640, 60)"
    // tells the person watching nothing about what is being clicked.
    let target = target_name(input);
    let on_target = |verb: &str| match &target {
        Some(name) => format!("{} {}", verb, name),
        None => verb.to_string(),
    };
    let text = input.get("text").and_then(|v| v.as_str());

    let described = match action {
        "screenshot" => "Taking a screenshot".to_string(),
        "elements" => "Looking at the screen".to_string(),
        "cursor_position" => "Finding the cursor".to_string(),
        "mouse_move" => "Moving the pointer".to_string(),
        "left_click" => on_target("Clicking"),
        "right_click" => on_target("Right-clicking"),
        "middle_click" => on_target("Middle-clicking"),
        "double_click" => on_target("Double-clicking"),
        "triple_click" => on_target("Triple-clicking"),
        "left_mouse_down" => "Pressing the mouse".to_string(),
        "left_mouse_up" => "Releasing the mouse".to_string(),
        "left_click_drag" => "Dragging".to_string(),
        "scroll" => {
            let direction = input
                .get("scroll_direction")
                .and_then(|v| v.as_str())
                .unwrap_or("down");
            format!("Scrolling {}", direction)
        }
        // Never the text typed: it may be a password.
        "type" => "Typing".to_string(),
        "key" => match text {
            Some(key) => format!("Pressing {}", truncate_for_display(key, 30)),
            None => "Pressing a key".to_string(),
        },
        "hold_key" => match text {
            Some(key) => format!("Holding {}", truncate_for_display(key, 30)),
            None => "Holding a key".to_string(),
        },
        "wait" => "Waiting".to_string(),
        "zoom" => "Zooming in".to_string(),
        other => format!("Running {}", other),
    };

    Some(described)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn title(tool: &str, input: Value) -> String {
        step_title(tool, &input)
    }

    #[test]
    fn the_title_table_is_pinned() {
        assert_eq!(
            title("Bash", json!({"command": "git status"})),
            "Running `git status`"
        );
        assert_eq!(
            title("Read", json!({"file_path": "/Users/x/src/cleanup.rs"})),
            "Reading cleanup.rs"
        );
        assert_eq!(
            title(
                "Write",
                json!({"file_path": "/a/b/notes.md", "content": "secret"})
            ),
            "Writing notes.md"
        );
        assert_eq!(
            title("Edit", json!({"file_path": "/a/b/cleanup.rs"})),
            "Editing cleanup.rs"
        );
        assert_eq!(
            title("NotebookEdit", json!({"file_path": "/a/b/nb.ipynb"})),
            "Editing nb.ipynb"
        );
        assert_eq!(
            title("Grep", json!({"pattern": "TurnTiming"})),
            "Searching for `TurnTiming`"
        );
        assert_eq!(
            title("Glob", json!({"pattern": "**/*.rs"})),
            "Searching for `**/*.rs`"
        );
        assert_eq!(
            title(
                "WebFetch",
                json!({"url": "https://github.com/lacymorrow/juno"})
            ),
            "Fetching github.com/lacymorrow/juno"
        );
        assert_eq!(
            title("WebSearch", json!({"query": "tauri updater"})),
            "Searching the web for tauri updater"
        );
        assert_eq!(
            title("Task", json!({"description": "Audit the updater"})),
            "Audit the updater"
        );
        assert_eq!(title("Mystery", json!({})), "Using Mystery");
        assert_eq!(
            title("mcp__slack__post_message", json!({"text": "hi"})),
            "Using post message"
        );
        assert_eq!(
            title("capture_screenshot", json!({})),
            "Using capture screenshot"
        );
    }

    #[test]
    fn codex_slash_names_read_as_phrases() {
        let t = |name: &str, input: Value| describe_tool_call(name, &input).unwrap_or_default();
        assert_eq!(t("computer/left_click", json!({})), "Clicking");
        assert_eq!(
            t("computer/left_click", json!({"coordinate": [1, 2]})),
            "Clicking"
        );
        assert_eq!(
            t("computer/press_key()", json!({"text": "cmd+s"})),
            "Pressing cmd+s"
        );
        assert_eq!(t("computer/press_key()", json!({})), "Pressing a key");
        assert_eq!(t("computer/elements", json!({})), "Looking at the screen");
        assert_eq!(t("computer/type", json!({"text": "pw"})), "Typing");
        assert_eq!(t("computer/scroll", json!({})), "Scrolling down");
        // Fallbacks keep today's behaviour.
        assert_eq!(t("computer/", json!({})), "Using computer/");
        assert_eq!(t("other/thing", json!({})), "Using other/thing");
    }

    #[test]
    fn a_missing_argument_still_reads() {
        assert_eq!(title("Read", json!({})), "Using Read");
    }

    #[test]
    fn computer_rows_leave_the_title_empty_but_pending_text_still_reads() {
        let click = json!({"action": "left_click", "coordinate": [640, 60]});
        // Both names Juno's own tool arrives under: bare from the API
        // provider, prefixed through Juno's MCP server on the CLI path.
        assert_eq!(title("computer", click.clone()), "");
        assert_eq!(title("mcp__juno__computer", click.clone()), "");
        assert_eq!(
            describe_tool_call("mcp__juno__computer", &click).as_deref(),
            Some("Clicking")
        );
        assert_eq!(
            describe_tool_call("computer", &click).as_deref(),
            Some("Clicking")
        );
    }

    #[test]
    fn a_click_names_its_target_and_never_its_coordinates() {
        let t = |input: Value| describe_tool_call("computer", &input).unwrap_or_default();
        let named = |action: &str, name: &str| json!({"action": action, "coordinate": [640, 60], TARGET_NAME_KEY: name});
        assert_eq!(
            t(named("left_click", "Add to cart")),
            "Clicking Add to cart"
        );
        assert_eq!(t(named("double_click", "Notes")), "Double-clicking Notes");
        assert_eq!(t(named("right_click", "Trash")), "Right-clicking Trash");
        // A name with no letters in it is no name.
        assert_eq!(t(named("left_click", "  \n ")), "Clicking");
        // One line, and short enough for the bar.
        let long = t(named("left_click", &format!("Buy\nnow {}", "x".repeat(80))));
        assert!(long.starts_with("Clicking Buy now x"), "got {long}");
        assert!(
            long.chars().count() <= "Clicking ".len() + TARGET_MAX,
            "got {long}"
        );
        // No action that carries a point prints it.
        for action in [
            "mouse_move",
            "left_click",
            "right_click",
            "middle_click",
            "double_click",
            "triple_click",
            "left_mouse_down",
            "left_mouse_up",
        ] {
            let said = t(json!({"action": action, "coordinate": [640, 60]}));
            assert!(
                !said.contains("640") && !said.contains('('),
                "{action}: {said}"
            );
        }
        let drag = t(json!({
            "action": "left_click_drag",
            "start_coordinate": [10, 20],
            "end_coordinate": [30, 40]
        }));
        assert_eq!(drag, "Dragging");
    }

    /// A `computer` tool from any other MCP server is not Juno's, and the
    /// friendly name cannot tell them apart. Juno writes no richer row for it,
    /// so an empty title would show only the bare tool name (the renderer's
    /// fallback, `stepTitle` in `src/lib/stepActivity.ts`), and Juno's own action
    /// vocabulary would describe an action it is not running (LAC-10031).
    #[test]
    fn another_servers_computer_tool_is_titled_like_any_other_tool() {
        let click = json!({"action": "left_click", "coordinate": [640, 60]});
        assert_eq!(
            title("mcp__other__computer", click.clone()),
            "Using computer"
        );
        assert_eq!(
            describe_tool_call("mcp__other__computer", &click).as_deref(),
            Some("Using computer"),
            "its arguments are not Juno's to read"
        );
        assert!(!is_juno_computer_tool("mcp__other__computer"));
        assert!(is_juno_computer_tool("computer"));
        assert!(is_juno_computer_tool("mcp__juno__computer"));
    }

    #[test]
    fn bash_is_shown_but_middle_truncated_to_sixty() {
        let command = format!("cargo test {} --nocapture", "x".repeat(100));
        let got = title("Bash", json!({ "command": command }));
        // "Running " + two backticks + 60 chars of command.
        assert_eq!(got.chars().count(), "Running ``".chars().count() + 60);
        assert!(got.starts_with("Running `cargo test"));
        assert!(got.ends_with("--nocapture`"), "tail survives: {got}");
        assert!(got.contains('…'));
    }

    #[test]
    fn only_the_first_line_of_a_command_is_shown_and_it_cannot_close_the_code_span() {
        let got = title("Bash", json!({"command": "echo `whoami`\nls"}));
        assert_eq!(got, "Running `echo 'whoami'`");
    }

    #[test]
    fn file_names_keep_their_extension_when_shortened() {
        let long = format!("{}.rs", "a".repeat(80));
        let got = title("Read", json!({ "file_path": format!("/x/{long}") }));
        assert!(got.ends_with(".rs"), "got {got}");
        assert!(got.chars().count() <= "Reading ".chars().count() + 40);
    }

    #[test]
    fn redaction_typed_text_never_reaches_a_title() {
        // computer/type: the pending announcement says "Typing", never the text.
        let typed = json!({"action": "type", "text": "hunter2-password"});
        assert_eq!(
            describe_tool_call("mcp__juno__computer", &typed).as_deref(),
            Some("Typing")
        );
        assert!(!title("computer", typed).contains("hunter2"));
    }

    #[test]
    fn redaction_file_contents_and_edit_strings_never_reach_a_title() {
        let write = json!({"file_path": "/a/.env", "content": "API_KEY=sk-live-123"});
        assert!(!title("Write", write).contains("sk-live"));
        let edit = json!({
            "file_path": "/a/config.rs",
            "old_string": "token = \"abc\"",
            "new_string": "token = \"sk-live-456\""
        });
        let got = title("Edit", edit);
        assert_eq!(got, "Editing config.rs");
    }

    #[test]
    fn redaction_urls_lose_query_fragment_and_credentials() {
        let got = title(
            "WebFetch",
            json!({"url": "https://user:pw@example.com/path/a?token=sk-live-1#frag"}),
        );
        assert_eq!(got, "Fetching example.com/path/a");
        assert!(!got.contains("sk-live") && !got.contains("pw@"));
    }

    #[test]
    fn the_scrubber_is_built() {
        // A regex that fails to compile would fail closed (first word only),
        // which would pass the "secret is gone" assertions by accident. Pin
        // that it compiled.
        assert!(scrubber().is_some());
    }

    #[test]
    fn the_scrubber_table_every_row() {
        let cases = [
            ("FOO_TOKEN=abc123 cmd", "FOO_TOKEN=… cmd"),
            ("sudo env API_KEY=abc cmd", "sudo env API_KEY=… cmd"),
            ("sudo -E env A=1 B=\"x y\" cmd", "sudo -E env A=… B=… cmd"),
            ("A=1 B=\"x y\" cmd --flag", "A=… B=… cmd --flag"),
            ("cd /x && API_KEY=value make", "cd /x && API_KEY=… make"),
            ("export X=supersecret", "export X=…"),
            (
                "curl --header=Authorization:Basic abc https://x",
                "curl --header=Authorization:… https://x",
            ),
            (
                "curl --header 'X-Api-Key: hunter2' https://example.com",
                "curl --header 'X-Api-Key: …' https://example.com",
            ),
            (
                "git clone https://user:pass@host/x",
                "git clone https://…@host/x",
            ),
            ("tool --token abc", "tool --token …"),
            ("tool --token=abc", "tool --token=…"),
            ("tool --token \"a b\"", "tool --token …"),
            (
                "tool --password 'a b c' --verbose",
                "tool --password … --verbose",
            ),
            ("tool --api-key abc", "tool --api-key …"),
            ("tool --secret=abc", "tool --secret=…"),
            ("tool -u admin:pw https://x", "tool -u … https://x"),
            ("tool -u \"a b:pw\" https://x", "tool -u … https://x"),
            // Every segment gets the steps, not just the first.
            (
                "build && export TOKEN=abc && run",
                "build && export TOKEN=… && run",
            ),
            (
                "a; B_KEY=1 b | C_KEY=2 c || D=3 d",
                "a; B_KEY=… b | C_KEY=… c || D=… d",
            ),
            (
                "ok && sudo -E env A=1 run --db-password hunter2",
                "ok && sudo -E env A=… run --db-password …",
            ),
            // The splitter is quote-aware: a `;` or `|` inside a value does not
            // cut the header or password in two.
            (
                "curl -H \"X-Token: a;b|c&&d\" https://x",
                "curl -H \"X-Token: …\" https://x",
            ),
            (
                "tool --password 'a;b c|d' --verbose && next",
                "tool --password … --verbose && next",
            ),
            ("echo 'a;b' | cat", "echo 'a;b' | cat"),
            // Flags match by name substring: any of token, secret, passw, key,
            // auth, bearer; `--flag v` and `--flag=v`.
            ("tool --client-secret abc", "tool --client-secret …"),
            ("tool --access-token=abc", "tool --access-token=…"),
            ("tool --bearer abc", "tool --bearer …"),
            ("tool --user admin:pw --x", "tool --user … --x"),
            ("tool --user=admin:pw", "tool --user=…"),
            ("tool --user admin", "tool --user admin"),
            // The intended false positives (safe failures), pinned so they are a
            // decision and not an accident.
            ("tool --keyboard-layout us", "tool --keyboard-layout …"),
            ("git log --author bob", "git log --author …"),
            ("tool --monkey 3", "tool --monkey …"),
            // A switch with no value, or one followed by another flag, swallows nothing.
            ("tool --no-auth run", "tool --no-auth run"),
            ("tool --skip-key-check run", "tool --skip-key-check run"),
            ("tool --token --verbose", "tool --token --verbose"),
            ("tool --token", "tool --token"),
            // Short flags are not on the list.
            ("mkdir -p build && cp -p a b", "mkdir -p build && cp -p a b"),
            ("ssh -p 22 host", "ssh -p 22 host"),
            ("psql -p 5432 db", "psql -p 5432 db"),
            ("mysql -u root -p", "mysql -u root -p"),
            // `-p` is a password on these three, and nowhere else.
            ("mysql -u root -phunter2 db", "mysql -u root -p… db"),
            ("sudo mysqldump -phunter2 db", "sudo mysqldump -p… db"),
            ("sshpass -p hunter2 ssh host", "sshpass -p … ssh host"),
            ("sshpass -phunter2 ssh host", "sshpass -p… ssh host"),
            ("docker login -u me -p hunter2", "docker login -u me -p …"),
            ("docker run -p 80:80 img", "docker run -p 80:80 img"),
            ("sudo -u root mysql -phunter2", "sudo -u root mysql -p…"),
            (
                "echo pw | sudo -S mysql -phunter2",
                "echo pw | sudo -S mysql -p…",
            ),
            ("docker -H h login -p x", "docker -H h login -p …"),
            ("git push -u origin main", "git push -u origin main"),
            // First line only: a heredoc body never reaches a regex.
            ("cat <<EOF\nTOKEN=abc\nmore\nEOF", "cat <<EOF"),
            ("read -s PASSWORD\nhunter2", "read -s PASSWORD"),
        ];
        for (input, want) in cases {
            assert_eq!(scrub_command(input), want, "input: {input}");
        }
        // Fixtures that look like a credential are assembled at run time so no
        // literal in this file trips the secret scanner.
        let header = format!(
            "curl -H \"{}: Bearer placeholder\" https://x",
            "Authorization"
        );
        assert_eq!(
            scrub_command(&header),
            "curl -H \"Authorization: …\" https://x"
        );
        let basic = format!(
            "curl -H '{}: Basic cGxhY2Vob2xkZXI=' https://x",
            "Authorization"
        );
        assert_eq!(
            scrub_command(&basic),
            "curl -H 'Authorization: …' https://x"
        );
        for (prefix, tail) in [
            ("ghp_", "abcdefghijklmnop1234"),
            ("sk-", "abcdefghijklmnop"),
            ("AKIA", "ABCDEFGHIJKLMNOP"),
        ] {
            let token = format!("{prefix}{tail}");
            assert_eq!(scrub_command(&format!("echo {token}")), "echo …");
            assert_eq!(scrub_command(&token), "…");
        }
    }

    #[test]
    fn the_scrubber_leaves_ordinary_commands_alone() {
        for command in [
            "git status",
            "cargo test cleanup -- --nocapture",
            "ls -h /tmp",
            "grep -H needle file.txt",
            "task-list --disk-usage",
            "echo $((1<<3))",
            "make CC=gcc",
        ] {
            assert_eq!(scrub_command(command), command);
        }
    }

    #[test]
    fn failing_closed_shows_the_first_word_only() {
        assert_eq!(first_word("cargo test --lib"), "cargo");
        assert_eq!(first_word("/usr/bin/git status"), "git");
        // An assignment, a url or a user@host is not safe to show as "the command".
        assert_eq!(first_word("FOO_TOKEN=abc123 cmd"), "command");
        assert_eq!(first_word("https://u:p@h/x"), "command");
        assert_eq!(first_word(""), "command");
    }

    #[test]
    fn a_line_that_does_not_parse_shows_the_first_word_only() {
        // An open quote is a parse failure, not a command to guess at.
        assert_eq!(scrub_command("echo \"unterminated TOKEN=abc"), "echo");
        assert_eq!(scrub_command("echo trailing\\"), "echo");
        let title = title("Bash", json!({"command": "FOO=\"open KEY=abc"}));
        assert_eq!(title, "Running `command`");
    }

    #[test]
    fn truncation_runs_after_redaction_and_never_splits_the_marker_or_a_secret() {
        // The secret straddles the 60-character cut. Redaction first means the
        // cut sees `…`, a single character, so it can neither split the marker
        // nor leave half a secret.
        for pad in 30..60 {
            let secret = "s".repeat(24);
            let command = format!("{} --token {secret}", "x".repeat(pad));
            let got = title("Bash", json!({ "command": command }));
            assert!(!got.contains("sssss"), "pad {pad}: {got}");
            let shown = got
                .trim_start_matches("Running `")
                .trim_end_matches('`')
                .chars()
                .count();
            assert!(shown <= BASH_MAX, "pad {pad}: {shown} chars: {got}");
        }
        // Counted in characters, not bytes.
        let wide = format!("echo {}", "世".repeat(80));
        let got = title("Bash", json!({ "command": wide }));
        assert!(got.chars().count() <= "Running ``".chars().count() + BASH_MAX);
    }

    #[test]
    fn a_secret_never_survives_into_a_bash_title_even_when_truncation_would_cut_it() {
        let secret = format!("{}{}", "sk-", "live0123456789abcdef");
        let command = format!("{} --token {secret}", "x".repeat(70));
        let got = title("Bash", json!({ "command": command }));
        assert!(!got.contains("live0123"), "{got}");
        let got = title(
            "Bash",
            json!({"command": "FOO_TOKEN=abc123 tool -u me:pw https://u:p@h/x"}),
        );
        assert!(
            !got.contains("abc123") && !got.contains("me:pw") && !got.contains("u:p"),
            "{got}"
        );
    }

    #[test]
    fn other_arguments_lose_token_shapes_too() {
        let key = format!("{}{}", "sk-", "abcdefghijklmnop");
        let got = title(
            "WebSearch",
            json!({"query": format!("why does {key} fail")}),
        );
        assert!(!got.contains("abcdefghijkl"), "{got}");
        let gh = format!("{}{}", "ghp_", "abcdefghijklmnop1234");
        let got = title("Grep", json!({ "pattern": gh }));
        assert!(!got.contains("ghp_"), "{got}");
    }

    #[test]
    fn long_text_is_truncated_by_characters_not_bytes() {
        let long = "🌍".repeat(50);
        let shortened = truncate_for_display(&long, 10);
        assert_eq!(shortened.chars().count(), 10);
        assert!(shortened.ends_with("..."));
        // Middle truncation on multi-byte text must not panic either.
        assert_eq!(middle_truncate(&long, 10).chars().count(), 10);
    }
}
