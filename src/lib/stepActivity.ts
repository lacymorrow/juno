import type { ChatMessage } from "@/types/chat";

/**
 * How long a step runs before it earns a clock, and how long the bar holds a
 * failed line. One number, here, imported by the activity block and every bar
 * look (chat-activity spec, LAC-9618).
 */
export const STEP_CLOCK_AFTER_MS = 2000;

/**
 * `unknown` is a stored result with no verdict (rows written before Rust kept
 * `success` / `stopped`). Drawn neutral: never green, never a failure.
 */
export type StepState = "running" | "done" | "failed" | "stopped" | "unknown";

const ACTION_VERB: Record<string, string> = {
  left_click: "Clicked",
  right_click: "Right-clicked",
  double_click: "Double-clicked",
  middle_click: "Middle-clicked",
};

/**
 * The computer-use phrase, kept in TS for this pass because `ax_*` is on the row.
 * Names the control when it has a name ("Clicked Save"), else its kind
 * ("Clicked a button"), else just the verb. Never the coordinates: a point on
 * the screen tells the person nothing about what was clicked.
 */
export function formatAxActionTitle(msg: ChatMessage): string | undefined {
  if (!msg.ax_action) return undefined;
  const verb = ACTION_VERB[msg.ax_action] ?? msg.ax_action;
  const label = msg.ax_label?.trim();
  if (label) return `${verb} ${label}`;
  if (msg.ax_grounded && msg.ax_role) {
    const article = /^[aeiou]/i.test(msg.ax_role) ? "an" : "a";
    return `${verb} ${article} ${msg.ax_role}`;
  }
  return verb;
}

/** A row that is one step of a run: a tool call, or a thought. */
export function isStepRow(msg: ChatMessage): boolean {
  return (
    msg.role === "tool_call_request" ||
    msg.role === "tool_call_result" ||
    msg.role === "thinking"
  );
}

/** A tool row that is a question to answer, not a step. It never joins a block. */
function isApproval(msg: ChatMessage): boolean {
  return msg.role === "tool_call_request" && msg.approval_state !== undefined;
}

/** True when this row belongs inside an activity block. */
export function isBlockRow(msg: ChatMessage): boolean {
  return isStepRow(msg) && !isApproval(msg);
}

/**
 * The step's state, read off the row. `stopped` is Rust's word (a terminal
 * result with `stopped: true`); nothing here decides it.
 */
export function stepState(msg: ChatMessage): StepState {
  if (msg.stopped) return "stopped";
  if (msg.success === undefined) {
    // A result is there but says nothing about how it went: neutral.
    if (
      msg.role === "tool_call_result" ||
      msg.result_content !== undefined ||
      msg.tool_output !== undefined
    ) {
      return "unknown";
    }
    return "running";
  }
  return msg.success ? "done" : "failed";
}

/** Rows from a backend that sends no `title` carry the sentence in `content`. */
function legacyDescription(msg: ChatMessage): string | undefined {
  const c = msg.content?.trim();
  return c && !c.startsWith("Using tool:") ? c : undefined;
}

/** `title ?? AX phrase ?? tool name`, per the spec. */
export function stepTitle(msg: ChatMessage): string {
  return (
    msg.title?.trim() ||
    formatAxActionTitle(msg) ||
    legacyDescription(msg) ||
    msg.tool_name ||
    "Using a tool"
  );
}

/** How much of an error line a step row carries. The row truncates in CSS too. */
const ERROR_LINE_MAX = 200;

/**
 * The line a finished step shows under its title.
 *
 * Rust's own sentence when it sent one. Otherwise, for a failure, the first
 * line of the tool's output — which is exactly where the error is: the Claude
 * CLI provider puts the `tool_result` text there (`tool_result_output` in
 * `claude_cli.rs`) and sends no `content`. Falling straight through to
 * "Tool Bash failed." threw away the only sentence worth reading
 * ("cat: /nope.txt: No such file or directory"), which is LAC-9720 defect 2.
 *
 * This formats what is already on the row; it decides nothing. A success with
 * no sentence keeps its generic line, because a step that worked has nothing
 * to say and its output belongs behind the disclosure.
 */
export function stepResultLine(result: {
  content?: string | null;
  tool_output?: unknown;
  tool_name?: string;
  success?: boolean;
}): string {
  const fromRust = result.content?.trim();
  if (fromRust) return fromRust;
  const name = result.tool_name?.trim();
  if (result.success) {
    return name ? `Tool ${name} executed successfully.` : "The step finished.";
  }
  const firstLine =
    typeof result.tool_output === "string"
      ? result.tool_output
          .split("\n")
          .map((line) => line.trim())
          .find((line) => line.length > 0)
      : undefined;
  if (!firstLine) return name ? `Tool ${name} failed.` : "The step failed.";
  // Count characters (code points), not UTF-16 units, so the cut never splits
  // an emoji or other astral character into a lone surrogate.
  const chars = Array.from(firstLine);
  return chars.length > ERROR_LINE_MAX
    ? `${chars.slice(0, ERROR_LINE_MAX - 1).join("")}…`
    : firstLine;
}

/** 0.3s under a second, then 9s, 12s, 1m 05s. */
export function formatSeconds(ms: number): string {
  const secs = Math.max(0, ms) / 1000;
  if (secs < 1) return `${Math.max(0.1, Math.floor(secs * 10) / 10)}s`;
  const whole = Math.floor(secs);
  if (whole < 60) return `${whole}s`;
  return `${Math.floor(whole / 60)}m ${String(whole % 60).padStart(2, "0")}s`;
}

/** Keep both ends so a file name keeps its extension. */
export function middleTruncate(text: string, max: number): string {
  const chars = Array.from(text);
  if (chars.length <= max || max < 5) return text;
  const keep = max - 1;
  const tail = Math.ceil(keep / 2);
  const head = keep - tail;
  return `${chars.slice(0, head).join("")}…${chars.slice(chars.length - tail).join("")}`;
}

export interface TurnActivity {
  /** Title of the newest running step (by arrival time), or null. */
  runningTool: string | null;
  /** When that step's request arrived, for its clock. */
  startedAt: number | null;
  /** "Thought for Ns" once a thinking block closed with a known length. */
  lastThought: string | null;
  /** Title of a step that just failed with nothing started after it. */
  failedTool: string | null;
  /** When that failure was recorded. */
  failedAt: number | null;
}

/**
 * What the bar needs from the rows since the last user message. Every look
 * reads this one function, so none of them re-derives "what is running".
 */
export function turnActivity(rows: ChatMessage[]): TurnActivity {
  let running: ChatMessage | null = null;
  let runningAt = -Infinity;
  let lastThought: string | null = null;
  let failed: ChatMessage | null = null;
  rows.forEach((m) => {
    if (m.role === "thinking") {
      lastThought =
        !m.isStreaming && m.duration_ms !== undefined
          ? `Thought for ${Math.max(1, Math.round(m.duration_ms / 1000))}s`
          : null;
      return;
    }
    if (m.role !== "tool_call_request" || isApproval(m)) return;
    const state = stepState(m);
    if (state === "running") {
      const at = m.requested_at ?? m.timestamp ?? 0;
      if (at >= runningAt) {
        running = m;
        runningAt = at;
      }
      failed = null;
    } else if (state === "failed") {
      failed = m;
    } else {
      failed = null;
    }
  });
  const r = running as ChatMessage | null;
  const f = failed as ChatMessage | null;
  return {
    runningTool: r ? stepTitle(r) : null,
    startedAt: r ? (r.requested_at ?? r.timestamp ?? null) : null,
    lastThought: r ? null : lastThought,
    failedTool: !r && f ? stepTitle(f) : null,
    failedAt: f ? (f.requested_at ?? f.timestamp ?? 0) + (f.duration_ms ?? 0) : null,
  };
}

/**
 * The bar's one line while a turn is in flight (spec table). Null means "no
 * step data, say what you said before the turn".
 */
export function stepLine(
  activity: Pick<TurnActivity, "runningTool" | "startedAt" | "lastThought"> &
    Partial<Pick<TurnActivity, "failedTool" | "failedAt">>,
  now: number,
  width = 44,
): string | null {
  if (activity.runningTool) {
    const elapsed = activity.startedAt ? now - activity.startedAt : 0;
    const title = middleTruncate(activity.runningTool, width);
    return elapsed >= STEP_CLOCK_AFTER_MS
      ? `${title} · ${formatSeconds(elapsed)}`
      : title;
  }
  if (
    activity.failedTool &&
    activity.failedAt &&
    now - activity.failedAt < STEP_CLOCK_AFTER_MS
  ) {
    return `Failed: ${middleTruncate(activity.failedTool, width)}`;
  }
  return activity.lastThought ?? null;
}

/** The fields every look's `Turn` gains, from the rows after the last question. */
export function turnActivityFields(messages: ChatMessage[], start: number) {
  const a = turnActivity(messages.slice(start + 1));
  return {
    runningTool: a.runningTool,
    startedAt: a.startedAt,
    lastThought: a.lastThought,
    failedTool: a.failedTool,
    failedAt: a.failedAt,
  };
}

/** The same fields for a whole conversation: finds the last question itself. */
export function conversationActivity(messages: ChatMessage[]) {
  let start = -1;
  for (let i = messages.length - 1; i >= 0; i -= 1) {
    if (messages[i].role === "user") {
      start = i;
      break;
    }
  }
  return turnActivityFields(messages, start);
}
