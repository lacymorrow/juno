import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useAutoGrowTextarea } from "@/hooks/useAutoGrowTextarea";

let resized: () => void = () => {};
const disconnect = vi.fn();

beforeEach(() => {
  vi.stubGlobal(
    "ResizeObserver",
    class {
      constructor(callback: () => void) {
        resized = callback;
      }
      observe() {}
      disconnect = disconnect;
    },
  );
  vi.stubGlobal("requestAnimationFrame", (callback: () => void) => {
    callback();
    return 1;
  });
});

afterEach(() => {
  vi.unstubAllGlobals();
});

/** A textarea whose text takes `lines()` lines at whatever width it has. */
function textarea(width: () => number, lines: () => number) {
  const el = document.createElement("textarea");
  el.value = "a draft";
  Object.defineProperty(el, "offsetWidth", { get: width });
  Object.defineProperty(el, "scrollHeight", { get: () => lines() * 18 });
  return el;
}

describe("useAutoGrowTextarea on a width change", () => {
  it("measures again when the box widens and the text no longer wraps", () => {
    let width = 0;
    const el = textarea(
      () => width,
      () => (width === 0 ? 7 : 1),
    );
    const { result, unmount } = renderHook(() =>
      useAutoGrowTextarea({ value: "a draft", maxHeightPx: 72, minHeightPx: 18 }),
    );
    act(() => result.current.attach(el));
    expect(result.current.height).toBe(72);

    width = 300;
    act(() => resized());
    expect(result.current.height).toBe(18);
    expect(el.style.height).toBe("18px");

    unmount();
    expect(disconnect).toHaveBeenCalled();
  });

  it("drops a measurement still queued when the composer goes away", () => {
    const queued = new Map<number, () => void>();
    vi.stubGlobal("requestAnimationFrame", (callback: () => void) => {
      queued.set(1, callback);
      return 1;
    });
    vi.stubGlobal("cancelAnimationFrame", (id: number) => queued.delete(id));
    let width = 0;
    const el = textarea(
      () => width,
      () => 1,
    );
    const { result, unmount } = renderHook(() =>
      useAutoGrowTextarea({ value: "a draft", maxHeightPx: 72, minHeightPx: 18 }),
    );
    act(() => result.current.attach(el));
    width = 300;
    act(() => resized());
    expect(queued.size).toBe(1);

    unmount();
    expect(queued.size).toBe(0);
  });

  it("ignores a change of height alone, so it cannot set itself off", () => {
    let lines = 1;
    const el = textarea(
      () => 300,
      () => lines,
    );
    const { result } = renderHook(() =>
      useAutoGrowTextarea({ value: "a draft", maxHeightPx: 72, minHeightPx: 18 }),
    );
    act(() => result.current.attach(el));

    lines = 3;
    act(() => resized());
    expect(result.current.height).toBe(18);
  });
});
