/**
 * Gravity wells for the bar window, whichever look is in it.
 *
 * The bar drags freely, but on release it glides into the nearest **well**:
 * one of the tidy anchor points around every display (corners, edge-midpoints
 * and the centre, inset from the edges, see `src/lib/snapWells.ts`). The user
 * aims roughly; the wells make it land deliberately.
 *
 * This used to live inside FloatingBar, so only the Pill had it. Every other
 * look called the drag hook and dragged, then stayed wherever the OS dropped
 * it. The snap lives here instead, driven from the one drag gesture in
 * `useDragWindow`, so a look added next month gets wells the moment it calls
 * the drag hook it would call anyway.
 *
 * The Rust/React line: React decides which well (pure maths over monitor
 * rects in global points), and Rust performs the moves, the drag included:
 * from the drag start to the release, Rust puts the spot pressed under the
 * cursor on every mouse-dragged event (`platform/bar_drag_follow.rs`). A
 * steady look is dragged as a window the size of its own shape
 * (`dragLayout`), so the menu bar rule every frame change goes through holds
 * the shape, not a window far taller than it.
 *
 * Only the bar window snaps. `useDragWindow` also drags the floating panels,
 * which have no wells and must keep dragging without them, so every entry
 * point here is gated on the current window's label.
 */


import { useEffect, useRef, useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { emit } from "@tauri-apps/api/event";
import {
  availableMonitors,
  cursorPosition,
  getCurrentWindow,
  LogicalPosition,
} from "@tauri-apps/api/window";

import { COMMANDS, EVENTS, WINDOW_LABELS } from "@/lib/constants.generated";
import {
  computeWells,
  easeOutCubic,
  nearestWell,
  wellForSlot,
  type MonitorRect,
  type Well,
} from "@/lib/snapWells";
import { nearestNotchWell, notchWells } from "@/lib/notchWells";
import {
  GRAVITY_WELLS_DRAG_TIMEOUT_MS,
  freeWell,
  gravityWellsEnabled,
  loadGravityWells,
  restingWell,
  setGravityWellsEnabled,
} from "@/lib/gravityWells";
import {
  getDockIntent,
  monitorIndexAt,
  predictedWindowOrigin,
  setDockProjection,
  setDockSlot,
} from "@/lib/barDock";
import {
  cursorInPoints,
  monitorsInPoints,
  windowOriginInPoints,
  type TauriMonitorLike,
} from "@/lib/desktopPoints";
import {
  dragLayout,
  getSteady,
  grabInDragWindow,
  steadyLayout,
  steadySwapsSettled,
  swapSteadyLayout,
  type SteadyLayout,
  type SteadySpec,
} from "@/lib/steadyFrame";
import { useEventListener } from "./useEventListener";

/** Settle animation: min/max duration, and the travel below which it's skipped. */
export const SNAP_MIN_MS = 160;
export const SNAP_MAX_MS = 340;
export const SNAP_MIN_TRAVEL_PX = 2;

type AppWindow = ReturnType<typeof getCurrentWindow>;

/** The current window's label, or "" when there is no Tauri window at all. */
export function currentWindowLabel(): string {
  try {
    return getCurrentWindow().label;
  } catch {
    return "";
  }
}

/** Wells belong to the bar window only; the floating panels just drag. */
export function isBarWindow(): boolean {
  return currentWindowLabel() === WINDOW_LABELS.FLOATING_BAR;
}

/** Tauri monitors as the rects the well math takes: global points. */
export function toMonitorRects(mons: TauriMonitorLike[]): MonitorRect[] {
  return monitorsInPoints(mons);
}

/**
 * The window's size in points. Wells are computed from this every time, so
 * the geometry rule needs no per-look data: a narrow Pill and a full-width
 * Studio strip go through exactly the same code.
 */
export async function logicalWindowSize(win: AppWindow) {
  const [size, scale] = await Promise.all([win.outerSize(), win.scaleFactor()]);
  return { windowWidth: size.width / scale, windowHeight: size.height / scale };
}

/** The window's top-left in global points. */
export async function windowOrigin(win: AppWindow): Promise<{ x: number; y: number }> {
  const [pos, scale] = await Promise.all([win.outerPosition(), win.scaleFactor()]);
  return windowOriginInPoints(pos, scale);
}

/**
 * Animate a window's top-left from `from` to `to` (global points) with an
 * ease-out, so a released bar glides into its well instead of teleporting.
 * A magnet, not a trampoline: no overshoot, no bounce.
 */
export async function animateWindowTo(
  win: AppWindow,
  from: { x: number; y: number },
  to: { x: number; y: number },
): Promise<void> {
  const dx = to.x - from.x;
  const dy = to.y - from.y;
  if (Math.abs(dx) + Math.abs(dy) < SNAP_MIN_TRAVEL_PX) return;
  const duration = Math.min(
    SNAP_MAX_MS,
    Math.max(SNAP_MIN_MS, Math.hypot(dx, dy) * 0.35),
  );
  const start = performance.now();
  await new Promise<void>((resolve) => {
    const step = () => {
      const t = Math.min(1, (performance.now() - start) / duration);
      const e = easeOutCubic(t);
      void win.setPosition(
        new LogicalPosition(Math.round(from.x + dx * e), Math.round(from.y + dy * e)),
      );
      if (t < 1) requestAnimationFrame(step);
      else resolve();
    };
    requestAnimationFrame(step);
  });
}

/**
 * Put a steady-frame window where its layout says, in one native transaction.
 * The size is the look's largest footprint and never changes per state; only
 * the position moves, and only when the well does.
 */
export async function applySteadyFrame(layout: SteadyLayout): Promise<void> {
  await invoke(COMMANDS.BAR_SET_BAR_FRAME, {
    x: layout.origin.x,
    y: layout.origin.y,
    width: layout.size.width,
    height: layout.size.height,
  });
}

/**
 * What the page saw of the gesture, for Rust's `[Drag]` log lines. Screen
 * points (DOM `screenX`/`screenY`) and milliseconds.
 */
export interface DragTrace {
  pressX: number;
  pressY: number;
  crossX: number;
  crossY: number;
  pressToCrossMs: number;
  /** `performance.now()` at the crossing; turned into a delay on the way out. */
  crossedAt: number;
}

/** What Rust did with `startDrag` (`DragStart` in `bar_position.rs`). */
type DragOutcome = "started" | "released" | "unsupported";

/**
 * Put the bar window down with `grab` (a point inside it, in points) under
 * the cursor as it is right now, at `size`. `fallback` is the top-left used
 * when the cursor cannot be read. Rust reads the cursor in the same
 * main-thread call as the frame change, so nothing the page does can add lag
 * between the two.
 *
 * With `startDrag`, Rust also starts the drag in that same call: from then
 * until the release it moves the window on every mouse-dragged event, with
 * `grab` under the cursor each time, so the bar cannot fall behind or drift
 * however fast the hand goes. `drag` says what happened: "started" (Rust is
 * carrying it), "released" (a flick, nothing to carry), or "unsupported" (or
 * nothing, from an older backend), which leaves the OS drag to the caller.
 */
async function placeGrabUnderCursor(
  fallback: { x: number; y: number },
  size: { width: number; height: number },
  grab: { x: number; y: number },
  trace?: DragTrace | null,
): Promise<{ origin: { x: number; y: number }; drag: DragOutcome | null }> {
  const placed = await invoke<{ x: number; y: number; drag?: DragOutcome } | null>(
    COMMANDS.BAR_SET_BAR_FRAME,
    {
      x: fallback.x,
      y: fallback.y,
      width: size.width,
      height: size.height,
      grabX: grab.x,
      grabY: grab.y,
      startDrag: true,
      trace: trace
        ? {
            pressX: trace.pressX,
            pressY: trace.pressY,
            crossX: trace.crossX,
            crossY: trace.crossY,
            pressToCrossMs: trace.pressToCrossMs,
            crossToRequestMs: performance.now() - trace.crossedAt,
          }
        : null,
    },
  );
  const origin =
    placed && Number.isFinite(placed.x) && Number.isFinite(placed.y)
      ? { x: placed.x, y: placed.y }
      : fallback;
  return { origin, drag: placed?.drag ?? null };
}

/**
 * The steady layout for `well` on its display, or null when the display is
 * gone. Wells for a steady look are computed for its resting footprint.
 */
function steadyLayoutFor(
  well: Well,
  rects: MonitorRect[],
  spec: SteadySpec,
): SteadyLayout | null {
  const mon = rects[well.monitorIndex];
  return mon ? steadyLayout(well, mon, spec) : null;
}

/** Wells for a steady look: computed for the resting footprint, not the window. */
export function steadyWells(rects: MonitorRect[], spec: SteadySpec): Well[] {
  // The Notch has its own five, flush with the edges, and no centre.
  if (spec.wells === "notch") return notchWells(rects);
  return computeWells(rects, {
    windowWidth: spec.rest.width,
    windowHeight: spec.rest.height,
    includeCenter: true,
  });
}

// ── The drag/settle controller ────────────────────────────────────────────
//
// Module state, not refs: there is one bar window, the gesture is one at a
// time, and both the drag hook and the window-level mouseup have to see the
// same arm flag. Set the moment a drag starts; consumed once on release.

let snapArmed = false;
let snapAnimating = false;
// Whether the drop indicator overlay is showing, so it is hidden exactly once
// on release regardless of which settle path fires first.
let overlayShown = false;
// What the overlays were last told to show, so an overlay window that mounts
// mid-drag (a display's first drag builds its overlay) can be told too.
let lastShowPayload: Record<string, number> | null = null;
// Where the press landed, in points from the footprint's top-left (the steady
// anchor, or the window itself). The settle reads the landing from the
// cursor with it, exactly as the drop indicator does.
let footprintGrab: { x: number; y: number } | null = null;
// Whether the button that started the drag is still believed held. The
// shrink at drag start starts the drag only while it is.
let dragHeld = false;
// Watches the button while a drag is armed, so a drag whose mouseup the page
// never saw (a release outside every window, or one the drag monitors
// missed) still settles.
let releaseWatch: ReturnType<typeof setInterval> | null = null;
/** How often the release watch asks Rust whether the button is still down. */
export const RELEASE_WATCH_MS = 150;
// A look that is not steady is put back under the cursor before its drag;
// the settle waits for that, so a quick release cannot glide first and then
// have the placement land on top of the glide.
let plainPlacement: Promise<void> | null = null;

// ── Whether a bar drag is in progress ─────────────────────────────────────
//
// From the press crossing the threshold until the snap has settled. Tooltips
// read it: nothing may pop up on a bar being carried, and one already open
// closes the moment the drag starts.

let barDragging = false;
const draggingListeners = new Set<() => void>();

function setBarDragging(next: boolean): void {
  if (barDragging === next) return;
  barDragging = next;
  draggingListeners.forEach((fn) => fn());
}

/** True from the drag start until the snap has settled. */
export function isBarDragging(): boolean {
  return barDragging;
}

function subscribeBarDragging(fn: () => void): () => void {
  draggingListeners.add(fn);
  return () => {
    draggingListeners.delete(fn);
  };
}

/** Re-renders when a bar drag starts or finishes settling. */
export function useBarDragging(): boolean {
  return useSyncExternalStore(subscribeBarDragging, isBarDragging, isBarDragging);
}

/** Forget the in-flight gesture. For tests, which share one module instance. */
export function resetBarSnapState(): void {
  setBarDragging(false);
  snapArmed = false;
  snapAnimating = false;
  overlayShown = false;
  lastShowPayload = null;
  footprintGrab = null;
  dragHeld = false;
  plainPlacement = null;
  stopReleaseWatch();
}

function stopReleaseWatch(): void {
  if (releaseWatch) {
    clearInterval(releaseWatch);
    releaseWatch = null;
  }
}

/**
 * Settle once Rust says the button is up. The window mouseup is the normal
 * trigger; this covers the release the page never hears. Where Rust cannot
 * tell (not macOS) the watch stops at the first error and the mouseup is all
 * there is, as before.
 */
function startReleaseWatch(): void {
  stopReleaseWatch();
  releaseWatch = setInterval(() => {
    void invoke<boolean>(COMMANDS.BAR_POINTER_HELD)
      .then((held) => {
        if (held === false) void settleBarSnap();
      })
      .catch(() => stopReleaseWatch());
  }, RELEASE_WATCH_MS);
}

/** The cursor in global points, or null when it cannot be read. */
async function cursorPoints(mons: TauriMonitorLike[]): Promise<{ x: number; y: number } | null> {
  try {
    return cursorInPoints(await cursorPosition(), mons);
  } catch {
    return null;
  }
}

/**
 * Where the footprint's top-left would be if it followed the cursor exactly,
 * in global points. This picks the well, so the landing agrees with the drop
 * indicator, which predicts from the cursor the same way. Null when the
 * cursor cannot be read; the caller falls back to the window position.
 */
async function releasedFootprintOrigin(
  mons: TauriMonitorLike[],
): Promise<{ x: number; y: number } | null> {
  if (!footprintGrab) return null;
  const c = await cursorPoints(mons);
  return c ? predictedWindowOrigin(c, footprintGrab) : null;
}

/**
 * A drag has just started: arm the settle and show the drop indicator for the
 * length of the drag.
 *
 * `grabOffset` is where inside the window the press landed, in points (a DOM
 * `clientX`/`clientY`). It rides along in the show payload so the overlay can
 * predict the footprint's top-left from the cursor and brighten the well the
 * bar will actually land in.
 */
export async function armBarSnap(grabOffset: { x: number; y: number }): Promise<void> {
  if (!isBarWindow()) return;
  snapArmed = true;
  // Shown again even if the last drag never said it had ended: the overlay
  // may have hidden itself since, and a show is idempotent.
  footprintGrab = grabOffset;
  let steady: ReturnType<typeof getSteady> = null;
  try {
    steady = getSteady(getCurrentWindow().label);
  } catch {
    steady = null;
  }
  // A steady look's window is mostly empty room; the wells, the prediction,
  // the ring and the landing are all about its resting footprint (the anchor
  // rect), so the grab is re-expressed from that footprint's top-left. Done
  // before anything can return early: the settle reads it with the wells off
  // too, and a window-relative grab would land the bar off the cursor.
  if (steady?.layout) {
    footprintGrab = {
      x: grabOffset.x - steady.layout.anchor.x,
      y: grabOffset.y - steady.layout.anchor.y,
    };
  }
  // The hidden gravity wells switch. Normally already known (asked by
  // `useBarDisplayFollow` at mount, or announced), and then this costs
  // nothing. A bar window that never mounted that hook waits for the first
  // answer at most GRAVITY_WELLS_DRAG_TIMEOUT_MS, once.
  await loadGravityWells(GRAVITY_WELLS_DRAG_TIMEOUT_MS);
  // Released while that was in flight: the settle has already run, and an
  // overlay shown now would never be hidden.
  if (!snapArmed) return;
  // Gravity wells off: nothing to aim at, so no drop indicator. The settle
  // still runs, to put the steady frame back where the bar was dropped.
  if (!gravityWellsEnabled()) return;
  overlayShown = true;
  // One overlay per display. Building a missing one is slow and must not hold
  // up the others; a new one asks for the payload once it is listening.
  void invoke(COMMANDS.BAR_ENSURE_SNAP_WELLS_OVERLAYS).catch((error) =>
    console.debug("barSnap: could not prepare the overlays:", error),
  );
  try {
    if (steady?.layout && footprintGrab) {
      lastShowPayload = {
        windowWidth: steady.layout.anchor.width,
        windowHeight: steady.layout.anchor.height,
        grabOffsetX: footprintGrab.x,
        grabOffsetY: footprintGrab.y,
        // The overlay draws the Notch's own wells, not the grid.
        notchWells: steady.spec.wells === "notch" ? 1 : 0,
      };
    } else {
      const logical = await logicalWindowSize(getCurrentWindow());
      lastShowPayload = { ...logical, grabOffsetX: grabOffset.x, grabOffsetY: grabOffset.y };
    }
    await emit(EVENTS.SNAP_WELLS_SHOW, lastShowPayload);
  } catch (error) {
    console.debug("barSnap: snap-wells-show failed:", error);
  }
}

/** An overlay window has started listening: if a drag is on, tell it what to draw. */
export function answerOverlayReady(): void {
  if (!overlayShown || !lastShowPayload) return;
  void emit(EVENTS.SNAP_WELLS_SHOW, lastShowPayload).catch(() => {});
}

/**
 * A press on the bar has become a drag. Arms the snap and has Rust carry the
 * window with the cursor until the release.
 *
 * A steady look's window is far larger than its shape, and macOS keeps a
 * floating window's top edge below the menu bar on every frame change, so a
 * pill docked low used to stop halfway up the screen. So first the window
 * becomes the shape (`dragLayout`): the same hidden swap a drop uses, with the
 * pill staying exactly where it is on screen. Then Rust moves it with the
 * cursor, and the menu bar rule now holds the pill's own top edge, which is
 * right. On release the small window glides into the well and the settle
 * swaps the steady layout back. Every other look drags its window as it is.
 */
export function startBarDrag(
  grabOffset: { x: number; y: number },
  trace: DragTrace | null = null,
): void {
  void armBarSnap(grabOffset);
  const win = getCurrentWindow();
  const osDrag = () =>
    win.startDragging().catch((error) => console.debug("barDrag: startDragging failed:", error));
  if (!isBarWindow()) {
    void osDrag();
    return;
  }
  setBarDragging(true);
  dragHeld = true;
  startReleaseWatch();
  const steady = getSteady(win.label);
  const layout = steady?.layout;
  if (!steady || !layout) {
    plainPlacement = startPlainDrag(win, grabOffset, osDrag, trace);
    return;
  }
  const footprint = steady.footprint ?? steady.spec.rest;
  const drag = dragLayout(layout, footprint);
  const grab = grabInDragWindow(layout, footprint, grabOffset);
  swapSteadyLayout(win.label, drag, async (next) => {
    // Placed by the cursor, not where the shape was at the press: the
    // threshold and the hidden frames before this let a fast flick carry the
    // cursor well past the shape. Rust starts following in the same call, so
    // the cursor cannot get ahead before it begins. Released already (a
    // flick) means there is nothing left to drag; the settle, queued behind
    // this swap, glides it home.
    const placed = await placeGrabUnderCursor(next.origin, next.size, grab, trace);
    if (!osDragHandled(placed.drag) && dragHeld) void osDrag();
    return { ...next, origin: placed.origin };
  }).catch((error) => {
    console.debug("barDrag: drag layout failed:", error);
    if (dragHeld) void osDrag();
  });
}

/** Rust started the drag, or found nothing to drag: the page does nothing. */
function osDragHandled(drag: DragOutcome | null): boolean {
  return drag === "started" || drag === "released";
}

/**
 * A look that resizes its own window (not steady) keeps its window for the
 * drag, but it is put back under the cursor first: by the time the press
 * becomes a drag the cursor is past the threshold. Rust starts following the
 * cursor in the same call.
 */
async function startPlainDrag(
  win: AppWindow,
  grabOffset: { x: number; y: number },
  osDrag: () => Promise<void>,
  trace: DragTrace | null,
): Promise<void> {
  try {
    const [origin, logical] = await Promise.all([windowOrigin(win), logicalWindowSize(win)]);
    const placed = await placeGrabUnderCursor(
      origin,
      { width: logical.windowWidth, height: logical.windowHeight },
      grabOffset,
      trace,
    );
    if (osDragHandled(placed.drag)) return;
  } catch (error) {
    console.debug("barDrag: could not put the bar under the cursor:", error);
  }
  if (dragHeld) void osDrag();
}

/**
 * On release after a drag, glide the bar into the nearest well and remember
 * the slot it landed in: the well decides the growth direction and the
 * anchored column from here on, and where the bar reopens next launch.
 */
export async function settleBarSnap(): Promise<void> {
  // Hide the drop indicator on any release path, even if the settle below
  // no-ops (drag not armed, or already consumed by another path).
  if (overlayShown) {
    overlayShown = false;
    lastShowPayload = null;
    void emit(EVENTS.SNAP_WELLS_HIDE);
  }
  // Rust stops carrying the window (if a release it never saw left it on)
  // before anything here glides it, so no follow move can land on the glide.
  const released = dragHeld
    ? invoke(COMMANDS.BAR_DRAG_RELEASED).catch(() => {})
    : Promise.resolve();
  dragHeld = false;
  stopReleaseWatch();
  if (snapAnimating) return;
  if (!snapArmed) {
    setBarDragging(false);
    return;
  }
  snapArmed = false;
  snapAnimating = true;
  try {
    await released;
    const win = getCurrentWindow();
    // The shrink at drag start may still be in flight on a quick flick; the
    // settle reads the layout it leaves behind.
    await steadySwapsSettled(win.label);
    if (plainPlacement) await plainPlacement;
    plainPlacement = null;
    const steady = getSteady(win.label);
    if (steady?.layout) {
      await settleSteady(win, steady.spec, steady.layout);
      return;
    }
    const [origin, logical, monitors] = await Promise.all([
      windowOrigin(win),
      logicalWindowSize(win),
      availableMonitors(),
    ]);
    if (!monitors.length) return;
    const rects = toMonitorRects(monitors);
    const wells = computeWells(rects, { ...logical, includeCenter: true });
    const aim = (await releasedFootprintOrigin(monitors)) ?? origin;
    const size = { width: logical.windowWidth, height: logical.windowHeight };
    const target = restingWell(gravityWellsEnabled(), aim, size, wells, rects);
    if (!target) return;
    await animateWindowTo(win, origin, { x: target.x, y: target.y });
    setDockSlot(win.label, { fx: target.fx, fy: target.fy });
    try {
      await invoke(COMMANDS.BAR_SET_BAR_POSITION, { x: target.x, y: target.y });
    } catch (error) {
      console.debug("barSnap: persist well failed:", error);
    }
  } catch (error) {
    console.debug("barSnap: settle into well failed:", error);
  } finally {
    snapAnimating = false;
    footprintGrab = null;
    setBarDragging(false);
  }
}

/**
 * The settle for a steady look. The window (the shape-sized drag window, after
 * a drag) glides, drawing unchanged, until the resting footprint sits on the
 * nearest well; then, if the well's layout draws differently (after a drag it
 * always does, the window grows back to the steady size), the frame and the
 * drawing swap behind a brief hide (`swapSteadyLayout`). The well's own
 * position never changes in that swap, so the bar lands exactly where the
 * glide put it.
 */
async function settleSteady(win: AppWindow, spec: SteadySpec, layout: SteadyLayout) {
  const [origin, monitors] = await Promise.all([windowOrigin(win), availableMonitors()]);
  if (!monitors.length) return;
  const rects = toMonitorRects(monitors);
  const anchorNow = (await releasedFootprintOrigin(monitors)) ?? {
    x: origin.x + layout.anchor.x,
    y: origin.y + layout.anchor.y,
  };
  const wells = steadyWells(rects, spec);
  const snap = () =>
    spec.wells === "notch"
      ? nearestNotchWell(anchorNow, layout.anchor, wells)
      : nearestWell(anchorNow, wells);
  // With gravity wells off the footprint rests where it was dropped, so the
  // glide below has no distance to cover.
  const target = restingWell(gravityWellsEnabled(), anchorNow, layout.anchor, wells, rects, snap);
  if (!target) return;
  const next = steadyLayoutFor(target, rects, spec);
  if (!next) return;
  const landing = glideTarget(target, layout.anchor);
  await animateWindowTo(win, origin, {
    x: landing.x - layout.anchor.x,
    y: landing.y - layout.anchor.y,
  });
  await swapSteadyLayout(win.label, next, applySteadyFrame);
  setDockSlot(win.label, { fx: target.fx, fy: target.fy });
  try {
    await invoke(COMMANDS.BAR_SET_BAR_POSITION, { x: target.x, y: target.y });
  } catch (error) {
    console.debug("barSnap: persist well failed:", error);
  }
}

/**
 * Where the dragged footprint's top-left glides to so it meets the well on
 * the well's docked edges: flush right in a right-hand well, flush bottom in a
 * bottom one, centred in a centre column or on a side's middle. For a grid look the footprint is the
 * well's size and this is the well's own top-left; the Notch's footprint
 * changes size between its notch and its corners, and this lands the shape it
 * is carrying in the corner it is about to become.
 */
export function glideTarget(
  well: Well,
  footprint: { width: number; height: number },
): { x: number; y: number } {
  const x =
    well.fx === 1
      ? well.x + well.width - footprint.width
      : well.fx === 0.5
        ? Math.round(well.x + well.width / 2 - footprint.width / 2)
        : well.x;
  // A side's middle (only the Notch's footprint differs from its well there)
  // meets the well centred on it.
  const y =
    well.fy === 1
      ? well.y + well.height - footprint.height
      : well.fy > 0
        ? Math.round(well.y + well.height / 2 - footprint.height / 2)
        : well.y;
  return { x, y };
}

/** True while a drag is armed or the glide is still running. */
export function barSnapBusy(): boolean {
  return snapArmed || snapAnimating;
}

// ── Hooks ─────────────────────────────────────────────────────────────────

/**
 * Follow the cursor between displays: when the backend reports the cursor has
 * moved to another display, re-home the bar to the same well slot there, so it
 * is always where the user is looking.
 *
 * The slot is what survives the hop, not the coordinates: the same corner with
 * the same padding, on a display of its own size. `paused` is how a look says
 * it is busy (the Pill pauses while its chat pane is open or the agent is
 * working); a dragging or gliding bar is never moved. The payload is the
 * cursor in global points.
 *
 * The hop projects from the **intent** and records a **projection**, and both
 * halves matter (LAC-4831). A well the person dragged to may not exist on the
 * display they have just looked at (only a display at least
 * `FIVE_STOP_MIN_LOGICAL` along an axis has the quarter points), so
 * `wellForSlot` answers with the nearest one that does, and the bar is drawn
 * there. Reading the drawn slot on the next hop would compound that
 * approximation, and writing it back as a choice (which this used to do) threw
 * the choice away: the bar came back to the big screen's centre column instead
 * of the quarter-point one it was dragged to. Projecting from the intent every
 * time means a trip across a smaller display is exactly round-trip.
 *
 * It also answers `bar-displays-changed` (a monitor plugged in, pulled or
 * rearranged), which puts the bar back in its well on a display that exists.
 * Both go through `requestBarRehome`, one at a time.
 */
export function useBarDisplayFollow(paused = false): void {
  const pausedRef = useRef(paused);
  pausedRef.current = paused;

  // The hidden gravity wells switch: read once, then kept current, so a
  // toggle applies on the next drop without a restart.
  useEffect(() => {
    void loadGravityWells();
  }, []);
  useEventListener<boolean>(EVENTS.BAR_GRAVITY_WELLS_CHANGED, (payload) => {
    setGravityWellsEnabled(payload);
  });

  // `useEventListener` keeps the latest handler in a ref, so the listeners are
  // registered once and still see the current `paused`.
  useEventListener<{ x: number; y: number }>(EVENTS.BAR_CURSOR_DISPLAY_CHANGED, (payload) => {
    if (pausedRef.current) return;
    requestBarRehome({ cursor: payload, follow: true, displaysChanged: false });
  });

  // The displays themselves changed. Not paused by a busy look: a bar left on
  // a display that is gone is out of reach whatever it was doing.
  useEventListener<{ x: number; y: number; follow?: boolean }>(
    EVENTS.BAR_DISPLAYS_CHANGED,
    (payload) => {
      requestBarRehome({
        cursor: { x: payload.x, y: payload.y },
        follow: payload.follow === true && !pausedRef.current,
        displaysChanged: true,
      });
    },
  );
}

/** One request to put the bar where it belongs. All in global points. */
export interface RehomeRequest {
  cursor: { x: number; y: number };
  /** Go to the cursor's display (the follow setting is on and the look is free). */
  follow: boolean;
  /** The display list changed: re-place the bar even on the display it is on. */
  displaysChanged: boolean;
}

/**
 * Which display the bar belongs on, or -1 to leave it alone. Pure.
 *
 * `current` is the display the window is really on, from its frame as the
 * system reports it now, or -1 when it is on none. It is never the index a
 * layout remembered: after a monitor is plugged in or pulled the list is
 * renumbered, and a remembered index names a different display, or none. That
 * is how the bar came to be left on a display that was gone while believing
 * it was already beside the cursor.
 *
 * - Following: the cursor's display, unless the bar is already there and the
 *   displays did not change.
 * - Not following: the bar stays on its display. It is only re-placed when the
 *   displays changed (its well has moved with the resolution), and only moved
 *   to another display when its own is gone: then the cursor's, else the first.
 */
export function rehomeDisplay(
  rects: MonitorRect[],
  request: RehomeRequest,
  current: number,
): number {
  if (!rects.length) return -1;
  const cursorIdx = monitorIndexAt(rects, request.cursor.x, request.cursor.y);
  if (request.follow && cursorIdx >= 0) {
    return cursorIdx === current && !request.displaysChanged ? -1 : cursorIdx;
  }
  if (current < 0) return cursorIdx >= 0 ? cursorIdx : 0;
  return request.displaysChanged ? current : -1;
}

// One re-home at a time, and only the newest request waits. Moving the cursor
// back and forth used to run two hops at once: the second read the bar's
// display before the first had moved it, decided the bar was already where
// the cursor was going, and did nothing, so the bar finished on the display
// the cursor had just left.
let rehomePending: RehomeRequest | null = null;
let rehomeRunning = false;

/** Ask for a re-home. Requests that arrive while one runs collapse into the last. */
export function requestBarRehome(request: RehomeRequest): void {
  // A display change must not be lost to a later cursor hop.
  const displaysChanged = request.displaysChanged || rehomePending?.displaysChanged === true;
  rehomePending = { ...request, displaysChanged };
  if (rehomeRunning) return;
  rehomeRunning = true;
  void (async () => {
    try {
      while (rehomePending) {
        const next: RehomeRequest = rehomePending;
        rehomePending = null;
        try {
          await rehomeBar(next);
        } catch (error) {
          console.debug("barSnap: re-home failed:", error);
        }
      }
    } finally {
      rehomeRunning = false;
    }
  })();
}

/** Resolves once no re-home is running or waiting. For tests. */
export async function barRehomeSettled(): Promise<void> {
  while (rehomeRunning || rehomePending) await new Promise((r) => setTimeout(r, 0));
}

async function rehomeBar(request: RehomeRequest): Promise<void> {
  if (!isBarWindow()) return;
  // A dragging or gliding bar is the person's; its settle reads the live
  // display list anyway.
  if (barSnapBusy()) return;
  const win = getCurrentWindow();
  const steady = getSteady(win.label);
  // Whatever swap is in flight has to land before the window is measured.
  await steadySwapsSettled(win.label);
  const mons = await availableMonitors();
  if (!mons.length) return;
  const rects = toMonitorRects(mons);
  const [logical, origin] = await Promise.all([logicalWindowSize(win), windowOrigin(win)]);
  // The display under the middle of the window: a frame can overhang an edge.
  const current = monitorIndexAt(
    rects,
    origin.x + logical.windowWidth / 2,
    origin.y + logical.windowHeight / 2,
  );
  const targetIdx = rehomeDisplay(rects, request, current);
  if (targetIdx < 0) return;

  const wells = steady
    ? steadyWells(rects, steady.spec)
    : computeWells(rects, { ...logical, includeCenter: true });

  // Gravity wells off: a bar the person put down somewhere stays there while
  // its display is still here. The display may have changed size or moved
  // (that is the only way a same-display re-home is asked for), so the
  // footprint is pulled back inside it rather than left hanging off an edge.
  // Moving it to another display (following the cursor, or its own display
  // gone) still needs a well to land in, below.
  if (!gravityWellsEnabled() && targetIdx === current) {
    await reclampFreeBar(win, steady, rects, wells, origin, logical);
    return;
  }
  // The slot the person chose; a bar that was never dropped anywhere goes to
  // the well nearest where it is.
  const slot = getDockIntent(win.label);
  const onTarget = wells.filter((w) => w.monitorIndex === targetIdx);
  const target = slot ? wellForSlot(slot, targetIdx, wells) : nearestWell(origin, onTarget);
  if (!target) return;

  if (steady) {
    const next = steadyLayoutFor(target, rects, steady.spec);
    if (!next) return;
    await swapSteadyLayout(win.label, next, applySteadyFrame);
  } else {
    await win.setPosition(new LogicalPosition(target.x, target.y));
  }
  setDockProjection(win.label, { fx: target.fx, fy: target.fy });
  await invoke(COMMANDS.BAR_SET_BAR_POSITION, { x: target.x, y: target.y }).catch(() => {});
}

/**
 * Gravity wells off and the bar's display changed under it: keep the bar
 * where it is, pulled back inside the display if it now hangs over an edge.
 * A bar that is already fully on the display is not touched.
 */
async function reclampFreeBar(
  win: AppWindow,
  steady: ReturnType<typeof getSteady>,
  rects: MonitorRect[],
  wells: Well[],
  origin: { x: number; y: number },
  logical: { windowWidth: number; windowHeight: number },
): Promise<void> {
  const layout = steady?.layout;
  // The footprint the person placed: a steady look's resting anchor, or the
  // whole window for a look that is not steady.
  const at = layout ? { x: origin.x + layout.anchor.x, y: origin.y + layout.anchor.y } : origin;
  const size = layout
    ? { width: layout.anchor.width, height: layout.anchor.height }
    : { width: logical.windowWidth, height: logical.windowHeight };
  const free = freeWell(at, size, wells, rects);
  if (!free) return;
  if (free.x === Math.round(at.x) && free.y === Math.round(at.y)) return;
  if (steady && layout) {
    const next = steadyLayoutFor(free, rects, steady.spec);
    if (!next) return;
    await swapSteadyLayout(win.label, next, applySteadyFrame);
  } else {
    await win.setPosition(new LogicalPosition(free.x, free.y));
  }
  await invoke(COMMANDS.BAR_SET_BAR_POSITION, { x: free.x, y: free.y }).catch(() => {});
}

/** Forget any queued re-home. For tests. */
export function resetBarRehome(): void {
  rehomePending = null;
  rehomeRunning = false;
}
