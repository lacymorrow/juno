import { describe, expect, it } from "vitest";
import { scrollFadeMask } from "../useScrollFade";

const box = (scrollTop: number, scrollHeight = 144, clientHeight = 72) => ({
  scrollTop,
  scrollHeight,
  clientHeight,
});

describe("scrollFadeMask", () => {
  it("leaves a box whose text fits alone", () => {
    expect(scrollFadeMask(box(0, 72))).toBeUndefined();
  });

  it("fades the bottom when there is more below", () => {
    expect(scrollFadeMask(box(0))).toBe(
      "linear-gradient(to bottom, black, black calc(100% - 14px), transparent)",
    );
  });

  it("fades the top at the end of the text", () => {
    expect(scrollFadeMask(box(72))).toBe(
      "linear-gradient(to bottom, transparent, black 14px, black)",
    );
  });

  it("fades both edges in the middle", () => {
    expect(scrollFadeMask(box(36))).toBe(
      "linear-gradient(to bottom, transparent, black 14px, black calc(100% - 14px), transparent)",
    );
  });
});
