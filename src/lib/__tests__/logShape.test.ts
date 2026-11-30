import { describe, expect, it } from "vitest";

import { shapeOf } from "@/lib/logShape";

/**
 * `shapeOf` is what an untyped payload gets logged as instead of itself. Its
 * one job is to describe a value without reading any of it, so the tests that
 * matter are the ones that would catch a value getting through (LAC-9338).
 */
describe("shapeOf", () => {
  it("names an object's keys and none of its values", () => {
    const token = "ghp_LAC9338SENTINELdoNotLog0123456789";
    const out = shapeOf({ GITHUB_PERSONAL_ACCESS_TOKEN: token, enabled: true });

    expect(out).toBe("{GITHUB_PERSONAL_ACCESS_TOKEN,enabled}");
    expect(out).not.toContain(token);
  });

  it("does not recurse, so a nested secret cannot come through", () => {
    const token = "ghp_LAC9338SENTINELdoNotLog0123456789";
    const out = shapeOf({ servers: [{ environment_variables: { TOKEN: token } }] });

    expect(out).toBe("{servers}");
    expect(out).not.toContain(token);
    expect(out).not.toContain("TOKEN");
  });

  it("gives a string its length rather than its text", () => {
    expect(shapeOf("hunter2")).toBe("string(7)");
    expect(shapeOf("")).toBe("string(0)");
  });

  it("gives an array its length", () => {
    expect(shapeOf(["-y", "--token=secret"])).toBe("array(2)");
    expect(shapeOf([])).toBe("array(0)");
  });

  it("distinguishes an empty object from a missing one", () => {
    // Three different bugs, and a log line that called them all "{}" would
    // hide two of them.
    expect(shapeOf({})).toBe("{}");
    expect(shapeOf(null)).toBe("null");
    expect(shapeOf(undefined)).toBe("undefined");
  });

  it("names an error by its type, leaving the message to console.error", () => {
    expect(shapeOf(new TypeError("boom"))).toBe("Error(TypeError)");
  });

  it("reports a primitive's type, not its value", () => {
    expect(shapeOf(42)).toBe("number");
    expect(shapeOf(true)).toBe("boolean");
  });
});
