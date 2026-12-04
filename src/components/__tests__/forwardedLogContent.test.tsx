import { readFileSync } from "node:fs";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import WakeWordTesting from "@/components/devtools/WakeWordTesting";
import { COMMANDS } from "@/lib/constants.generated";

/** Every console line is written to disk (forwardLogs), so content stays out. */

const SPOKEN = "open my bank statement";
const WAKE_WORD = "hey rosebud";

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
  emit: vi.fn(),
}));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn((command: string) => {
    // The panel loads these three on mount.
    if (command === COMMANDS.ALWAYS_LISTENING_GET_ALWAYS_LISTENING_STATUS) return Promise.resolve(false);
    if (command === COMMANDS.ALWAYS_LISTENING_GET_ALWAYS_LISTENING_SENSITIVITY) return Promise.resolve(0.5);
    if (command === COMMANDS.ALWAYS_LISTENING_GET_ALWAYS_LISTENING_WAKE_WORDS) return Promise.resolve([]);
    if (command === COMMANDS.ALWAYS_LISTENING_DEBUG_ALWAYS_LISTENING_STATUS)
      return Promise.resolve({
        app_state: { is_active: true, sensitivity: 0.5, wake_words: [WAKE_WORD] },
        plugin_state: { plugin_available: true, plugin_active: true, plugin_wake_words: [WAKE_WORD] },
      });
    if (command === COMMANDS.ALWAYS_LISTENING_TEST_WHISPER_MODEL)
      return Promise.resolve({
        engine_name: "whisper",
        engine_initialized: true,
        model_exists: true,
        model_path: "/Users/someone/model.bin",
        wake_words: [WAKE_WORD],
        transcription_test: `SUCCESS: text: '${SPOKEN}'`,
      });
    if (command === COMMANDS.ALWAYS_LISTENING_FORCE_TRANSCRIPTION_TEST)
      return Promise.resolve({ status: "requested", message: SPOKEN });
    return Promise.resolve({});
  }),
}));

describe("what reaches the forwarded log", () => {
  afterEach(() => vi.restoreAllMocks());

  it.each([
    [/debug status/i, "Always Listening Debug Info:"],
    [/test whisper/i, "Whisper Model Test Result:"],
    [/force transcription/i, "Force Transcription Test Result:"],
  ])("the %s button logs no transcript, wake word or path", async (button, label) => {
    const log = vi.spyOn(console, "log").mockImplementation(() => {});
    render(<WakeWordTesting loadingStates={{} as never} setLoadingStates={vi.fn()} />);
    fireEvent.click(screen.getByRole("button", { name: button }));
    await waitFor(() => expect(log.mock.calls.some(([first]) => first === label)).toBe(true));
    const written = JSON.stringify(log.mock.calls);
    expect(written).not.toContain(SPOKEN);
    expect(written).not.toContain(WAKE_WORD);
    expect(written).not.toContain("/Users/");
  });

  it("App logs the length of a query, never the query", () => {
    const source = readFileSync("src/App.tsx", "utf8");
    const calls = source.match(/console\.\w+\([^;]*;/g) ?? [];
    expect(calls.length).toBeGreaterThan(5);
    // A query named bare, as an argument or an interpolation.
    const bare = /(,\s*|\$\{\s*)(query|trimmedPrompt|prompt|text)\s*(\}|,|\))/;
    expect(calls.filter((call) => bare.test(call))).toEqual([]);
  });
});
