# Chat activity: show what Juno is doing while it works

Spec for LAC-9618. Owner: Product Manager. DRI for the build: Frontend Engineer
(transcript and bar), Backend Engineer (the step events). Written 2026-12-02.

## The one sentence

While Juno works, the chat lists each step as it happens ("Reading settings.rs",
"Running `git status`", "Thought for 2s") with a ticking clock, and the bar
shows the current step in one line. Nothing says a bare "Working".

## The ten seconds

Lacy asks the bar to "fix the failing test in cleanup.rs". The bar reads
"Thinking…", then "Thought for 2s", then "Reading cleanup.rs · 1s". He opens
the chat. Under his message a block is open: three rows done with a check and a
duration, one row running with a pulsing dot and a clock, and a header "Working ·
4 steps · 12s". The reply lands, the block folds to one line, "Worked for 41s ·
7 steps ›", and the answer sits under it. He never wonders whether Juno is stuck.

## Why it is opaque today

Everything needed exists in pieces and none of it reaches the screen.

| Piece | State today | Where |
|---|---|---|
| Tool rows in the transcript | Drawn only in debug builds. Production filters them out as "development furniture" (PR #644) and prints an 11px "Working..." when the last row is hidden. | `src/components/chat/ChatContainerV2.tsx:74-102`, gate `isDevelopment()` → `get_debug_mode` |
| Step events on the API provider | Durable `agent-event` rows (`tool_call_request`, `tool_call_result`) with `execution_time_ms`. The frontend merges result into request but drops the duration. | `src-tauri/src/agent/tool_logger.rs:455-467`, `src/hooks/useBackendEvents.ts:293-382` |
| Step events on the Claude CLI provider | **None that persist.** Bash, Read, Edit, Grep, WebFetch and Task emit only a transient `agent-tool-pending` with a good sentence ("Reading cleanup.rs"), and **no frontend code listens to it**. Only the `computer` tool, served by Juno itself, writes rows. | `claude_cli.rs:1943`, `describe_tool_call` at `:2665` |
| Thinking | Already a collapsed row reading "Thought for N seconds" on both providers. | `ChatMessageV2.tsx:803-811` |
| The bar's running label | Every look derives `runningTool` from the last unfinished tool row. So on the CLI provider it is almost always empty and the looks fall back to "Working". | `islandModel.ts:826-856` and the same in halo, orb, studio |
| Step phrasing | Two places: Rust `describe_tool_call` for CLI tools, TS `formatAxActionTitle` for computer-use rows. | `claude_cli.rs:2665`, `ChatMessageV2.tsx:73` |

So the person running the default provider (the CLI, which is what Lacy runs)
sees "Working" for the whole turn. This is a plumbing gap first and a design
decision second. Both change.

## The reference: Orca, and where we part from it

Observed on zero, 2026-12-02, Orca 1.4.286: after a turn, the run folds into one
disclosure row, "Worked for 8m 12s ›", sitting between the person's message and
the answer. Expanded, it lists what the agent did, step by step, each step
expandable to its input and output.

Follow Orca on:

- One block per turn, between the question and the answer, that is open while
  the turn runs and folds to "Worked for 41s · 7 steps ›" when the reply lands.
- One line per step, a verb phrase and a target, not a tool name and JSON.
- Each step expands to the raw input and output for anyone who wants it.
- A clock. Elapsed time is the only honest progress signal we have; there is no
  percentage to show and we do not invent one.

Part from Orca on:

- **The bar.** Orca has no 56-pixel surface. The bar gets exactly one line: the
  current step and its clock, truncated in the middle so file names keep their
  extension. Never a list, never a count.
- **Failures stay unfolded.** Orca folds every run the same way. If a step
  failed, our block stays open after the reply with the failed row in red, and
  its folded form reads "Worked for 41s · 7 steps · 1 failed". A person should
  not have to open a disclosure to find out something went wrong.
- **The approval question stays outside the block.** Juno's rule since #644: a
  question Juno is waiting on sits top level in the transcript where it cannot
  be missed. It is not a step; it never lives inside the fold.
- **Screenshots stay in the step row.** Juno drives the desktop; a step that
  took a screenshot shows it inside that row (today's `ScreenshotDisclosure`),
  not in a separate gallery.
- **Thinking is a step, folded.** The existing "Thought for 2s" row joins the
  block as its first row. We do not stream reasoning text into view by default;
  opening it is the person's call, as it is today.

## What is removed

Written down per fleet rule 15.

- The debug-only gate on tool rows (`showToolDetails`, `isDevelopment()` in the
  chat). Rows are visible in every build. The raw JSON moves behind the row's
  disclosure instead of behind a build flag.
- The 11px "Working..." line in the transcript.
- The per-look phrasings "Juno runs X" (Studio, voice-ai-bar) and "X…"
  (Island). The step title is already a verb phrase; every look shows it as is.
- The transient `agent-tool-pending` / `agent-tool-pending-cleared` pair as a
  thing the UI would consume. Steps become durable rows instead (below). The
  Rust emitters may stay for one release for log parity, then go.
- `src/components/AgentExecutionProgressIndicator.tsx`: no importers, a
  percentage bar nobody feeds. Delete.
- Considered and cut: a Settings toggle to hide activity ("show what Juno is
  doing"). The fold is the toggle. A person who does not care sees one line.
- Considered and cut: per-tool icons. One glyph vocabulary (running, done,
  failed, stopped, thought) is enough; the verb carries the meaning.
- Considered and cut: live output streaming inside a running step (Bash
  stdout). Nothing emits partial output today. The clock covers "is it alive".
- Considered and cut: "N steps" in the bar. One line is the bar's whole budget.

## The design

### Vocabulary

- **Step**: one tool call, or one thinking block. A step has a title, a state
  (`running`, `done`, `failed`, `stopped`), a start time and a duration.
- **Run**: the steps between a person's message and Juno's reply.
- **Activity block**: the run drawn in the transcript.

### Step title (the words)

The title is a verb phrase with a target, in the present participle while
running and the same words when done. The reader already knows it finished from
the check and the clock, so the phrase does not change tense.

| Tool | Title | Source |
|---|---|---|
| Bash | Running `git status` | first 60 chars of the command, middle-truncated |
| Read | Reading cleanup.rs | file name only, 40 chars |
| Write / Edit / NotebookEdit | Writing / Editing cleanup.rs | file name |
| Glob / Grep | Searching for `TurnTiming` | pattern, 40 chars |
| WebFetch | Fetching github.com/… | url, 60 chars |
| WebSearch | Searching the web for … | query, 40 chars |
| Task (subagent) | the task description | 60 chars |
| computer (click) | Clicking button 'Save' | existing AX title |
| computer (screenshot) | Taking a screenshot | |
| computer (type) | Typing | never the text typed |
| MCP tool | Using <friendly name> | last `__` segment |
| thinking | Thought for 2s (Thinking… while open) | existing |
| unknown | Using <tool name> | |

The Rust side already writes all of the CLI rows in `describe_tool_call`. The
rule is **one place**: the title is computed in Rust and shipped on the event as
`title`. The frontend renders it and never parses tool arguments to build a
sentence. The computer-use AX title is the one exception kept in TS for this
pass (`formatAxActionTitle`), because the `ax_*` fields are already on the row;
the frontend uses `title ?? formatAxActionTitle(row) ?? tool_name`. Moving the
AX phrase into Rust is a follow-up, not a blocker.

Never in a title: typed text, file contents, env values, tokens. A command is
the one argument shown, because a person running an agent on their Mac needs to
see which commands it ran; that is the whole point of the ticket.

**A command title is redacted before it is truncated**, in Rust, because the
title lands in durable `agent-event` rows, in history, and in every `[Web:]`
log line (`frontend_log` scrubs token shapes only, LAC-9338). The scrubber
runs these steps in this order, each one on the output of the one before, and
a unit test feeds it every row of the table:

1. **First line only.** Everything from the first newline on is dropped, so a
   heredoc body, a `read -s` prompt or a multi-line `export` never reaches a
   regex. A `\`-continued command is one line to the shell and many to us; we
   keep the first.
2. **Split into segments** on `&&`, `||`, `;` and `|`, and run steps 3 to 6
   on every segment, so `cmd && export TOKEN=x` is covered.
3. **Environment prefixes.** Every `KEY=value` word at the start of a segment,
   including after `sudo`, `env`, `export` and their flags, keeps the key and
   loses the value.
4. **Header values.** `-H`, `--header`, `--header=` and any `Authorization:`
   value, `Bearer` or `Basic`, quoted or not, loses the value.
5. **URL userinfo.** `scheme://user:pass@host` becomes `scheme://…@host`.
6. **Secret-bearing flags**, matched by **name**, not by a fixed list: any
   long flag whose name contains `token`, `secret`, `passw`, `key`, `auth` or
   `bearer`, plus `-u` / `--user` with a `name:password` value, in both
   `--flag value` and `--flag=value` form, with a quoted value that may contain
   spaces. Short flags other than `-u` are **not** matched: `mkdir -p`,
   `cp -p` and `ssh -p 22` would blank useful titles, and `-p<pass>` is left to
   step 7.
7. **Bare token shapes**, the same regexes `frontend_log` uses, **replace the
   match** with `…`; the rest of the title stays. A backstop, not a guarantee.
8. **Truncate** to 60 characters, counted in characters and never bytes
   (string safety rule in CLAUDE.md), in the middle.

If any step fails to parse the line, the title is the first word only. The
scrubber fails closed.

| Input | Title shows |
|---|---|
| `FOO_TOKEN=abc123 cmd` | `FOO_TOKEN=… cmd` |
| `sudo env API_KEY=abc cmd` | `sudo env API_KEY=… cmd` |
| `curl -H "Authorization: Bearer abc" https://x` | `curl -H "Authorization: …" https://x` |
| `curl --header=Authorization:Basic abc https://x` | `curl --header=Authorization:… https://x` |
| `git clone https://user:pass@host/x` | `git clone https://…@host/x` |
| `tool --token abc`, `tool --token=abc`, `tool --token "a b"` | `tool --token …` |
| `tool --client-secret abc`, `tool --access-token=abc`, `tool --passwd abc` | `tool --client-secret …` and so on |
| `curl -u alice:hunter2 https://x` <!-- gitleaks:allow, documentation of the scrubber --> | `curl -u … https://x` |
| `mkdir -p build && cp -p a b` | unchanged |
| `build && export TOKEN=abc && run` | `build && export TOKEN=… && run` |
| `cat <<EOF` + body | `cat <<EOF` |
| `echo <provider-key shape> > f` | `echo … > f` |

The full command stays behind the row disclosure as `tool_args`, which is
already rendered today in debug builds. **Known residual:** `tool_args` is
persisted to the conversation store unredacted, as it is today. It is the
person's own command on their own Mac, and the Claude CLI already keeps the
same text in its own transcript under `~/.claude/projects`, so this pass does
not change it; it is recorded here so nobody reads "redacted title" as
"redacted history", and tracked as its own ticket (LAC-9649) because history
can be exported, and the CLI-transcript argument covers one provider only. The frontend never passes an event or a row to the console
logger; log ids, counts and `shapeOf()` (`src/lib/logShape.ts`) only, which the
lint gate enforces.

### The activity block (full-size chat and the bar's chat pane)

Both surfaces render the same component. The bar pane is 360px wide, so rows
truncate in the middle; nothing else differs.

**Running.** The block is open. Header: `Working · 4 steps · 12s`, the clock
ticking once a second. Rows in order. The running row has a pulsing dot and its
own clock once it has run 2s or more (a 200ms Read does not deserve a clock).

```
┌ Working · 4 steps · 12s ──────────────────────────┐
│ ✓ Thought for 2s                                  │
│ ✓ Reading cleanup.rs                         0.3s │
│ ✓ Searching for `TurnTiming`                 0.4s │
│ ● Running `cargo test cleanup -- --nocapture`  9s │
└───────────────────────────────────────────────────┘
```

**Several running at once.** The API provider can run a batch of tools in one
assistant turn. Each gets its own row; several rows pulse. The header still
counts steps, not parallelism.

```
│ ● Reading settings.rs                          1s │
│ ● Reading defaults.rs                          1s │
│ ● Reading island_default.rs                    1s │
```

**Done.** When the reply's first text chunk arrives the block folds to one line
and the answer streams under it. The fold is a disclosure; open it and the rows
are there, each row a further disclosure to the raw input, output and any
screenshot (today's `Tool` / `ToolInput` / `ToolOutput`).

```
▸ Worked for 41s · 7 steps
The failing test was a timing assertion…
```

**A step failed.** The row turns red with the first line of the error under
the title. The block does not fold on reply. Folded by hand, the header reads
`Worked for 41s · 7 steps · 1 failed`.

```
┌ Worked for 41s · 7 steps · 1 failed ──────────────┐
│ ✓ Reading cleanup.rs                         0.3s │
│ ✕ Running `cargo test cleanup`                 8s │
│   error: test failed, 1 passed; 1 failed          │
│ ✓ Editing cleanup.rs                         0.2s │
```

**Interrupted (Escape, Stop Juno, the window closed, the CLI process died).**
Rust sends a terminal result for every step still in flight (`stopped: true`,
below), so each such row shows a hollow glyph and the elapsed time at which it
stopped. The header reads `Stopped after 12s · 3 steps` and the block stays
open; there is no reply to fold under. The frontend infers nothing here: the
only thing it does on its own when the backend says the turn ended is stop the
clocks.

```
┌ Stopped after 12s · 3 steps ──────────────────────┐
│ ✓ Thought for 2s                                  │
│ ✓ Reading cleanup.rs                         0.3s │
│ ○ Running `cargo test cleanup`                 9s │
```

**Approval pending.** Unchanged. The `ApprovalPrompt` sits at the top level of
the transcript, under the block, never inside it. The block header keeps
ticking; the running row is the tool waiting on the answer, titled as above
with "waiting for you" in place of its clock.

**A batch that halts.** The computer toolset stops a batch at the first
failure. Step 2 fails, step 3 is never requested, so step 3 has no row; the
failed row's error line says the batch halted. Nothing is drawn for work that
never started.

**Resumed and reloaded conversations.** Stored rows draw the same block,
folded. **A stored step's state comes from its stored result**: the history
store persists `success` and `stopped` on the result row, and the reload draws
a check, a red x or a hollow glyph from those fields exactly as the live turn
did. A stored result that carries neither (history written before this
change) draws a **neutral** glyph with no colour and no error line, and the
folded header counts it as a step but never as a failure. A reload never
paints a step green by default; that was the gap found on PR #1151 (LAC-9658
review, item 3). A row without a duration draws no clock and the header drops
the time (`Worked · 7 steps ›`). A row without a `tool_use_id` (history from
before this change) merges by today's heuristic, last request without a
result. A request
with no result in a conversation that is not running (the app quit or crashed
mid-step, so Rust could not emit the terminal result) is materialized as
`stopped` by Rust when the history is loaded, before the rows reach the page.
"Not running" is the backend's turn registry, the same truth `agent-active`
is emitted from, never a UI flag, so a resume that is starting while the
history loads is "running" and gets its real result. The frontend still
infers nothing; a stored row never spins.

**Idle (no run).** Nothing new is drawn. The transcript is the person's
messages and Juno's replies with folded "Worked for…" rows between them. A
turn with zero steps (a plain answer) draws no block at all; the thinking row,
when present, stands alone as it does today.

**Empty, loading, error, offline** are the states above: an empty run draws
nothing, loading is the open block with the clock, error is the red row, and
offline is the existing red dot plus the existing error row; the block is
`stopped` when the turn dies.

### The bar (every look)

One line, replacing "Working" everywhere a turn is in flight:

| Moment | Line |
|---|---|
| Turn submitted, nothing yet | `Thinking…` |
| Thinking block closed, no step yet | `Thought for 2s` |
| A step running under 2s | `Reading cleanup.rs` |
| A step running 2s or more | `Running \`cargo test\` · 9s` |
| Several steps running | the newest one |
| A step just failed, next not started | `Failed: Running \`cargo test\`` for 2s, then the next step |
| Reply streaming | the first words of the reply, as today (`spokenText`) |
| Stopped | existing `Stopping` → idle |

Middle truncation at the look's width, never the end, so `cleanup.rs` survives.
The step line is `tone: "plain"`; "Thinking…" and "Thought for 2s" are `dim`.
The clock is the progress indication Lacy asked for: a line that changes every
second cannot be mistaken for a hang. "Newest" means the most recent request
by arrival time, which is the moment its arguments completed (below).

The two-second threshold (a row earns a clock; the bar holds a failed line)
is one named constant, `STEP_CLOCK_AFTER_MS`, in one frontend file that both
the block and every look import. Display timing is the page's; the facts are
not.

`latestTurn` (island, halo, orb, studio) already computes `runningTool` from
the rows; it gains `startedAt` for the clock and `lastThought` for the
"Thought for 2s" moment. Every look reads the same `turn`. The Pill's
`statusLabel` falls back to `turn.runningTool` before `"working"`.

## The contract: backend emits, frontend draws

Rust owns the facts; the page renders. No step logic in TypeScript.

### Rust (Backend Engineer)

1. **Every tool call is a durable step on both providers.** The Claude CLI
   provider emits `agent-event` `tool_call_request` when a `tool_use`,
   `server_tool_use` or `mcp_tool_use` content block **completes** (arguments
   known, so the title is final), and `tool_call_result` on the matching
   `tool_result` block with a measured `execution_time_ms` and `success`.
   The persistent session path (`claude_cli_session.rs`) goes through the same
   `handle_stream_event`, so it gets this for free; verify, do not assume.
2. **`title: String` on `tool_call_request`**, from `describe_tool_call`,
   moved to a shared module so the API provider's tool path emits the same
   words. `computer` rows may leave `title` empty for this pass (AX title in
   TS).
3. **`tool_use_id`** on both request and result so the frontend merges by id,
   not by "last row with `success === undefined`" (that heuristic breaks on
   batched tools).
4. Redaction: `title` never carries typed text or secrets. Bash command text is
   deliberately shown after the scrubber in the title section above; everything
   else is a name, a pattern, a url or a count. A Rust unit test feeds the
   scrubber every row of that table.
5. **Every request gets exactly one terminal result, and Rust guarantees it.**
   On Escape, Stop, turn end, the CLI closing a turn itself after an interrupt,
   the fallback to the one-shot `--resume` path, or the process dying, Rust
   emits `tool_call_result { success: false, stopped: true, execution_time_ms }`
   for every `tool_use_id` still in flight, on both providers and on the
   persistent session path. The frontend never derives `stopped`. A request
   that ends a turn with no result is a backend bug, and a test on the CLI
   parser pins it (a `tool_use` block followed by process exit yields a stopped
   result). The one case Rust cannot emit for, Juno itself quitting or
   crashing mid-step, is closed on history load (the resumed-conversations
   state above): the loader materializes `stopped` for any request without a
   result in a conversation that is not running. **Terminal results are
   idempotent: the first terminal result for a `tool_use_id` wins.** A real
   result arriving after a synthetic `stopped` (a late CLI frame) is dropped
   and logged; the row never flips. Three parser tests pin the paths most
   likely to leak a spinner: `tool_use` then process exit (one-shot), an
   interrupt on the persistent session, and the fallback to `--resume`
   mid-step.
6. **The request is emitted when the content block completes**, so a Write or
   Task whose arguments stream for a while shows nothing until then, and the bar
   reads "Thinking…" across that gap. Accepted for this pass; the title must be
   final when it is first shown. If QA measures the gap above 2s on a real
   turn, emit at block start with "Using Write" and re-send the request with
   the final title on completion (same `tool_use_id` replaces).
7. `agent-tool-pending*` emitters: two call sites in `claude_cli.rs`, no
   frontend listener (grep `agent-tool-pending` under `src/` finds only
   `constants.generated.ts`). Leave for one release for log parity, then
   remove.
8. No change to `bar-state-update`; the bar derives from rows.

### TypeScript (Frontend Engineer)

1. Map `title`, `tool_use_id`, `execution_time_ms` (as `duration_ms`) and the
   request's arrival time onto `ChatMessage`. Merge by `tool_use_id`, and a
   second event with the same id **replaces** the row (a result folds into
   its request; a re-sent request updates the title), never appends.
2. `ActivityBlock`: groups consecutive thinking and tool rows after the last
   user message; header, fold, clock; folds on the first assistant text chunk
   unless a row failed; stops the clocks on `agent-active:false` or
   `agent-stop-all`. Renders `stopped` rows; never decides them.
3. Step row: glyph, title, clock or duration, error first line; expands to the
   existing `Tool` content. Delete the `showToolDetails` gate and the
   "Working..." line.
4. Bar: `latestTurn` gains `startedAt` and `lastThought`; every look's running
   branch shows the line table above; drop "Juno runs X" and "X…" phrasings.
   Tests that assert the old strings and must change with them:
   `__tests__/ChatContainerV2.test.tsx`, `__tests__/FloatingBar.test.tsx`,
   `bar/avatar/__tests__/avatarModel.test.ts`,
   `bar/island/__tests__/IslandBar.test.tsx`,
   `bar/island/__tests__/islandModel.test.ts`,
   `bar/studio/__tests__/VoiceAIBar.test.tsx`,
   `bar/studio/__tests__/studioModel.test.ts`, `lib/__tests__/pillStatus.test.ts`.
5. Delete `AgentExecutionProgressIndicator.tsx`.
6. Nothing in the block is a control except disclosures, which are always
   valid, so this does not collide with LAC-9617 (stale controls); the
   Frontend Engineer owns both and should land LAC-9617's rule first if it
   changes how rows are allowed to carry buttons.

## Acceptance (the demo test)

1. On the Claude CLI provider, ask for something that takes four or more tool
   calls. The chat shows every one as it happens with a ticking header. The
   Island bar shows the current step and its clock. Recorded, under 20s.
2. Same on the Anthropic API provider with a batched computer-use turn.
3. A failing Bash command: the red row with the error line, the block not
   folded after the reply, the folded header counting the failure. Still.
4. Escape mid-step: the hollow glyph, "Stopped after Ns". Still.
5. An approval: the question top level, the block ticking above it. Still.
6. The bar pane at 360px: a long file path truncated in the middle. Still.
7. No typed text, token or file content appears in any title (grep the
   `[Web:` log lines of the run).
8. `bun run lint` and the frontend tests green; CI green; media committed under
   `docs/changelog/media/<PR>/` and embedded in the PR body.
9. Lacy approves the look on the QA stage (Rule 32: this is taste).

## Non-goals

Streaming tool output, a per-tool icon set, a settings toggle, reasoning text
open by default, an activity view for background or scheduled runs, changes to
the approval card.

## Jobs Standard, run on this spec

For: Lacy, mid-turn, glancing at the bar or the chat to know whether Juno is
doing the right thing and still moving.
Verdict: CUT. Ship the block, the fold, the clock and the one-line bar. Nothing
else from the ticket's "everything the AI is doing" reading.
Remove: listed above.
Fails found and fixed in the draft: 4 (no interrupted state was drawn; added),
6 (two phrasing sources for one step; collapsed to Rust `title`), 3 (a settings
toggle crept in; cut).
Ship as: the two tickets below, the frontend one QA-gated on Lacy.
Evidence needed: the recording in acceptance 1, stills for 3 to 6.

Fleet rule 15 is the Jobs Standard: start from what the person experiences,
remove what is not essential, demo it. Rule 32 is the fleet's approval rule:
the owner approves taste, voice and money before it merges; verifications are
QA's to sign. Both live in the fleet's private handbook, not in this repo.

## The two tickets

| Ticket | Owner | Scope | Gate |
|---|---|---|---|
| LAC-9644 | Backend Engineer | Rust section above: durable steps on both providers, `title`, `tool_use_id`, the scrubber and its test, terminal `stopped` results | Code review, LAC-9646 |
| LAC-9645 | Frontend Engineer | TypeScript section above: the block, the step row, the bar line, the deletions | QA with Lacy's approval, LAC-9647 |

Both are children of LAC-9618, which holds this spec and closes when both have
shipped in a release that a person has seen.
