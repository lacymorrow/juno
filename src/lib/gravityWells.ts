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
 * How long launch placement waits for the first answer before going on with
 * the copy it has. An answer that arrives later still lands.
 */
export const GRAVITY_WELLS_LOAD_TIMEOUT_MS = 1500;
/**
 * How long a drag start waits for the first answer. Short: the drop
 * indicator must not lag the hand. Every bar look mounts
 * `useBarDisplayFollow`, which asks at mount, so a drag normally finds the
 * value already known and waits not at all.
 */
export const GRAVITY_WELLS_DRAG_TIMEOUT_MS = 150;
/** After a failed ask, how long before one is tried again (in the background). */
export const GRAVITY_WELLS_RETRY_MS = 30_000;

let enabled: boolean = SETTING_DEFAULTS.GRAVITY_WELLS_ENABLED;
// `enabled` came from Rust: a reply or an announcement. Nobody waits after.
let known = false;
// Bumps on every announcement, so a reply asked for before one is not
// allowed to overwrite it.
let generation = 0;
let inFlight: Promise<boolean> | null = null;
let failedAt: number | null = null;

/** The bar's current copy of the switch. */
export function gravityWellsEnabled(): boolean {
  return enabled;
}

/**
 * Take a value Rust announced (`bar-gravity-wells-changed`, which a reset
 * also sends). Non-bools are ignored. An announcement always wins over a
 * reply that was asked for before it.
 */
export function setGravityWellsEnabled(next: unknown): void {
  if (typeof next !== "boolean") return;
  enabled = next;
  known = true;
  generation += 1;
}

/**
 * The switch, for launch placement and drag starts.
 *
 * - Known (answered or announced): the copy, at once.
 * - Never asked: ask, and wait at most `timeoutMs` for the answer.
 * - The last ask failed: the copy, at once; a new ask runs in the background
 *   once `GRAVITY_WELLS_RETRY_MS` has passed. A backend that keeps failing
 *   never delays anything after the first try.
 *
 * Callers: the bar's launch placement (each look's frame hook),
 * `useBarDisplayFollow` (every look, through `useBarDrag`) and `armBarSnap`.
 */
export function loadGravityWells(
  timeoutMs: number = GRAVITY_WELLS_LOAD_TIMEOUT_MS,
): Promise<boolean> {
  if (known) return Promise.resolve(enabled);
  if (failedAt !== null) {
    if (!inFlight && Date.now() - failedAt >= GRAVITY_WELLS_RETRY_MS) void ask();
    return Promise.resolve(enabled);
  }
  return withTimeout(ask(), timeoutMs);
}

function ask(): Promise<boolean> {
  if (!inFlight) {
    const askedAt = generation;
    inFlight = invoke<unknown>(COMMANDS.BAR_GET_GRAVITY_WELLS_ENABLED)
      .then((value) => {
        // An announcement since the ask is newer than this reply.
        if (generation === askedAt && typeof value === "boolean") enabled = value;
        // A non-bool reply is an older backend: the default stands for good.
        known = true;
        failedAt = null;
        return enabled;
      })
      .catch(() => {
        failedAt = Date.now();
        return enabled;
      })
      .finally(() => {
        inFlight = null;
      });
  }
  return inFlight;
}

/** `p`, or the current copy after `ms`; the timer is cleared either way. */
function withTimeout(p: Promise<boolean>, ms: number): Promise<boolean> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<boolean>((resolve) => {
    timer = setTimeout(() => resolve(enabled), ms);
  });
  return Promise.race([p, late]).finally(() => clearTimeout(timer));
}

/** Forget the cached switch. For tests, which share one module instance. */
export function resetGravityWells(): void {
  enabled = SETTING_DEFAULTS.GRAVITY_WELLS_ENABLED;
  known = false;
  generation = 0;
  inFlight = null;
  failedAt = null;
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
