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

use serde_json::Value;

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

    fn field<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
        input.get(key).and_then(|v| v.as_str())
    }

    let described = match label {
        "Bash" => field(input, "command")
            .map(|command| format!("Running {}", code_span(&middle_truncate(command, BASH_MAX)))),
        "Read" => field(input, "file_path").map(|path| format!("Reading {}", file_label(path))),
        "Write" => field(input, "file_path").map(|path| format!("Writing {}", file_label(path))),
        "Edit" | "NotebookEdit" => {
            field(input, "file_path").map(|path| format!("Editing {}", file_label(path)))
        }
        "Glob" | "Grep" => field(input, "pattern").map(|pattern| {
            format!(
                "Searching for {}",
                code_span(&middle_truncate(pattern, SHORT_MAX))
            )
        }),
        "WebFetch" => field(input, "url").map(|url| format!("Fetching {}", url_label(url))),
        "WebSearch" => field(input, "query").map(|query| {
            format!(
                "Searching the web for {}",
                middle_truncate(query, SHORT_MAX)
            )
        }),
        "Task" => field(input, "description").map(|what| middle_truncate(what, LONG_MAX)),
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
    fn long_text_is_truncated_by_characters_not_bytes() {
        let long = "🌍".repeat(50);
        let shortened = truncate_for_display(&long, 10);
        assert_eq!(shortened.chars().count(), 10);
        assert!(shortened.ends_with("..."));
        // Middle truncation on multi-byte text must not panic either.
        assert_eq!(middle_truncate(&long, 10).chars().count(), 10);
    }
}
