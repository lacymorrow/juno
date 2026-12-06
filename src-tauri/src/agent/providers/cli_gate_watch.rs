//! Tripwire for the Claude CLI permission pin (LAC-8393).
//!
//! `cli_approval::PERMISSION_PIN` keeps the person's own `~/.claude` settings
//! from switching "Ask me first" off. It is a mitigation against a moving
//! target, and when it stops working it stops working silently: no error, no
//! card, files change with nobody asked. CI cannot see that, because CI never
//! runs `claude`. The one place that can is here, at runtime: the CLI reports
//! which tools ran, and `handle_approve` knows which ones it was asked about.
//!
//! **The signal is "a gated tool ran and was not asked about", never "no
//! approve call happened".** A turn that only reads files raises no approve
//! call either, and tripping on that would fire on the most common turn there
//! is. It is also not a settings read-back: the `ask` list is what closes the
//! hook bypass, and a check that only watched `defaultMode` would miss it.
//!
//! State is process-global and last-spawn-wins, like the other per-turn reads
//! in the CLI provider: two conversations answering at once share one count.
//! The error that costs is a missed alarm, never a false one, because an
//! approve from a sibling can only raise the count a gated tool is held to.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};

use tracing::error;

/// The tools the pin's `ask` list names, as the CLI reports them in a
/// `tool_use` block. A test ties this to the pin so the two cannot drift.
pub const GATED_TOOLS: [&str; 4] = ["Write", "Edit", "NotebookEdit", "Bash"];

/// Armed for the turn in flight: the person chose "Ask me first".
static ARMED: AtomicBool = AtomicBool::new(false);

/// `approve` calls this turn, by tool name.
static ASKED: LazyLock<Mutex<HashMap<String, u32>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Start a turn. Clears last turn's approvals so they cannot cover this one.
pub fn arm(ask_first: bool) {
    if let Ok(mut asked) = ASKED.lock() {
        asked.clear();
    }
    ARMED.store(ask_first, Ordering::SeqCst);
}

/// `handle_approve` was consulted about this tool. Counted before any gate
/// reads it, so a background refusal still counts as the gate holding.
pub fn note_asked(tool_name: &str) {
    if let Ok(mut asked) = ASKED.lock() {
        *asked.entry(tool_name.to_string()).or_insert(0) += 1;
    }
}

/// Per-turn record of gated tool calls. Lives inside `PendingTools`, which
/// both the one-shot and the persistent reader already carry.
#[derive(Default)]
pub struct GateWatch {
    /// Gated calls announced and not yet answered: `tool_use_id` -> name.
    announced: HashMap<String, String>,
    /// Gated calls that finished cleanly this turn, by name.
    ran: HashMap<String, u32>,
    /// One alarm per turn is enough; a second line says nothing new.
    reported: bool,
}

impl GateWatch {
    /// A `tool_use` block opened. Only the gated four are remembered.
    pub fn tool_started(&mut self, tool_use_id: &str, name: &str) {
        if GATED_TOOLS.contains(&name) {
            self.announced
                .insert(tool_use_id.to_string(), name.to_string());
        }
    }

    /// A `tool_result` arrived. `Some(name)` means that gated tool ran with
    /// no approve call behind it, once per turn.
    pub fn tool_finished(&mut self, tool_use_id: &str, is_error: bool) -> Option<String> {
        let armed = ARMED.load(Ordering::SeqCst);
        let asked = ASKED.lock().map(|a| a.clone()).unwrap_or_default();
        self.finish_against(tool_use_id, is_error, armed, &asked)
    }

    /// [`Self::tool_finished`] with its two reads passed in, so every branch
    /// is pinned without touching the process-global state.
    fn finish_against(
        &mut self,
        tool_use_id: &str,
        is_error: bool,
        armed: bool,
        asked: &HashMap<String, u32>,
    ) -> Option<String> {
        let name = self.announced.remove(tool_use_id)?;
        // An error result is a tool that did not run: the CLI's own rule
        // refused it, or Juno denied it (which went through approve anyway).
        if is_error {
            return None;
        }
        let ran = self.ran.entry(name.clone()).or_insert(0);
        *ran += 1;
        if !armed || self.reported {
            return None;
        }
        if asked.get(&name).copied().unwrap_or(0) >= *ran {
            return None;
        }
        self.reported = true;
        Some(name)
    }
}

/// What the person reads in the chat, in their terms and not this module's.
/// The same shape as `unscreened_spawn_refusal`: what Juno could not do, and
/// what to do about it.
pub fn notice() -> &'static str {
    "Juno could not keep its promise to ask before changing anything: a change \
     went through without a question. Restarting Juno may fix it. If it keeps \
     happening, update or reinstall Claude Code, or turn on a different \
     provider in Settings until it does."
}

/// The loud log line, naming the cause.
pub fn log_tripped(tool: &str) {
    error!(
        "[CliGateWatch] `{tool}` ran under Ask me first with no approve call for it. \
         The permission pin (measured on claude {}) is not being honoured by the \
         installed claude; check `claude --version` against it.",
        super::cli_approval::PIN_MEASURED_ON_CLAUDE
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(pairs: &[(&str, u32)]) -> HashMap<String, u32> {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    fn run_one(
        tool: &str,
        is_error: bool,
        armed: bool,
        asked: &HashMap<String, u32>,
    ) -> Option<String> {
        let mut watch = GateWatch::default();
        watch.tool_started("t1", tool);
        watch.finish_against("t1", is_error, armed, asked)
    }

    #[test]
    fn a_write_with_no_approve_trips() {
        assert_eq!(
            run_one("Write", false, true, &asked(&[])),
            Some("Write".to_string())
        );
    }

    #[test]
    fn an_approved_write_is_silent() {
        assert_eq!(run_one("Write", false, true, &asked(&[("Write", 1)])), None);
    }

    /// The trap the ticket names: a turn that reads and runs nothing gated.
    #[test]
    fn a_read_only_turn_is_silent() {
        assert_eq!(run_one("Read", false, true, &asked(&[])), None);
        assert_eq!(run_one("Grep", false, true, &asked(&[])), None);
    }

    #[test]
    fn every_other_mode_is_silent() {
        assert_eq!(run_one("Bash", false, false, &asked(&[])), None);
    }

    #[test]
    fn a_tool_that_errored_did_not_run() {
        assert_eq!(run_one("Bash", true, true, &asked(&[])), None);
    }

    /// An approve for a different tool does not cover this one.
    #[test]
    fn an_approve_is_per_tool_name() {
        assert_eq!(
            run_one("Bash", false, true, &asked(&[("Write", 3)])),
            Some("Bash".to_string())
        );
    }

    /// Two writes, one approve: the second ran unasked.
    #[test]
    fn approvals_are_counted_not_just_seen() {
        let mut watch = GateWatch::default();
        let one = asked(&[("Write", 1)]);
        watch.tool_started("a", "Write");
        assert_eq!(watch.finish_against("a", false, true, &one), None);
        watch.tool_started("b", "Write");
        assert_eq!(
            watch.finish_against("b", false, true, &one),
            Some("Write".to_string())
        );
    }

    #[test]
    fn it_reports_once_per_turn() {
        let mut watch = GateWatch::default();
        watch.tool_started("a", "Write");
        watch.tool_started("b", "Edit");
        assert!(watch
            .finish_against("a", false, true, &asked(&[]))
            .is_some());
        assert_eq!(watch.finish_against("b", false, true, &asked(&[])), None);
    }

    #[test]
    fn a_result_for_an_unannounced_id_is_ignored() {
        let mut watch = GateWatch::default();
        assert_eq!(
            watch.finish_against("ghost", false, true, &asked(&[])),
            None
        );
    }

    /// The globals: arming clears the last turn's approvals, and disarming
    /// silences. One test, because they share process state.
    #[test]
    fn arming_clears_the_last_turns_approvals() {
        arm(true);
        note_asked("Write");
        arm(true);
        let mut watch = GateWatch::default();
        watch.tool_started("a", "Write");
        assert_eq!(watch.tool_finished("a", false), Some("Write".to_string()));

        arm(false);
        watch.tool_started("b", "Bash");
        assert_eq!(watch.tool_finished("b", false), None);
    }

    /// The gated four are exactly the pin's `ask` list, so a tool added to one
    /// and not the other fails here.
    #[test]
    fn gated_tools_match_the_pin() {
        let pin: serde_json::Value =
            serde_json::from_str(super::super::cli_approval::pin_json()).expect("the pin is JSON");
        let ask: Vec<&str> = pin["permissions"]["ask"]
            .as_array()
            .expect("the pin has an ask list")
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert_eq!(ask, GATED_TOOLS);
    }

    // ---- One constructor: `claude_command` is the only spawn site. --------

    /// The non-test text of a source file, with comments gone.
    ///
    /// Shaped like the `handle_approve` window scan in `cli_approval.rs`, with
    /// the same two lessons. A line is cut at `//` only when nothing quoted
    /// precedes it, because a `//` in a URL string would otherwise truncate
    /// real code, and truncation makes a scan blind rather than noisy. And a
    /// `#[cfg(test)]` module is skipped by its closing brace in column 0
    /// (rustfmt guarantees it), never by "everything after the first
    /// `#[cfg(test)]`", which a stray attribute above shipping code would
    /// turn into a scan of nothing. Any other column-0 `#[cfg(test)]` is
    /// refused loudly instead of guessed at.
    fn shipping_source(source: &str) -> String {
        let mut out = Vec::new();
        let mut lines = source.lines();
        while let Some(line) = lines.next() {
            if line == "#[cfg(test)]" {
                let next = lines.next().unwrap_or_default();
                let is_block = ["mod ", "pub mod ", "fn ", "pub fn ", "pub(super) fn "]
                    .iter()
                    .any(|p| next.starts_with(p));
                // A one-line item (a `static`, or `fn f() {}`) ends on its line.
                let is_one_liner =
                    next.ends_with(';') || (next.contains('{') && next.ends_with('}'));
                assert!(
                    is_block || is_one_liner,
                    "a column-0 #[cfg(test)] must guard a module, fn or one-line item, \
                     saw `{next}`: teach this scan the new shape rather than let it guess"
                );
                if is_block && !is_one_liner {
                    for inner in lines.by_ref() {
                        if inner == "}" {
                            break;
                        }
                    }
                }
                continue;
            }
            out.push(match line.split_once("//") {
                Some((before, _)) if !before.contains('"') => before,
                _ => line,
            });
        }
        out.join("\n")
    }

    /// Every `Command::new(` in the shipping text of each file.
    fn spawn_sites<'a>(files: &[(&'a str, &str)]) -> Vec<&'a str> {
        let mut sites = Vec::new();
        for (name, source) in files {
            for _ in shipping_source(source).matches("Command::new(") {
                sites.push(*name);
            }
        }
        sites
    }

    fn provider_files() -> [(&'static str, &'static str); 3] {
        [
            ("claude_cli.rs", include_str!("claude_cli.rs")),
            (
                "claude_cli_session.rs",
                include_str!("claude_cli_session.rs"),
            ),
            ("cli_approval.rs", include_str!("cli_approval.rs")),
        ]
    }

    #[test]
    fn claude_command_is_the_only_spawn_site() {
        let sites = spawn_sites(&provider_files());
        assert_eq!(
            sites,
            ["claude_cli.rs"],
            "a second spawn site skips claude_command and loses the cwd and \
             PATH it sets, silently: route it through claude_command"
        );

        // Positive control: the one site is inside `claude_command`, and the
        // scan can still see it. A rename fails here instead of passing over
        // a window that is not there.
        let source = shipping_source(include_str!("claude_cli.rs"));
        let body = source
            .split_once("fn claude_command(")
            .expect("claude_command is declared in claude_cli.rs")
            .1;
        let end = body
            .find("\n}\n")
            .expect("claude_command has a closing brace");
        assert!(
            body[..end].contains("Command::new("),
            "the spawn site must be the one inside claude_command"
        );
    }

    #[test]
    fn the_scan_still_reads_each_file() {
        // A scan that shrank to nothing would report zero sites for a second
        // spawner. Each file must still hand back most of its text.
        for (name, source) in provider_files() {
            let kept = shipping_source(source).len();
            assert!(
                kept * 10 > source.len(),
                "{name}: the scan kept {kept} of {} bytes",
                source.len()
            );
        }
    }

    // One mutant per assert.

    #[test]
    fn a_second_spawn_site_is_found() {
        let mut files = provider_files().to_vec();
        files.push((
            "mutant.rs",
            "fn sneaky() {\n    let _ = tokio::process::Command::new(\"claude\");\n}\n",
        ));
        assert_eq!(spawn_sites(&files), ["claude_cli.rs", "mutant.rs"]);
    }

    #[test]
    fn a_spawn_in_a_comment_is_not_a_site() {
        let files = [("c.rs", "// Command::new(\"claude\") is banned\nfn f() {}\n")];
        assert!(spawn_sites(&files).is_empty());
    }

    #[test]
    fn a_spawn_after_a_url_string_is_still_seen() {
        let files = [(
            "u.rs",
            "fn f() { let u = \"https://x\"; tokio::process::Command::new(u); }\n",
        )];
        assert_eq!(spawn_sites(&files), ["u.rs"]);
    }

    #[test]
    fn a_test_module_spawn_is_not_a_site() {
        let files = [(
            "t.rs",
            "fn f() {}\n#[cfg(test)]\nmod tests {\n    fn t() { Command::new(\"true\"); }\n}\nfn g() {}\n",
        )];
        assert!(spawn_sites(&files).is_empty());
    }

    /// The blindness the ticket warns about: a `#[cfg(test)]` hides the one
    /// item it guards and nothing after it, so shipping code below it (or a
    /// stray attribute in the middle of the file) is still scanned.
    #[test]
    fn a_cfg_test_item_hides_only_itself() {
        let one_line = [(
            "s.rs",
            "#[cfg(test)]\nfn helper() {}\nfn ships() { Command::new(\"claude\"); }\n",
        )];
        assert_eq!(spawn_sites(&one_line), ["s.rs"]);
        let block = [(
            "b.rs",
            "#[cfg(test)]\nfn helper() {\n    Command::new(\"true\");\n}\nfn ships() { Command::new(\"claude\"); }\n",
        )];
        assert_eq!(spawn_sites(&block), ["b.rs"]);
    }

    /// A shape the scan does not know is refused, not guessed at.
    #[test]
    #[should_panic(expected = "teach this scan the new shape")]
    fn an_unknown_cfg_test_shape_fails_loudly() {
        let files = [("x.rs", "#[cfg(test)]\nimpl Foo {\n}\n")];
        let _ = spawn_sites(&files);
    }

    /// Code after a test module is still scanned.
    #[test]
    fn code_after_a_test_module_is_still_scanned() {
        let files = [(
            "a.rs",
            "#[cfg(test)]\nmod tests {\n}\nfn ships() { Command::new(\"claude\"); }\n",
        )];
        assert_eq!(spawn_sites(&files), ["a.rs"]);
    }
}
