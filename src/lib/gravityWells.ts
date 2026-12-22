/**
 * The hidden gravity wells switch, as the bar's page sees it.
 *
 * Rust owns the setting (`gravity_wells_enabled` in `app_settings.json`,
 * `commands/gravity_wells.rs`); this module keeps the bar's copy of it and
 * decides, purely, where a released or relaunched bar rests.
 *
 * On (the default, and the behaviour before the switch existed): the bar
 * rests in the nearest well. Off: the bar rests exactly where it was dropped.
 * A steady look still needs a well's slot (fx/fy) to know which way it grows,
 * so an off-switch landing borrows the slot of the nearest well on the
 * display under the drop and keeps the dropped position. A bar dropped or
 * remembered off every display still falls back to a well: a bar nobody can
 * reach is wrong whatever the setting says.
 */

import { invoke } from "@tauri-apps/api/core";

import { COMMANDS, SETTING_DEFAULTS } from "@/lib/constants.generated";
import { monitorIndexAt } from "@/lib/barDock";
import { nearestWell, type MonitorRect, type Well } from "@/lib/snapWells";

/**
 * How long launch placement and a drag start wait for the answer before
 * going on with the copy they have. An answer that arrives later still lands.
 */
export const GRAVITY_WELLS_LOAD_TIMEOUT_MS = 1500;

let enabled: boolean = SETTING_DEFAULTS.GRAVITY_WELLS_ENABLED;
let loading: Promise<boolean> | null = null;

/** The bar's current copy of the switch. */
export function gravityWellsEnabled(): boolean {
  return enabled;
}

/** Take a value Rust announced (`bar-gravity-wells-changed`). Non-bools are ignored. */
export function setGravityWellsEnabled(next: unknown): void {
  if (typeof next === "boolean") enabled = next;
}

/**
 * Ask Rust once. Launch placement awaits it so a bar left off-well reopens
 * where it was left. An older backend, or any failure, keeps the default for
 * now, and the next call asks again.
 *
 * Callers: the bar's launch placement (each look's frame hook) and
 * `useBarDisplayFollow`, which every look mounts through `useBarDrag`. A
 * window that drags a bar without that hook reads the default.
 */
export function loadGravityWells(): Promise<boolean> {
  // Never wait on a backend that does not answer: placement and the drop
  // indicator go on with the current copy after the timeout.
  return Promise.race([
    askOnce(),
    new Promise<boolean>((resolve) =>
      setTimeout(() => resolve(enabled), GRAVITY_WELLS_LOAD_TIMEOUT_MS),
    ),
  ]);
}

function askOnce(): Promise<boolean> {
  if (!loading) {
    loading = invoke<unknown>(COMMANDS.BAR_GET_GRAVITY_WELLS_ENABLED)
      .then((value) => {
        setGravityWellsEnabled(value);
        return enabled;
      })
      .catch(() => {
        loading = null;
        return enabled;
      });
  }
  return loading;
}

/** Forget the cached switch. For tests, which share one module instance. */
export function resetGravityWells(): void {
  enabled = SETTING_DEFAULTS.GRAVITY_WELLS_ENABLED;
  loading = null;
}

/**
 * A well at `at` itself: the slot (growth direction) of the nearest well on
 * the display under the footprint's centre, the position and size of the
 * footprint as dropped, pulled back inside that display if it hung over an
 * edge (a bar half off the screen is half unreachable). Null when the
 * footprint's centre is on no display.
 */
export function freeWell(
  at: { x: number; y: number },
  size: { width: number; height: number },
  wells: Well[],
  rects: MonitorRect[],
): Well | null {
  const mon = monitorIndexAt(rects, at.x + size.width / 2, at.y + size.height / 2);
  if (mon < 0) return null;
  const onMon = wells.filter((w) => w.monitorIndex === mon);
  const near = nearestWell(at, onMon.length ? onMon : wells);
  if (!near) return null;
  const m = rects[mon];
  const clamp = (v: number, lo: number, span: number) =>
    Math.round(Math.max(lo, Math.min(v, lo + Math.max(0, span))));
  return {
    fx: near.fx,
    fy: near.fy,
    x: clamp(at.x, m.position.x, m.size.width - size.width),
    y: clamp(at.y, m.position.y, m.size.height - size.height),
    width: size.width,
    height: size.height,
    monitorIndex: mon,
  };
}

/**
 * Where a bar whose footprint is at `at` comes to rest. `snap` is the well
 * picker the look uses with the switch on (the grid's nearest, or the
 * Notch's own). With the switch off, the footprint stays put; when it is on
 * no display, the wells catch it anyway.
 */
export function restingWell(
  on: boolean,
  at: { x: number; y: number },
  size: { width: number; height: number },
  wells: Well[],
  rects: MonitorRect[],
  snap: () => Well | null = () => nearestWell(at, wells),
): Well | null {
  if (on) return snap();
  return freeWell(at, size, wells, rects) ?? snap();
}
