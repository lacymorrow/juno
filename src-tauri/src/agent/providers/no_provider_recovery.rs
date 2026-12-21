//! # The chat when Juno has no AI to talk to (LAC-7687)
//!
//! `default_selection` puts someone on a signed-in CLI without asking, and
//! walks that back when the CLI signs out or is uninstalled. The person lands
//! on the ordinary default with no key, and the next message used to answer
//! with a sentence naming a Settings switch and a pane, with nothing to press.
//!
//! This is the reply that replaces it: one plain line and one primary button.
//! The button opens Settings on Providers with Advanced switched on, because
//! the Providers pane sits behind that switch.
//!
//! Three situations, two lines:
//!
//! - **A CLI is installed but signed out**: the line names it and says to sign
//!   in again. Juno does not switch back by itself when they do; the next
//!   launch's default pick does, and Providers is where they choose now.
//! - **No CLI found**: whether it was uninstalled after Juno picked it or was
//!   never there (setup finished with "Set up later"), the Mac looks the same
//!   from here, so the line is the same: install one, or add a key.
//!
//! Nothing here records which CLI Juno had picked. What is true now is what
//! the person can act on, and a stored guess could name a tool that is gone.

use crate::agent::local_intents::Reply;

use super::cli_setup::CliTool;
use super::{claude_cli, codex_cli};

/// The plain line for the reply. `signed_out` is an installed CLI that has no
/// login, if there is one.
pub fn line(signed_out: Option<CliTool>) -> String {
    match signed_out {
        Some(tool) => format!(
            "You're signed out of {}, so I have no AI to talk to. Sign in to {} again, or add a key under Providers.",
            tool.name(),
            tool.name()
        ),
        None => "I have no AI to talk to yet. Install Claude or Codex and sign in, or add a key under Providers."
            .to_string(),
    }
}

/// The reply: the line, and the one button.
pub fn reply(signed_out: Option<CliTool>) -> Reply {
    let line = line(signed_out);
    Reply::card(
        format!("{line}\n\n<ProviderRecoveryButton label=\"Open Providers\" primary />"),
        line,
    )
}

/// The first installed CLI that has no login, Claude before Codex (the order
/// `default_selection` prefers them in).
pub fn pick_signed_out(claude: (bool, bool), codex: (bool, bool)) -> Option<CliTool> {
    let (claude_installed, claude_signed_in) = claude;
    let (codex_installed, codex_signed_in) = codex;
    if claude_installed && !claude_signed_in {
        return Some(CliTool::Claude);
    }
    if codex_installed && !codex_signed_in {
        return Some(CliTool::Codex);
    }
    None
}

/// Read the machine and build the reply. Asks the CLIs only when their binary
/// exists, the same economy `startup_default::apply` has.
pub async fn current_reply() -> Reply {
    let claude = if claude_cli::is_claude_cli_available() {
        let status = claude_cli::cli_status().await;
        (status.installed, status.is_signed_in())
    } else {
        (false, false)
    };
    let codex = if codex_cli::is_codex_cli_available() {
        let status = codex_cli::cli_status().await;
        (status.installed, status.is_signed_in())
    } else {
        (false, false)
    };
    reply(pick_signed_out(claude, codex))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signed_out_cli_is_named_and_the_card_has_one_primary_button() {
        let r = reply(Some(CliTool::Claude));
        assert!(r.display.contains("signed out of Claude"));
        assert_eq!(r.display.matches("<ProviderRecoveryButton").count(), 1);
        assert!(r.display.contains("primary"));
        assert!(!r.spoken.contains('<'), "the spoken line carries no markup");
    }

    #[test]
    fn nothing_found_reads_the_same_for_uninstalled_and_never_set_up() {
        let r = reply(None);
        assert!(r.display.contains("no AI to talk to yet"));
        assert_eq!(r.display.matches("<ProviderRecoveryButton").count(), 1);
    }

    #[test]
    fn claude_signed_out_wins_over_codex_signed_out() {
        assert_eq!(
            pick_signed_out((true, false), (true, false)),
            Some(CliTool::Claude)
        );
        assert_eq!(
            pick_signed_out((false, false), (true, false)),
            Some(CliTool::Codex)
        );
    }

    #[test]
    fn an_uninstalled_or_signed_in_cli_is_not_called_signed_out() {
        assert_eq!(pick_signed_out((false, false), (false, false)), None);
        assert_eq!(pick_signed_out((true, true), (false, false)), None);
    }

    #[test]
    fn no_copy_uses_an_em_dash_or_the_word_api() {
        for r in [reply(Some(CliTool::Codex)), reply(None)] {
            assert!(!r.display.contains('\u{2014}'));
            assert!(!r.display.to_lowercase().contains("api"));
        }
    }
}
