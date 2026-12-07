/**
 * Tauri stand-in for the bar state harness (route `/__bar-harness`).
 *
 * The harness runs the REAL floating-bar components with no Rust backend, so
 * every Tauri call the bar makes has to land somewhere that will not throw.
 * Rather than fork the components or intercept each `invoke` import, we install
 * a fake `window.__TAURI_INTERNALS__` (via the same mock plumbing the unit
 * tests use) so the genuine `@tauri-apps/api` functions the bar imports keep
 * working: they route through this one global. Nothing here touches the real
 * components, and this module is only imported by the harness route, so a
 * normal build never installs it.
 *
 * The one piece of real state we model is the window frame. The bar sizes and
 * moves its own window through `set_bar_frame` / `setPosition`, and the harness
 * needs to show that happening against a container a developer also controls by
 * hand. So the frame lives in a tiny external store: the shim reads it when the
 * bar asks `outerPosition` / `outerSize`, writes it when the bar resizes or
 * snaps (unless the developer has frozen auto-resize to force a mismatch), and
 * the React panel subscribes to it for the simulated screen.
 */

import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";

import { COMMANDS, UI, WINDOW_LABELS } from "@/lib/constants.generated";
/** The label the bar's window carries in the shipping app. */
export const BAR_WINDOW_LABEL = WINDOW_LABELS.FLOATING_BAR;

/**
 * Every label a bar appearance may resolve through `Window.getByLabel`. The
 * shim reports all of them so a bar that sizes a differently named window (the
 * voice and dynamic bars do) still lands its resize in the store.
 */
const BAR_WINDOW_LABELS: string[] = [
  BAR_WINDOW_LABEL,
  WINDOW_LABELS.APP_BAR,
  WINDOW_LABELS.VOICE_BAR,
  WINDOW_LABELS.DYNAMIC_BAR,
];

/** A monitor, in PHYSICAL pixels, matching Tauri's monitor geometry. */
export interface HarnessMonitor {
  width: number;
  height: number;
  scaleFactor: number;
}

/** The simulated window frame, in PHYSICAL pixels (Tauri's units). */
export interface HarnessFrame {
  x: number;
  y: number;
  width: number;
  height: number;
}

interface HarnessState {
  monitor: HarnessMonitor;
  /** The live frame the shim reports and the container renders. */
  frame: HarnessFrame;
  /** The last frame the bar ASKED for, shown even when auto-resize is frozen. */
  requested: HarnessFrame | null;
  /** Where the OS "says" the cursor is, in physical px; drives leave-verify. */
  cursor: { x: number; y: number };
  /**
   * When true the shim records `set_bar_frame` but does not apply it, so a
   * developer-set container size sticks and the bar visibly fights it. This is
   * the lever for reproducing clip / overflow / snap-back bugs.
   */
  freezeAutoResize: boolean;
  /**
   * True once the mounted bar has sized its own window. Bars that never do
   * (the app bar, the orbs) are laid out at their natural size instead.
   */
  driven: boolean;
  /**
   * What `get_bar_position` answers: the well the bar was "left in" last
   * launch. Null is a fresh install, which lands top-right.
   */
  savedPosition: { x: number; y: number } | null;
}

// One monitor at the origin. Physical == logical at scaleFactor 1, which keeps
// the well math and the on-screen placement one-to-one and legible; the retina
// path has its own dedicated bugs and is not what this tool is for.
const DEFAULT_STATE: HarnessState = {
  monitor: { width: 1440, height: 900, scaleFactor: 1 },
  frame: { x: 1000, y: 40, width: 88, height: 66 },
  requested: null,
  cursor: { x: -1000, y: -1000 },
  freezeAutoResize: false,
  driven: false,
  savedPosition: null,
};

let state: HarnessState = DEFAULT_STATE;
const listeners = new Set<() => void>();

/**
 * Which bar appearance `ui_get_bar_config` reports. The appearance preview
 * route sets this from its query string before mounting `BarHost`, so the real
 * host picks the same component the shipping app would for that setting.
 */
let previewAppearance: string = UI.BAR_APPEARANCES_DEFAULT;

export function setPreviewAppearance(appearance: string): void {
  previewAppearance = appearance;
}

/**
 * Which theme `getCurrentWindow().theme()` reports. Null leaves the choice to
 * the browser's own light or dark setting, as `useSystemTheme` falls back to;
 * the preview route sets it from `?theme=` so both looks can be captured.
 */
let previewTheme: "light" | "dark" | null = null;

export function setPreviewTheme(theme: "light" | "dark" | null): void {
  previewTheme = theme;
}

/**
 * What `standing_permission_ask` answers: the ask Juno has made and nobody has
 * answered yet, or null. Module-level like the two above, because it steers
 * what the bar draws rather than the simulated window frame.
 */
let standingPermissionAsk: Record<string, unknown> | null = null;

export function setStandingPermissionAsk(ask: Record<string, unknown> | null): void {
  standingPermissionAsk = ask;
}

function commit(next: HarnessState): void {
  state = next;
  listeners.forEach((l) => l());
}

/** External store the harness panel and simulated screen read from. */
export const harness = {
  subscribe(listener: () => void): () => void {
    listeners.add(listener);
    return () => listeners.delete(listener);
  },
  snapshot(): HarnessState {
    return state;
  },
  setFrame(patch: Partial<HarnessFrame>): void {
    commit({ ...state, frame: { ...state.frame, ...patch } });
  },
  setMonitor(patch: Partial<HarnessMonitor>): void {
    commit({ ...state, monitor: { ...state.monitor, ...patch } });
  },
  setCursor(x: number, y: number): void {
    commit({ ...state, cursor: { x, y } });
  },
  setFreezeAutoResize(freeze: boolean): void {
    commit({ ...state, freezeAutoResize: freeze });
  },
  setSavedPosition(position: { x: number; y: number } | null): void {
    commit({ ...state, savedPosition: position });
  },
  reset(): void {
    commit(DEFAULT_STATE);
  },
};

/** A Tauri monitor object shaped the way `mapMonitor` expects to unwrap it. */
function monitorObject() {
  const { width, height, scaleFactor } = state.monitor;
  const position = { x: 0, y: 0 };
  const size = { width, height };
  // A standard 24 point menu bar and no Dock, scaled like the rest (physical).
  const menuBar = Math.round(24 * scaleFactor);
  return {
    name: "Harness Display",
    scaleFactor,
    position,
    size,
    workArea: { position: { x: 0, y: menuBar }, size: { width, height: height - menuBar } },
  };
}

/**
 * Pull `{x,y}` / `{width,height}` out of a `set_position` / `set_size` value,
 * which arrives as a `Position` / `Size` instance (or a plain object) that
 * serializes to `{ Physical: {...} }` or `{ Logical: {...} }`.
 */
function unwrapValue(value: unknown): Record<string, number> | null {
  if (value == null || typeof value !== "object") return null;
  const raw = value as { toJSON?: () => unknown };
  const json = typeof raw.toJSON === "function" ? raw.toJSON() : value;
  const obj = json as Record<string, unknown>;
  const inner = (obj.Physical ?? obj.Logical ?? obj) as Record<string, number>;
  return inner;
}

/** Whether a `set_position` value is a `LogicalPosition`. */
function isLogical(value: unknown): boolean {
  if (value == null || typeof value !== "object") return false;
  const raw = value as { toJSON?: () => unknown };
  const json = (typeof raw.toJSON === "function" ? raw.toJSON() : value) as Record<string, unknown>;
  return "Logical" in json;
}

/**
 * The IPC handler. Window-geometry reads come from the store; the bar's own
 * frame writes go back into it (unless frozen); every other command resolves
 * to a harmless default so nothing the bar fires can throw.
 */
/** A preview query parameter: `net=offline`, `wake=on`, `agents=3` set what Rust would report. */
function previewParam(name: string): string | null {
  if (typeof window === "undefined") return null;
  return new URLSearchParams(window.location.search).get(name);
}

const PREVIEW_AGENT_COLORS = ["#0A84FF", "#FF9F0A", "#30D158", "#BF5AF2", "#FF375F", "#64D2FF", "#FFD60A", "#AC8E68"];

/** `agents=N`: that many parallel sessions, the first focused and working. */
function previewSessions(): unknown[] {
  const n = Math.max(0, Math.min(12, Number(previewParam("agents") ?? 0) || 0));
  const statuses = ["running", "running", "needs_input", "finished"];
  return Array.from({ length: n }, (_, i) => ({
    id: `preview-${i}`,
    agent_name: ["Juno", "Research", "Mail", "Calendar"][i % 4],
    color_slot: i % 8,
    display_color: PREVIEW_AGENT_COLORS[i % 8],
    status: statuses[i % statuses.length],
    current_action: i === 0 ? "Drafting the reply" : null,
    started_at_ms: 0,
    last_activity_ms: 0,
    focused: i === 0,
  }));
}

function handleInvoke(cmd: string, args: Record<string, unknown> = {}): unknown {
  switch (cmd) {
    // --- window geometry the bar reads ---
    case "plugin:window|scale_factor":
      return state.monitor.scaleFactor;
    case "plugin:window|theme":
      return previewTheme;
    case "plugin:window|outer_position":
    case "plugin:window|inner_position":
      return { x: state.frame.x, y: state.frame.y };
    case "plugin:window|outer_size":
    case "plugin:window|inner_size":
      return { width: state.frame.width, height: state.frame.height };
    case "plugin:window|available_monitors":
      return [monitorObject()];
    case "plugin:window|current_monitor":
    case "plugin:window|primary_monitor":
      return monitorObject();
    case "plugin:window|cursor_position":
      return { x: state.cursor.x, y: state.cursor.y };
    case "plugin:window|get_all_windows":
      // useWindowSize resolves the window through getByLabel, which filters
      // this list; the label must be present or the resize silently no-ops.
      return BAR_WINDOW_LABELS;

    // --- window moves the bar performs (snap animation, cursor-follow) ---
    case "plugin:window|set_position": {
      const p = unwrapValue(args.value);
      if (p && typeof p.x === "number" && typeof p.y === "number") {
        // The store holds physical px; a logical move is in points.
        const logical = isLogical(args.value);
        const sf = logical ? state.monitor.scaleFactor : 1;
        harness.setFrame({ x: Math.round(p.x * sf), y: Math.round(p.y * sf) });
      }
      return null;
    }
    case "plugin:window|set_size": {
      const s = unwrapValue(args.value);
      if (s && typeof s.width === "number" && typeof s.height === "number") {
        commit({
          ...state,
          driven: true,
          frame: { ...state.frame, width: Math.round(s.width), height: Math.round(s.height) },
        });
      }
      return null;
    }

    // --- the bar's own frame command (resize + reposition in one shot) ---
    case COMMANDS.BAR_SET_BAR_FRAME: {
      const sf = state.monitor.scaleFactor;
      // Everything arrives in points. Normalize to the physical frame the
      // store holds.
      const requested: HarnessFrame = {
        x: Math.round(Number(args.x) * sf),
        y: Math.round(Number(args.y) * sf),
        width: Math.round(Number(args.width) * sf),
        height: Math.round(Number(args.height) * sf),
      };
      if (state.freezeAutoResize) {
        // Record what the bar wanted without applying it, so the panel can show
        // the divergence between the bar's desired frame and the frozen one.
        commit({ ...state, requested, driven: true });
      } else {
        commit({ ...state, frame: requested, requested, driven: true });
      }
      return null;
    }

    // --- reads that must return a usable shape (callers map/some over these) ---
    case COMMANDS.BAR_UI_GET_BAR_CONFIG:
      return {
        show_voice_indicator: true,
        enable_animations: true,
        auto_hide: false,
        auto_hide_delay: 3000,
        opacity: 0.95,
        bar_appearance: previewAppearance,
        show_glow_border: true,
      };
    case COMMANDS.SETTINGS_GET_FLOATING_BAR_SETTINGS:
      return { follow_cursor_display: true, show_glow_border: true };
    // The preview dictates a sentence; showing it as it arrives is the point.
    // `live=0` in the URL turns it off, to see the Island's small bar.
    case COMMANDS.STT_MODELS_GET_LIVE_PARTIAL_TRANSCRIPTION:
      return new URLSearchParams(window.location.search).get("live") !== "0";
    case COMMANDS.BAR_GET_BAR_POSITION:
      return state.savedPosition;
    // `wake=on` (or `wake=paused`): a wake phrase is set, its engine running (or not).
    case COMMANDS.TRIGGERS_GET_TRIGGERS:
      return previewParam("wake") ? [{ gesture: "say", enabled: true, phrase: "hey juno" }] : [];
    case COMMANDS.TRIGGERS_GET_TRIGGER_HINTS:
      return {
        agent: { shortcut: "Control+Option", gesture: "Hold", sentence: "Hold to talk to Juno" },
        dictation: null,
      };
    // `drafts=full`: a draft keeps only its first picture, as `save_draft`
    // does when the rest pass its size cap, and names the others.
    case COMMANDS.DRAFTS_GET_DRAFT:
      return previewParam("drafts") === "full"
        ? { conversationId: "preview", text: "", images: [], source: null }
        : null;
    case COMMANDS.DRAFTS_SAVE_DRAFT: {
      if (previewParam("drafts") !== "full" || !Array.isArray(args.images)) return [];
      return args.images.map((_, index) => index).slice(1);
    }
    // `net=offline`: Juno cannot answer, as Rust's connectivity monitor says it.
    case COMMANDS.APP_GET_CONNECTIVITY:
      return previewParam("net") === "offline"
        ? { status: "offline", label: "Network unavailable", provider: "Claude" }
        : { status: "connected", label: "Connected to Claude", provider: "Claude" };
    case COMMANDS.AGENT_SESSIONS_LIST_AGENT_SESSIONS:
      return previewSessions();
    case COMMANDS.ALWAYS_LISTENING_GET_ALWAYS_LISTENING_STATUS:
      return previewParam("wake") === "on";
    // The island's card: approvals and the stop path answer as the backend
    // would once the work is done; the preview never runs anything.
    case COMMANDS.TOOLS_APPROVE_TOOL_EXECUTION:
    case COMMANDS.TOOLS_DENY_TOOL_EXECUTION:
      return true;
    case COMMANDS.AGENT_STOP_ALL_OPERATIONS:
    case COMMANDS.BAR_UI_HANDLE_INTERACTION:
      return null;

    // --- settings reads the bar's chat pane pulls on mount ---
    // `useSettings.loadAllSettings` fans these out in one Promise.all and then
    // does `wakeWords.join(", ")`; a bare `null` there throws and surfaces as
    // "Failed to load some settings" plus a "Failed to execute ..." toast. Each
    // must resolve to a value of the shape the hook expects.
    case COMMANDS.TTS_GET_TTS_PROVIDER:
      return "system";
    case COMMANDS.PROVIDERS_GET_PROVIDERS:
      return [];
    case COMMANDS.PROVIDERS_GET_ACTIVE_PROVIDER:
      return ""; // empty skips the follow-up get_provider_settings fetch
    case COMMANDS.AGENT_GET_AGENT_MODE:
      return "agent";
    case COMMANDS.AGENT_GET_AGENT_TRIGGER_MODE:
      return "hotkey";
    case COMMANDS.DICTATION_GET_DICTATION_TRIGGER_MODE:
      return "hotkey";
    case COMMANDS.DICTATION_GET_DICTATION_CLIPBOARD_ENABLED:
    case COMMANDS.SOUND_GET_SOUND_ENABLED:
    case COMMANDS.CORE_GET_PERFORMANCE_MONITORING:
      return false;
    case COMMANDS.ALWAYS_LISTENING_GET_ALWAYS_LISTENING_SENSITIVITY:
      return 0.5;
    case COMMANDS.ALWAYS_LISTENING_GET_ALWAYS_LISTENING_WAKE_WORDS:
      return [];
    case COMMANDS.TTS_GET_CHATTERBOX_SETTINGS:
      return { reference_audio_url: null, exaggeration: 0.5, use_hd: false };
    case COMMANDS.TTS_GET_SUPERTONIC_SETTINGS:
      return { server_url: "", voice: "", speed: 1 };

    // A permission Juno has reached for. The card reads the standing ask on
    // mount rather than only from the event, because every surface that draws
    // it mounts after the event fires (juno#946), so the harness has to answer
    // this for the card to appear at all.
    case COMMANDS.PERMISSIONS_STANDING_ASK:
      return standingPermissionAsk;
    case COMMANDS.PERMISSIONS_DISMISS_ASK:
      setStandingPermissionAsk(null);
      return null;
    case COMMANDS.PERMISSIONS_PERMISSION_MOMENT:
      // Never granted here: the card stays the ask rather than flipping to its
      // receipt a second and a half after it appears.
      return {
        permission: String(args.permission ?? ""),
        granted: false,
        restart_unblocks: false,
        restart_detail: "",
      };

    // Everything else the bar fires (interactions, dispatch, stop, focus,
    // dictation cancel, pane ledger, show-when-ready, webview focus, ...) has no
    // meaningful return in the harness; resolving undefined is enough.
    default:
      return null;
  }
}

let installed = false;

/** Install the fake internals once. Safe to import more than once. */
export function installBarHarnessTauri(): void {
  if (installed || typeof window === "undefined") return;
  installed = true;
  // Sets metadata.currentWindow so getCurrentWindow().label works in render,
  // and registers the other bar labels so getByLabel finds them.
  mockWindows(BAR_WINDOW_LABEL, ...BAR_WINDOW_LABELS.slice(1));
  // shouldMockEvents wires listen/emit/unlisten through an in-memory registry,
  // so the harness can drive the bar by emitting the same events Rust would.
  mockIPC((cmd, payload) => handleInvoke(cmd, (payload ?? {}) as Record<string, unknown>), {
    shouldMockEvents: true,
  });
}

// Install on import. The harness route imports this module before the real bar
// components, so the internals exist before any bar effect calls `listen`.
installBarHarnessTauri();
