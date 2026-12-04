import { describe, expect, it } from "vitest";
import {
  STEP_CLOCK_AFTER_MS,
  formatSeconds,
  middleTruncate,
  stepErrorLine,
  stepLine,
  stepState,
  stepTitle,
  turnActivity,
} from "../stepActivity";
import type { ChatMessage } from "@/types/chat";

const req = (over: Partial<ChatMessage>): ChatMessage => ({
  role: "tool_call_request",
  content: "Using tool: x",
  tool_name: "x",
  ...over,
});

describe("stepTitle", () => {
  it("prefers Rust's title, then the AX phrase, then the old sentence, then the tool", () => {
    expect(stepTitle(req({ title: "Reading cleanup.rs" }))).toBe("Reading cleanup.rs");
    expect(stepTitle(req({ ax_action: "left_click", ax_grounded: true, ax_role: "button", ax_label: "Save" }))).toBe(
      "Clicked button 'Save'",
    );
    expect(stepTitle(req({ content: "Opening Safari" }))).toBe("Opening Safari");
    expect(stepTitle(req({}))).toBe("x");
  });
});

describe("stepState", () => {
  it("reads stopped off the row and never decides it", () => {
    expect(stepState(req({}))).toBe("running");
    expect(stepState(req({ success: true }))).toBe("done");
    expect(stepState(req({ success: false }))).toBe("failed");
    expect(stepState(req({ success: false, stopped: true }))).toBe("stopped");
  });
});

describe("turnActivity and stepLine", () => {
  it("names the newest running request by arrival time, with its clock after the threshold", () => {
    const a = turnActivity([
      req({ title: "Reading a.rs", requested_at: 1000 }),
      req({ title: "Reading b.rs", requested_at: 5000 }),
    ]);
    expect(a.runningTool).toBe("Reading b.rs");
    expect(stepLine(a, 5000 + STEP_CLOCK_AFTER_MS - 1)).toBe("Reading b.rs");
    expect(stepLine(a, 14000)).toBe("Reading b.rs · 9s");
  });

  it("holds a failed line for the threshold, then lets go", () => {
    const a = turnActivity([req({ title: "Running `cargo test`", requested_at: 0, success: false, duration_ms: 100 })]);
    expect(stepLine(a, 500)).toBe("Failed: Running `cargo test`");
    expect(stepLine(a, 100 + STEP_CLOCK_AFTER_MS + 1)).toBeNull();
  });

  it("says nothing without step data, so the look keeps its own words", () => {
    expect(stepLine(turnActivity([]), 1)).toBeNull();
  });
});

describe("formatting", () => {
  it("formats seconds and truncates in the middle", () => {
    expect(formatSeconds(300)).toBe("0.3s");
    expect(formatSeconds(9400)).toBe("9s");
    expect(formatSeconds(65000)).toBe("1m 05s");
    const t = middleTruncate("src-tauri/src/agent/providers/cleanup_long_name.rs", 24);
    expect(t.length).toBe(24);
    expect(t.endsWith("name.rs")).toBe(true);
  });
});

describe("a stored result with no verdict", () => {
  it("is neutral: not running, not done, not failed", () => {
    expect(stepState({ role: "tool_call_result", content: "ok" })).toBe("unknown");
    expect(stepState(req({ result_content: "ok" }))).toBe("unknown");
    expect(turnActivity([req({ title: "Reading a.rs", result_content: "ok" })]).runningTool).toBeNull();
  });
});

describe("stepErrorLine", () => {
  const failed = (extra: Partial<ChatMessage>): ChatMessage =>
    ({
      role: "tool_call_request",
      tool_name: "Bash",
      success: false,
      result_content: "Tool Bash failed.",
      ...extra,
    }) as ChatMessage;

  it("shows the first line of the real error, not the generic fallback", () => {
    const msg = failed({
      tool_output: "cat: /Users/x/nonexistent.txt: No such file or directory\nexit 1",
    });
    expect(stepErrorLine(msg)).toBe("cat: /Users/x/nonexistent.txt: No such file or directory");
  });

  it("reads an error field from an object output", () => {
    expect(stepErrorLine(failed({ tool_output: { error: "\n boom\nmore" } }))).toBe("boom");
  });

  it("falls back to the result text when there is no output", () => {
    expect(stepErrorLine(failed({}))).toBe("Tool Bash failed.");
  });
});
