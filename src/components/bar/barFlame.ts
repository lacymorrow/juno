import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useEventListener } from "@/hooks/useEventListener";
import { COMMANDS, EVENTS, UI } from "@/lib/constants.generated";

/** A slow swell around the target intensity: how long a breath takes and how deep. */
export interface FlameBreath {
  periodMs: number;
  /** Fraction of the intensity the glow swings either side (0.2 = +/-20%). */
  depth: number;
}

/**
 * A short lift toward `color` and back, played once when `key` changes. It
 * rides on top of the session colour for `durationMs`, then the flame is the
 * session colour again. `beats` is how many swells fit in that time.
 */
export interface FlameAccent {
  key: string;
  color: string;
  durationMs: number;
  beats: number;
  /** How far the flame travels toward `color` at the peak (0..1). */
  mix: number;
}

export interface Flame {
  /** Always the focused session's colour: the identity. */
  color: string;
  intensity: number;
  breath: FlameBreath | null;
  accent: FlameAccent | null;
}

/** What is going on that the bar state alone does not say. */
export type FlameSignal =
  | { kind: "approval" }
  | { kind: "retry"; attempt: number; max: number }
  | null;

const WORK_INTENSITY = 0.22;
const WORK_BREATH: FlameBreath = { periodMs: 4000, depth: 0.2 };

/**
 * The activity-indicator flame shared by the Pill and the Island. `null`
 * means no flame (idle). One rule: **the flame is the session's colour,
 * always** (docs/design/session-dots, juno#1201: one colour per session across
 * dot, cursor, tag and chat header). What changes between states is how the
 * flame moves, never which colour it is:
 *   intensity = how engaged   dim = ambient, bright = engaged, dimmer than
 *                             listening while you dictate (the words are
 *                             going to another app, not to Juno)
 *   breath    = the rate says what kind of activity: 4 s Juno is busy, 7 s
 *               ambient wait, 2.4 s waiting for you, 1.6 s it did not work;
 *               steady = a channel is open
 *   accent    = one short lift in a signal colour when something new happens
 *               (dictation starts, an error, an approval), then back to the
 *               session colour. Never held.
 * Priority: error > approval > mic states > working.
 */
export function flameForState(
  state: string,
  isWorking: boolean,
  sessionColor: string,
  signal: FlameSignal = null,
): Flame | null {
  const flame = (
    intensity: number,
    breath: FlameBreath | null,
    accent: FlameAccent | null = null,
  ): Flame => ({ color: sessionColor, intensity, breath, accent });

  if (state === UI.BAR_STATES_ERROR) {
    return flame(0.24, { periodMs: 1600, depth: 0.3 }, {
      key: "error",
      color: "#FF453A",
      durationMs: 700,
      beats: 2,
      mix: 0.65,
    });
  }
  if (signal?.kind === "approval") {
    return flame(0.24, { periodMs: 2400, depth: 0.4 }, {
      key: "approval",
      color: "#FF9F0A",
      durationMs: 500,
      beats: 1,
      mix: 0.55,
    });
  }
  switch (state) {
    case UI.BAR_STATES_DICTATION_READY:
      return flame(0.1, null);
    case UI.BAR_STATES_DICTATING:
      return flame(0.14, null, {
        key: "dictating",
        color: "#30D158",
        durationMs: 450,
        beats: 1,
        mix: 0.7,
      });
    case UI.BAR_STATES_TRANSCRIBING:
      return flame(0.13, WORK_BREATH);
    case UI.BAR_STATES_LISTENING:
      return flame(0.2, null);
    case UI.BAR_STATES_ALWAYS_LISTENING:
      return flame(0.07, { periodMs: 7000, depth: 0.6 });
    default:
      break;
  }
  if (isWorking) {
    if (signal?.kind === "retry") {
      // Tired, not alarmed: each retry stretches the breath toward 8 s and
      // eases the glow toward 0.6x. The colour does not move.
      const span = Math.max(1, signal.max - 1);
      const t = Math.min(1, Math.max(0, (signal.attempt - 1) / span));
      return flame(WORK_INTENSITY * (1 - 0.4 * t), {
        periodMs: 4000 + 4000 * t,
        depth: 0.2,
      });
    }
    return flame(WORK_INTENSITY, WORK_BREATH);
  }
  return null;
}

/**
 * Whether the glowing border shows at all. Read from the same bar config the
 * settings window writes, and kept current from the config-changed event so
 * the toggle takes effect without a restart. On by default.
 */
export function useShowGlowBorder(): boolean {
  const [show, setShow] = useState(true);
  useEffect(() => {
    let cancelled = false;
    void invoke<{ show_glow_border?: boolean }>(COMMANDS.BAR_UI_GET_BAR_CONFIG)
      .then((config) => {
        if (!cancelled && typeof config?.show_glow_border === "boolean") {
          setShow(config.show_glow_border);
        }
      })
      .catch((error) => console.debug("bar: could not read the glow-border setting:", error));
    return () => {
      cancelled = true;
    };
  }, []);
  useEventListener<{ show_glow_border?: boolean } | null>(EVENTS.BAR_CONFIG_CHANGED, (payload) => {
    if (typeof payload?.show_glow_border === "boolean") setShow(payload.show_glow_border);
  });
  return show;
}

/**
 * The two flame inputs that are not bar states. Approval is real today (the
 * `tool-approval-*` pair, counted so two waiting at once clear one at a time).
 * Retry is the spec for the backend event `agent-retrying { attempt, max }`
 * (LAC-9850 Q3), which nothing emits yet: until it does this stays null and
 * the flame is the ordinary working one. A new turn starts clean.
 */
export function useFlameSignal(working: boolean): FlameSignal {
  const [waiting, setWaiting] = useState(0);
  const [retry, setRetry] = useState<{ attempt: number; max: number } | null>(null);
  useEventListener(EVENTS.TOOLS_APPROVAL_REQUEST, () => setWaiting((n) => n + 1));
  useEventListener(EVENTS.TOOLS_APPROVAL_RESOLVED, () => setWaiting((n) => Math.max(0, n - 1)));
  useEventListener<{ attempt?: number; max?: number } | null>(EVENTS.TOOLS_AGENT_RETRYING, (payload) => {
    if (typeof payload?.attempt === "number" && typeof payload?.max === "number") {
      setRetry({ attempt: payload.attempt, max: payload.max });
    }
  });
  useEffect(() => {
    if (!working) {
      setRetry(null);
      setWaiting(0);
    }
  }, [working]);
  if (waiting > 0) return { kind: "approval" };
  return retry ? { kind: "retry", ...retry } : null;
}
