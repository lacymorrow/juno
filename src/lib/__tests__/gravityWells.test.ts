import { beforeEach, describe, expect, it, vi } from "vitest";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => invokeMock(...args) }));

import {
  GRAVITY_WELLS_LOAD_TIMEOUT_MS,
  GRAVITY_WELLS_RETRY_MS,
  freeWell,
  gravityWellsEnabled,
  loadGravityWells,
  resetGravityWells,
  restingWell,
  setGravityWellsEnabled,
} from "@/lib/gravityWells";
import { computeWells, nearestWell, type MonitorRect } from "@/lib/snapWells";
import { COMMANDS } from "@/lib/constants.generated";

// Two side-by-side displays, global points.
const rects: MonitorRect[] = [
  { position: { x: 0, y: 0 }, size: { width: 1440, height: 900 } },
  { position: { x: 1440, y: 0 }, size: { width: 1920, height: 1080 } },
];
const size = { width: 200, height: 40 };
const wells = computeWells(rects, { windowWidth: size.width, windowHeight: size.height, includeCenter: true });

describe("the gravity wells switch", () => {
  beforeEach(() => {
    resetGravityWells();
    invokeMock.mockReset();
  });

  it("is on by default, which is today's behaviour", () => {
    expect(gravityWellsEnabled()).toBe(true);
  });

  it("takes what Rust announces, and ignores anything that is not a bool", () => {
    setGravityWellsEnabled(false);
    expect(gravityWellsEnabled()).toBe(false);
    setGravityWellsEnabled("true");
    setGravityWellsEnabled(undefined);
    expect(gravityWellsEnabled()).toBe(false);
    setGravityWellsEnabled(true);
    expect(gravityWellsEnabled()).toBe(true);
  });

  it("loads the stored value once from the backend", async () => {
    invokeMock.mockResolvedValue(false);
    expect(await loadGravityWells()).toBe(false);
    expect(await loadGravityWells()).toBe(false);
    expect(invokeMock).toHaveBeenCalledTimes(1);
    expect(invokeMock).toHaveBeenCalledWith(COMMANDS.BAR_GET_GRAVITY_WELLS_ENABLED);
  });

  it("does not wait forever on a backend that never answers, and leaves no timer behind", async () => {
    vi.useFakeTimers();
    try {
      invokeMock.mockReturnValue(new Promise(() => {}));
      const answer = loadGravityWells();
      await vi.advanceTimersByTimeAsync(GRAVITY_WELLS_LOAD_TIMEOUT_MS);
      expect(await answer).toBe(true);
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });

  it("clears its timer as soon as the answer arrives", async () => {
    vi.useFakeTimers();
    try {
      invokeMock.mockResolvedValue(false);
      expect(await loadGravityWells()).toBe(false);
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });

  it("never lets a reply asked for before an announcement overwrite it", async () => {
    let reply: (v: unknown) => void = () => {};
    invokeMock.mockReturnValue(new Promise((r) => (reply = r)));
    const asked = loadGravityWells();
    // Rust announces (a toggle, or a reset) while the ask is in flight...
    setGravityWellsEnabled(false);
    // ...and then the older reply arrives.
    reply(true);
    await asked;
    expect(gravityWellsEnabled()).toBe(false);
  });

  it("does not ask or wait once the value is known", async () => {
    setGravityWellsEnabled(false);
    expect(await loadGravityWells()).toBe(false);
    expect(invokeMock).not.toHaveBeenCalled();
  });

  it("after a failure, answers at once and retries in the background after a cooldown", async () => {
    vi.useFakeTimers();
    try {
      invokeMock.mockRejectedValueOnce(new Error("not ready"));
      expect(await loadGravityWells()).toBe(true);
      expect(invokeMock).toHaveBeenCalledTimes(1);

      // Within the cooldown: the copy at once, no new ask, no timer.
      invokeMock.mockResolvedValue(false);
      expect(await loadGravityWells()).toBe(true);
      expect(invokeMock).toHaveBeenCalledTimes(1);
      expect(vi.getTimerCount()).toBe(0);

      // After it: still the copy at once, with a retry behind it...
      vi.setSystemTime(Date.now() + GRAVITY_WELLS_RETRY_MS);
      expect(await loadGravityWells()).toBe(true);
      expect(invokeMock).toHaveBeenCalledTimes(2);
      // ...whose answer the next call sees.
      await vi.advanceTimersByTimeAsync(0);
      expect(await loadGravityWells()).toBe(false);
      expect(invokeMock).toHaveBeenCalledTimes(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps the default when the backend cannot answer", async () => {
    invokeMock.mockRejectedValue(new Error("unknown command"));
    expect(await loadGravityWells()).toBe(true);
    expect(gravityWellsEnabled()).toBe(true);
  });
});

describe("where a dropped bar rests", () => {
  const dropped = { x: 523, y: 311 };

  it("on: the nearest well, exactly as before", () => {
    expect(restingWell(true, dropped, size, wells, rects)).toEqual(nearestWell(dropped, wells));
  });

  it("on: uses the look's own picker when it has one", () => {
    const own = wells[0];
    expect(restingWell(true, dropped, size, wells, rects, () => own)).toBe(own);
  });

  it("off: stays exactly where it was dropped, with the nearest well's slot", () => {
    const near = nearestWell(dropped, wells.filter((w) => w.monitorIndex === 0));
    const rest = restingWell(false, dropped, size, wells, rects);
    expect(rest).toMatchObject({
      x: dropped.x,
      y: dropped.y,
      width: size.width,
      height: size.height,
      monitorIndex: 0,
      fx: near?.fx,
      fy: near?.fy,
    });
  });

  it("off: borrows its slot from the display under the drop, not a closer well across the seam", () => {
    // Just right of the seam: the closest well overall may be on display 0.
    const atSeam = { x: 1450, y: 500 };
    const rest = freeWell(atSeam, size, wells, rects);
    expect(rest?.monitorIndex).toBe(1);
    expect(rest).toMatchObject({ x: 1450, y: 500 });
  });

  it("off: a display with no wells of its own keeps the drop on that display", () => {
    // Only display 0 has wells (as if display 1's had not been computed).
    const onlyFirst = wells.filter((w) => w.monitorIndex === 0);
    const drop = { x: 2000, y: 400 };
    const rest = freeWell(drop, size, onlyFirst, rects);
    // The slot is borrowed from the nearest well anywhere, but the bar stays
    // where it was dropped, on the display it was dropped on.
    expect(rest).toMatchObject({ x: 2000, y: 400, monitorIndex: 1 });
    const near = nearestWell(drop, onlyFirst);
    expect(rest).toMatchObject({ fx: near?.fx, fy: near?.fy });
  });

  it("off: a drop off every display still lands in a well", () => {
    const lost = { x: -5000, y: -5000 };
    expect(freeWell(lost, size, wells, rects)).toBeNull();
    expect(restingWell(false, lost, size, wells, rects)).toEqual(nearestWell(lost, wells));
  });

  it("off: a drop hanging over a display's edge is pulled back onto it", () => {
    // Centre on display 0, right edge 60 points past the seam and bottom
    // edge 10 points below the display: clamped to display 0's own edges.
    const over = freeWell({ x: 1300, y: 870 }, size, wells, rects);
    expect(over).toMatchObject({ monitorIndex: 0, x: 1440 - size.width, y: 900 - size.height });
    const left = freeWell({ x: -50, y: -10 }, size, wells, rects);
    expect(left).toMatchObject({ x: 0, y: 0 });
  });

  it("off: rounds a fractional drop to whole points", () => {
    const rest = restingWell(false, { x: 100.6, y: 200.4 }, size, wells, rects);
    expect(rest).toMatchObject({ x: 101, y: 200 });
  });
});
