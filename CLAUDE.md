# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project Overview

Juno is a Tauri v2 desktop application implementing Anthropic's Computer Use for macOS. It combines a React/TypeScript frontend with a Rust backend to provide AI-powered desktop automation with voice control, multi-agent orchestration, and MCP integration.

## Development Commands

```bash
# Setup
bun install && cp .env.example .env

# Full app development (Tauri + Vite)
bun run tauri:dev

# Frontend only (Vite dev server on port 1420)
bun run dev

# Build and check Rust: in CI, not locally (see "Rust: CI Compiles, Not Your Mac")
scripts/juno-build.sh            # Build this branch in CI, install + open it
scripts/juno-build.sh promote    # Ship the newest prerelease to users
gh pr checks --watch             # fmt + clippy + cargo test run on the PR

# Frontend (cheap, fine locally)
bun run lint                     # ESLint, ~9s (react-hooks + the boundary below)
bun run build                    # Frontend build (tsc + vite)
bun run test                     # Vitest

# Logs: stdout, and ~/Library/Logs/Juno/juno-YYYY-MM-DD.log (a week kept)
# Every window's console is in there too, release builds included, as [Web:<window>] lines
grep TurnTiming ~/Library/Logs/Juno/juno-$(date +%F).log
grep '\[Web:' ~/Library/Logs/Juno/juno-$(date +%F).log
# Panics (with backtrace), and runs that ended without quitting (crash_marker.rs)
grep -A40 '\[Crash\]' ~/Library/Logs/Juno/juno-$(date +%F).log
# Panic text is logged as written: the first 500 characters of the message,
# unredacted. So no payloads in `panic!`/`assert!` messages, and a slicing error
# quotes the string. `running.json` holds the text until the next launch, which
# logs it again. `.github/ISSUE_TEMPLATE/bug_report.yml` asks people to paste
# logs into a public issue.

# Debug mode with self-awareness tools
RUST_LOG=debug bun run tauri dev

# Multi-instance development
bun run tauri:dev:multi
```

## Architectural Boundary: Backend Owns Logic, Frontend is Display-Only

This is the most critical architectural principle in Juno. Violating it creates bugs, breaks the CLI, and couples logic to the UI.

### The Rule

**Rust backend** = ALL business logic, I/O, state, control flow
**TypeScript frontend** = Display layer. Renders backend state. Sends user interactions via `invoke()`.

### What Lives Where

| Concern | Where | NEVER in |
|---------|-------|----------|
| Keyboard shortcuts | Rust (`shortcuts.rs`, global hotkeys) | TypeScript |
| Microphone recording | Rust (`tauri-plugin-voice-transcription`) | TypeScript (`getUserMedia`) |
| Audio playback / TTS | Rust (`tts/`, `say` command, ElevenLabs API) | TypeScript (`Web Audio API`) |
| Agent execution | Rust (`anthropic.rs`, agent system) | TypeScript |
| File system operations | Rust (agent tools, commands) | TypeScript |
| Shell commands | Rust (`commands/shell.rs`) | TypeScript |
| WebSocket connections | Rust (`cloud/connector.rs`, `tokio-tungstenite`) | TypeScript (`@tauri-apps/plugin-websocket`) |
| Settings persistence | Rust (Tauri Store) | TypeScript (localStorage) |
| Rendering chat messages | TypeScript (React components) | Rust |
| Styling / layout | TypeScript (Tailwind, shadcn/ui) | Rust |
| Animations / transitions | TypeScript (CSS, React) | Rust |
| Window dragging | TypeScript (`useDragWindow` hook → `startDragging()`) | `data-tauri-drag-region` attribute |
| User click → action routing | TypeScript calls `invoke()` | TypeScript runs the action directly |

### Why This Matters

1. **CLI independence**: Juno can run headlessly. The backend must function without any frontend.
2. **No browser APIs for native work**: `getUserMedia()`, `Web Audio API`, `WebSocket` in JS are wrong — we have native Rust equivalents with better performance and permissions.
3. **Single source of truth**: Backend emits events → frontend renders. Never the reverse.
4. **Third-party web libraries**: Libraries like ElevenLabs React SDK assume a web app. We use only their rendering/layout components (Conversation, Message, Response). Any component that calls `getUserMedia()`, `AudioContext`, or browser networking is off-limits.

### Frontend's Allowed Operations

The frontend may ONLY:
- Call `invoke('command_name', { params })` to request backend actions
- Listen for Tauri events (`useEventListener`) to receive state updates
- Read from Tauri Store for cached settings display
- Render UI based on data received from the backend
- Manage local UI state (modals open/closed, scroll position, animations)

### Part of this is now a lint gate, not just a convention

`bun run lint` fails the build on `localStorage`, `sessionStorage`, `WebSocket`, `AudioContext`, `navigator.mediaDevices` / `getUserMedia`, an `@tauri-apps/plugin-websocket` import, a `data-tauri-drag-region` attribute, or a whole event payload passed to `console.*`, and it runs as the first step of CI's Frontend job. Each message names the Rust that owns the thing. It exists because the prose above did not hold on its own: when the rules were first switched on they found a dead vendored component with a whole `getUserMedia` microphone pipeline in it, nine `localStorage` writes, and two banned drag regions (LAC-3998).

The payload rule is the one that is not about the boundary. Every `console.*` call now reaches ~/Library/Logs/Juno (`forwardLogs` -> `frontend_log`, only token shapes scrubbed, the file kept a week), so a payload in a log line is a payload on disk — and an MCP server config carries tokens in `environment_variables` and `args`, a tool approval carries file content and shell commands, a submitted message carries what the user said. `drop_console: true` had been deleting 26 such lines from release builds until LAC-9328 turned the calls back on, which made all 26 live at once. Log ids, counts and lengths, or `shapeOf()` from `src/lib/logShape.ts` (LAC-9338).

The remaining violations carry an inline `eslint-disable-next-line` naming the issue that will fix them (LAC-4501 localStorage, LAC-4502 drag regions). **Do not add new suppressions** — a boundary breach means the logic belongs in Rust.

The same gate enforces the `eslint-plugin-react-hooks` rules that report zero findings today. It is a **ratchet**: eight further rules are deferred with their finding counts listed in `eslint.config.js`, and each is enabled by the PR that fixes its findings (LAC-4500). Never enable a rule and suppress its findings, and never lower the gate to land a branch — being green on `main` is the whole point, because it makes the first red check meaningful.

---

## Model Policy

- **Default model: `claude-opus-5-6`** (Anthropic provider), the owner's choice of the Opus line (2026-10-04; the version moves with the line, LAC-10591). Juno defaults to a model in Anthropic's *current* lineup that Juno can also drive the desktop with; never default to a model outside the docs' "Latest models" table (the page's second section is now "All models", which lists the current lineup alongside every older model, so it is not itself a legacy list). Saved model choices are untouched while the catalog still lists them; new installs and Reset get Opus. **A saved model the catalog no longer lists is ported to the latest `Current` model of the same line** (Sonnet 4.5 to 5.5, Opus 4.5 to 5.5, and onward), with one inline line in the chat and the new choice saved (Lacy, 2026-12-01, LAC-6399; `Provider::port_retired_model`, `retired_model.rs`). It is derived from the catalog, so a new version needs no map entry, only the old row going `Legacy`.
- **Opus 5.6, like Opus 5.5 before it, takes computer use only through `computer_toolset_20260801`** (a `computer_20251124` tool returns a 400, [what's new in Opus 5.5](https://platform.claude.com/docs/en/models/opus-5-5/whats-new-opus-5-5#computer-20251124-is-not-supported)). The toolset ships 17 member tool definitions and costs roughly **2x the input-token overhead on every request** (4,530 vs 2,152 input tokens on an identical call, measured 2026-09-22). That cost is accepted for the default.
- **Which computer-use shape Juno sends is a per-model decision, and the toolset is the exception, not the upgrade.** A model gets `computer_toolset_20260801` only when it accepts nothing earlier — today that is Fable 5.2, Opus 5.6, Sonnet 5.6, Haiku 5.5 and the now-legacy Opus 5.5 and Sonnet 5.5, each of which 400s on `computer_20251124` on the Claude API. **Since 2026-12-22 this set is no longer the same as the current lineup**: Opus 5.5 and Sonnet 5.5 went legacy and are still toolset-only, so do not read one from the other (#580). Every other toolset-GA model (Fable 5.1, Fable 5, Opus 5, Sonnet 5, Opus 4.8) is wire-verified to accept `computer_20251124` and gets that. `toolset_ga` records which models *could* take the toolset; `computer_use` records what Juno actually sends, and a test asserts Juno never sends the toolset to a model that is not toolset-GA. The reverse is intentionally not asserted.
- **The toolset is a different request shape, not a version bump**: no `name` field on the tool entry, no display dimensions, **no beta header at all** (it is GA), 17 member tools instead of one `computer` tool with an `action` field, `toolset_name: "computer"` echoed on results, and batches that halt on the first failure. Both paths are live; changing one must not touch the other.
- The Anthropic provider (`src-tauri/src/agent/providers/anthropic.rs`) sends `thinking: {type: "adaptive", display: "summarized"}` on 4.6+ models, `fallbacks: "default"` on the models that accept it (server-side retry on a safety refusal) — note **Haiku 5.5 is not one of them** despite being current and having safety classifiers: `"default"` leaves a decline standing there and a list of fallback models returns a 400, so its row declares `server_side_fallback: false` and Juno omits the parameter, and replays the previous turn's thinking blocks on tool-use turns (the API rejects tool-use turns whose thinking blocks were dropped).
- **On the models that run the prefix check (Fable 5.1, Fable 5.2, Opus 5.6, Sonnet 5.6, Opus 5.5, Sonnet 5.5, Haiku 5.5) that same `thinking` object also carries `block_binding: {prefix_mismatch_behavior: "drop_block"}`, and it is a stopgap, not the end state.** A replayed thinking block stays valid only while the `system` prompt, the `tools` set and every earlier message are unchanged from the previous request, and Juno edits all three mid-conversation: `next_turn_system_prompt` rebuilds per turn, the `tools` array follows the live MCP list, and `screenshots_to_prune` re-encodes older images in place. The default on a mismatch is a 400 that kills the turn, so `drop_block` trades that for a dropped block and a `warn` log. The field is **only** legal with the `thinking-binding-controls-2026-08-01` beta header: sending one without the other is a 400, so they move together. The response reports what the check did in `input_transformations`, which arrives on `message_start` **and again on the final `message_delta`** after a mid-stream server-side fallback — the second one matters because Juno requests `fallbacks: "default"` on most of these models. Haiku 5.5 is the exception: it gets `block_binding` and declines `fallbacks`. Anthropic supports an append-only replacement for each of Juno's three edits (mid-conversation system messages, `tool_addition`, server-side context editing); that work is LAC-5314. Do not read `drop_block` as settled.
- Model IDs and capabilities live in **one table**: `Provider::model_definitions()` in `src-tauri/src/agent/providers/types.rs`. Each model declares its computer-use tool version, whether the provider lists it as Current or Legacy, whether it is GA on `computer_toolset_20260801`, its image tier, adaptive thinking, and server-side fallbacks. Every call site derives from that table — do not add a `&[&str]` model list anywhere, which is the drift this replaced. Verify new IDs and capabilities against the live provider docs, never from memory (LAC-3106).
- **Browser use is the same question with the opposite answer: Juno does NOT send `browser_toolset_20260801`, and that is deliberate.** Anthropic's browser toolset is GA, takes no beta header, and is client-side, so Juno's chromiumoxide/CDP stack is the right substrate in principle. It is ruled out on cost, not architecture: it costs **3.8x the input-token overhead of Juno's own browser tools** (6,613 vs 1,755 input tokens on an identical `claude-opus-5-5` call, measured against the live API 2026-09-22), or 10,849 stacked with the computer toolset Opus 5.5 already requires. Nothing forces it the way Opus 5.5 forces the computer toolset: Juno's browser tools are plain custom tools and every catalog model accepts them. The wire-verified contract, the measurements, and what would change the decision are in `docs/plans/browser-toolset-20260801.md`. **Do not add a browser toolset path without re-measuring and re-reading that file.**
- `availability` (the provider's lifecycle label) and `toolset_ga` (computer-use toolset support) are **separate axes**. Opus 4.8 is toolset-GA and legacy, and Fable 5.1 is legacy yet declines the toolset anyway. Conflating them is what made a legacy model the default in #580. As of the 2026-11-16 check there is no longer a *current* model that is not toolset-GA — Haiku 4.5 was the last one and it went legacy with Haiku 5.5's launch — so do not read "current" as implying anything about the tool version, or the reverse.

## Architecture

### Workspace Structure

Cargo workspace with three members:
- `src-tauri/` — Main Tauri application (Rust backend)
- `src-tauri/mcp-server-os-level/` — macOS platform integration library
- `tauri-plugin-voice-transcription/` — Custom Whisper-based voice plugin

### Hierarchical Agent System

```
Orchestrator (src-tauri/src/anthropic.rs — submit_query entry point)
├── Desktop Agent — UI automation via macOS accessibility APIs
├── Browser Agent — Web automation, content extraction
├── File Agent — Filesystem operations with security controls
└── Tool Providers — Shared resources (browser, AI providers)
```

- **Orchestrator**: Uses persistent AppState memory (Arc-based), delegation tools only
- **Specialists**: Fresh `SimpleMemoryManager` instances (isolated per task)
- All memory managers use `Arc<TokioMutex<T>>` for thread safety

### Frontend → Backend Communication

**Tauri Commands** (frontend calls backend):
```typescript
import { invoke } from '@tauri-apps/api/core';
const result = await invoke<string>('submit_query', { query });
```

**Tauri Events** (backend pushes to frontend):
```rust
app_handle.emit("agent-text-stream", payload)?;
```
```typescript
// Preferred: useEventListener hook (handles cleanup + race conditions automatically)
import { useEventListener } from '@/hooks/useEventListener';
useEventListener<{ chunk: string }>('agent-text-stream', (payload) => { ... });

// Manual: must use mounted flag — listen() is async, cleanup is sync
// See useEventListener.ts for the canonical implementation
```

Key events: `agent-text-stream`, `agent-stream-start/end`, `provider_settings_changed`, `cloud-command-received`, `bar-state-update`

### Frontend Stack

- React 18 + TypeScript, Vite 6, Tailwind CSS 4
- shadcn/ui (Radix UI primitives) — 52 components in `src/components/ui/`
- Path aliases: `@/*` → `./src/*`, `~/*` → `./*`
- State: Tauri Store for persistence, React Context (`VoiceContext`), local state
- Multiple windows: main, floating-panel, floating-bar, onboarding, settings, desktop-cursor-overlay

### Backend Key Files

| File | Purpose |
|------|---------|
| `src-tauri/src/anthropic.rs` | Main orchestrator, `submit_query()` entry point |
| `src-tauri/src/state.rs` | Central `AppState` with all shared state |
| `src-tauri/src/commands/` | 50+ Tauri command handlers (organized by domain) |
| `src-tauri/src/agent/tools/` | 24 tool modules (computer use, browser, desktop, safari, MCP) |
| `src-tauri/src/agent/providers/` | AI provider integrations (Anthropic, OpenAI, Gemini, Claude CLI, Codex CLI, GitHub Copilot) |
| `src-tauri/src/agent/providers/copilot.rs` | GitHub Copilot credentials: finds the GitHub sign-in already on the Mac, checks it has Copilot |
| `src-tauri/src/agent/providers/claude_cli.rs` | Claude CLI subprocess provider — no API key needed |
| `src-tauri/src/agent/prompts/` | Prompt management with `{{variable}}` substitution |
| `src-tauri/src/cloud/connector.rs` | WebSocket cloud connector with hardware monitoring |
| `src-tauri/src/menu/tray_menu.rs` | Dynamic system tray |

### Package Manager

Bun (uses `bun.lock`).

### Claude CLI Provider

Alternative to direct API keys — uses the locally installed `claude` binary (Claude Code) as a subprocess. Users with a Claude Max/Pro subscription can use Juno through their existing CLI authentication.

**How it works**: Spawns `claude -p --output-format=stream-json --model <model> --dangerously-skip-permissions "query"` per query. Parses NDJSON output and emits the same Tauri streaming events as the Anthropic API provider.

**Key flags**:
- `-p` — Print mode (non-interactive, pipe-friendly)
- `--verbose` — Passed unconditionally on both the one-shot and persistent paths. Some `claude` builds refuse `--print` with `--output-format=stream-json` unless it is there, exiting 1 with only `When using --print, --output-format=stream-json requires --verbose` on stderr, which made **every** query fail (LAC-4612, reported on 2.1.301). Builds that do not require it accept it and stream identical frames (wire-verified on 2.1.302), so it is sent rather than probed for.
- `--include-partial-messages` — Raw streaming events, not just finished messages. This is what makes reasoning, tool names and tool arguments visible *while* Claude works; without it the first visible text lands only at the end of the turn. A `claude` too old to accept it exits non-zero with empty stdout, so `run_streaming` retries once with the flag stripped and latches `PARTIAL_MESSAGES_UNSUPPORTED` for the session (degraded, never failed).
- `--effort <low|medium|high|xhigh|max>` — Hidden advanced setting (`providers[].effort` in the settings store, no UI), default `high`. An unrecognised value is dropped rather than forwarded.
- `--strict-mcp-config` — Passed only when the "Load account MCP connectors" setting (advanced, `providers[].load_account_mcp`, default on) is **off**: then only MCP servers from `--mcp-config` load. By default the flag is omitted, so the person's claude.ai connectors (Slack, Gmail, Drive) and user-level servers load alongside Juno's tool server (LAC-4056)
- `--mcp-config <path>` — Points the CLI at Juno's **own** computer tool, served from inside the running app (`agent/providers/juno_mcp.rs`): streamable HTTP on loopback, a bearer token minted per app run, one `computer` tool backed by the same `run_computer_action` the API provider calls. Written to a pid-scoped temp file so the token never appears in `ps`.
- `--append-system-prompt` — Added alongside `--mcp-config`: steers the model toward the MCP tool instead of `cliclick`/`screencapture` via Bash
- `--dangerously-skip-permissions` — Required because stdin is null; CLI can't prompt for tool permissions (MCP tools also run without prompting)

**Persistent session (default ON)**: `cli_persistent_session_enabled` in the settings store, surfaced under Settings → Advanced → Claude CLI. Never set means on (`defaults::CLI_PERSISTENT_SESSION_ENABLED`); an explicit `false` is respected. Keeps one `claude` process alive per conversation (`--input-format stream-json`, messages over stdin), removing the 1.6–3.1s per-follow-up spawn overhead. Escape sends a `control_request`/`interrupt` instead of killing the process. Every user message carries a `uuid` the CLI echoes as `command_uuid` on `command_lifecycle` frames; a turn is Juno's only if such a frame opened it, so a turn the CLI starts on its own (observed: a finishing background Bash task) is never mistaken for an answer. It is not hidden either: it renders as a turn of its own in the conversation that owns the process (bar, streamed text, tools, speech, history), Escape interrupts it, and when that conversation is not on screen a click on the bar opens it (`claude_cli_own_turn.rs`, LAC-4187). The sources of such turns are also switched off at spawn (`CLAUDE_CODE_DISABLE_BACKGROUND_TASKS`, `CLAUDE_CODE_DISABLE_CRON`, `--disallowedTools ScheduleWakeup,Monitor`). Partial messages are on here too, so text reaches TTS as it streams. Any turn the persistent path does not complete kills the process and falls back to the one-shot `--resume` path with no context loss, except a turn the CLI closed itself after an interrupt: that process is idle and stays for the next message. **Warm spare**: one extra booted `claude` process, pinned to a fresh `--session-id` and bound to no conversation, so the first turn of a new conversation adopts it (logged `[CliSession] Adopted warm spare`, timing label `claude_cli/persistent-spare`) instead of paying the ~3-5s cold boot; a replacement starts 3s later. It is spawned with the same `LaunchConfig` the turn uses (one function, `ClaudeCliBrain::launch_config`, plus `turn_environment` for the MCP config and approval posture) and adopted only on an exact fingerprint match; otherwise it is killed and the turn starts cold as before. Primed at launch (`claude_cli::start_warm_spare`) only when the CLI is the provider, the setting is on and the CLI is signed in, with a system prompt built at launch the way the next turn builds it (`anthropic::next_turn_system_prompt`), so the first conversation after launch adopts it; re-primed or stopped on `provider_settings_changed` and audio settings changes. Priming the prompt cache was measured and left out: a warm cache saved about 0.2s of first-token time on a 27k-token prompt. It never receives a message until adopted, is never idle-reaped, never evicts a conversation (so at most `MAX_LIVE_SESSIONS + 1` processes), and backs off then gives up after `MAX_SPARE_FAILURES` failures until settings change. `shutdown_all()` runs on `RunEvent::Exit` and kills the spare too. Module: `src-tauri/src/agent/providers/claude_cli_session.rs`; spike with measurements: `docs/plans/cli-persistent-session-spike.md`.

**Auth**: Checked once per session via `claude auth status --json`, cached with `AtomicBool`. Uses OAuth/keychain (not API key).

**Models**: `opus`, `sonnet`, `haiku` (CLI aliases — resolves to latest versions automatically)

**Computer use is not degraded on this path, and the note that used to say it was is wrong.** Desktop automation used to be delegated to the separate `juno-cua` binary, which meant the mouse moved without Juno knowing: the smooth-movement setting went unread and the cursor overlay went untold. It is now served in-process, so the cursor overlay (identity `claude-cli`, in the cursor color chosen in Settings), the smooth-movement setting, and AX click verification all apply exactly as they do on the API provider. **`juno-cua` is not involved, and does not ship in the bundle** — `tauri.conf.json` declares no `externalBin` and its `resources` do not include it. Bash, Read and Edit remain the CLI's own tools, deliberately: they need no desktop, and routing them through Juno would add a hop for nothing.

**The turn deadline bounds silence, not length (LAC-4612).** `CLI_IDLE_TIMEOUT` (10 min, one constant shared by both paths) is measured from the CLI's last frame and pushed forward by every frame after it, so a turn that is still streaming runs as long as it needs to. It used to be a 300s ceiling on the whole turn, which killed work that was plainly still happening — a task walking many files or images streams continuously and still runs past five minutes. There is deliberately **no absolute ceiling above it and no setting below it**: any fixed total is the same bug again, and Escape already stops a turn the moment someone wants it stopped. The window is generous because silence is legitimate while one tool call runs (the CLI prints `tool_use`, then nothing until the result); while the model is working, frames arrive sub-second.

**Limitations**: Without an `AppHandle` (headless and test paths) no tool server is started and the CLI runs toolless. Escape cancels a running CLI query by killing the subprocess (LAC-3697).

**Default provider**: When nobody has picked a provider, the provider that would otherwise run has no credential, and the CLI is installed *and* signed in, Juno selects the Claude CLI at launch rather than asking for an API key — someone on Claude Max already pays for this. The rule, and its reverse (Juno gives the CLI up if it made the choice and the CLI later disappears or signs out), lives in `agent/providers/default_selection.rs` as a pure function; the I/O around it is `agent/providers/startup_default.rs`, spawned unawaited so launch never waits on a subprocess. A choice made in Settings or in setup sets `ProviderSettings::provider_chosen_by_user` and is never overruled. A key counts whichever provider it is for: with nothing picked and a key only for, say, OpenAI (saved or `OPENAI_API_KEY`), Juno moves to that provider before it considers any plan (`keyed_provider`, order Anthropic, OpenAI, Gemini).


### GitHub Copilot Provider

**Purpose**: Run Juno on a GitHub Copilot plan (Individual, Business, Enterprise) with no API key, using the GitHub sign-in already on the Mac. Provider id `copilot`.

**How it works**: Copilot serves Anthropic's Messages API at `{endpoints.api}/v1/messages`, so this is `AnthropicBrain` with a different endpoint (`AnthropicBrain::for_copilot`, `Endpoint::Copilot`). Streaming, prompt caching, adaptive thinking and computer use (including `computer_toolset_20260801`) all work unchanged. The request carries `Authorization: Bearer <GitHub token>`, `Copilot-Integration-Id` and `X-Initiator` (`agent` when the last message is a tool result, otherwise `user`, as the Copilot CLI does, so an agent loop is not billed as many prompts).

**Credentials** (`agent/providers/copilot.rs`), first found wins: the token saved in Settings for `copilot` → `COPILOT_GITHUB_TOKEN` / `GH_TOKEN` / `GITHUB_TOKEN` → `gh auth token` (5s timeout) → `~/.config/gh/hosts.yml`. Each is validated against `api.github.com/copilot_internal/user`, which also gives the account's API host (enterprise accounts get their own); the answer is cached for 30 minutes. A 401 from the API drops it and the request is sent once more with whatever sign-in is found then, so a rotated `gh` token costs nothing visible; a second 401 fails the turn with a `gh auth login` hint. Settings and setup ask on every window focus (`status_for_display`): a confirmed sign-in is reused for 60 seconds, anything else is asked afresh. The Copilot CLI's own sign-in lives in the Keychain behind a macOS prompt, so it is read only when the person presses "Use Copilot CLI sign-in" (`import_copilot_cli_sign_in`), and then saved as the `copilot` key. Classic `ghp_` PATs do not work with Copilot. With several `gh` accounts only the active one is read (`gh auth switch`). A 429 or 5xx from GitHub while checking is "nothing learned", never "no Copilot", and the last confirmed credential keeps working through it.

**Models**: only Copilot's Claude models (`claude-opus-5.6` default; Copilot uses dots, the Claude API hyphens). GPT models need `/responses` and Gemini `/chat/completions`, not wired yet. Copilot rejects `fallbacks`, so no row declares server-side fallbacks. Rows are `Price::Subscription`; cost log ids are `copilot:<model>`.

**Default provider**: after the Claude CLI and Codex, Copilot is the third "plan you already pay for" `default_selection.rs` will pick at launch: installed means a GitHub token was found, signed in means GitHub confirmed Copilot access. Offline is `SignIn::Unknown`, never signed out, so a launch without network does not give Copilot up.

## Critical Development Rules

### Rust: CI Compiles, Not Your Mac
Do not run `cargo check`, `cargo clippy`, `cargo test` or `tauri build` locally. Zero is a 16 GB M1 shared by every agent, and one Juno build fills it. GitHub's macOS runners do it for free (public repo).

1. `cargo fmt --manifest-path src-tauri/Cargo.toml --all` (formatting only, compiles nothing). Changed a `Cargo.toml`? Run `cargo metadata --format-version 1 > /dev/null` and commit `Cargo.lock`; CI fails on a stale lock.
2. Commit, push, open a draft PR against `main`. `ci.yml` runs fmt, clippy `-D warnings` and tests.
3. `gh pr checks --watch`, then `gh run view <id> --log-failed` on a red check. Clippy lists every warning in one pass, so fix them all before pushing again.
4. To run the app: `scripts/juno-build.sh` builds the current branch in CI, installs it in /Applications and opens it. `scripts/juno-build.sh v0.8.12` installs a published release or prerelease.

Local cargo is the exception: only when the task is a build-system change that CI cannot show you, and say so in the PR.

### Rust: No `.unwrap()` or `.expect()` in Production Code
**Enforced by clippy (LAC-8436):** `src-tauri/src/lib.rs` denies `clippy::unwrap_used` and `clippy::expect_used` outside `cfg(test)`, and CI's clippy step fails on a hit. Do not add `#[allow]` to land a branch. The same deny sits in the roots of `tauri-plugin-voice-transcription`, `crates/juno-cua` and `mcp-server-os-level`, linted by a separate CI step without `-D warnings` because those crates carry unrelated clippy debt (LAC-8449).

```rust
// BANNED
value.unwrap();
value.expect("msg");

// USE INSTEAD
value.ok_or("error message")?;
value.unwrap_or_default();
value.unwrap_or_else(|| default);

// SystemTime pattern
SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_else(|_| Duration::from_secs(0));
```

### Rust: Always Use `tauri::async_runtime::spawn()`
`tokio::spawn()` causes "no reactor running" panics in Tauri context — not just event listeners, but **anywhere** in the Tauri app:
```rust
// WRONG — panics at runtime
tokio::spawn(async { ... });
tokio::task::spawn(async { ... });

// CORRECT
tauri::async_runtime::spawn(async { ... });

// For blocking operations (e.g., shell commands), use:
tokio::task::spawn_blocking(|| { std::process::Command::new("say").output() });
```

### Rust: Error Handling
- Use `AgentError` enum for agent errors, `Result<T, String>` for Tauri commands
- Never use `std::process::exit()` — use `app_handle.exit(0)` for Tauri-managed shutdown
- No string-based error detection (`.contains("timeout")`) — use structured error types
- Never use `std::env::set_var()` — it is unsafe in multithreaded programs (sole exception: `tmpdir_guard::repair()`, first call in `run()`, before any thread)
- Run `./scripts/detect-string-error-patterns.sh` to check

### Rust: String Safety
Never byte-slice strings — panics on multi-byte UTF-8:
```rust
// WRONG — panics if char boundary falls in multi-byte sequence
format!("{}...", &content[..50]);

// CORRECT
format!("{}...", content.chars().take(50).collect::<String>());
```

### Rust: Escape Key Management
Register escape key ONLY during agent execution. The run registers it in `execute_agent_internal`, which every entry point reaches (`submit_query`, `submit_person_message` and queued messages all go through `run_turn`); `submit_orchestrated_query` and the other thirteen orchestrator commands were removed with the ungated executor behind them. Always unregister on **every** exit path — including early returns, errors, and cancellation. The stop key is *observed* with a passive NSEvent monitor (`platform/stop_key_monitor.rs`) that never consumes the key — never register a bare Escape as an exclusive global hotkey (LAC-3746).

### Rust: Deadlock Prevention
Never hold an async mutex while calling a function that acquires another (or the same) mutex. Use check-init-recheck for lazy initialization:
```rust
// WRONG — deadlock if the init path also locks browser_controller
let guard = self.browser_controller.lock().await;
if guard.is_none() {
    let controller = BrowserController::new().await?; // deadlocks
}

// CORRECT — release lock before expensive init, recheck after
{
    let guard = self.browser_controller.lock().await;
    if guard.is_some() { return Ok(guard.clone()); }
} // lock released
let new_controller = init_expensive_resource().await?;
let mut guard = self.browser_controller.lock().await; // reacquire
if guard.is_some() { return Ok(guard.clone()); } // double-check
*guard = Some(new_controller);
```

### Persistence: Tauri Store Pattern
All configuration MUST use Tauri store (`tauri_plugin_store::StoreExt`), not `std::env::set_var` or direct file I/O:
```rust
use tauri_plugin_store::StoreExt;
let store = app_handle.store("config_name.json").map_err(|e| format!("Failed: {}", e))?;
store.set("key", value);
store.save().map_err(|e| format!("Failed: {}", e))?;
```

### Cloud/WebSocket Architecture
- Backend: Native Rust WebSocket via `tokio-tungstenite` to `wss://juno-cloud-backend.fly.dev/ws`
- Frontend: Listens for events only — NEVER imports `@tauri-apps/plugin-websocket` (causes build failure)
- Authentication: HMAC-signed messages with device-specific API keys

### macOS Permissions
Always test **built apps** (not dev builds) for permission issues — they have different bundle identifiers. Required files: `src-tauri/juno.entitlements`, `src-tauri/Info.plist`, `src-tauri/tauri.conf.json` bundle config.

## Auto-Update and Release Channels

Juno keeps itself current. The policy lives in one file, `src-tauri/src/updater.rs`, and the UI decides nothing: it renders an `UpdateStatus` and calls three commands.

**The schedule.** `updater::spawn_schedule` runs one check 20s after launch, then every 6 hours. It re-reads the channel and the on/off flag from the store on every tick, so a change in Settings lands at the next check rather than the next launch. Anything found is **downloaded only**; the verified bytes (and the `Update`) are held in process state. They are installed when Juno quits (`updater::install_pending`, called from `RunEvent::Exit` in `lib.rs`) or when the person presses "Restart to update" (`restart_to_update` installs, then relaunches). Never install mid-session: swapping `/Applications/Juno.app` under a running process makes macOS TCC judge the process against a bundle it no longer matches, and every permission (Music automation, screen capture, microphone) fails until relaunch. **Nothing ever relaunches on its own**; Juno is a dictation tool and a self-chosen relaunch would land mid-sentence. The status says "installs when Juno quits" via `UpdateStatus.detail`, which the UI renders verbatim.

**A build this Mac cannot open is never downloaded** (LAC-9436). Neither the plugin nor macOS checks the floor until the swapped bundle refuses to launch, so `scripts/stamp-macos-floor.sh` writes `macosMinimumSystemVersion` into each release's `latest.json` from the built Info.plist, before the canary copy, and `updater.rs` compares it with this Mac (`macos_hold_line`). A feed without the field holds nothing; a declared floor that cannot be proven met (either version unreadable) holds. The status is `held`, with the macOS needed in `detail`; an older compatible build already downloaded stays `readyToRestart`. Only installs already running this check are protected, so a floor raise is safe only after such a release has been picked up.

**Branch builds are never auto-replaced.** `build-branch.yml` sets `JUNO_BUILD_KIND=branch`, read with `option_env!` in `updater.rs` (`is_branch_build`). The schedule logs one line and skips, so a tester's `juno-build <branch>` install survives. Release builds leave the variable unset.

**Two channels, because there are two audiences.** `release-every-merge.yml` cuts a version on every merge and publishes it as a GitHub *prerelease*. GitHub's `/releases/latest` excludes prereleases, so:

| Channel | Feed | Sees |
|---|---|---|
| `stable` | `releases/latest/download/latest.json` | Only releases promoted with `juno-build promote` |
| `prerelease` (default) | `releases/download/canary/latest.json` | Every build, within the hour |

The canary feed is a **fixed tag whose `latest.json` every release build overwrites** (the "Publish the canary feed" step in `release-tauri.yml`), precisely because `/releases/latest` is the thing that cannot see prereleases. That step has a version guard: release builds finish out of order, and an older build overwriting the manifest would hand everyone a downgrade.

The default is `prerelease` while Juno's own team are the only testers. Flip `defaults::UPDATE_CHANNEL` to `"stable"` before there are users who did not sign up to find the bugs.

**The endpoint is chosen at runtime** via `UpdaterExt::updater_builder().endpoints(...)`, not from `tauri.conf.json`. The `pubkey` there still applies to both feeds: the channel decides which manifest is read, never whether the signature is checked. Rotating the signing key still breaks auto-update silently for everyone on an older build, because a failed signature check is indistinguishable from "no update available".

## The DMG, and two ways it breaks silently

The branded install window (background, icon positions, window size) is configured in `bundle.macOS.dmg` and explained in **`src-tauri/dmg/README.md`**. `scripts/verify-dmg.sh <dmg>` asserts all of it and runs on every release. Two traps, both invisible to anyone building locally, both of which shipped for 200 releases (LAC-4196):

- **tauri-bundler throws the layout away on CI.** It appends `--skip-jenkins` to `bundle_dmg.sh` whenever `CI=true`, which skips the AppleScript that applies the background and the icon positions. The build still succeeds and still produces a `.dmg` — just a stock one. `release-tauri.yml` sets `TAURI_BUNDLER_DMG_IGNORE_CI: "true"`.
- **Tauri never notarizes the DMG.** It notarizes and staples the `.app`, then wraps it in a `.dmg` it only *signs* (no notarize call in the bundler's `dmg/mod.rs`). Gatekeeper judges the file the person double-clicks, so a signed-but-unnotarized disk image is **rejected** and the notarized app inside is never reached. `release-tauri.yml` notarizes and staples the DMG itself, then re-uploads it over the copy `tauri-action` attached. `scripts/tauri-build.sh` has always done this for local builds, which is why nobody noticed.

## Testing

Frontend tests mock Tauri APIs:
```typescript
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
  emit: vi.fn()
}));
```

Test files: `src/components/__tests__/`, `src/test/setup.ts`. Rust tests use inline `#[cfg(test)]` modules with `#[tokio::test]`.

## Concurrency Patterns

- `Arc<TokioMutex<T>>` for shared async state
- `AtomicBool`/`AtomicUsize` for simple flags and counters
- Semaphores for limiting concurrent operations
- RAII patterns for resource cleanup
- Never hold multiple async locks simultaneously — release before acquiring another
- Use `tokio::task::spawn_blocking()` for blocking operations (shell commands, sync I/O)

## Security

- `docs/audits/security-audit-2026-02-08.md`: tracked security vulnerabilities from the 2026-02-08 audit (32 issues, with 2026-09-11 status annotations)
- See audit before making changes to: cloud/, agent/tools/, commands/shell.rs, browser_controller.rs

## PR feature media

One capture is the PR evidence, what Lacy watches to approve the feature, and the picture in the changelog and docs. QA shoots it at the QA stage, from the CI build of the PR head, on the recording Mac, to the standard in **`docs/media/CAPTURE.md`** (what to shoot, the stage, stills, clips, names, the checks before it passes). A feature a person can see does not pass QA without it.

It is committed into the PR at `docs/changelog/media/<PR number>/` with descriptive names (`trigger-sentences-add.png`, `double-tap.mp4`) and embedded in the PR body. Capture only what the PR changed, never unchanged screens. Clips stay under 20 seconds and 5 MB, no audio unless the feature is audio. Nothing lives only in `/tmp`. No private data. If a docs page already describes the feature, its picture is updated in the same change. Fleet rule: `~/repo/paperclip-company/knowledge/agent-common.md` (PR feature media).

## Additional References

- `LLMs.txt` — Short pointer for AI agents (this file is canonical; the old 1,200-line version is in `docs/legacy/`)
- `src-tauri/CLAUDE.md` — Backend-specific guidance
- `src/CLAUDE.md` — Frontend-specific guidance
- `docs/rules/` — Development rules (13 files)
- `docs/` — Full documentation tree

## Launching Juno for QA (LAC-9916)

Start it with `open -a /path/to/Juno.app`, not from your own shell. A direct launch inherits the shell's `TMPDIR` (agent runs use `paperclip-run-*`, deleted when the run ends). Juno now resets such a `TMPDIR` at startup, but older builds lose a pending update on quit.
