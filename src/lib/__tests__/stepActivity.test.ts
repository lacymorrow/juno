import { describe, expect, it } from "vitest";
import {
  STEP_CLOCK_AFTER_MS,
  formatSeconds,
  middleTruncate,
  stepLine,
  stepResultLine,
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
      "Clicked Save",
    );
    expect(stepTitle(req({ ax_action: "left_click", ax_grounded: true, ax_role: "button" }))).toBe("Clicked a button");
    // Never the point on the screen.
    expect(stepTitle(req({ ax_action: "left_click", ax_grounded: false, ax_screen_coordinate: [430, 278] }))).toBe(
      "Clicked",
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

describe("stepResultLine", () => {
  it("prefers the sentence Rust sent", () => {
    expect(
      stepResultLine({
        content: "Ran git status",
        tool_output: "ignored",
        tool_name: "Bash",
        success: true,
      })
    ).toBe("Ran git status");
  });

  it("shows the first line of the error when Rust sent no sentence", () => {
    // LAC-9720 defect 2: the CLI puts the error in tool_output and sends no
    // content, and the row used to read a generic "Tool Bash failed."
    expect(
      stepResultLine({
        tool_output: "cat: /nope.txt: No such file or directory\nexit 1",
        tool_name: "Bash",
        success: false,
      })
    ).toBe("cat: /nope.txt: No such file or directory");
  });

  it("skips blank leading lines", () => {
    expect(
      stepResultLine({
        tool_output: "\n  \nnpm ERR! missing script: buidl\n",
        tool_name: "Bash",
        success: false,
      })
    ).toBe("npm ERR! missing script: buidl");
  });

  it("falls back to the generic line when there is no output to read", () => {
    expect(stepResultLine({ tool_name: "Bash", success: false })).toBe("Tool Bash failed.");
    expect(stepResultLine({ tool_output: "   ", tool_name: "Bash", success: false })).toBe(
      "Tool Bash failed."
    );
    expect(stepResultLine({ tool_output: { code: 1 }, tool_name: "Read", success: false })).toBe(
      "Tool Read failed."
    );
  });

  it("caps a long error by character and never splits an emoji", () => {
    const line = stepResultLine({
      tool_output: "😀".repeat(300),
      tool_name: "Bash",
      success: false,
    });
    const chars = Array.from(line);
    expect(chars.length).toBe(200);
    expect(chars[chars.length - 1]).toBe("…");
    expect(chars.slice(0, -1).every((c) => c === "😀")).toBe(true);
  });

  it("keeps a success generic: its output belongs behind the disclosure", () => {
    expect(
      stepResultLine({ tool_output: "a\nb\nc", tool_name: "Read", success: true })
    ).toBe("Tool Read executed successfully.");
  });

  it("truncates a very long error line", () => {
    const line = stepResultLine({
      tool_output: "x".repeat(400),
      tool_name: "Bash",
      success: false,
    });
    expect(line).toHaveLength(200);
    expect(line.endsWith("…")).toBe(true);
  });

  it("says what it can when the row carries no tool name", () => {
    expect(stepResultLine({ success: false })).toBe("The step failed.");
    expect(stepResultLine({ success: true })).toBe("The step finished.");
  });
});
