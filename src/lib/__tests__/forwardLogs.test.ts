import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  BUDGET_CHARS,
  FLUSH_MS,
  LINE_OVERHEAD_CHARS,
  MAX_PER_FLUSH,
  MAX_URGENT_PER_WINDOW,
  REFILL_CHARS_PER_SECOND,
  formatArg,
  installForwardLogs,
  scrubSecrets,
  type LogEntry,
} from "@/lib/forwardLogs";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(() => Promise.resolve()) }));

describe("forwardLogs", () => {
  let sent: LogEntry[][];
  let undo: () => void;
  const send = vi.fn((entries: LogEntry[]) => {
    sent.push(entries);
    return Promise.resolve();
  });

  beforeEach(() => {
    vi.useFakeTimers();
    sent = [];
    send.mockClear();
    // Keep the test output quiet; the originals are what the wrapper calls.
    for (const level of ["error", "warn", "info", "log", "debug"] as const) {
      vi.spyOn(console, level).mockImplementation(() => {});
    }
    undo = installForwardLogs(send, true);
  });
  afterEach(() => {
    undo();
    vi.restoreAllMocks();
    vi.useRealTimers();
  });

  it("sends a tick's console lines to Rust together, with their levels", () => {
    console.info("[Island] opened", { face: "chat" });
    console.warn("careful");
    vi.advanceTimersByTime(FLUSH_MS - 1);
    expect(send).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(sent).toEqual([
      [
        { level: "info", message: '[Island] opened {"face":"chat"}' },
        { level: "warn", message: "careful" },
      ],
    ]);
  });

  it("sends an error at once, with whatever was queued before it", () => {
    console.log("before");
    console.error("broke");
    expect(sent).toEqual([
      [
        { level: "log", message: "before" },
        { level: "error", message: "broke" },
      ],
    ]);
  });

  it("forwards uncaught errors and unhandled rejections without waiting", () => {
    window.dispatchEvent(new ErrorEvent("error", { message: "boom", filename: "bar.js", lineno: 3, colno: 7 }));
    const rejection = new Event("unhandledrejection") as PromiseRejectionEvent;
    Object.defineProperty(rejection, "reason", { value: new Error("nope") });
    window.dispatchEvent(rejection);
    expect(sent[0]).toEqual([{ level: "error", message: "Uncaught boom (bar.js:3:7)" }]);
    expect(sent[1][0].level).toBe("error");
    expect(sent[1][0].message).toContain("Unhandled rejection: Error: nope");
  });

  it("caps a runaway page and says how much it dropped", () => {
    for (let i = 0; i < MAX_PER_FLUSH + 5; i++) console.log(`line ${i}`);
    vi.advanceTimersByTime(FLUSH_MS);
    const [batch] = sent;
    expect(batch).toHaveLength(MAX_PER_FLUSH + 1);
    expect(batch[MAX_PER_FLUSH].message).toContain("5 more console lines dropped");
  });

  it("a failed send is not logged back into the queue", async () => {
    send.mockImplementationOnce(() => Promise.reject(new Error("ipc down")));
    console.error("first");
    vi.advanceTimersByTime(FLUSH_MS);
    await Promise.resolve();
    vi.advanceTimersByTime(FLUSH_MS);
    expect(send).toHaveBeenCalledTimes(1);
  });

  it("counts a looping error instead of sending it every time", () => {
    for (let i = 0; i < 1000; i++) console.error("same failure");
    expect(send).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(FLUSH_MS);
    expect(sent[1]).toEqual([{ level: "error", message: "Last line repeated 999 more times: same failure" }]);
  });

  it("puts the repeat count ahead of the line that broke the run", () => {
    console.log("a");
    console.log("a");
    console.log("b");
    vi.advanceTimersByTime(FLUSH_MS);
    expect(sent[0].map((e) => e.message)).toEqual(["a", "Last line repeated 1 more times: a", "b"]);
  });

  it("lets only a few errors per window skip the batch", () => {
    for (let i = 0; i < MAX_URGENT_PER_WINDOW + 50; i++) console.error(`failure ${i}`);
    expect(send).toHaveBeenCalledTimes(MAX_URGENT_PER_WINDOW);
    vi.advanceTimersByTime(FLUSH_MS);
    expect(send).toHaveBeenCalledTimes(MAX_URGENT_PER_WINDOW + 1);
    expect(sent[MAX_URGENT_PER_WINDOW]).toHaveLength(50);
    // A new window: the next error goes at once again.
    console.error("later");
    expect(send).toHaveBeenCalledTimes(MAX_URGENT_PER_WINDOW + 2);
  });

  it("bounds a loop whose text keeps changing, then recovers", () => {
    const seconds = 600;
    const filler = "x".repeat(1000);
    for (let s = 0; s < seconds; s++) {
      for (let i = 0; i < 100; i++) console.error(`${s}:${i} ${filler}`);
      vi.advanceTimersByTime(FLUSH_MS);
    }
    const lines = sent.flat().filter((e) => e.message.includes(filler));
    const chars = lines.reduce((total, e) => total + e.message.length, 0);
    expect(chars).toBeLessThanOrEqual(BUDGET_CHARS + seconds * REFILL_CHARS_PER_SECOND);
    expect(sent.flat().some((e) => e.message.includes("console lines dropped"))).toBe(true);

    vi.advanceTimersByTime((BUDGET_CHARS / REFILL_CHARS_PER_SECOND) * 1000);
    sent.length = 0;
    console.error("after the storm");
    expect(sent).toEqual([[{ level: "error", message: "after the storm" }]]);
  });

  it("counts what the file adds to a line, so short lines are bounded too", () => {
    const seconds = 600;
    for (let s = 0; s < seconds; s++) {
      for (let i = 0; i < 100; i++) console.log(`tick ${s}:${i}`);
      vi.advanceTimersByTime(FLUSH_MS);
    }
    const lines = sent.flat().filter((e) => e.message.startsWith("tick "));
    const written = lines.reduce((total, e) => total + e.message.length + LINE_OVERHEAD_CHARS, 0);
    expect(written).toBeLessThanOrEqual(BUDGET_CHARS + seconds * REFILL_CHARS_PER_SECOND);
  });

  it("scrubs tokens from error objects, uncaught errors and split arguments", () => {
    const token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    console.error("request failed", new Error(`401 for ${token}`));
    console.error("header", "Bearer", "abc123def456ghi789");
    window.dispatchEvent(new ErrorEvent("error", { message: "bad key sk-ant-api03-abcdefgh_ijklmnop" }));
    const text = JSON.stringify(sent);
    expect(text).not.toContain(token);
    expect(text).not.toContain("abc123def456ghi789");
    expect(text).not.toContain("sk-ant-api03");
    expect(text).toContain("401 for [redacted]");
    expect(text).toContain("header Bearer [redacted]");
  });

  it("flushes what is left when the page goes away", () => {
    console.log("last words");
    window.dispatchEvent(new Event("pagehide"));
    expect(sent).toEqual([[{ level: "log", message: "last words" }]]);
  });
});

describe("formatArg", () => {
  it("keeps strings, names errors, survives circular objects", () => {
    expect(formatArg("plain")).toBe("plain");
    expect(formatArg(new TypeError("bad"))).toMatch(/^TypeError: bad/);
    const loop: Record<string, unknown> = {};
    loop.self = loop;
    expect(formatArg(loop)).toBe("[object Object]");
    expect(formatArg(undefined)).toBe("undefined");
  });
});

describe("scrubSecrets", () => {
  it.each([
    "ghp_0123456789abcdefghij",
    "gho_0123456789abcdefghij",
    "ghs_0123456789abcdefghij",
    "github_pat_11ABCDEFG0123456789_abcdefghij",
    "sk-proj-0123456789abcdefghij",
    "sk-ant-api03-0123456789-abcdefghij",
    "AIzaSyA0123456789abcdefghijklmnopqrstu",
  ])("removes %s", (token) => {
    expect(scrubSecrets(`{"token":"${token}"}`)).toBe('{"token":"[redacted]"}');
  });

  it("keeps the word Bearer and drops what follows it", () => {
    expect(scrubSecrets("Authorization: bearer eyJhbGciOi.eyJzdWIi.sig-_=")).toBe("Authorization: Bearer [redacted]");
  });

  it("leaves ordinary text alone", () => {
    const text = "task-runner-finished disk-usage-report risk-level=high ghp_ sk- Bearer of news";
    expect(scrubSecrets(text)).toBe(text);
  });
});
