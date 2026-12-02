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

/// What shows when the scrubber could not be built. Fails closed: a command
/// that cannot be scrubbed is not shown.
const UNSCRUBBABLE: &str = "a command";

struct Scrubber {
    /// `FOO=bar` assignments leading a command segment, with `export`/`env`.
    assignments: Regex,
    assignment_value: Regex,
    header_flag: Regex,
    auth_header: Regex,
    userinfo: Regex,
    secret_flag: Regex,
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
            Some(Scrubber {
                assignments: build(
                    r#"(?m)(^|[;&|(]\s*)((?:(?:export|env)\s+)?(?:[A-Za-z_][A-Za-z0-9_]*=(?:"[^"]*"|'[^']*'|[^\s;&|]*)\s*)+)"#,
                )?,
                assignment_value: build(
                    r#"([A-Za-z_][A-Za-z0-9_]*)=(?:"[^"]*"|'[^']*'|[^\s;&|]*)"#,
                )?,
                header_flag: build(r#"(-H|--[Hh]eader)(\s+|=)(?:"([^"]*)"|'([^']*)'|(\S+))"#)?,
                auth_header: build(
                    r"(?i)\b(proxy-authorization|authorization|x-api-key|set-cookie|cookie):[ \t]*[^\r\n\x22']*",
                )?,
                userinfo: build(r#"([A-Za-z][A-Za-z0-9+.-]*://)[^/\s@"']+@"#)?,
                secret_flag: build(
                    r#"(^|\s)(--(?:token|password|passwd|secret|api-key|apikey|access-token|auth-token|client-secret)|-p)(\s+|=)(?:"[^"]*"|'[^']*'|[^\s;&|]+)"#,
                )?,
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

/// Replace anything shaped like a credential. The same shapes `frontend_log`'s
/// page-side scrubber knows (`src/lib/forwardLogs.ts`), plus AWS key ids.
pub fn scrub_tokens(text: &str) -> String {
    let Some(scrubber) = scrubber() else {
        return UNSCRUBBABLE.to_string();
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

/// A shell command made safe to show, **before** it is truncated (cutting first
/// could leave half a token that no pattern matches). Order, from the spec
/// (docs/plans/chat-activity.md): a multi-line heredoc or `read -s` is cut to
/// its first line, then `KEY=value` prefixes, header values, URL userinfo,
/// secret-flag values, and bare token shapes. The full command stays in
/// `tool_args` behind the row disclosure and is never logged.
pub fn scrub_command(command: &str) -> String {
    let Some(scrubber) = scrubber() else {
        return UNSCRUBBABLE.to_string();
    };

    let first_line = command.lines().next().unwrap_or("");
    let trimmed = command.trim_start();
    let cut = (command.contains("<<") && command.contains('\n'))
        || trimmed.starts_with("export ")
        || trimmed.starts_with("read -s")
        || trimmed.starts_with("read -rs");
    let mut out = if cut { first_line } else { command }.to_string();
    // A heredoc's first line can still carry the opener's text; the body is gone.
    if cut {
        if let Some((head, _)) = out.split_once("<<") {
            out = format!("{}<<", head.trim_end());
        }
    }

    out = scrubber
        .assignments
        .replace_all(&out, |caps: &Captures| {
            let values = scrubber
                .assignment_value
                .replace_all(&caps[2], "${1}=…")
                .into_owned();
            format!("{}{}", &caps[1], values)
        })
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
            // No colon, no header (`ls -h /tmp`, `grep -H x`): leave it.
            let Some((name, _)) = header.split_once(':') else {
                return caps[0].to_string();
            };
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
    out = scrubber
        .auth_header
        .replace_all(&out, "${1}: …")
        .into_owned();
    out = scrubber.userinfo.replace_all(&out, "${1}…@").into_owned();
    out = scrubber
        .secret_flag
        .replace_all(&out, "${1}${2}${3}…")
        .into_owned();
    scrub_tokens(&out)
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

    if label == "computer" {
        return describe_computer_action(input);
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

/// The final title for a durable `tool_call_request` row. Empty for `computer`
/// on this pass: its AX title still comes from the frontend, because the `ax_*`
/// fields sit on the row it writes itself.
pub fn step_title(tool_name: &str, input: &Value) -> String {
    if friendly_tool_name(tool_name) == "computer" {
        return String::new();
    }
    describe_tool_call(tool_name, input).unwrap_or_default()
}

/// Say what Juno's own desktop tool is about to do. Action names match the
/// vocabulary in `agent::tools::anthropic_computer_use`.
fn describe_computer_action(input: &Value) -> Option<String> {
    let action = input.get("action").and_then(|v| v.as_str())?;

    let point = |key: &str| -> Option<String> {
        let coordinate = input.get(key)?.as_array()?;
        let x = coordinate.first()?.as_f64()?;
        let y = coordinate.get(1)?.as_f64()?;
        Some(format!("({}, {})", x.round() as i64, y.round() as i64))
    };
    let at = point("coordinate");
    // "Clicking (640, 60)" once the point has arrived, plain "Clicking"
    // until then.
    let with_point = |verb: &str| match &at {
        Some(place) => format!("{} {}", verb, place),
        None => verb.to_string(),
    };
    let text = input.get("text").and_then(|v| v.as_str());

    let described = match action {
        "screenshot" => "Taking a screenshot".to_string(),
        "cursor_position" => "Finding the cursor".to_string(),
        "mouse_move" => with_point("Moving to"),
        "left_click" => with_point("Clicking"),
        "right_click" => with_point("Right-clicking"),
        "middle_click" => with_point("Middle-clicking"),
        "double_click" => with_point("Double-clicking"),
        "triple_click" => with_point("Triple-clicking"),
        "left_mouse_down" => with_point("Pressing the mouse at"),
        "left_mouse_up" => with_point("Releasing the mouse at"),
        "left_click_drag" => {
            let from = point("start_coordinate").or_else(|| point("coordinate"));
            match (from, point("end_coordinate")) {
                (Some(start), Some(end)) => format!("Dragging {} to {}", start, end),
                _ => with_point("Dragging to"),
            }
        }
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
    fn a_missing_argument_still_reads() {
        assert_eq!(title("Read", json!({})), "Using Read");
    }

    #[test]
    fn computer_rows_leave_the_title_empty_but_pending_text_still_reads() {
        let click = json!({"action": "left_click", "coordinate": [640, 60]});
        assert_eq!(title("mcp__juno__computer", click.clone()), "");
        assert_eq!(
            describe_tool_call("mcp__juno__computer", &click).as_deref(),
            Some("Clicking (640, 60)")
        );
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
    fn a_multi_line_command_is_one_line_and_cannot_close_the_code_span() {
        let got = title("Bash", json!({"command": "echo `whoami`\nls"}));
        assert_eq!(got, "Running `echo 'whoami' ls`");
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
        // A regex that fails to compile would fail closed ("a command"), which
        // would pass every other test by accident. Pin that it compiled.
        assert!(scrubber().is_some());
    }

    #[test]
    fn the_scrubber_table_every_row() {
        let cases = [
            ("FOO_TOKEN=abc123 cmd", "FOO_TOKEN=… cmd"),
            ("A=1 B=\"x y\" cmd --flag", "A=… B=… cmd --flag"),
            ("cd /x && API_KEY=value make", "cd /x && API_KEY=… make"),
            (
                "curl --header 'X-Api-Key: hunter2' https://example.com",
                "curl --header 'X-Api-Key: …' https://example.com",
            ),
            (
                "git clone https://user:pass@host/x",
                "git clone https://…@host/x",
            ),
            ("tool --token abc", "tool --token …"),
            ("tool --password=abc", "tool --password=…"),
            ("tool --api-key abc", "tool --api-key …"),
            ("mysql -p hunter2 db", "mysql -p … db"),
            (
                "echo Authorization: Basic dXNlcjpwdw==",
                "echo Authorization: …",
            ),
            ("export X=supersecret", "export X=…"),
            ("read -s PASSWORD", "read -s PASSWORD"),
            ("cat > f <<'EOF'\nTOKEN=abc\nmore\nEOF", "cat > f <<"),
        ];
        for (input, want) in cases {
            assert_eq!(scrub_command(input), want, "input: {input}");
        }
        let header = format!("curl -H \"{}: Bearer placeholder\"", "Authorization");
        assert_eq!(scrub_command(&header), "curl -H \"Authorization: …\"");
        // Token-shaped fixtures are assembled at run time so no literal in
        // this file looks like a credential to the secret scanner.
        for (prefix, tail) in [
            ("ghp_", "abcdefghijklmnop1234"),
            ("sk-", "abcdefghijklmnop"),
            ("AKIA", "ABCDEFGHIJKLMNOP"),
        ] {
            let token = format!("{prefix}{tail}");
            assert_eq!(scrub_command(&format!("echo {token}")), "echo …");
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
        ] {
            assert_eq!(scrub_command(command), command);
        }
    }

    #[test]
    fn a_secret_never_survives_into_a_bash_title_even_when_truncation_would_cut_it() {
        let secret = format!("{}{}", "sk-", "live0123456789abcdef");
        let command = format!("{} --token {secret}", "x".repeat(70));
        let got = title("Bash", json!({ "command": command }));
        assert!(!got.contains("live0123"), "{got}");
        let got = title(
            "Bash",
            json!({"command": "FOO_TOKEN=abc123 curl -H 'Authorization: Bearer zzz' https://u:p@h/x"}),
        );
        assert!(
            !got.contains("abc123") && !got.contains("zzz") && !got.contains("u:p"),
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
