/**
 * Live preview of one bar appearance (route `/__bar-preview`).
 *
 * The settings window frames this route to show a person what each look does
 * before they pick it. It runs the REAL bar components through `BarHost` on the
 * same fake Tauri layer the state harness uses, so nothing here can move,
 * resize or focus a real window: every call the bar makes lands in the shim.
 *
 * A short script walks the bar through the moments that matter (resting,
 * listening, dictating, done) by emitting the same `bar-state-update` events
 * Rust would, then loops. With `?motion=reduced` it holds a single frame.
 *
 * Query: `appearance=<bar_appearance value>`, `motion=reduced` (optional),
 * `state=<bar state>` to hold one frame (the bench and the docs screenshots),
 * `demo=card` to play one full turn (question, answer with a component) once,
 * `demo=turn` to play the Island's clip (rest, speak, an answer with a
 * component, Escape down the ladder to rest), `demo=answer` to stream a
 * words-only answer and hold it,
 * `demo=script` to play a turn with a tool and a spoken answer (the studio's
 * clip), `demo=approval` to hold a tool waiting on Allow or Don't,
 * `demo=spoken` to play a spoken turn (you speak, a tool runs, the answer is
 * spoken sentence by sentence while it streams, Juno speaks, then rest),
 * `demo=ring` (two tools then a short answer), `demo=allow` (a tool waiting on
 * Allow) and `demo=break` (two tools then a failure) for the Halo,
 * `start=manual` to hold the script until `window.__junoBenchStart()` is
 * called (so a recording begins on the first beat, not on a blank page),
 * `bg=<css color>` to paint a background instead of transparent,
 * `theme=light|dark` to hold a look that follows the system appearance on one
 * of them, `demo=steps` to play a turn with tool steps and an approval (the
 * Bar's timeline), `demo=fail` to play a turn whose step fails, `pin=frame`
 * to place the window by the x/y the bar asked for (so a look whose window
 * grows around an anchor is seen holding still, as on hardware, instead of
 * being re-centred on every resize), and `dock=low` to park the fake window
 * in the bottom half of the display before the bar mounts (looks that grow
 * upward when docked low can then be seen doing so). The Notch takes
 * `dock=corner` (bottom-right) or `dock=top-left` to show its page curl, and
 * `dock=bottom`, `dock=left` or `dock=right` for a notch on that edge.
 *
 * `permission=<capability key>` stages Juno reaching for a permission it does
 * not have: the ask is recorded and then announced, as
 * `permission_gate::ask_inner` does both. Any look that can draw the card
 * should end up showing it; the ones that cannot are LAC-7208. The keys are
 * `microphone`, `accessibility`, `automation_safari` and
 * `automation_system_events`.
 *
 * The Island also takes `demo=hover` (the pointer over the capsule; with
 * `tip=<control>` the native forwarded hover rests on that control, e.g.
 * `tip=dot` or `tip=listen`, so its tooltip opens), `demo=paste` (a picture
 * pasted into the composer), `demo=chat` (two turns, the answer, then the
 * chat face, then Escape back to the answer) and the backend facts
 * `net=offline`, `wake=on|paused` and `agents=<n>` (see `barHarnessTauri`).
 *
 * A look on the steady frame (the Pill, see `lib/steadyFrame.ts`) never
 * resizes its window, so the preview frames the strip the look grows within
 * rather than the window: the strip is centred and fitted, and the shape grows
 * from its docked edge inside it, as on hardware. The Pill is docked in a
 * centre well here, so it grows evenly from the middle of the tile.
 */

import {
  Component,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type ReactNode,
} from "react";
import { emit } from "@tauri-apps/api/event";
import { EVENTS, UI } from "@/lib/constants.generated";
import { BarHost } from "@/components/bar/BarHost";
import { appearanceEntry } from "@/components/bar/appearanceCatalog";
import { contentRect, getSteady, subscribeSteady } from "@/lib/steadyFrame";
import {
  BAR_WINDOW_LABEL,
  harness,
  installBarHarnessTauri,
  setPreviewAppearance,
  setPreviewTheme,
  setStandingPermissionAsk,
} from "./barHarnessTauri";

// The sentence the preview "dictates". Short enough to fit every look, long
// enough to show words arriving.
const DEMO_SENTENCE = "Send the draft to Maya and ask for Friday.";

interface Beat {
  state: string;
  /** How long this beat holds, in ms. */
  hold: number;
}

// One loop of the preview. Durations are tuned so the whole cycle reads in
// about eight seconds, which is roughly how long a person lingers on a picker.
const SCRIPT: Beat[] = [
  { state: UI.BAR_STATES_DEFAULT, hold: 1400 },
  { state: UI.BAR_STATES_LISTENING, hold: 1600 },
  { state: UI.BAR_STATES_DICTATING, hold: 2600 },
  { state: UI.BAR_STATES_TRANSCRIBING, hold: 700 },
  { state: UI.BAR_STATES_SUCCESS, hold: 1100 },
];

interface Frame {
  barState: string;
  audioLevel: number;
  transcriptionText: string;
}

interface FrameExtra {
  lastSubmittedValue?: string;
  currentError?: string | null;
  /** The sentence Rust is speaking aloud, for looks that draw Juno's voice. */
  spokenText?: string;
}

function emitFrame(
  { barState, audioLevel, transcriptionText }: Frame,
  extra: FrameExtra = {},
): void {
  void emit(EVENTS.BAR_STATE_UPDATE, {
    barState,
    inputValue: "",
    lastSubmittedValue: extra.lastSubmittedValue ?? "",
    currentError: extra.currentError ?? null,
    transcriptionText,
    spokenText: extra.spokenText ?? "",
    voiceMode: UI.VOICE_MODES_IDLE,
    audioLevel,
    isAgentWorking: false,
    isDictationMode: barState === UI.BAR_STATES_DICTATING,
    isAlwaysListening: false,
    agentState: null,
  });
}

/** What the preview tells the settings window that frames it. */
export type PreviewMessage = { type: "juno-bar-preview"; status: "ready" | "failed"; appearance: string };

function post(status: PreviewMessage["status"], appearance: string): void {
  if (window.parent === window) return;
  const message: PreviewMessage = { type: "juno-bar-preview", status, appearance };
  window.parent.postMessage(message, window.location.origin);
}

/**
 * A bar that throws must not leave a silent blank stage. The boundary reports
 * the failure to the settings window so it can say so, and logs the cause.
 */
class PreviewBoundary extends Component<
  { appearance: string; children: ReactNode },
  { failed: boolean }
> {
  state = { failed: false };
  static getDerivedStateFromError() {
    return { failed: true };
  }
  componentDidCatch(error: unknown) {
    console.error(`[bar-preview] ${this.props.appearance} failed to render:`, error);
    post("failed", this.props.appearance);
  }
  render() {
    return this.state.failed ? null : this.props.children;
  }
}

function readQuery(): {
  appearance: string;
  reducedMotion: boolean;
  holdState: string | null;
  demo: string | null;
  manualStart: boolean;
  background: string | null;
  theme: "light" | "dark" | null;
  pinFrame: boolean;
  dockLow: boolean;
  /** Where the Notch was left, as fractions of the display, or null for the notch itself. */
  dockCorner: { x: number; y: number } | null;
  ask: AskScript | null;
  /** `permission=<capability key>`: Juno reaching for one it does not have. */
  permission: string | null;
} {
  const params = new URLSearchParams(window.location.search);
  const appearance = appearanceEntry(params.get("appearance")).value;
  const reducedMotion =
    params.get("motion") === "reduced" ||
    window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  return {
    appearance,
    reducedMotion,
    holdState: params.get("state"),
    demo: params.get("demo"),
    manualStart: params.get("start") === "manual",
    background: params.get("bg"),
    theme: params.get("theme") === "dark" ? "dark" : params.get("theme") === "light" ? "light" : null,
    pinFrame: params.get("pin") === "frame",
    dockLow: params.get("dock") === "low",
    dockCorner: NOTCH_DOCKS[params.get("dock") ?? ""] ?? null,
    ask: params.get("demo") === "ask" ? readAsk(params) : null,
    permission: params.get("permission"),
  };
}

/**
 * The permission asks the preview can stage, as `permission_gate` writes them.
 *
 * Copy lives in Rust (`Capability::title` / `detail`), so this is a transcript
 * of it rather than a second source. It only has to be recognisable: what the
 * capture is showing is *that the card reaches the screen at all*, which is
 * what every surface but an already-open chat failed to do (juno#946).
 */
const PERMISSION_ASKS: Record<string, Record<string, unknown>> = {
  microphone: {
    permission: "microphone",
    action: "listen to you",
    title: "Juno can listen once Microphone is on",
    detail:
      "Microphone is how Juno hears you, so you can talk instead of typing. It is one switch in System Settings, and you can turn it back off whenever you like.",
    primary_action: "open_settings",
    primary_label: "Open Settings",
  },
  accessibility: {
    permission: "accessibility",
    action: "left_click",
    title: "Juno can do that once Accessibility is on",
    detail:
      "Accessibility lets Juno click and type for you. It is one switch in System Settings, and you can turn it back off whenever you like.",
    primary_action: "open_settings",
    primary_label: "Open Settings",
  },
  // The two Automation asks, which are the only ones whose card cannot be
  // reached on a granted machine: `require_automation` returns `Ok` and the
  // card is never built (LAC-7405). They are also the only capability macOS
  // would otherwise ask about itself, so the card exists to get in front of
  // that dialog, and the only evidence it does is a capture like this one.
  //
  // Unlike the two above, these are transcribed *exactly*: the capture's claim
  // is that this copy and this button reach the screen, so a drifted
  // transcript would be a picture of copy the app does not ship.
  // `src/test/automation-card-copy.test.ts` pins both against the Rust.
  automation_safari: {
    permission: "automation_safari",
    action: "read the page you are looking at in Safari",
    title: "Juno can read the page you are looking at once you allow it",
    detail:
      "macOS will ask whether Juno may control Safari, so Juno can read the page in front of you. It asks once for each app, so you may see this again for a different one. You can turn it back off in System Settings whenever you like.",
    primary_action: "allow_automation",
    primary_label: "Allow",
  },
  automation_system_events: {
    permission: "automation_system_events",
    action: "see which app is in front",
    title: "Juno can press keys and work menus for you once you allow it",
    detail:
      "macOS will ask whether Juno may control System Events, the part of your Mac that presses keys and opens menus. It asks once for each app, so you may see this again for a different one. You can turn it back off in System Settings whenever you like.",
    primary_action: "allow_automation",
    primary_label: "Allow",
  },
};

/**
 * A turn written in the URL, so a clip needs no new code:
 * `demo=ask&q=<question>&steps=<step;step>&answer=<markdown, JSX allowed>&say=<spoken sentence>&tool=<tool name>`.
 * Missing parts fall back to the `demo=card` script. (`demo=turn` is the Island's fixed clip.)
 */
interface AskScript {
  question: string;
  tool: string;
  steps: string[];
  answer: string;
  say: string | null;
}

function readAsk(params: URLSearchParams): AskScript {
  return {
    question: params.get("q") || DEMO_SENTENCE,
    tool: params.get("tool") || "computer",
    steps: (params.get("steps") || "")
      .split(";")
      .map((step) => step.trim())
      .filter(Boolean),
    answer: params.get("answer") || DEMO_ANSWER,
    say: params.get("say"),
  };
}

declare global {
  interface Window {
    /** Bench hook: starts a `start=manual` preview's script. */
    __junoBenchStart?: () => void;
  }
}

/** The Notch's `dock=` values: the slot it was left in. */
const NOTCH_DOCKS: Record<string, { x: number; y: number }> = {
  corner: { x: 1, y: 1 },
  "top-left": { x: 0, y: 0 },
  bottom: { x: 0.5, y: 1 },
  left: { x: 0, y: 0.5 },
  right: { x: 1, y: 0.5 },
};

/** One frame for a held state, with words where the state would show them. */
function heldFrame(state: string): Frame & FrameExtra {
  switch (state) {
    case UI.BAR_STATES_LISTENING:
    case UI.BAR_STATES_DICTATING:
    case UI.BAR_STATES_TRANSCRIBING:
      return { barState: state, audioLevel: 0.5, transcriptionText: DEMO_SENTENCE };
    case UI.BAR_STATES_SUBMITTING:
    case UI.BAR_STATES_LOADING:
    case UI.BAR_STATES_AGENT_RESPONDING:
    case UI.BAR_STATES_FINISHING:
      return { barState: state, audioLevel: 0, transcriptionText: "", lastSubmittedValue: DEMO_SENTENCE };
    case UI.BAR_STATES_ERROR:
      return { barState: state, audioLevel: 0, transcriptionText: "", currentError: "Connection unavailable" };
    case UI.BAR_STATES_SPEAKING:
      return { barState: state, audioLevel: 0, transcriptionText: "", spokenText: DEMO_SPOKEN };
    default:
      return { barState: state, audioLevel: 0, transcriptionText: "" };
  }
}

/** The canned answer `demo=card` plays: a one-line caption and its component. */
const DEMO_ANSWER =
  "Done. The draft is with Maya and I asked for Friday.\n\n" +
  '<TaskSummaryCard title="Sent" tasks={[{ "label": "Draft to Maya", "done": true }, { "label": "Ask for Friday", "done": true }]} />';
const DEMO_SPOKEN = "Done. The draft is with Maya and I asked for Friday.";

/** Play one turn through the same events Rust would send, then rest. */
function playCardDemo(later: (fn: () => void, ms: number) => void): void {
  const messageId = "preview-demo";
  const now = Date.now();
  const frame = (barState: string) =>
    emitFrame({ barState, audioLevel: 0, transcriptionText: "" }, { lastSubmittedValue: DEMO_SENTENCE });
  later(() => {
    void emit(EVENTS.MESSAGES_USER_MESSAGE_SUBMITTED, { content: DEMO_SENTENCE, timestamp: now });
    frame(UI.BAR_STATES_SUBMITTING);
  }, 0);
  later(() => frame(UI.BAR_STATES_LOADING), 500);
  later(() => {
    frame(UI.BAR_STATES_AGENT_RESPONDING);
    void emit(EVENTS.STREAMING_STREAM_START, { message_id: messageId });
  }, 1100);
  const words = DEMO_ANSWER.split(" ");
  words.forEach((word, i) => {
    later(() => {
      void emit(EVENTS.STREAMING_TEXT_STREAM, {
        message_id: messageId,
        chunk: (i === 0 ? "" : " ") + word,
        tts_content: i === 0 ? DEMO_SPOKEN : undefined,
      });
    }, 1200 + i * 45);
  });
  const end = 1200 + words.length * 45 + 200;
  later(() => {
    void emit(EVENTS.STREAMING_STREAM_END, { message_id: messageId, complete_text: DEMO_ANSWER });
    void emit(EVENTS.AGENT_ACTIVE, false);
    frame(UI.BAR_STATES_FINISHING);
  }, end);
  later(() => frame(UI.BAR_STATES_DEFAULT), end + 300);
}

/** The prose-only answer `demo=answer` streams. */
const DEMO_PROSE =
  "Done. The draft is with Maya and I asked her for Friday. " +
  "She usually replies within the hour, so I will tell you as soon as she does.";

/**
 * Play one full turn for the Island's clip: resting, then you speak (a level
 * and your words), the answer streams with a component in it, it holds, and
 * two Escapes walk it back down the ladder (component, composer, rest). With
 * `prose`, the answer is words only and it holds there (`demo=answer`).
 */
function playTurnDemo(later: (fn: () => void, ms: number) => void, prose = false): void {
  const messageId = prose ? "preview-answer" : "preview-turn";
  const answer = prose ? DEMO_PROSE : DEMO_ANSWER;
  const frame = (barState: string, audioLevel = 0, transcriptionText = "", provisional = false) =>
    void emit(EVENTS.BAR_STATE_UPDATE, {
      barState,
      inputValue: "",
      lastSubmittedValue: DEMO_SENTENCE,
      currentError: null,
      transcriptionText,
      transcriptionProvisional: provisional,
      spokenText: "",
      voiceMode: UI.VOICE_MODES_IDLE,
      audioLevel,
      isAgentWorking: false,
      isDictationMode: false,
      isAlwaysListening: false,
      agentState: null,
    });
  const rest = prose ? 0 : 900;
  later(() => frame(UI.BAR_STATES_DEFAULT), 0);
  const words = DEMO_SENTENCE.split(" ");
  const hearing = prose ? 0 : 2200;
  for (let t = 0; t < hearing; t += 80) {
    later(() => {
      const level = 0.4 + 0.3 * Math.sin(t / 160) + 0.15 * Math.sin(t / 55);
      const said = Math.min(words.length, Math.floor((t / hearing) * (words.length + 1)));
      frame(UI.BAR_STATES_LISTENING, level, words.slice(0, said).join(" "), true);
    }, rest + t);
  }
  const ask = rest + hearing + (prose ? 0 : 300);
  if (!prose) later(() => frame(UI.BAR_STATES_TRANSCRIBING, 0, DEMO_SENTENCE), rest + hearing);
  later(() => {
    void emit(EVENTS.MESSAGES_USER_MESSAGE_SUBMITTED, { content: DEMO_SENTENCE, timestamp: Date.now() });
    frame(UI.BAR_STATES_SUBMITTING);
  }, ask);
  later(() => frame(UI.BAR_STATES_LOADING), ask + 400);
  const start = ask + 1000;
  later(() => {
    frame(UI.BAR_STATES_AGENT_RESPONDING);
    void emit(EVENTS.STREAMING_STREAM_START, { message_id: messageId });
  }, start);
  const chunks = answer.split(" ");
  chunks.forEach((word, i) => {
    later(() => {
      void emit(EVENTS.STREAMING_TEXT_STREAM, { message_id: messageId, chunk: (i === 0 ? "" : " ") + word });
    }, start + 100 + i * 45);
  });
  const end = start + 100 + chunks.length * 45 + 200;
  // Everything after the stream is timed from its end, not from the start,
  // so a slow machine still holds each face for as long as it should.
  later(() => {
    void emit(EVENTS.STREAMING_STREAM_END, { message_id: messageId, complete_text: answer });
    void emit(EVENTS.AGENT_ACTIVE, false);
    frame(UI.BAR_STATES_FINISHING);
    later(() => frame(UI.BAR_STATES_DEFAULT), 300);
    if (prose) return;
    // Escape, as Rust's stop-key monitor reports it when nothing is running:
    // the component steps back to the composer, then the composer to rest.
    later(() => {
      void emit(EVENTS.BAR_DISMISS_PANE, {});
      later(() => void emit(EVENTS.BAR_DISMISS_PANE, {}), 1500);
    }, 2800);
  }, end);
}

/** The pointer over the island, as the native tracking area reports it, resting on `tip`. */
function playHoverDemo(later: (fn: () => void, ms: number) => void, tip: string | null): void {
  // Re-sent: the bar subscribes a moment after its first paint.
  for (const t of [300, 700, 1100]) later(() => void emit(EVENTS.SYSTEM_MOUSE_ENTERED_WINDOW, {}), t);
  if (!tip) return;
  const rest = () => {
    const el = document.querySelector(`[data-island-button="${tip}"]`);
    if (!el) return;
    const r = el.getBoundingClientRect();
    void emit(EVENTS.SYSTEM_MOUSE_MOVED_WINDOW, { x: r.left + r.width / 2, y: r.top + r.height / 2 });
  };
  later(rest, 1500);
  later(rest, 1900);
}

/** A picture pasted into the composer, the way WebKit hands one over. */
function playPasteDemo(later: (fn: () => void, ms: number) => void): void {
  later(() => emitFrame({ barState: UI.BAR_STATES_INPUT, audioLevel: 0, transcriptionText: "" }), 200);
  later(() => {
    const box = document.querySelector<HTMLTextAreaElement>('[data-testid="island-composer"] textarea');
    if (!box) return;
    const canvas = document.createElement("canvas");
    canvas.width = 96;
    canvas.height = 96;
    const g = canvas.getContext("2d");
    if (g) {
      const grad = g.createLinearGradient(0, 0, 96, 96);
      grad.addColorStop(0, "#0A84FF");
      grad.addColorStop(1, "#BF5AF2");
      g.fillStyle = grad;
      g.fillRect(0, 0, 96, 96);
      g.fillStyle = "rgba(255,255,255,0.85)";
      g.fillRect(18, 22, 60, 8);
      g.fillRect(18, 40, 44, 8);
      g.fillRect(18, 58, 52, 8);
    }
    canvas.toBlob((blob) => {
      if (!blob) return;
      const data = new DataTransfer();
      data.items.add(new File([blob], "screenshot.png", { type: "image/png" }));
      box.focus();
      box.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
      box.dispatchEvent(new Event("input", { bubbles: true }));
    }, "image/png");
  }, 800);
  later(() => {
    const box = document.querySelector<HTMLTextAreaElement>('[data-testid="island-composer"] textarea');
    if (!box) return;
    // Type through React's own setter so the draft lands in state.
    const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set;
    set?.call(box, "What is this chart saying?");
    box.dispatchEvent(new Event("input", { bubbles: true }));
  }, 1300);
}

/** One earlier turn, streamed through the same events Rust would send. */
function playPastTurn(
  later: (fn: () => void, ms: number) => void,
  at: number,
  id: string,
  question: string,
  answer: string,
): number {
  later(() => void emit(EVENTS.MESSAGES_USER_MESSAGE_SUBMITTED, { content: question, timestamp: Date.now() }), at);
  later(() => void emit(EVENTS.STREAMING_STREAM_START, { message_id: id }), at + 60);
  later(() => void emit(EVENTS.STREAMING_TEXT_STREAM, { message_id: id, chunk: answer }), at + 120);
  later(() => {
    void emit(EVENTS.STREAMING_STREAM_END, { message_id: id, complete_text: answer });
    void emit(EVENTS.AGENT_ACTIVE, false);
  }, at + 180);
  return at + 240;
}

/**
 * The chat face: two earlier turns, then the answer to a third, then the
 * tray's Show Chat grows it into the whole conversation, which holds; then
 * Escape steps back down to the answer.
 */
function playChatDemo(later: (fn: () => void, ms: number) => void): void {
  const frame = (barState: string) =>
    emitFrame({ barState, audioLevel: 0, transcriptionText: "" }, { lastSubmittedValue: DEMO_SENTENCE });
  let t = playPastTurn(later, 1200, "chat-1", "What's on my calendar this afternoon?", "Two things: design review at 2 and a call with Maya at 4.");
  t = playPastTurn(later, t, "chat-2", "Move the call with Maya to Friday.", "Done. The call with Maya is now Friday at 4, and she has the new invite.");
  later(() => frame(UI.BAR_STATES_DEFAULT), t + 100);
  // The answer the clip starts on.
  const start = t + 400;
  later(() => {
    void emit(EVENTS.MESSAGES_USER_MESSAGE_SUBMITTED, { content: DEMO_SENTENCE, timestamp: Date.now() });
    frame(UI.BAR_STATES_SUBMITTING);
  }, start);
  later(() => {
    frame(UI.BAR_STATES_AGENT_RESPONDING);
    void emit(EVENTS.STREAMING_STREAM_START, { message_id: "chat-3" });
  }, start + 300);
  const words = DEMO_PROSE.split(" ");
  words.forEach((word, i) => {
    later(
      () => void emit(EVENTS.STREAMING_TEXT_STREAM, { message_id: "chat-3", chunk: (i === 0 ? "" : " ") + word }),
      start + 400 + i * 40,
    );
  });
  const end = start + 400 + words.length * 40 + 150;
  later(() => {
    void emit(EVENTS.STREAMING_STREAM_END, { message_id: "chat-3", complete_text: DEMO_PROSE });
    void emit(EVENTS.AGENT_ACTIVE, false);
    frame(UI.BAR_STATES_FINISHING);
  }, end);
  later(() => frame(UI.BAR_STATES_DEFAULT), end + 300);
  const hold = new URLSearchParams(window.location.search).get("hold") === "chat";
  // The tray's Show Chat, then (unless held) Escape as the stop-key monitor reports it.
  later(() => void emit(EVENTS.BAR_TOGGLE_PANE, {}), end + 1800);
  if (!hold) later(() => void emit(EVENTS.BAR_DISMISS_PANE, {}), end + 5200);
}

/** What `demo=script` and `demo=approval` ask. */
const DEMO_SCRIPT_QUESTION = "Find the draft to Maya and send it.";
const DEMO_SCRIPT_ANSWER =
  "Sent. Maya has the draft and I asked her for Friday.\n\n" +
  '<TaskSummaryCard title="Sent" tasks={[{ "label": "Draft to Maya", "done": true }, { "label": "Ask for Friday", "done": true }]} />';
const DEMO_SCRIPT_SPOKEN = "Sent. Maya has the draft.";

/** The tool the script demos run, through the same events Rust would send. */
function emitTool(content: string, done: boolean): void {
  void emit(EVENTS.AGENT_EVENT, {
    type: done ? "tool_call_result" : "tool_call_request",
    payload: done ? { tool_name: "mail", success: true, content: "Found it" } : { tool_name: "mail", content },
  });
}

/**
 * One turn with a tool between the lines and a spoken answer: submit, a tool
 * runs and finishes, the answer streams with a component, Juno speaks the
 * first sentence, then rest.
 */
function playScriptDemo(later: (fn: () => void, ms: number) => void): void {
  const messageId = "preview-script";
  const now = Date.now();
  const frame = (barState: string, extra: FrameExtra = {}) =>
    emitFrame(
      { barState, audioLevel: 0, transcriptionText: "" },
      { lastSubmittedValue: DEMO_SCRIPT_QUESTION, ...extra },
    );
  later(() => {
    void emit(EVENTS.MESSAGES_USER_MESSAGE_SUBMITTED, { content: DEMO_SCRIPT_QUESTION, timestamp: now });
    frame(UI.BAR_STATES_SUBMITTING);
  }, 0);
  later(() => frame(UI.BAR_STATES_LOADING), 500);
  later(() => emitTool("find the draft to Maya", false), 900);
  later(() => emitTool("find the draft to Maya", true), 2300);
  later(() => {
    frame(UI.BAR_STATES_AGENT_RESPONDING);
    void emit(EVENTS.STREAMING_STREAM_START, { message_id: messageId });
  }, 2600);
  const words = DEMO_SCRIPT_ANSWER.split(" ");
  words.forEach((word, i) => {
    later(() => {
      void emit(EVENTS.STREAMING_TEXT_STREAM, {
        message_id: messageId,
        chunk: (i === 0 ? "" : " ") + word,
        tts_content: i === 0 ? DEMO_SCRIPT_SPOKEN : undefined,
      });
    }, 2700 + i * 45);
  });
  const end = 2700 + words.length * 45 + 200;
  later(() => {
    void emit(EVENTS.STREAMING_STREAM_END, { message_id: messageId, complete_text: DEMO_SCRIPT_ANSWER });
    frame(UI.BAR_STATES_SPEAKING, { spokenText: DEMO_SCRIPT_SPOKEN });
  }, end);
  later(() => {
    void emit(EVENTS.AGENT_ACTIVE, false);
    frame(UI.BAR_STATES_FINISHING);
  }, end + 2600);
  later(() => frame(UI.BAR_STATES_DEFAULT), end + 2900);
}

/** A tool waiting on Allow or Don't, held so a still can show it. */
function playApprovalDemo(later: (fn: () => void, ms: number) => void): void {
  const now = Date.now();
  later(() => {
    void emit(EVENTS.MESSAGES_USER_MESSAGE_SUBMITTED, { content: DEMO_SCRIPT_QUESTION, timestamp: now });
    emitFrame(
      { barState: UI.BAR_STATES_LOADING, audioLevel: 0, transcriptionText: "" },
      { lastSubmittedValue: DEMO_SCRIPT_QUESTION },
    );
  }, 0);
  later(() => emitTool("find the draft to Maya", false), 300);
  later(() => emitTool("find the draft to Maya", true), 600);
  later(() => {
    // Sent again: a bar subscribes some time after its first paint, and the
    // still must show the tape counting behind the request.
    emitFrame(
      { barState: UI.BAR_STATES_LOADING, audioLevel: 0, transcriptionText: "" },
      { lastSubmittedValue: DEMO_SCRIPT_QUESTION },
    );
    void emit(EVENTS.TOOLS_APPROVAL_REQUEST, {
      tool_name: "mail",
      tool_id: "preview-approval",
      tool_input: {},
      description: "send the draft to Maya",
      timestamp: Date.now(),
    });
  }, 900);
}

/** The question `demo=steps` asks, and what Juno says back. */
const STEPS_QUESTION = "Do I need a coat in Charlotte this morning?";
const STEPS_ANSWER =
  "Yes, bring a coat. It is 41 degrees in Charlotte right now and the wind is from the north.\n\n" +
  '<WeatherCard location="Charlotte, NC" temperature={41} unit="F" condition="cloudy" high={58} low={39} wind="12 mph N" />\n\n' +
  "It warms up to 58 by mid afternoon.";
const STEPS_SPOKEN = "Yes, bring a coat. It is 41 degrees in Charlotte right now.";

/**
 * Play one turn with steps: the question, a tool that runs and finishes, a
 * tool that waits on Allow or Don't (answered on its own after a moment when
 * nobody clicks), then the answer. With `fail`, the second tool fails and Rust
 * reports an error instead.
 */
function playStepsDemo(later: (fn: () => void, ms: number) => void, fail: boolean): void {
  const messageId = "preview-steps";
  const now = Date.now();
  const frame = (barState: string, currentError: string | null = null) =>
    emitFrame({ barState, audioLevel: 0, transcriptionText: "" }, { lastSubmittedValue: STEPS_QUESTION, currentError });
  const tool = (type: "tool_call_request" | "tool_call_result", payload: Record<string, unknown>) =>
    void emit(EVENTS.AGENT_EVENT, { type, payload });

  later(() => {
    void emit(EVENTS.MESSAGES_USER_MESSAGE_SUBMITTED, { content: STEPS_QUESTION, timestamp: now });
    frame(UI.BAR_STATES_SUBMITTING);
  }, 0);
  later(() => frame(UI.BAR_STATES_LOADING), 500);
  later(() => tool("tool_call_request", { tool_name: "browser", content: "Opening weather.com" }), 1100);
  later(() => tool("tool_call_result", { tool_name: "browser", success: true, content: "Opened" }), 2600);
  later(() => {
    void emit(EVENTS.TOOLS_APPROVAL_REQUEST, {
      tool_name: "computer",
      tool_id: "preview-approval",
      tool_input: {},
      description: "read the forecast on this page",
      timestamp: Date.now(),
    });
  }, 3000);
  const resolved = 6200;
  later(() => {
    tool("tool_call_result", {
      tool_name: "computer",
      success: !fail,
      content: fail ? "The page timed out" : "Read the forecast",
    });
    if (fail) frame(UI.BAR_STATES_ERROR, "The page timed out");
  }, resolved);
  if (fail) {
    later(() => frame(UI.BAR_STATES_DEFAULT), resolved + 4000);
    return;
  }
  later(() => {
    frame(UI.BAR_STATES_AGENT_RESPONDING);
    void emit(EVENTS.STREAMING_STREAM_START, { message_id: messageId });
  }, resolved + 400);
  const words = STEPS_ANSWER.split(" ");
  words.forEach((word, i) => {
    later(() => {
      void emit(EVENTS.STREAMING_TEXT_STREAM, {
        message_id: messageId,
        chunk: (i === 0 ? "" : " ") + word,
        tts_content: i === 0 ? STEPS_SPOKEN : undefined,
      });
    }, resolved + 500 + i * 45);
  });
  const end = resolved + 500 + words.length * 45 + 200;
  later(() => {
    void emit(EVENTS.STREAMING_STREAM_END, { message_id: messageId, complete_text: STEPS_ANSWER });
    void emit(EVENTS.AGENT_ACTIVE, false);
    frame(UI.BAR_STATES_FINISHING);
  }, end);
  later(() => frame(UI.BAR_STATES_DEFAULT), end + 300);
}

/** The answer `demo=spoken` speaks, one sentence per streamed part. */
const SPOKEN_PARTS = [
  "Done. The draft is with Maya.",
  "I asked her for Friday and flagged it as a priority.",
];

/**
 * Play one spoken turn: your words arrive while the orb hears you, a tool
 * runs, the answer streams with its spoken sentences, Juno says them with a
 * moving audio level, then everything rests. Same events Rust would send.
 */
function playSpokenDemo(later: (fn: () => void, ms: number) => void): void {
  const messageId = "preview-spoken";
  const frame = (barState: string, audioLevel = 0, transcriptionText = "", spokenText = "") =>
    void emit(EVENTS.BAR_STATE_UPDATE, {
      barState,
      inputValue: "",
      lastSubmittedValue: DEMO_SENTENCE,
      currentError: null,
      transcriptionText,
      spokenText,
      voiceMode: UI.VOICE_MODES_IDLE,
      audioLevel,
      isAgentWorking: false,
      isDictationMode: false,
      isAlwaysListening: false,
      agentState: null,
    });
  // Hearing you: a breathing level and words arriving.
  const words = DEMO_SENTENCE.split(" ");
  const hearing = 2000;
  for (let t = 0; t < hearing; t += 80) {
    later(() => {
      const level = 0.4 + 0.3 * Math.sin(t / 160) + 0.15 * Math.sin(t / 55);
      const spoken = Math.min(words.length, Math.floor((t / hearing) * (words.length + 1)));
      frame(UI.BAR_STATES_LISTENING, level, words.slice(0, spoken).join(" "));
    }, t);
  }
  later(() => frame(UI.BAR_STATES_TRANSCRIBING, 0, DEMO_SENTENCE), hearing);
  const ask = hearing + 500;
  later(() => {
    void emit(EVENTS.MESSAGES_USER_MESSAGE_SUBMITTED, { content: DEMO_SENTENCE, timestamp: Date.now() });
    frame(UI.BAR_STATES_SUBMITTING);
  }, ask);
  later(() => frame(UI.BAR_STATES_LOADING), ask + 400);
  // One tool step, so the orb has a reason to quicken.
  later(() => {
    void emit(EVENTS.AGENT_EVENT, {
      type: "tool_call_request",
      payload: { tool_name: "mail", content: "Sending the draft to Maya" },
    });
  }, ask + 700);
  later(() => {
    void emit(EVENTS.AGENT_EVENT, {
      type: "tool_call_result",
      payload: { tool_name: "mail", success: true, content: "Sent." },
    });
  }, ask + 2000);
  // The answer streams, one spoken sentence per part.
  const answerAt = ask + 2300;
  later(() => {
    frame(UI.BAR_STATES_AGENT_RESPONDING);
    void emit(EVENTS.STREAMING_STREAM_START, { message_id: messageId });
  }, answerAt);
  let cursor = answerAt + 100;
  SPOKEN_PARTS.forEach((part, index) => {
    const partWords = part.split(" ");
    partWords.forEach((word, i) => {
      later(() => {
        void emit(EVENTS.STREAMING_TEXT_STREAM, {
          message_id: messageId,
          chunk: (index === 0 && i === 0 ? "" : " ") + word,
          tts_content: i === 0 ? part : undefined,
        });
      }, cursor + i * 60);
    });
    cursor += partWords.length * 60 + 300;
  });
  const fullAnswer = SPOKEN_PARTS.join(" ");
  later(() => {
    void emit(EVENTS.STREAMING_STREAM_END, { message_id: messageId, complete_text: fullAnswer });
  }, cursor);
  // Juno says it: the level moves with the speech.
  const speakAt = cursor + 100;
  const speakFor = 2600;
  for (let t = 0; t < speakFor; t += 80) {
    later(() => {
      const level = 0.45 + 0.35 * Math.sin(t / 90) * Math.sin(t / 310 + 1);
      const part = t < speakFor / 2 ? SPOKEN_PARTS[0] : SPOKEN_PARTS[1];
      frame(UI.BAR_STATES_SPEAKING, Math.max(0, level), "", part);
    }, speakAt + t);
  }
  later(() => {
    void emit(EVENTS.AGENT_ACTIVE, false);
    frame(UI.BAR_STATES_FINISHING);
  }, speakAt + speakFor);
  later(() => frame(UI.BAR_STATES_DEFAULT), speakAt + speakFor + 300);
}

/**
 * The Halo's demos: a ring measures a turn, so its clips need tools that
 * finish (ticks), a short answer (inside the ring), a tool waiting on Allow,
 * and a failure after some work (the gap where it broke). Same events Rust
 * would send; nothing is run.
 */
/**
 * Play the turn the URL describes: submit, each step runs and finishes, the
 * answer streams with whatever component it carries, Juno says `say` if there
 * is one, then rest. Same beats and the same events as `demo=script`.
 */
function playAskDemo(later: Later, ask: AskScript): void {
  const messageId = "preview-turn";
  const now = Date.now();
  const frame = (barState: string, bits: Partial<Frame> = {}, extra: FrameExtra = {}) =>
    emitFrame(
      { barState, audioLevel: 0, transcriptionText: "", ...bits },
      { lastSubmittedValue: ask.question, ...extra },
    );
  const tool = (content: string, done: boolean) =>
    void emit(EVENTS.AGENT_EVENT, {
      type: done ? "tool_call_result" : "tool_call_request",
      payload: done ? { tool_name: ask.tool, success: true, content: "Done" } : { tool_name: ask.tool, content },
    });

  // Heard first: the words arrive while the bar listens, then it submits.
  const heard = ask.question.split(" ");
  const hearing = 1800;
  later(() => frame(UI.BAR_STATES_DEFAULT), 0);
  for (let t = 0; t < hearing; t += 80) {
    later(() => {
      const level = 0.4 + 0.3 * Math.sin(t / 160) + 0.15 * Math.sin(t / 55);
      const said = Math.min(heard.length, Math.floor((t / hearing) * (heard.length + 1)));
      frame(UI.BAR_STATES_LISTENING, { audioLevel: level, transcriptionText: heard.slice(0, said).join(" ") });
    }, 600 + t);
  }
  const submit = 600 + hearing + 300;
  later(() => frame(UI.BAR_STATES_TRANSCRIBING, { transcriptionText: ask.question }), 600 + hearing);
  later(() => {
    void emit(EVENTS.MESSAGES_USER_MESSAGE_SUBMITTED, { content: ask.question, timestamp: now });
    frame(UI.BAR_STATES_SUBMITTING);
  }, submit);
  later(() => frame(UI.BAR_STATES_LOADING), submit + 500);

  let at = submit + 900;
  for (const step of ask.steps) {
    const start = at;
    later(() => tool(step, false), start);
    later(() => tool(step, true), start + 1200);
    at += 1400;
  }

  const streamAt = ask.steps.length ? at + 200 : submit + 1100;
  later(() => {
    frame(UI.BAR_STATES_AGENT_RESPONDING);
    void emit(EVENTS.STREAMING_STREAM_START, { message_id: messageId });
  }, streamAt);
  const words = ask.answer.split(" ");
  words.forEach((word, i) => {
    later(() => {
      void emit(EVENTS.STREAMING_TEXT_STREAM, {
        message_id: messageId,
        chunk: (i === 0 ? "" : " ") + word,
        tts_content: i === 0 ? (ask.say ?? undefined) : undefined,
      });
    }, streamAt + 100 + i * 45);
  });
  const end = streamAt + 100 + words.length * 45 + 200;
  later(() => {
    void emit(EVENTS.STREAMING_STREAM_END, { message_id: messageId, complete_text: ask.answer });
    if (ask.say) frame(UI.BAR_STATES_SPEAKING, {}, { spokenText: ask.say });
  }, end);
  const rest = ask.say ? end + 2600 : end;
  later(() => {
    void emit(EVENTS.AGENT_ACTIVE, false);
    frame(UI.BAR_STATES_FINISHING);
  }, rest);
  later(() => frame(UI.BAR_STATES_DEFAULT), rest + 300);
  // Escape, as Rust's stop-key monitor reports it when nothing is running:
  // the component steps back to the composer, then the composer to rest.
  later(() => void emit(EVENTS.BAR_DISMISS_PANE, {}), rest + 3000);
  later(() => void emit(EVENTS.BAR_DISMISS_PANE, {}), rest + 4500);
}

const RING_QUESTION = "How long until my next meeting?";

type Later = (fn: () => void, ms: number) => void;

/**
 * A frame that keeps being sent every 400ms until the next one replaces it.
 * A lazy-loaded bar (the Halo) subscribes after a demo's first beats have
 * fired; the hold mode re-sends for the same reason.
 */
function frameKeeper(later: Later, lastSubmittedValue: string) {
  let current: { barState: string; currentError: string | null } | null = null;
  const tick = () => {
    if (current) emitFrame({ ...current, audioLevel: 0, transcriptionText: "" }, { lastSubmittedValue, currentError: current.currentError });
    later(tick, 400);
  };
  later(tick, 400);
  return (barState: string, currentError: string | null = null) => {
    current = { barState, currentError };
    emitFrame({ barState, audioLevel: 0, transcriptionText: "" }, { lastSubmittedValue, currentError });
  };
}

function toolCall(later: Later, at: number, content: string, took: number): void {
  later(() => {
    void emit(EVENTS.AGENT_EVENT, { type: "tool_call_request", payload: { tool_name: content, content } });
  }, at);
  later(() => {
    void emit(EVENTS.AGENT_EVENT, {
      type: "tool_call_result",
      payload: { tool_name: content, content: "Done", success: true },
    });
  }, at + took);
}

/** One turn with two tools, then a short answer the ring can hold whole. */
function playRingDemo(later: Later): void {
  const messageId = "preview-ring";
  const frame = frameKeeper(later, RING_QUESTION);
  later(() => {
    void emit(EVENTS.MESSAGES_USER_MESSAGE_SUBMITTED, { content: RING_QUESTION, timestamp: Date.now() });
    frame(UI.BAR_STATES_SUBMITTING);
  }, 0);
  later(() => frame(UI.BAR_STATES_LOADING), 500);
  toolCall(later, 900, "Checking your calendar", 1100);
  toolCall(later, 2300, "Reading the invite", 900);
  later(() => {
    frame(UI.BAR_STATES_AGENT_RESPONDING);
    void emit(EVENTS.STREAMING_STREAM_START, { message_id: messageId });
    void emit(EVENTS.STREAMING_TEXT_STREAM, { message_id: messageId, chunk: "42 min", tts_content: "Forty-two minutes." });
  }, 3500);
  later(() => {
    void emit(EVENTS.STREAMING_STREAM_END, { message_id: messageId, complete_text: "42 min" });
    void emit(EVENTS.AGENT_ACTIVE, false);
    frame(UI.BAR_STATES_FINISHING);
  }, 3900);
  later(() => frame(UI.BAR_STATES_DEFAULT), 4200);
}

/** A tool waiting on Allow or Don't, after one tick. Holds there. */
function playAllowDemo(later: Later): void {
  const question = "Open the invite in Safari";
  const frame = frameKeeper(later, question);
  later(() => {
    void emit(EVENTS.MESSAGES_USER_MESSAGE_SUBMITTED, { content: question, timestamp: Date.now() });
    frame(UI.BAR_STATES_SUBMITTING);
  }, 0);
  later(() => frame(UI.BAR_STATES_LOADING), 400);
  toolCall(later, 600, "Reading the invite", 700);
  later(() => {
    void emit(EVENTS.TOOLS_APPROVAL_REQUEST, {
      tool_name: "browser",
      tool_id: "preview-allow",
      tool_input: {},
      description: "open the invite in Safari",
      timestamp: Date.now(),
    });
  }, 1500);
}

/** Two tools finish, the third fails: the ring breaks where it was. */
function playBreakDemo(later: Later): void {
  const frame = frameKeeper(later, RING_QUESTION);
  later(() => {
    void emit(EVENTS.MESSAGES_USER_MESSAGE_SUBMITTED, { content: RING_QUESTION, timestamp: Date.now() });
    frame(UI.BAR_STATES_SUBMITTING);
  }, 0);
  later(() => frame(UI.BAR_STATES_LOADING), 400);
  toolCall(later, 700, "Checking your calendar", 900);
  toolCall(later, 1800, "Reading the invite", 800);
  later(() => {
    void emit(EVENTS.AGENT_ACTIVE, false);
    frame(UI.BAR_STATES_ERROR, "Calendar did not answer");
  }, 2900);
}

function useHarnessWindow() {
  const [snap, setSnap] = useState(() => {
    const { frame, driven } = harness.snapshot();
    return { frame, driven };
  });
  useEffect(
    () =>
      harness.subscribe(() => {
        const { frame, driven } = harness.snapshot();
        setSnap({ frame, driven });
      }),
    [],
  );
  return snap;
}

/**
 * Natural size of the mounted bar, for looks that never size a window. Takes
 * a callback ref: the wrapper mounts after the shim is ready, so a plain ref
 * would still be empty when the observer effect first ran.
 */
function useNaturalSize() {
  const [el, setEl] = useState<HTMLDivElement | null>(null);
  const [size, setSize] = useState({ width: 0, height: 0 });
  useEffect(() => {
    if (!el || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(([entry]) => {
      const { width, height } = entry.contentRect;
      setSize({ width, height });
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, [el]);
  return { ref: setEl, size };
}

export default function AppearancePreview() {
  const { appearance, reducedMotion, holdState, demo, manualStart, background, theme, pinFrame, dockLow, dockCorner, ask, permission } =
    useMemo(readQuery, []);

  // With `start=manual` the script waits for the bench to say go.
  const [started, setStarted] = useState(!manualStart);
  useEffect(() => {
    if (!manualStart) return;
    window.__junoBenchStart = () => setStarted(true);
    return () => {
      delete window.__junoBenchStart;
    };
  }, [manualStart]);

  // The shim must exist before any bar effect calls `listen` or `invoke`, and
  // the host must read the requested appearance on its first config fetch.
  const [ready, setReady] = useState(false);
  useLayoutEffect(() => {
    setPreviewAppearance(appearance);
    setPreviewTheme(theme);
    installBarHarnessTauri();
    if (dockLow) {
      const { monitor, frame } = harness.snapshot();
      harness.setFrame({ y: Math.round(monitor.height * 0.8) - frame.height });
    }
    // The Pill and the Island place themselves from the well they were left
    // in; leave them in a centre one (top, or bottom with `dock=low`) so the tile shows it growing
    // evenly from the middle.
    if (appearance === UI.BAR_APPEARANCES_FLOATING || appearance === UI.BAR_APPEARANCES_DYNAMIC) {
      const { monitor } = harness.snapshot();
      harness.setSavedPosition({
        x: Math.round(monitor.width / 2),
        y: dockLow ? monitor.height : 0,
      });
    }
    // The Notch lands in the notch unless it was left in a corner.
    if (appearance === UI.BAR_APPEARANCES_NOTCH && dockCorner) {
      const { monitor } = harness.snapshot();
      harness.setSavedPosition({ x: dockCorner.x * monitor.width, y: dockCorner.y * monitor.height });
    }
    document.documentElement.style.background = background ?? "transparent";
    document.body.style.background = background ?? "transparent";
    setReady(true);
  }, [appearance, theme, dockLow, dockCorner]);

  // Juno reaching for a permission it does not have, both halves of it, the
  // way `permission_gate::ask_inner` does: record the ask, then announce it.
  // The event is what opens a surface; the recorded ask is what that surface
  // reads on mount, because every one of them mounts after the event has
  // already been delivered. Recording it before `ready` means the ask is there
  // the moment the card first mounts, as it is in the app.
  useLayoutEffect(() => {
    const ask = permission ? PERMISSION_ASKS[permission] : null;
    setStandingPermissionAsk(ask ?? null);
    return () => setStandingPermissionAsk(null);
  }, [permission]);
  useEffect(() => {
    if (!ready || !permission) return;
    const ask = PERMISSION_ASKS[permission];
    if (!ask) {
      console.error(`[bar-preview] no permission ask written for '${permission}'`);
      return;
    }
    // Re-sent for a moment, the way a held frame is: the looks are lazy
    // chunks, so one that has not finished loading has no listener yet. On
    // hardware the bar has been mounted for as long as the app has been open,
    // so this is the preview's problem and not the app's.
    void emit(EVENTS.PERMISSIONS_NEEDED, ask);
    let sent = 1;
    const timer = window.setInterval(() => {
      if (sent >= 6) {
        window.clearInterval(timer);
        return;
      }
      sent += 1;
      void emit(EVENTS.PERMISSIONS_NEEDED, ask);
    }, 300);
    return () => window.clearInterval(timer);
  }, [ready, permission]);

  // Drive the script. Listening breathes the audio level; dictating reveals
  // the sentence a word at a time. Everything else is a single emit.
  useEffect(() => {
    if (!ready) return;
    if (!started) {
      // A bench clip opens on the resting bar, not on nothing: paint it while
      // the recorder is still starting. Re-sent every 400ms, as a held frame
      // is, because the bar subscribes some time after its first paint.
      if (!ask) return;
      const resting = () => emitFrame({ barState: UI.BAR_STATES_DEFAULT, audioLevel: 0, transcriptionText: "" });
      resting();
      const id = window.setInterval(resting, 400);
      return () => window.clearInterval(id);
    }

    let cancelled = false;
    const timers: number[] = [];
    const later = (fn: () => void, ms: number) => {
      if (cancelled) return;
      timers.push(window.setTimeout(fn, ms));
    };
    const stop = () => {
      cancelled = true;
      timers.forEach((id) => window.clearTimeout(id));
    };

    if (holdState) {
      const { lastSubmittedValue, currentError, spokenText, ...frame } = heldFrame(holdState);
      // Re-sent every 400ms: a bar subscribes some time after its first paint
      // (the host fetches its config first), and a held frame must still land.
      let signalSent = false;
      const hold = () => {
        if (cancelled) return;
        emitFrame(frame, { lastSubmittedValue, currentError, spokenText });
        // `signal=approval` or `signal=retry:N` (of 3): the two flame inputs
        // that are not bar states, staged through the events they ride on.
        const signal = new URLSearchParams(window.location.search).get("signal");
        if (signal === "approval" && !signalSent) {
          signalSent = true;
          void emit(EVENTS.TOOLS_APPROVAL_REQUEST, {});
        } else if (signal?.startsWith("retry:")) {
          void emit(EVENTS.TOOLS_AGENT_RETRYING, { attempt: Number(signal.slice(6)) || 1, max: 3 });
        }
        later(hold, 400);
      };
      hold();
      return stop;
    }

    if (demo === "ask" && ask) {
      playAskDemo(later, ask);
      return stop;
    }
    if (demo === "card") {
      playCardDemo(later);
      return stop;
    }
    if (demo === "hover") {
      playHoverDemo(later, new URLSearchParams(window.location.search).get("tip"));
      return stop;
    }
    if (demo === "paste") {
      playPasteDemo(later);
      return stop;
    }
    if (demo === "chat") {
      playChatDemo(later);
      return stop;
    }

    if (demo === "turn" || demo === "answer") {
      playTurnDemo(later, demo === "answer");
      return stop;
    }
    if (demo === "spoken") {
      playSpokenDemo(later);
      return stop;
    }
    if (demo === "script") {
      playScriptDemo(later);
      return stop;
    }
    if (demo === "approval") {
      playApprovalDemo(later);
      return stop;
    }
    if (demo === "steps" || demo === "fail") {
      playStepsDemo(later, demo === "fail");
      return stop;
    }
    if (demo === "ring") {
      playRingDemo(later);
      return stop;
    }
    if (demo === "allow") {
      playAllowDemo(later);
      return stop;
    }
    if (demo === "break") {
      playBreakDemo(later);
      return stop;
    }

    if (reducedMotion) {
      emitFrame({
        barState: UI.BAR_STATES_DICTATING,
        audioLevel: 0.5,
        transcriptionText: DEMO_SENTENCE,
      });
      return;
    }

    const playBeat = (index: number) => {
      if (cancelled) return;
      const beat = SCRIPT[index % SCRIPT.length];
      const next = () => playBeat(index + 1);

      if (beat.state === UI.BAR_STATES_LISTENING) {
        // A gentle breath, 10 Hz, so meters and orbs have something to follow.
        const start = performance.now();
        const tick = () => {
          if (cancelled) return;
          const t = (performance.now() - start) / 1000;
          const level = 0.35 + 0.3 * Math.sin(t * 5) + 0.1 * Math.sin(t * 13);
          emitFrame({ barState: beat.state, audioLevel: level, transcriptionText: "" });
          if (performance.now() - start < beat.hold) later(tick, 100);
          else next();
        };
        tick();
        return;
      }

      if (beat.state === UI.BAR_STATES_DICTATING) {
        const words = DEMO_SENTENCE.split(" ");
        const step = beat.hold / (words.length + 2);
        words.forEach((_, i) => {
          later(() => {
            emitFrame({
              barState: beat.state,
              audioLevel: 0.5,
              transcriptionText: words.slice(0, i + 1).join(" "),
            });
          }, step * i);
        });
        later(next, beat.hold);
        return;
      }

      emitFrame({
        barState: beat.state,
        audioLevel: 0,
        transcriptionText: beat.state === UI.BAR_STATES_TRANSCRIBING ? DEMO_SENTENCE : "",
      });
      later(next, beat.hold);
    };

    playBeat(0);
    return stop;
  }, [ready, started, reducedMotion, holdState, demo]);

  const { frame, driven } = useHarnessWindow();
  const { ref: naturalRef, size: natural } = useNaturalSize();
  const subscribeLook = useCallback((fn: () => void) => subscribeSteady(BAR_WINDOW_LABEL, fn), []);
  const readLook = useCallback(() => getSteady(BAR_WINDOW_LABEL), []);
  const steady = useSyncExternalStore(subscribeLook, readLook, readLook);

  // Tell the framing window once the bar has painted at a real size. Two
  // frames later, not at once: a WebGL canvas has a size before it has drawn
  // anything, and the picker fades the frame in on this message.
  const painted = driven ? frame.width > 0 : natural.width > 0;
  useEffect(() => {
    if (!ready || !painted) return;
    let cancelled = false;
    const outer = requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        if (!cancelled) post("ready", appearance);
      });
    });
    return () => {
      cancelled = true;
      cancelAnimationFrame(outer);
    };
  }, [ready, painted, appearance]);

  // A bar that sizes its own window (the pill, the island, the studio) gets a
  // window of exactly that size, like the harness gives it. A bar that never
  // does (the app bar, the orbs, the avatar) is laid out at its natural size.
  // Either way the result is centred and shrunk only if it would not fit, so
  // every look is shown at the size a person would actually see it.
  const [viewport, setViewport] = useState({ w: window.innerWidth, h: window.innerHeight });
  useEffect(() => {
    const onResize = () => setViewport({ w: window.innerWidth, h: window.innerHeight });
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);
  const box = driven ? { width: frame.width, height: frame.height } : natural;
  // Pinned to the frame, the window is never shrunk to fit: a scaled box
  // would move its anchor, which is the very thing `pin=frame` shows.
  let scale =
    !pinFrame && box.width > 0 && box.height > 0
      ? Math.min(1, viewport.w / box.width, viewport.h / box.height)
      : 1;
  let left = (viewport.w - box.width * scale) / 2;
  let top = (viewport.h - box.height * scale) / 2;
  // `pin=frame`: the first driven frame is seated near the top of the stage
  // (near the bottom with `dock=low`) so a window that grows has room to; after
  // that the box follows the x/y the bar asked for, so the window moves on the
  // stage exactly as the OS would move it.
  const originRef = useRef<{ dx: number; dy: number } | null>(null);
  // A steady look: frame the strip it grows within, never the window, which is
  // sized for its largest state and mostly transparent. The strip is fixed, so
  // nothing here moves when the look changes state.
  const stage =
    driven && steady?.layout ? contentRect(steady.layout, steady.spec.stage) : null;
  if (stage) {
    const fit = Math.min(1, viewport.w / stage.width, viewport.h / stage.height);
    scale = fit;
    left = (viewport.w - stage.width * fit) / 2 - stage.x * fit;
    top = (viewport.h - stage.height * fit) / 2 - stage.y * fit;
    // The Notch belongs to the tile's edges, as it does to the screen's: the
    // top edge in the notch, the corner in a curl.
    if (steady?.spec.wells === "notch" && steady.layout) {
      const { anchorX, growUp } = steady.layout;
      if (anchorX === "start") left = -stage.x * fit;
      if (anchorX === "end") left = viewport.w - (stage.x + stage.width) * fit;
      // A side's middle stays centred in the tile, as it is on the screen.
      if (!steady.layout.centerY) {
        top = growUp ? viewport.h - (stage.y + stage.height) * fit : -stage.y * fit;
      }
    } else if (pinFrame && steady?.layout) {
      // `pin=frame` on a steady look: seat the strip by the edge it grows
      // from, so a look that opens into an answer has the stage to grow into.
      top = steady.layout.growUp
        ? viewport.h * 0.96 - (stage.y + stage.height) * fit
        : viewport.h * 0.04 - stage.y * fit;
    }
  } else if (pinFrame && driven) {
    if (!originRef.current) {
      const seatTop = dockLow ? viewport.h * 0.82 - box.height : viewport.h * 0.18;
      originRef.current = { dx: left - frame.x, dy: seatTop - frame.y };
    }
    left = frame.x + originRef.current.dx;
    top = frame.y + originRef.current.dy;
  }

  if (!ready) return null;

  return (
    <div
      className="relative h-screen w-screen overflow-hidden"
      data-appearance={appearance}
      data-preview-ready="true"
      data-preview-started={started ? "true" : "false"}
      aria-hidden="true"
    >
      <PreviewBoundary appearance={appearance}>
        {driven ? (
          <>
            <style>{`.jbp-window > div{width:100%!important;height:100%!important;min-width:0!important;min-height:0!important;}`}</style>
            <div
              className="jbp-window absolute origin-top-left"
              style={{ left, top, width: frame.width, height: frame.height, transform: `scale(${scale})` }}
            >
              <BarHost />
            </div>
          </>
        ) : (
          <div
            ref={naturalRef}
            className="absolute origin-top-left inline-block"
            style={{ left, top, transform: `scale(${scale})` }}
          >
            <BarHost />
          </div>
        )}
      </PreviewBoundary>
    </div>
  );
}
