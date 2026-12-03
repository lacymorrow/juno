import { describe, expect, it } from "vitest";

import { findPastedKey } from "@/lib/pastedKey";

const ANT = "sk-ant-api03-" + "a1B2".repeat(10);
const OAI = "sk-proj-" + "c3D4".repeat(10);
const GEM = "AIza" + "e5F6".repeat(9);

describe("findPastedKey", () => {
  it("reads a bare key from each provider", () => {
    expect(findPastedKey(ANT)).toEqual({ key: ANT, provider: { id: "anthropic", name: "Anthropic" } });
    expect(findPastedKey(OAI)?.provider.id).toBe("openai");
    expect(findPastedKey(GEM)?.provider.id).toBe("gemini");
  });

  it("finds the key inside the message it came in", () => {
    const message = `Hey! Here's your key for Juno:\n\n  "${ANT}".\n\nDon't share it. Lacy`;
    expect(findPastedKey(message)?.key).toBe(ANT);
  });

  it("leaves the character before the key out of it", () => {
    for (const before of [" ", "\n", "=", ":", "(", "`"]) {
      expect(findPastedKey(`x${before}${ANT}`)?.key).toBe(ANT);
      expect(findPastedKey(`x${before}${OAI}`)?.key).toBe(OAI);
      expect(findPastedKey(`x${before}${GEM}`)?.key).toBe(GEM);
    }
  });

  it("finds a real key that follows a look-alike word", () => {
    expect(findPastedKey(`the risk-assessment-for-the-project key: ${OAI}`)?.key).toBe(OAI);
  });

  it("finds nothing in ordinary text", () => {
    expect(findPastedKey("")).toBeNull();
    expect(findPastedKey("my password is hunter2, ask-me later")).toBeNull();
    expect(findPastedKey("sk-short")).toBeNull();
  });

  it("does not mistake an ordinary word for a key", () => {
    expect(findPastedKey("the risk-assessment-for-the-project is attached")).toBeNull();
    expect(findPastedKey("task-force-alpha-bravo-charlie")).toBeNull();
    expect(findPastedKey("xAIza" + "e5F6".repeat(9))).toBeNull();
  });

  // LAC-9512: "sk-ant-" plus 16 to 19 characters is too short for the Anthropic
  // pattern and long enough for the OpenAI one, so a half-typed or truncated
  // Anthropic key was sent to OpenAI to be checked.
  it("never reads any part of an Anthropic key as an OpenAI key", () => {
    for (let length = 1; length <= ANT.length; length++) {
      const partial = ANT.slice(0, length);
      expect(findPastedKey(partial)?.provider.id, partial).not.toBe("openai");
      expect(findPastedKey(`key: ${partial}`)?.provider.id, partial).not.toBe("openai");
    }
  });

  it("still finds an OpenAI key that follows a truncated Anthropic one", () => {
    expect(findPastedKey(`${ANT.slice(0, 24)} then ${OAI}`)?.key).toBe(OAI);
  });
});
