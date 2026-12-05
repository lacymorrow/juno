import { invoke } from "@tauri-apps/api/core";

import { COMMANDS } from "@/lib/constants.generated";

/**
 * Every window's console, in Juno's log.
 *
 * `console.*` calls and uncaught errors are still printed where they were,
 * and are also sent to Rust (`frontend_log`), which writes them into
 * ~/Library/Logs/Juno as `[Web:<window>] …` lines between Rust's own. A page
 * that decided something on its own used to leave no trace there, so the log
 * could not show the front end and the back end disagreeing.
 *
 * Ordinary lines are batched, so a chatty page costs one IPC call a second,
 * not one per line. An error goes at once, taking whatever was queued before it.
 *
 * A runaway page is bounded three ways: a line identical to the one before it
 * is counted instead of sent, only a few errors per `FLUSH_MS` skip the batch,
 * and each page has a character budget that refills slowly. The last one is
 * what stops a loop whose text keeps changing from filling the day's log file
 * and silencing Rust's own lines.
 *
 * Token shapes are scrubbed before a line leaves the page (`scrubSecrets`),
 * and a `SyntaxError` is written without its message or stack, because a JSON
 * parse error quotes the text it choked on. Both are a net under the logging
 * rule, not a replacement for it: the scrubber knows a few key formats and
 * nothing about what the person typed or said.
 *
 * All of that depends on the shipped bundle still containing the `console.*`
 * calls, which is a build setting, not a local decision. Terser's
 * `drop_console` had been on since 2025-07-01, 16 months before this module
 * existed and back when nothing read console output, so it was never wrong
 * until this was written on top of it. For the 30 releases that followed, a
 * shipped Juno forwarded nothing but uncaught errors and unhandled
 * rejections, and the only thing that said otherwise was the paragraph above
 * (LAC-9328). `vite.config.ts` says why it stays off now, and
 * `__tests__/forwardLogs.build.test.ts` is what fails if it comes back.
 */

type Level = "error" | "warn" | "info" | "log" | "debug";
export interface LogEntry {
  level: Level;
  message: string;
}
type Send = (entries: LogEntry[]) => Promise<unknown>;

const LEVELS: Level[] = ["error", "warn", "info", "log", "debug"];
/**
 * How long ordinary lines gather before they go to Rust together. The timer
 * runs only while something is queued, so an idle page sends nothing. Errors
 * do not wait (see `enqueue`): they are the lines a crash would lose.
 */
export const FLUSH_MS = 1000;
/** Lines kept per flush; past it a page is looping and one note says so. */
export const MAX_PER_FLUSH = 200;
/** Characters kept per argument (Rust caps the whole line too). */
const MAX_ARG_CHARS = 2000;
/** Errors per `FLUSH_MS` that are sent at once; later ones join the batch. */
export const MAX_URGENT_PER_WINDOW = 10;
/** Characters a page may send in one burst. */
export const BUDGET_CHARS = 256_000;
/** What the budget regains each second: about 35M characters over a whole day. */
export const REFILL_CHARS_PER_SECOND = 400;
/**
 * What the log file adds to every line (time, level, window label), charged to
 * the budget with the message. Without it a loop of very short lines writes
 * several times the budget and still reaches the day cap.
 */
export const LINE_OVERHEAD_CHARS = 100;
/** How much of a repeated line the repeat note quotes. */
const REPEAT_QUOTE_CHARS = 120;

/**
 * What may come right before `sk-` or `Bearer`. Not `\b`: serialized text
 * writes a newline as backslash + `n`, and `_` or `%3D` can run straight into a
 * key. A captured group, not a lookbehind, which older WebKit cannot parse.
 */
const BEFORE = String.raw`(^|[^A-Za-z0-9]|\\[nrtfb]|%[0-9A-Fa-f]{2})`;

const SECRET_SHAPES: [RegExp, string][] = [
  [new RegExp(String.raw`${BEFORE}Bearer(?:\s|\\[nrt])+[A-Za-z0-9._~+/=-]{8,}`, "gi"), "$1Bearer [redacted]"],
  // GitHub: classic, OAuth, app and refresh tokens, then fine-grained ones. An
  // app token can carry a JWT, so the dotted parts go with it. No boundary: the
  // prefix is distinctive enough on its own.
  [/(?:gh[pousr]_|github_pat_)[A-Za-z0-9_-]{8,}(?:\.[A-Za-z0-9_-]+)*/g, "[redacted]"],
  // OpenAI and Anthropic. The boundary keeps "task-…" and "disk-…" intact.
  [new RegExp(String.raw`${BEFORE}sk-[A-Za-z0-9_-]{8,}`, "g"), "$1[redacted]"],
  // ElevenLabs.
  [/sk_[A-Fa-f0-9]{32,}/g, "[redacted]"],
  // Google API keys.
  [/AIza[A-Za-z0-9_-]{20,}/g, "[redacted]"],
];

/** Replace anything shaped like a credential. */
export function scrubSecrets(text: string): string {
  return SECRET_SHAPES.reduce((out, [shape, mask]) => out.replace(shape, mask), text);
}

/** Stands in for a `SyntaxError`, whose message can quote a pasted token. */
export const SYNTAX_ERROR_NOTE = "SyntaxError (message withheld: it can quote the text that failed to parse)";

/** One console argument as text: strings as they are, errors with their stack. */
export function formatArg(arg: unknown): string {
  let text: string;
  if (typeof arg === "string") text = arg;
  else if (arg instanceof SyntaxError) text = SYNTAX_ERROR_NOTE;
  else if (arg instanceof Error) text = arg.stack ? `${arg.name}: ${arg.message} ${arg.stack}` : `${arg.name}: ${arg.message}`;
  else if (arg === undefined) text = "undefined";
  else if (typeof arg === "function") text = `[function ${arg.name || "anonymous"}]`;
  else {
    try {
      text = JSON.stringify(arg) ?? String(arg);
    } catch {
      text = String(arg);
    }
  }
  // Scrub first: a cut through a key leaves a piece too short to be recognised.
  text = scrubSecrets(text);
  return text.length > MAX_ARG_CHARS ? `${text.slice(0, MAX_ARG_CHARS)}…` : text;
}

export function formatArgs(args: unknown[]): string {
  return args.map(formatArg).join(" ");
}

/** Whether this page should forward: a real Tauri window, not a preview frame. */
function shouldForward(): boolean {
  if (typeof window === "undefined") return false;
  if (window.self !== window.top) return false;
  return "__TAURI_INTERNALS__" in window;
}

const defaultSend: Send = (entries) => invoke(COMMANDS.APP_FRONTEND_LOG, { entries });

/**
 * Start forwarding. Returns the undo, for tests. Installing twice is a no-op
 * returning the first undo, so a hot reload cannot double every line.
 */
let installed: (() => void) | null = null;
export function installForwardLogs(send: Send = defaultSend, force = false): () => void {
  if (installed) return installed;
  if (!force && !shouldForward()) return () => {};

  let queue: LogEntry[] = [];
  let dropped = 0;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let last: LogEntry | null = null;
  let repeats = 0;
  let budget = BUDGET_CHARS;
  let refilledAt = Date.now();
  let urgentWindowAt = 0;
  let urgentSent = 0;

  const spend = (chars: number): boolean => {
    const now = Date.now();
    // A clock set backwards must not take budget away.
    const elapsed = Math.max(0, now - refilledAt);
    budget = Math.min(BUDGET_CHARS, budget + (elapsed / 1000) * REFILL_CHARS_PER_SECOND);
    refilledAt = now;
    if (chars > budget) return false;
    budget -= chars;
    return true;
  };
  /** Say how often the last line came again, ahead of whatever follows it. */
  const noteRepeats = () => {
    if (!last || repeats === 0) return;
    const quote = last.message.slice(0, REPEAT_QUOTE_CHARS);
    const message = `Last line repeated ${repeats} more times: ${quote}`;
    repeats = 0;
    // The note is written to the file like any line, so it is paid for too.
    if (spend(message.length + LINE_OVERHEAD_CHARS)) queue.push({ level: last.level, message });
    else dropped += 1;
  };
  const mayJumpQueue = (): boolean => {
    const now = Date.now();
    if (Math.abs(now - urgentWindowAt) >= FLUSH_MS) {
      urgentWindowAt = now;
      urgentSent = 0;
    }
    urgentSent += 1;
    return urgentSent <= MAX_URGENT_PER_WINDOW;
  };

  const flush = () => {
    if (timer !== null) clearTimeout(timer);
    timer = null;
    noteRepeats();
    if (dropped > 0) queue.push({ level: "warn", message: `${dropped} more console lines dropped (this page is logging too fast)` });
    if (queue.length === 0) return;
    const batch = queue;
    queue = [];
    dropped = 0;
    // Never logged on failure: that would feed the queue it just emptied.
    send(batch).catch(() => {});
  };
  const flushLater = () => {
    if (timer === null) timer = setTimeout(flush, FLUSH_MS);
  };
  const enqueue = (level: Level, text: string) => {
    const message = scrubSecrets(text);
    if (last && last.level === level && last.message === message) {
      repeats += 1;
      flushLater();
      return;
    }
    noteRepeats();
    if (queue.length >= MAX_PER_FLUSH || !spend(message.length + LINE_OVERHEAD_CHARS)) {
      dropped += 1;
      last = null;
      flushLater();
      return;
    }
    last = { level, message };
    queue.push(last);
    if (level === "error" && mayJumpQueue()) flush();
    else flushLater();
  };

  const originals = new Map<Level, (...args: unknown[]) => void>();
  for (const level of LEVELS) {
    const original = console[level].bind(console);
    originals.set(level, original);
    console[level] = (...args: unknown[]) => {
      original(...args);
      enqueue(level, formatArgs(args));
    };
  }

  const onError = (event: ErrorEvent) => {
    const where = event.filename ? ` (${event.filename}:${event.lineno}:${event.colno})` : "";
    if (event.error instanceof SyntaxError) return enqueue("error", `Uncaught ${SYNTAX_ERROR_NOTE}${where}`);
    const stack = event.error instanceof Error && event.error.stack ? ` ${event.error.stack}` : "";
    enqueue("error", `Uncaught ${event.message}${where}${stack}`);
  };
  const onRejection = (event: PromiseRejectionEvent) => {
    enqueue("error", `Unhandled rejection: ${formatArg(event.reason)}`);
  };
  // A window closing must not lose its last lines.
  const onHide = () => flush();
  window.addEventListener("error", onError);
  window.addEventListener("unhandledrejection", onRejection);
  window.addEventListener("pagehide", onHide);

  installed = () => {
    for (const [level, original] of originals) console[level] = original;
    window.removeEventListener("error", onError);
    window.removeEventListener("unhandledrejection", onRejection);
    window.removeEventListener("pagehide", onHide);
    flush();
    installed = null;
  };
  return installed;
}
