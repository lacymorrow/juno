# Starters that grow with you (#817)

Empty state after #817: three starters per new conversation, easier first.

| File | State |
|------|-------|
| `starters-empty-state-first-run.png` | 0-4 conversations. Two First and one Regular. |
| `starters-empty-state-second-conversation.png` | The next new conversation, same level, different mix. |
| `starters-empty-state-seasoned.png` | 20+ conversations. Multi-app errands only. |
| `starters-empty-state-bar-360.png` | Seasoned row in the 360px bar pane. |
| `starters-empty-state-seasoned-dark.png` | Installed app, 20+ conversations, bar chat pane. |
| `starters-empty-state-seasoned-reshuffled.png` | Same pane reopened: a different Seasoned mix. |

## How these were captured

The real `ExamplePrompts` component inside the real `ConversationEmptyState`,
rendered at the shipped source for `v0.8.218`, with the Tauri bridge stubbed so
`get_starters` returns the exact rows the shipped Rust `pick()` produced for
that level. Chip text, order and styling are the product's; only the IPC call
is stood in for. Capturing from the installed app instead would mean launching
Juno on the owner's Mac, which speaks a greeting aloud and takes a global
hotkey, so it stays the owner's action to take.

## Installed-app captures (2026-12-07)

`starters-empty-state-seasoned-dark.png` and `starters-empty-state-seasoned-reshuffled.png`
are from the installed release build, Juno 0.8.341, on graphite (the recording
Mac), window only, per `docs/media/CAPTURE.md`. The profile there has 20+
conversations, so only the Seasoned level is shown. The pane is dark in both
appearances, so there is no separate light still. The four harness renders
above remain the only picture of the First and Regular levels.
