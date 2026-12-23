import { describe, expect, it } from "vitest";
import { flameForState } from "../barFlame";
import { UI } from "@/lib/constants.generated";

const SESSION_COLOURS = ["#0A84FF", "#FF9F0A", "#30D158", "#FF375F", "#BF5AF2"];
const LIT_STATES = [
  UI.BAR_STATES_DICTATION_READY,
  UI.BAR_STATES_DICTATING,
  UI.BAR_STATES_TRANSCRIBING,
  UI.BAR_STATES_LISTENING,
  UI.BAR_STATES_ALWAYS_LISTENING,
  UI.BAR_STATES_ERROR,
  UI.BAR_STATES_AGENT_RESPONDING,
];

describe("flameForState", () => {
  it("the flame is the session colour in every state, for every session colour", () => {
    for (const colour of SESSION_COLOURS) {
      for (const state of LIT_STATES) {
        expect(flameForState(state, true, colour)?.color).toBe(colour);
      }
      expect(flameForState(UI.BAR_STATES_LOADING, true, colour, { kind: "approval" })?.color).toBe(colour);
      expect(flameForState(UI.BAR_STATES_LOADING, true, colour, { kind: "retry", attempt: 3, max: 3 })?.color).toBe(colour);
    }
  });

  it("an error is flagged by rate and a short accent, not by repainting", () => {
    const error = flameForState(UI.BAR_STATES_ERROR, false, "#0A84FF");
    const working = flameForState(UI.BAR_STATES_LOADING, true, "#0A84FF");
    expect(error?.breath?.periodMs).toBeLessThan(working?.breath?.periodMs ?? 0);
    expect(error?.accent?.color).toBe("#FF453A");
    expect(error?.accent?.durationMs).toBeLessThan(1000);
  });

  it("dictation is quieter than listening and carries the green only as an accent", () => {
    const dictating = flameForState(UI.BAR_STATES_DICTATING, false, "#0A84FF");
    const listening = flameForState(UI.BAR_STATES_LISTENING, false, "#0A84FF");
    expect(dictating?.intensity).toBeLessThan(listening?.intensity ?? 0);
    expect(dictating?.accent?.color).toBe("#30D158");
  });

  it("retrying stretches the breath and eases the glow, and keeps the colour", () => {
    const first = flameForState(UI.BAR_STATES_LOADING, true, "#BF5AF2", { kind: "retry", attempt: 1, max: 3 });
    const last = flameForState(UI.BAR_STATES_LOADING, true, "#BF5AF2", { kind: "retry", attempt: 3, max: 3 });
    expect(last?.breath?.periodMs).toBe(8000);
    expect(last?.intensity).toBeCloseTo((first?.intensity ?? 0) * 0.6, 5);
  });

  it("an error outranks an approval, which outranks the mic and working states", () => {
    expect(flameForState(UI.BAR_STATES_ERROR, true, "#0A84FF", { kind: "approval" })?.accent?.key).toBe("error");
    expect(flameForState(UI.BAR_STATES_LISTENING, true, "#0A84FF", { kind: "approval" })?.accent?.key).toBe("approval");
  });

  it("is dark at rest", () => {
    expect(flameForState(UI.BAR_STATES_DEFAULT, false, "#0A84FF")).toBeNull();
  });
});
