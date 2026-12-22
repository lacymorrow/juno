import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { renderHook } from "@testing-library/react";

// One 1440x900 display at 1x. The bar window is 300x200 logical.
const win = {
  label: "floating-bar",
  position: { x: 700, y: 400 },
  outerPosition: vi.fn(async () => ({ ...win.position })),
  outerSize: vi.fn(async () => ({ width: 300, height: 200 })),
  scaleFactor: vi.fn(async () => 1),
  setPosition: vi.fn(async (_position: { x: number; y: number }) => {}),
  startDragging: vi.fn(async () => {}),
};
let cursor: { x: number; y: number } | null = { x: 0, y: 0 };

/** The desk, as Tauri reports it. Mutable so a test can plug in its own. */
type TauriMonitor = {
  position: { x: number; y: number };
  size: { width: number; height: number };
  scaleFactor: number;
};
const ONE_DISPLAY: TauriMonitor[] = [
  { position: { x: 0, y: 0 }, size: { width: 1440, height: 900 }, scaleFactor: 1 },
];
let monitors: TauriMonitor[] = ONE_DISPLAY;

/** Every Tauri event listener registered, by event name. */
const listeners = new Map<string, Array<(payload: unknown) => void>>();

/** Deliver a backend event to whatever registered for it. */
function fireEvent(name: string, payload: unknown): void {
  for (const fn of listeners.get(name) ?? []) fn(payload);
}

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => win,
  availableMonitors: async () => monitors,
  cursorPosition: async () => {
    if (!cursor) throw new Error("no cursor");
    return cursor;
  },
  LogicalPosition: class {
    constructor(
      public x: number,
      public y: number,
    ) {}
  },
  PhysicalPosition: class {
    constructor(
      public x: number,
      public y: number,
    ) {}
  },
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => {}) }));
vi.mock("@tauri-apps/api/event", () => ({
  emit: vi.fn(async () => {}),
  // Records the handler so a test can play the backend's part, and hands back
  // the unlisten `useEventListener` expects.
  listen: vi.fn(async (name: string, cb: (event: { payload: unknown }) => void) => {
    const wrapped = (payload: unknown) => cb({ payload });
    const forName = listeners.get(name) ?? [];
    forName.push(wrapped);
    listeners.set(name, forName);
    return () => {
      listeners.set(name, (listeners.get(name) ?? []).filter((fn) => fn !== wrapped));
    };
  }),
}));

import { armBarSnap, resetBarSnapState, settleBarSnap } from "../useBarSnapWells";
import { getDockIntent, getDockSlot, resetDockSlots, setDockSlot } from "@/lib/barDock";
import { resetGravityWells, setGravityWellsEnabled } from "@/lib/gravityWells";
import { emit } from "@tauri-apps/api/event";
import { COMMANDS, EVENTS } from "@/lib/constants.generated";

// `monitors` and the recorded Tauri listeners are module globals, so a block
// that changes either one would otherwise leak into every block that runs
// after it. Reset both before every test: a block that wants a second display
// assigns it in its own `beforeEach`, which runs after this one, and no block
// has to remember to put it back.
beforeEach(() => {
  // A copy, not the constant itself: a test that mutated the array in place
  // would otherwise corrupt `ONE_DISPLAY` for every test after it, which is
  // the same class of leak this reset exists to absorb.
  monitors = [...ONE_DISPLAY];
  listeners.clear();
});

describe("settleBarSnap", () => {
  beforeEach(() => {
    resetBarSnapState();
    win.setPosition.mockClear();
  });

  it("picks the well from the cursor, not from where the OS held the window", async () => {
    // Grabbed 20px into the window and released with the cursor at the top of
    // the screen. macOS keeps a window's top edge below the menu bar, so a
    // tall steady window is stopped far lower; here it sits mid-screen.
    await armBarSnap({ x: 150, y: 20 });
    win.position = { x: 570, y: 330 };
    cursor = { x: 720, y: 22 };
    await settleBarSnap();
    expect(getDockSlot("floating-bar")?.fy).toBe(0);
  });

  it("falls back to the window position when the cursor cannot be read", async () => {
    await armBarSnap({ x: 150, y: 20 });
    win.position = { x: 570, y: 680 };
    cursor = null;
    await settleBarSnap();
    expect(getDockSlot("floating-bar")?.fy).toBe(1);
  });
});

describe("gravity wells off (hidden setting)", () => {
  beforeEach(() => {
    resetBarSnapState();
    win.setPosition.mockClear();
    vi.mocked(emit).mockClear();
    vi.mocked(invoke).mockClear();
    setGravityWellsEnabled(false);
  });
  afterEach(() => resetGravityWells());

  it("shows no drop indicator and leaves the bar where it was let go", async () => {
    await armBarSnap({ x: 150, y: 20 });
    // Released mid-screen, nowhere near a well.
    win.position = { x: 523, y: 311 };
    cursor = { x: 673, y: 331 };
    await settleBarSnap();
    expect(vi.mocked(emit).mock.calls.some(([name]) => name === EVENTS.SNAP_WELLS_SHOW)).toBe(false);
    expect(win.setPosition).not.toHaveBeenCalled();
    expect(vi.mocked(invoke)).toHaveBeenCalledWith(COMMANDS.BAR_SET_BAR_POSITION, { x: 523, y: 311 });
  });

  it("snaps again the moment Rust says the wells are back on", async () => {
    setGravityWellsEnabled(true);
    await armBarSnap({ x: 150, y: 20 });
    win.position = { x: 523, y: 311 };
    cursor = { x: 673, y: 331 };
    await settleBarSnap();
    expect(vi.mocked(emit).mock.calls.some(([name]) => name === EVENTS.SNAP_WELLS_SHOW)).toBe(true);
    expect(win.setPosition).toHaveBeenCalled();
  });
});

import { invoke } from "@tauri-apps/api/core";
import {
  barRehomeSettled,
  barSnapBusy,
  isBarDragging,
  rehomeDisplay,
  resetBarRehome,
  startBarDrag,
  steadyWells,
  useBarDisplayFollow,
} from "../useBarSnapWells";
import {
  anchorScreenOrigin,
  contentRect,
  dragLayout,
  getSteady,
  registerSteady,
  resetSteady,
  setSteadyFootprint,
  setSteadyLayout,
  steadyLayout,
  type SteadyLayout,
} from "@/lib/steadyFrame";
import { monitorsInPoints, originUnderCursor } from "@/lib/desktopPoints";
import { computeWells, wellForSlot } from "@/lib/snapWells";

const SPEC = { rest: { width: 88, height: 76 }, max: { width: 452, height: 574 }, stage: { width: 452, height: 76 } };
const ONE = [{ position: { x: 0, y: 0 }, size: { width: 1440, height: 900 }, scaleFactor: 1 }];
const tick = (ms = 120) => new Promise((r) => setTimeout(r, ms));

/** The frames Rust was asked to apply, in order, as plain rects. */
function framesApplied() {
  return vi
    .mocked(invoke)
    .mock.calls.filter((c) => c[0] === "set_bar_frame")
    .map((c) => c[1] as { x: number; y: number; width: number; height: number });
}

describe("dragging the shape, not the stage", () => {
  let docked: SteadyLayout;

  beforeEach(() => {
    resetBarSnapState();
    resetSteady();
    vi.mocked(invoke).mockReset();
    vi.mocked(invoke).mockImplementation(async () => {});
    win.startDragging.mockClear();
    const wells = steadyWells(ONE, SPEC);
    docked = steadyLayout(wellForSlot({ fx: 0.5, fy: 1 }, 0, wells)!, ONE[0], SPEC);
    registerSteady("floating-bar", SPEC);
    setSteadyLayout("floating-bar", docked);
  });

  it("shrinks the window to the footprint where it is, then hands it to the OS drag once", async () => {
    // The hovered pill is wider than the resting one.
    const footprint = { width: 164, height: 76 };
    setSteadyFootprint("floating-bar", footprint);
    const order: string[] = [];
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "set_bar_frame") order.push("frame");
    });
    win.startDragging.mockImplementation(async () => {
      order.push("drag");
    });
    startBarDrag({ x: docked.anchor.x + 44, y: docked.anchor.y + 38 });
    await tick();
    const drag = dragLayout(docked, footprint);
    // Placed by the cursor: the spot pressed, re-measured from the shape.
    expect(framesApplied()).toEqual([
      {
        x: drag.origin.x,
        y: drag.origin.y,
        width: 164,
        height: 76,
        grabX: docked.anchor.x + 44 - (drag.origin.x - docked.origin.x),
        grabY: docked.anchor.y + 38 - (drag.origin.y - docked.origin.y),
        startDrag: true,
        trace: null,
      },
    ]);
    expect(win.startDragging).toHaveBeenCalledTimes(1);
    expect(order).toEqual(["frame", "drag"]);
    expect(getSteady("floating-bar")!.layout).toEqual(drag);
    // The pill has not moved on screen.
    expect(anchorScreenOrigin(drag)).toEqual(anchorScreenOrigin(docked));
    // A backend that does not say it started the drag (this mock says
    // nothing) gets the page's startDragging(), as before. No timer-driven
    // drag commands either way.
    const commands = vi.mocked(invoke).mock.calls.map((c) => c[0]);
    expect(commands.some((c) => String(c).startsWith("bar_drag"))).toBe(false);
  });

  it("does not start an OS drag once the button is already up (a flick)", async () => {
    startBarDrag({ x: docked.anchor.x + 44, y: docked.anchor.y + 38 });
    cursor = null;
    win.position = { ...docked.origin };
    await settleBarSnap();
    expect(win.startDragging).not.toHaveBeenCalled();
    // And the settle put the steady window back.
    expect(getSteady("floating-bar")!.layout!.size).toEqual(docked.size);
  });

  it("lands a pill docked low in the top row with the pill on the well, then grows back", async () => {
    startBarDrag({ x: docked.anchor.x + 44, y: docked.anchor.y + 38 });
    await tick();
    const drag = getSteady("floating-bar")!.layout!;
    expect(drag.size).toEqual(SPEC.rest);
    // The OS carried the pill-sized window to the top: its top is just under
    // the menu bar, the pill with it.
    cursor = { x: 720, y: 40 + 38 };
    win.position = { x: 720 - 44 - drag.anchor.x, y: 40 - drag.anchor.y };
    await settleBarSnap();
    expect(getDockSlot("floating-bar")).toEqual({ fx: 0.5, fy: 0 });
    const top = wellForSlot({ fx: 0.5, fy: 0 }, 0, steadyWells(ONE, SPEC))!;
    const landed = getSteady("floating-bar")!.layout!;
    expect(anchorScreenOrigin(landed)).toEqual({ x: top.x, y: top.y });
    expect(landed).toEqual(steadyLayout(top, ONE[0], SPEC));
    // The last frame applied is the steady one for the top well.
    const last = framesApplied().at(-1)!;
    expect(last).toEqual({ ...landed.origin, ...landed.size });
  });

  it("settles a drag whose mouseup never reached the page, once Rust says the button is up", async () => {
    let held = true;
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === "bar_pointer_held") return held;
    });
    startBarDrag({ x: docked.anchor.x + 44, y: docked.anchor.y + 38 });
    await tick(200);
    expect(getDockSlot("floating-bar")).not.toEqual({ fx: 1, fy: 0.5 });
    const drag = getSteady("floating-bar")!.layout!;
    cursor = { x: 1400, y: 450 };
    win.position = { x: 1400 - 44 - drag.anchor.x, y: 450 - 38 - drag.anchor.y };
    held = false;
    await tick(600);
    expect(getDockSlot("floating-bar")).toEqual({ fx: 1, fy: 0.5 });
  });
});

describe("a fast drag keeps the spot pressed under the cursor", () => {
  // What Rust does with a grab: read the cursor at the moment the frame is
  // set and put the grab under it. The cursor here is in points (one 1x
  // display), and it is read when the command runs, not when it was asked for.
  function emulateRustPlacement(frames: { x: number; y: number }[]) {
    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd !== "set_bar_frame") return undefined;
      const a = args as { x: number; y: number; grabX?: number; grabY?: number };
      const placed =
        a.grabX !== undefined && a.grabY !== undefined && cursor
          ? { x: cursor.x - a.grabX, y: cursor.y - a.grabY }
          : { x: a.x, y: a.y };
      frames.push(placed);
      return placed;
    });
  }

  beforeEach(() => {
    resetBarSnapState();
    resetSteady();
    vi.mocked(invoke).mockReset();
    win.startDragging.mockReset();
    win.startDragging.mockImplementation(async () => {});
  });

  const SLOTS = [
    { fx: 0, fy: 0 },
    { fx: 0.5, fy: 0 },
    { fx: 1, fy: 0 },
    { fx: 0, fy: 0.5 },
    { fx: 1, fy: 0.5 },
    { fx: 0, fy: 1 },
    { fx: 0.5, fy: 1 },
    { fx: 1, fy: 1 },
  ];
  // Resting, hovered, listening and the full pill.
  const FOOTPRINTS = [
    { width: 88, height: 76 },
    { width: 164, height: 76 },
    { width: 252, height: 66 },
    { width: 451, height: 76 },
  ];

  for (const slot of SLOTS) {
    for (const fp of FOOTPRINTS) {
      it(`well (${slot.fx},${slot.fy}), footprint ${fp.width}x${fp.height}: flicked 90pt before the drag window lands`, async () => {
        const docked = steadyLayout(wellForSlot(slot, 0, steadyWells(ONE, SPEC))!, ONE[0], SPEC);
        registerSteady("floating-bar", SPEC);
        setSteadyLayout("floating-bar", docked);
        setSteadyFootprint("floating-bar", fp);
        const frames: { x: number; y: number }[] = [];
        emulateRustPlacement(frames);
        const order: string[] = [];
        win.startDragging.mockImplementation(async () => {
          order.push(`drag after ${frames.length} frame(s)`);
        });

        // Pressed 10pt into the shape from its top-left.
        const drawn = contentRect(docked, fp);
        const press = { x: drawn.x + 10, y: drawn.y + 10 };
        const pressedOnScreen = { x: docked.origin.x + press.x, y: docked.origin.y + press.y };
        // The threshold is crossed 4pt later...
        cursor = { x: pressedOnScreen.x + 4, y: pressedOnScreen.y };
        startBarDrag(press);
        // ...and the hand keeps going while the window swaps behind its
        // hidden frames.
        cursor = { x: pressedOnScreen.x + 90, y: pressedOnScreen.y - 40 };
        // Until the OS drag starts, not a fixed delay: the swap waits on
        // animation frames, which a loaded runner can stretch past 120ms.
        await vi.waitFor(() => expect(order).toHaveLength(1), { timeout: 5000 });

        expect(frames).toHaveLength(1);
        expect(order).toEqual(["drag after 1 frame(s)"]);
        const drag = getSteady("floating-bar")!.layout!;
        // The window is where Rust put it, the spot pressed under the cursor
        // as the OS drag takes over: no offset to carry for the whole drag.
        expect(drag.origin).toEqual(frames[0]);
        const grabbed = { x: drag.origin.x + (press.x - drawn.x), y: drag.origin.y + (press.y - drawn.y) };
        expect(grabbed).toEqual(cursor);
        expect(drag.size).toEqual(fp);
        // The resting footprint inside it is where the drop indicator and the
        // settle predict it from the cursor, so the ring and the landing agree.
        expect(anchorScreenOrigin(drag)).toEqual({
          x: cursor!.x - (press.x - docked.anchor.x),
          y: cursor!.y - (press.y - docked.anchor.y),
        });
      });
    }
  }

  it("a slow start (no travel) does not move the shape at all", async () => {
    const docked = steadyLayout(wellForSlot({ fx: 1, fy: 1 }, 0, steadyWells(ONE, SPEC))!, ONE[0], SPEC);
    registerSteady("floating-bar", SPEC);
    setSteadyLayout("floating-bar", docked);
    const fp = { width: 164, height: 76 };
    setSteadyFootprint("floating-bar", fp);
    const frames: { x: number; y: number }[] = [];
    emulateRustPlacement(frames);
    const drawn = contentRect(docked, fp);
    const press = { x: drawn.x + 30, y: drawn.y + 20 };
    cursor = { x: docked.origin.x + press.x, y: docked.origin.y + press.y };
    startBarDrag(press);
    await vi.waitFor(() => expect(win.startDragging).toHaveBeenCalled(), { timeout: 5000 });
    expect(frames).toEqual([dragLayout(docked, fp).origin]);
  });

  it("a look that is not steady is put back under the cursor before the OS drag", async () => {
    // 300x200 window at (700, 400), pressed at (150, 20) inside it; the
    // cursor is 60pt further on when the frame is set.
    win.position = { x: 700, y: 400 };
    const frames: { x: number; y: number }[] = [];
    emulateRustPlacement(frames);
    const order: string[] = [];
    win.startDragging.mockImplementation(async () => {
      order.push(`drag after ${frames.length} frame(s)`);
    });
    cursor = { x: 850 + 60, y: 420 };
    startBarDrag({ x: 150, y: 20 });
    await tick();
    const call = framesApplied()[0] as Record<string, number>;
    expect(call).toMatchObject({ width: 300, height: 200, grabX: 150, grabY: 20 });
    expect(frames).toEqual([{ x: 760, y: 400 }]);
    expect(order).toEqual(["drag after 1 frame(s)"]);
  });
});

describe("the drag starts where the window is placed", () => {
  // Rust: read the cursor, set the frame with the grab under it and, with
  // startDrag and the button down, start the drag in that same call, anchored
  // at the cursor then. The offset the window has from the cursor at that
  // moment is what we record; the follow keeps it from there on (see the
  // "carries the window" tests below).
  let anchors: { x: number; y: number }[];
  let buttonDown: boolean;

  function emulateRust() {
    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd !== "set_bar_frame") return undefined;
      const a = args as { x: number; y: number; grabX?: number; grabY?: number; startDrag?: boolean };
      const placed =
        a.grabX !== undefined && a.grabY !== undefined && cursor
          ? { x: cursor.x - a.grabX, y: cursor.y - a.grabY }
          : { x: a.x, y: a.y };
      const started = Boolean(a.startDrag) && buttonDown;
      if (started) anchors.push({ x: cursor!.x - placed.x, y: cursor!.y - placed.y });
      // The hand keeps going after the call returns: the reply to the page
      // and anything the page does next happen with the cursor elsewhere.
      if (a.grabX !== undefined && cursor) cursor = { x: cursor.x + 37, y: cursor.y - 21 };
      if (!a.startDrag) return placed;
      return { ...placed, drag: started ? "started" : "released" };
    });
  }

  beforeEach(() => {
    resetBarSnapState();
    resetSteady();
    vi.mocked(invoke).mockReset();
    win.startDragging.mockReset();
    win.startDragging.mockImplementation(async () => {
      // What the page-started drag used to anchor at: the cursor by then.
      const w = getSteady("floating-bar")?.layout?.origin ?? win.position;
      anchors.push({ x: cursor!.x - w.x, y: cursor!.y - w.y });
    });
    anchors = [];
    buttonDown = true;
    emulateRust();
  });

  it("anchors at the spot pressed even though the cursor moves on after the placement", async () => {
    const docked = steadyLayout(wellForSlot({ fx: 1, fy: 0 }, 0, steadyWells(ONE, SPEC))!, ONE[0], SPEC);
    registerSteady("floating-bar", SPEC);
    setSteadyLayout("floating-bar", docked);
    const fp = { width: 164, height: 76 };
    setSteadyFootprint("floating-bar", fp);
    const drawn = contentRect(docked, fp);
    const press = { x: drawn.x + 12, y: drawn.y + 9 };
    cursor = { x: docked.origin.x + press.x + 90, y: docked.origin.y + press.y + 40 };
    startBarDrag(press);
    await vi.waitFor(() => expect(anchors).toHaveLength(1), { timeout: 5000 });
    // The drag was anchored with the spot pressed exactly under the cursor...
    expect(anchors[0]).toEqual({ x: press.x - drawn.x, y: press.y - drawn.y });
    // ...and the page did not start a second, late one.
    await vi.waitFor(() => expect(getSteady("floating-bar")!.layout!.size).toEqual(fp), {
      timeout: 5000,
    });
    expect(win.startDragging).not.toHaveBeenCalled();
  });

  it("a look that is not steady also has its drag started by Rust", async () => {
    win.position = { x: 700, y: 400 };
    cursor = { x: 850 + 60, y: 420 };
    startBarDrag({ x: 150, y: 20 });
    await vi.waitFor(() => expect(anchors).toHaveLength(1), { timeout: 5000 });
    expect(anchors[0]).toEqual({ x: 150, y: 20 });
    await settleBarSnap();
    expect(win.startDragging).not.toHaveBeenCalled();
  });

  it("starts no drag at all when the button was already up (a flick)", async () => {
    buttonDown = false;
    const docked = steadyLayout(wellForSlot({ fx: 0, fy: 1 }, 0, steadyWells(ONE, SPEC))!, ONE[0], SPEC);
    registerSteady("floating-bar", SPEC);
    setSteadyLayout("floating-bar", docked);
    cursor = { x: 300, y: 700 };
    startBarDrag({ x: docked.anchor.x + 10, y: docked.anchor.y + 10 });
    await vi.waitFor(() => expect(framesApplied()).toHaveLength(1), { timeout: 5000 });
    await vi.waitFor(() => expect(getSteady("floating-bar")!.layout!.size).toEqual(SPEC.rest), {
      timeout: 5000,
    });
    expect(anchors).toEqual([]);
    expect(win.startDragging).not.toHaveBeenCalled();
  });

  it("is a drag in progress from the start until the snap has settled", async () => {
    const docked = steadyLayout(wellForSlot({ fx: 1, fy: 0 }, 0, steadyWells(ONE, SPEC))!, ONE[0], SPEC);
    registerSteady("floating-bar", SPEC);
    setSteadyLayout("floating-bar", docked);
    cursor = { x: 1300, y: 60 };
    expect(isBarDragging()).toBe(false);
    startBarDrag({ x: docked.anchor.x + 10, y: docked.anchor.y + 10 });
    expect(isBarDragging()).toBe(true);
    await vi.waitFor(() => expect(anchors).toHaveLength(1), { timeout: 5000 });
    const settling = settleBarSnap();
    expect(isBarDragging()).toBe(true);
    await settling;
    expect(isBarDragging()).toBe(false);
    // The release is reported once, for the [Drag] log.
    const released = vi.mocked(invoke).mock.calls.filter((c) => c[0] === "bar_drag_released");
    expect(released).toHaveLength(1);
  });
});

describe("Rust carries the window with the cursor for the whole drag", () => {
  // Rust as it now is (`platform/bar_drag_follow.rs`): `set_bar_frame` with
  // startDrag places the window with the grab under the cursor and, with the
  // button down, starts following; every mouse-dragged event after that puts
  // the window's top-left at the cursor minus that same grab, until the
  // button comes up or the page's settle stops it (`bar_drag_released`).
  let follow: { x: number; y: number } | null;
  let buttonDown: boolean;
  let log: string[];

  function emulateRust() {
    vi.mocked(invoke).mockImplementation(async (cmd, args) => {
      if (cmd === "bar_pointer_held") return buttonDown;
      if (cmd === "bar_drag_released") {
        log.push(follow ? "stopped by the page" : "released");
        follow = null;
        return undefined;
      }
      if (cmd !== "set_bar_frame") return undefined;
      const a = args as { x: number; y: number; grabX?: number; grabY?: number; startDrag?: boolean };
      const grab = a.grabX !== undefined && a.grabY !== undefined ? { x: a.grabX, y: a.grabY } : null;
      const placed = grab && cursor ? originUnderCursor(cursor, grab) : { x: a.x, y: a.y };
      win.position = { ...placed };
      if (!a.startDrag) return placed;
      if (!buttonDown || !grab) return { ...placed, drag: "released" };
      follow = grab;
      log.push("following");
      return { ...placed, drag: "started" };
    });
  }

  /** One mouse-dragged event: the hand is at `p`. */
  function dragTo(p: { x: number; y: number }) {
    cursor = p;
    if (follow && buttonDown) win.position = originUnderCursor(p, follow);
  }

  /** The button comes up; Rust's monitor sees it and stops. */
  function release() {
    buttonDown = false;
    follow = null;
  }

  /** How far the spot pressed is from the cursor right now. */
  function drift(grab: { x: number; y: number }) {
    return { x: cursor!.x - win.position.x - grab.x, y: cursor!.y - win.position.y - grab.y };
  }

  beforeEach(() => {
    resetBarSnapState();
    resetSteady();
    vi.mocked(invoke).mockReset();
    win.startDragging.mockReset();
    win.setPosition.mockReset();
    win.setPosition.mockImplementation(async () => {
      log.push("glide");
    });
    follow = null;
    buttonDown = true;
    log = [];
    emulateRust();
  });

  // Speeds in points per mouse-dragged event: a slow drag, a quick one, and
  // a flick far faster than a hand (a 120 Hz trackpad at 30,000 pt/s).
  for (const speed of [3, 40, 250]) {
    it(`keeps the spot pressed under the cursor at ${speed}pt per event, with zero drift after 600 events`, async () => {
      const docked = steadyLayout(wellForSlot({ fx: 1, fy: 1 }, 0, steadyWells(ONE, SPEC))!, ONE[0], SPEC);
      registerSteady("floating-bar", SPEC);
      setSteadyLayout("floating-bar", docked);
      const fp = { width: 164, height: 76 };
      setSteadyFootprint("floating-bar", fp);
      const drawn = contentRect(docked, fp);
      const press = { x: drawn.x + 30, y: drawn.y + 20 };
      const grab = { x: press.x - drawn.x, y: press.y - drawn.y };
      cursor = { x: docked.origin.x + press.x + 4, y: docked.origin.y + press.y };
      startBarDrag(press);
      // The hand keeps moving while the window swaps behind its hidden frames.
      dragTo({ x: cursor.x - speed, y: cursor.y - speed });
      await vi.waitFor(() => expect(log).toContain("following"), { timeout: 5000 });
      expect(drift(grab)).toEqual({ x: 0, y: 0 });

      // A zig-zag across the whole display and past its edges, every event
      // `speed` points from the last, checked after every single one.
      let worst = 0;
      let p = { ...cursor! };
      for (let i = 0; i < 600; i++) {
        const angle = i * 0.91;
        p = {
          x: Math.min(1700, Math.max(-200, p.x + speed * Math.cos(angle))),
          y: Math.min(1100, Math.max(-100, p.y + speed * Math.sin(angle * 1.3))),
        };
        dragTo(p);
        const d = drift(grab);
        worst = Math.max(worst, Math.abs(d.x), Math.abs(d.y));
      }
      expect(worst).toBe(0);
      expect(drift(grab)).toEqual({ x: 0, y: 0 });
      expect(win.startDragging).not.toHaveBeenCalled();

      // Released near the top-left: it lands in the top-left well, with the
      // resting footprint exactly on it.
      dragTo({ x: 140, y: 90 });
      release();
      await settleBarSnap();
      expect(getDockSlot("floating-bar")).toEqual({ fx: 0, fy: 0 });
      const well = wellForSlot({ fx: 0, fy: 0 }, 0, steadyWells(ONE, SPEC))!;
      expect(anchorScreenOrigin(getSteady("floating-bar")!.layout!)).toEqual({ x: well.x, y: well.y });
    });
  }

  it("stops following before the glide when the release was never seen", async () => {
    const docked = steadyLayout(wellForSlot({ fx: 0.5, fy: 1 }, 0, steadyWells(ONE, SPEC))!, ONE[0], SPEC);
    registerSteady("floating-bar", SPEC);
    setSteadyLayout("floating-bar", docked);
    cursor = { x: docked.origin.x + docked.anchor.x + 40, y: docked.origin.y + docked.anchor.y + 30 };
    startBarDrag({ x: docked.anchor.x + 40, y: docked.anchor.y + 30 });
    await vi.waitFor(() => expect(log).toContain("following"), { timeout: 5000 });
    for (let i = 0; i < 50; i++) dragTo({ x: cursor!.x + 23, y: cursor!.y - 15 });
    // The button comes up where no monitor hears it: Rust is still following
    // and the page heard no mouseup. The release watch notices.
    buttonDown = false;
    await vi.waitFor(() => expect(isBarDragging()).toBe(false), { timeout: 5000 });
    // The page stopped the follow, and only then did anything glide.
    expect(log[log.indexOf("following") + 1]).toBe("stopped by the page");
    const firstGlide = log.indexOf("glide");
    if (firstGlide >= 0) expect(firstGlide).toBeGreaterThan(log.indexOf("stopped by the page"));
    expect(follow).toBeNull();
    // And it landed in a well, not where the hand let go.
    expect(getDockSlot("floating-bar")).not.toBeNull();
    expect(getSteady("floating-bar")!.layout!.size).toEqual(docked.size);
  });

  it("a look that is not steady is carried the same way", async () => {
    win.position = { x: 700, y: 400 };
    cursor = { x: 850 + 60, y: 420 };
    startBarDrag({ x: 150, y: 20 });
    await vi.waitFor(() => expect(log).toContain("following"), { timeout: 5000 });
    for (let i = 0; i < 200; i++) {
      dragTo({ x: 910 - i * 4, y: 420 + ((i * 37) % 300) });
      expect(drift({ x: 150, y: 20 })).toEqual({ x: 0, y: 0 });
    }
    release();
    await settleBarSnap();
    expect(win.startDragging).not.toHaveBeenCalled();
    expect(log).toContain("released");
  });
});

/**
 * Where a cursor hop sends the bar: the display `rehomeDisplay` picks, and the
 * chosen slot's well there. Null when the bar stays.
 */
function displayFollowTarget(
  rects: ReturnType<typeof monitorsInPoints>,
  slot: { fx: number; fy: number },
  at: { x: number; y: number },
  currentDisplay: number,
  wells: ReturnType<typeof steadyWells>,
) {
  const to = rehomeDisplay(rects, { cursor: at, follow: true, displaysChanged: false }, currentDisplay);
  return to < 0 ? null : wellForSlot(slot, to, wells);
}

describe("display follow on mixed desks", () => {
  // A 2x laptop with a 1x display right of, left of and above it, as Tauri
  // reports them; the cursor arrives from Rust in points.
  const laptop = { position: { x: 0, y: 0 }, size: { width: 3024, height: 1964 }, scaleFactor: 2 };
  const externals = {
    right: { position: { x: 1512, y: 0 }, size: { width: 1920, height: 1080 }, scaleFactor: 1 },
    left: { position: { x: -1920, y: 0 }, size: { width: 1920, height: 1080 }, scaleFactor: 1 },
    above: { position: { x: 0, y: -1080 }, size: { width: 1920, height: 1080 }, scaleFactor: 1 },
  };

  for (const [where, ext] of Object.entries(externals)) {
    it(`re-homes to the same slot on the display ${where}`, () => {
      const rects = monitorsInPoints([laptop, ext]);
      const wells = steadyWells(rects, SPEC);
      const cursor = {
        x: rects[1].position.x + rects[1].size.width / 2,
        y: rects[1].position.y + rects[1].size.height / 2,
      };
      const target = displayFollowTarget(rects, { fx: 1, fy: 0 }, cursor, 0, wells)!;
      expect(target.monitorIndex).toBe(1);
      expect(target).toMatchObject({ fx: 1, fy: 0 });
      // Top-right of the external, with its own padding, in points.
      expect(target.x).toBe(rects[1].position.x + rects[1].size.width - 16 - 88);
      expect(target.y).toBe(rects[1].position.y + 36);
      // And its steady window stays on that display.
      const layout = steadyLayout(target, rects[1], SPEC);
      expect(layout.origin.x).toBeGreaterThanOrEqual(rects[1].position.x);
    });
  }

  it("stays put when the cursor is on the bar's own display", () => {
    const rects = monitorsInPoints([laptop, externals.right]);
    expect(displayFollowTarget(rects, { fx: 1, fy: 0 }, { x: 100, y: 100 }, 0, steadyWells(rects, SPEC))).toBeNull();
  });
});

// ── A well one display has and the other does not (LAC-4831) ──────────────
//
// `axisStops` gives an axis of 2000 points or more five stops and a shorter
// one three, so the quarter-point columns exist on the 5K below and nowhere on
// the laptop beside it. That is the only interesting desk for the hop, and
// none of the desks above has it: 1512 and 1920 points are both three-stop.
const BIG: TauriMonitor = {
  // 2560 x 1440 points: a 27" 5K, or any ultrawide.
  position: { x: 0, y: 0 },
  size: { width: 5120, height: 2880 },
  scaleFactor: 2,
};
const SMALL: TauriMonitor = {
  // 1512 x 982 points, immediately right of the 5K (2560 x 2 physical).
  position: { x: 5120, y: 0 },
  size: { width: 3024, height: 1964 },
  scaleFactor: 2,
};
/** The quarter-point column, bottom row: a well the 5K has and the laptop has not. */
const QUARTER = { fx: 0.25, fy: 1 };

describe("rehomeDisplay: which display the bar belongs on", () => {
  const rects = monitorsInPoints([BIG, SMALL]);
  const on = (i: number) => ({
    x: rects[i].position.x + rects[i].size.width / 2,
    y: rects[i].position.y + rects[i].size.height / 2,
  });
  const hop = (i: number) => ({ cursor: on(i), follow: true, displaysChanged: false });

  it("follows the cursor to the other display, and stays when already there", () => {
    expect(rehomeDisplay(rects, hop(1), 0)).toBe(1);
    expect(rehomeDisplay(rects, hop(1), 1)).toBe(-1);
  });

  it("fetches a bar that is on no display", () => {
    expect(rehomeDisplay(rects, hop(1), -1)).toBe(1);
    const still = { cursor: on(1), follow: false, displaysChanged: true };
    expect(rehomeDisplay(rects, still, -1)).toBe(1);
    // The cursor on no display either: the first one.
    expect(rehomeDisplay(rects, { ...still, cursor: { x: -99999, y: -99999 } }, -1)).toBe(0);
  });

  it("re-places the bar where it is when the displays changed", () => {
    expect(rehomeDisplay(rects, { cursor: on(1), follow: false, displaysChanged: true }, 0)).toBe(0);
    expect(rehomeDisplay(rects, { cursor: on(1), follow: true, displaysChanged: true }, 1)).toBe(1);
  });

  it("leaves a bar that does not follow alone on a plain cursor hop", () => {
    expect(rehomeDisplay(rects, { cursor: on(1), follow: false, displaysChanged: false }, 0)).toBe(-1);
  });

  it("does nothing with no displays to choose from", () => {
    expect(rehomeDisplay([], hop(0), -1)).toBe(-1);
  });
});

describe("a well the other display does not have", () => {
  const rects = monitorsInPoints([BIG, SMALL]);
  const wells = steadyWells(rects, SPEC);
  const midOf = (i: number) => ({
    x: rects[i].position.x + rects[i].size.width / 2,
    y: rects[i].position.y + rects[i].size.height / 2,
  });

  it("gives the 5K five columns and the laptop three", () => {
    const columns = (i: number) =>
      [...new Set(wells.filter((w) => w.monitorIndex === i).map((w) => w.fx))].sort(
        (a, b) => a - b,
      );
    expect(columns(0)).toEqual([0, 0.25, 0.5, 0.75, 1]);
    expect(columns(1)).toEqual([0, 0.5, 1]);
  });

  it("projects the quarter-point column onto the laptop's centre one", () => {
    const target = displayFollowTarget(rects, QUARTER, midOf(1), 0, wells)!;
    // Equidistant from the laptop's left and centre columns; the tie goes to
    // the centre, so the bar stays in view rather than hugging an edge.
    expect(target).toMatchObject({ fx: 0.5, fy: 1, monitorIndex: 1 });
  });

  it("comes back to the exact column when it projects from the intent", () => {
    const there = displayFollowTarget(rects, QUARTER, midOf(1), 0, wells)!;
    const back = displayFollowTarget(rects, QUARTER, midOf(0), 1, wells)!;
    expect(back).toMatchObject({ fx: 0.25, fy: 1, monitorIndex: 0 });
    // And projecting from where it was *drawn* is the bug: the centre column
    // of the laptop maps back to the centre column of the 5K, two columns off.
    const wrong = displayFollowTarget(rects, there, midOf(0), 1, wells)!;
    expect(wrong.fx).toBe(0.5);
    expect(wrong.x).not.toBe(back.x);
  });
});

describe("useBarDisplayFollow keeps the chosen well across a hop", () => {
  const rects = monitorsInPoints([BIG, SMALL]);
  const label = "floating-bar";
  const wells = steadyWells(rects, SPEC);
  const wellAt = (slot: { fx: number; fy: number }, mon: number) =>
    wellForSlot(slot, mon, wells)!;
  const midOf = (i: number) => ({
    x: rects[i].position.x + rects[i].size.width / 2,
    y: rects[i].position.y + rects[i].size.height / 2,
  });

  /** Spin on real timers until `cond` holds, so a hidden layout swap can finish. */
  async function until(cond: () => boolean): Promise<void> {
    for (let i = 0; i < 100 && !cond(); i += 1) await tick(10);
    if (!cond()) throw new Error("the hop never finished");
  }

  const positionsSet = () =>
    vi
      .mocked(invoke)
      .mock.calls.filter((c) => c[0] === "set_bar_position")
      .map((c) => c[1] as { x: number; y: number });

  beforeEach(() => {
    resetBarSnapState();
    resetSteady();
    resetDockSlots();
    monitors = [BIG, SMALL];
    resetBarRehome();
    win.position = { x: 700, y: 400 };
    vi.mocked(invoke).mockReset();
    // The window goes where `set_bar_frame` puts it, as the real one does:
    // the hop reads the bar's display from the window, not from memory.
    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      if (cmd === "set_bar_frame") {
        const { x, y } = args as { x: number; y: number };
        win.position = { x, y };
      }
    });
    registerSteady(label, SPEC);
  });

  afterEach(async () => {
    await barRehomeSettled();
    win.position = { x: 700, y: 400 };
  });

  it("comes back from a display that is gone, though its layout names a live index", async () => {
    // On the laptop (index 1) when the 5K was pulled: the list is renumbered,
    // the laptop is index 0, and macOS left the window off every display. The
    // layout still says index 1, which used to read as "already there".
    const chosen = wellAt({ fx: 0.5, fy: 1 }, 1);
    setSteadyLayout(label, steadyLayout(chosen, rects[1], SPEC));
    setDockSlot(label, { fx: 0.5, fy: 1 });
    monitors = [{ position: { x: 0, y: 0 }, size: SMALL.size, scaleFactor: SMALL.scaleFactor }];
    win.position = { x: -9000, y: -9000 };
    const alone = monitorsInPoints(monitors);
    const home = wellForSlot({ fx: 0.5, fy: 1 }, 0, steadyWells(alone, SPEC))!;

    renderHook(() => useBarDisplayFollow());
    await until(() => listeners.has("bar-displays-changed"));
    fireEvent("bar-displays-changed", { x: 100, y: 100, follow: false });
    await until(() => positionsSet().some((p) => p.x === home.x && p.y === home.y));
    expect(getSteady(label)?.layout?.monitorIndex).toBe(0);
    expect(getSteady(label)?.hidden).toBe(false);
  });

  it("re-homes on a display change even while the look is busy", async () => {
    setSteadyLayout(label, steadyLayout(wellAt(QUARTER, 0), rects[0], SPEC));
    setDockSlot(label, QUARTER);
    win.position = { x: -9000, y: -9000 };
    renderHook(() => useBarDisplayFollow(true));
    await until(() => listeners.has("bar-displays-changed"));
    // Paused: a cursor hop is ignored...
    fireEvent("bar-cursor-display-changed", midOf(1));
    await barRehomeSettled();
    expect(positionsSet()).toEqual([]);
    // ...but a bar on no display is fetched, to where the cursor is.
    fireEvent("bar-displays-changed", { ...midOf(1), follow: true });
    const onSmall = wellAt({ fx: 0.5, fy: 1 }, 1);
    await until(() => positionsSet().some((p) => p.x === onSmall.x && p.y === onSmall.y));
  });

  it("ends beside the cursor when it crosses and comes straight back", async () => {
    const chosen = wellAt(QUARTER, 0);
    setSteadyLayout(label, steadyLayout(chosen, rects[0], SPEC));
    win.position = { ...steadyLayout(chosen, rects[0], SPEC).origin };
    setDockSlot(label, QUARTER);
    renderHook(() => useBarDisplayFollow());
    await until(() => listeners.has("bar-cursor-display-changed"));

    // The second hop arrives while the first is still moving the window. It
    // used to read the display the bar was leaving and do nothing.
    fireEvent("bar-cursor-display-changed", midOf(1));
    fireEvent("bar-cursor-display-changed", midOf(0));
    await barRehomeSettled();
    expect(getSteady(label)?.layout?.monitorIndex).toBe(0);
    expect(getSteady(label)?.hidden).toBe(false);
    expect(getDockSlot(label)).toEqual(QUARTER);
  });

  it("hops to the nearest well there and home to the one it was dragged to", async () => {
    // Dragged to the 5K's quarter-point column, bottom row.
    const chosen = wellAt(QUARTER, 0);
    setSteadyLayout(label, steadyLayout(chosen, rects[0], SPEC));
    setDockSlot(label, QUARTER);

    renderHook(() => useBarDisplayFollow());
    await until(() => listeners.has("bar-cursor-display-changed"));

    // The cursor crosses to the laptop, which has no quarter-point column.
    fireEvent("bar-cursor-display-changed", midOf(1));
    const onSmall = wellAt({ fx: 0.5, fy: 1 }, 1);
    await until(() => positionsSet().some((p) => p.x === onSmall.x && p.y === onSmall.y));
    // Drawn in the laptop's centre column, and laid out for it...
    expect(getDockSlot(label)).toEqual({ fx: 0.5, fy: 1 });
    // ...but still remembering what was asked for. This is the whole fix: the
    // hop used to write the projection back here and the choice was gone.
    expect(getDockIntent(label)).toEqual(QUARTER);

    // And back. Before the fix this landed in the 5K's centre column.
    fireEvent("bar-cursor-display-changed", midOf(0));
    await until(() => positionsSet().some((p) => p.x === chosen.x && p.y === chosen.y));
    expect(getDockSlot(label)).toEqual(QUARTER);
    expect(getDockIntent(label)).toEqual(QUARTER);
  });

  it("holds the chosen well however many times the cursor crosses", async () => {
    const chosen = wellAt(QUARTER, 0);
    setSteadyLayout(label, steadyLayout(chosen, rects[0], SPEC));
    setDockSlot(label, QUARTER);
    renderHook(() => useBarDisplayFollow());
    await until(() => listeners.has("bar-cursor-display-changed"));

    const onSmall = wellAt({ fx: 0.5, fy: 1 }, 1);
    for (let i = 0; i < 3; i += 1) {
      fireEvent("bar-cursor-display-changed", midOf(1));
      await until(() => getDockSlot(label)?.fx === onSmall.fx);
      fireEvent("bar-cursor-display-changed", midOf(0));
      await until(() => getDockSlot(label)?.fx === QUARTER.fx);
    }
    expect(getDockSlot(label)).toEqual(QUARTER);
    expect(positionsSet().at(-1)).toEqual({ x: chosen.x, y: chosen.y });
  });

  it("takes a drag on the smaller display as the new choice", async () => {
    setSteadyLayout(label, steadyLayout(wellAt(QUARTER, 0), rects[0], SPEC));
    setDockSlot(label, QUARTER);
    renderHook(() => useBarDisplayFollow());
    await until(() => listeners.has("bar-cursor-display-changed"));

    fireEvent("bar-cursor-display-changed", midOf(1));
    await until(() => getDockSlot(label)?.fx === 0.5);

    // Dragged to the laptop's left column: a choice, so the quarter-point
    // column is not somewhere to return to any more.
    setDockSlot(label, { fx: 0, fy: 1 });
    fireEvent("bar-cursor-display-changed", midOf(0));
    const leftOnBig = wellAt({ fx: 0, fy: 1 }, 0);
    await until(() => positionsSet().some((p) => p.x === leftOnBig.x && p.y === leftOnBig.y));
    expect(getDockIntent(label)).toEqual({ fx: 0, fy: 1 });
  });
});

describe("the hop keeps the chosen well on the non-steady path too", () => {
  // The looks without a steady frame (`useBarSnapWells.ts:758`) move the
  // window itself against `computeWells` instead of swapping a steady layout
  // against `steadyWells`. The intent read is shared with the steady path, but
  // the write back is a second call site, so the round trip is asserted here
  // as well rather than assumed from the Pill passing.
  const rects = monitorsInPoints([BIG, SMALL]);
  const label = "floating-bar";
  const wells = computeWells(rects, {
    windowWidth: 300,
    windowHeight: 200,
    includeCenter: true,
  });
  const wellAt = (slot: { fx: number; fy: number }, mon: number) =>
    wellForSlot(slot, mon, wells)!;
  const midOf = (i: number) => ({
    x: rects[i].position.x + rects[i].size.width / 2,
    y: rects[i].position.y + rects[i].size.height / 2,
  });

  async function until(cond: () => boolean): Promise<void> {
    for (let i = 0; i < 100 && !cond(); i += 1) await tick(10);
    if (!cond()) throw new Error("the hop never finished");
  }

  /** Every place this path put the window, in order. */
  const moves = () => win.setPosition.mock.calls.map(([p]) => p);
  const movedTo = (w: { x: number; y: number }) =>
    moves().some((p) => p.x === w.x && p.y === w.y);

  beforeEach(() => {
    resetBarSnapState();
    // No steady layout registered at all, which is what sends the hop down
    // the second branch.
    resetSteady();
    resetDockSlots();
    monitors = [BIG, SMALL];
    // The window starts on the 5K, so the hop has somewhere to come home to.
    win.position = { x: 700, y: 400 };
    win.setPosition.mockClear();
    // This path moves the real window, and then reads it back to work out
    // which display it is on. A mock that only records would leave the bar
    // apparently still on the 5K, and the hop home would be a no-op.
    win.setPosition.mockImplementation(async (p: { x: number; y: number }) => {
      win.position = { x: p.x, y: p.y };
    });
    vi.mocked(invoke).mockReset();
    vi.mocked(invoke).mockImplementation(async () => {});
  });

  afterEach(() => {
    win.setPosition.mockImplementation(async () => {});
  });

  it("gives the 5K a quarter-point column and the laptop none", () => {
    const columns = (i: number) =>
      [...new Set(wells.filter((w) => w.monitorIndex === i).map((w) => w.fx))].sort(
        (a, b) => a - b,
      );
    expect(columns(0)).toContain(0.25);
    expect(columns(1)).not.toContain(0.25);
  });

  it("projects onto the laptop and comes home to the column it was dragged to", async () => {
    setDockSlot(label, QUARTER);
    renderHook(() => useBarDisplayFollow());
    await until(() => listeners.has("bar-cursor-display-changed"));

    // Across to the laptop: drawn in a well the laptop has...
    fireEvent("bar-cursor-display-changed", midOf(1));
    await until(() => getDockSlot(label)?.fx === 0.5);
    const onSmall = wellAt({ fx: 0.5, fy: 1 }, 1);
    expect(moves().at(-1)).toMatchObject({ x: onSmall.x, y: onSmall.y });
    // ...and the choice is untouched.
    expect(getDockIntent(label)).toEqual(QUARTER);

    // And back to the exact column, not the 5K's centre one.
    fireEvent("bar-cursor-display-changed", midOf(0));
    await until(() => getDockSlot(label)?.fx === QUARTER.fx);
    const home = wellAt(QUARTER, 0);
    expect(moves().at(-1)).toMatchObject({ x: home.x, y: home.y });
    expect(getDockIntent(label)).toEqual(QUARTER);
  });

  it("holds the chosen well across repeated crossings", async () => {
    setDockSlot(label, QUARTER);
    renderHook(() => useBarDisplayFollow());
    await until(() => listeners.has("bar-cursor-display-changed"));

    for (let i = 0; i < 4; i += 1) {
      fireEvent("bar-cursor-display-changed", midOf(1));
      await until(() => getDockSlot(label)?.fx === 0.5);
      fireEvent("bar-cursor-display-changed", midOf(0));
      await until(() => getDockSlot(label)?.fx === QUARTER.fx);
    }
    expect(getDockSlot(label)).toEqual(QUARTER);
    expect(getDockIntent(label)).toEqual(QUARTER);
  });

  it("takes a drag on the laptop as the new choice", async () => {
    setDockSlot(label, QUARTER);
    renderHook(() => useBarDisplayFollow());
    await until(() => listeners.has("bar-cursor-display-changed"));

    fireEvent("bar-cursor-display-changed", midOf(1));
    await until(() => getDockSlot(label)?.fx === 0.5);

    // A real choice on the laptop replaces the quarter-point column.
    setDockSlot(label, { fx: 0, fy: 1 });
    fireEvent("bar-cursor-display-changed", midOf(0));
    await until(() => getDockSlot(label)?.fx === 0);
    expect(getDockIntent(label)).toEqual({ fx: 0, fy: 1 });
  });

  it("leaves the edge and corner wells, which every display has, alone", async () => {
    for (const slot of [
      { fx: 0, fy: 0 },
      { fx: 1, fy: 0 },
      { fx: 0, fy: 1 },
      { fx: 1, fy: 1 },
      { fx: 0.5, fy: 0 },
      { fx: 0.5, fy: 1 },
    ]) {
      resetDockSlots();
      win.setPosition.mockClear();
      setDockSlot(label, slot);
      const { unmount } = renderHook(() => useBarDisplayFollow());
      await until(() => listeners.has("bar-cursor-display-changed"));

      fireEvent("bar-cursor-display-changed", midOf(1));
      const there = wellAt(slot, 1);
      await until(() => movedTo(there));
      // The same well exists on the laptop, so the projection is exact and
      // the intent is unchanged either way.
      expect(getDockSlot(label)).toEqual(slot);
      expect(getDockIntent(label)).toEqual(slot);

      fireEvent("bar-cursor-display-changed", midOf(0));
      const home = wellAt(slot, 0);
      await until(() => movedTo(home));
      expect(getDockSlot(label)).toEqual(slot);
      unmount();
      listeners.clear();
    }
  });
});

describe("gravity wells off: the rest of the gesture (hidden setting)", () => {
  const shows = () => vi.mocked(emit).mock.calls.filter(([n]) => n === EVENTS.SNAP_WELLS_SHOW).length;
  const hides = () => vi.mocked(emit).mock.calls.filter(([n]) => n === EVENTS.SNAP_WELLS_HIDE).length;
  const persisted = () =>
    vi.mocked(invoke).mock.calls.filter(([c]) => c === COMMANDS.BAR_SET_BAR_POSITION).map(([, a]) => a);

  beforeEach(() => {
    resetBarSnapState();
    resetBarRehome();
    resetSteady();
    resetDockSlots();
    resetGravityWells();
    win.position = { x: 700, y: 400 };
    win.setPosition.mockClear();
    vi.mocked(emit).mockClear();
    vi.mocked(invoke).mockReset();
    vi.mocked(invoke).mockImplementation(async () => {});
  });
  afterEach(() => {
    resetGravityWells();
    resetSteady();
    win.setPosition.mockImplementation(async () => {});
  });

  it("tears down cleanly when the indicator was never shown, and the next drag with wells on still shows and hides it", async () => {
    setGravityWellsEnabled(false);
    await armBarSnap({ x: 150, y: 20 });
    expect(barSnapBusy()).toBe(true);
    cursor = { x: 673, y: 331 };
    await settleBarSnap();
    expect(shows()).toBe(0);
    // Nothing was shown, so nothing is hidden, and nothing is left armed.
    expect(hides()).toBe(0);
    expect(barSnapBusy()).toBe(false);
    expect(isBarDragging()).toBe(false);

    setGravityWellsEnabled(true);
    await armBarSnap({ x: 150, y: 20 });
    await settleBarSnap();
    expect(shows()).toBe(1);
    expect(hides()).toBe(1);
    expect(barSnapBusy()).toBe(false);
  });

  it("loads the switch itself when nothing loaded it first", async () => {
    vi.mocked(invoke).mockImplementation(async (cmd) =>
      cmd === COMMANDS.BAR_GET_GRAVITY_WELLS_ENABLED ? false : undefined,
    );
    await armBarSnap({ x: 150, y: 20 });
    expect(vi.mocked(invoke)).toHaveBeenCalledWith(COMMANDS.BAR_GET_GRAVITY_WELLS_ENABLED);
    expect(shows()).toBe(0);
    await settleBarSnap();
  });

  it("shows nothing when the drag ended while the switch was still loading", async () => {
    let answer: (v: boolean) => void = () => {};
    vi.mocked(invoke).mockImplementation((cmd) =>
      cmd === COMMANDS.BAR_GET_GRAVITY_WELLS_ENABLED
        ? new Promise((r) => {
            answer = r as (v: boolean) => void;
          })
        : Promise.resolve(undefined),
    );
    const arming = armBarSnap({ x: 150, y: 20 });
    await settleBarSnap();
    answer(true);
    await arming;
    expect(shows()).toBe(0);
  });

  it("lands a steady look exactly under the cursor, measured from its footprint", async () => {
    const docked = steadyLayout(wellForSlot({ fx: 0.5, fy: 1 }, 0, steadyWells(ONE, SPEC))!, ONE[0], SPEC);
    registerSteady("floating-bar", SPEC);
    setSteadyLayout("floating-bar", docked);
    setGravityWellsEnabled(false);
    // Pressed 44 x 38 points into the footprint, which sits inside a far
    // larger window.
    await armBarSnap({ x: docked.anchor.x + 44, y: docked.anchor.y + 38 });
    cursor = { x: 600, y: 400 };
    await settleBarSnap();
    expect(persisted().at(-1)).toEqual({ x: 600 - 44, y: 400 - 38 });
  });

  it("pulls a bar left over an edge back on when its display changes, and leaves one fully on it alone", async () => {
    setGravityWellsEnabled(false);
    win.setPosition.mockImplementation(async (p: { x: number; y: number }) => {
      win.position = { x: p.x, y: p.y };
    });
    renderHook(() => useBarDisplayFollow());
    for (let i = 0; i < 100 && !listeners.has(EVENTS.BAR_DISPLAYS_CHANGED); i += 1) await tick(10);

    // 300 x 200 window, its right 60 points past the display's edge (as if
    // the resolution had just dropped), centre still on it.
    win.position = { x: 1200, y: 300 };
    fireEvent(EVENTS.BAR_DISPLAYS_CHANGED, { x: 100, y: 100, follow: false });
    await barRehomeSettled();
    expect(win.setPosition.mock.calls.at(-1)?.[0]).toMatchObject({ x: 1440 - 300, y: 300 });
    expect(persisted().at(-1)).toEqual({ x: 1140, y: 300 });

    win.setPosition.mockClear();
    win.position = { x: 500, y: 300 };
    fireEvent(EVENTS.BAR_DISPLAYS_CHANGED, { x: 100, y: 100, follow: false });
    await barRehomeSettled();
    expect(win.setPosition).not.toHaveBeenCalled();
  });
});
