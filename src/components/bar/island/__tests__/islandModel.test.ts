import { describe, expect, it } from "vitest";
import { UI } from "@/lib/constants.generated";
import { MAX_SUGGESTIONS } from "@/hooks/useSkillAutocomplete";
import type { ChatMessage } from "@/types/chat";
import {
  COMPACT_COMPOSE_WIDTH,
  MINI_SHAPE,
  miniShapeFor,
  miniVoiceFor,
  composeIsCompact,
  COMPOSER_LINE_PX,
  COMPOSER_MAX_TEXT_PX,
  HOVER_SHAPE,
  IDLE_SHAPE,
  ISLAND_STEADY_SPEC,
  ISLAND_WIDTH,
  SHADOW_PAD,
  SHAPE_MAX_HEIGHT,
  STOP_LABELS,
  answerKey,
  composerHeightFor,
  composerPlaceholder,
  dotFor,
  faceFor,
  latestTurn,
  lingerShouldRun,
  shapeFor,
  stopControl,
  wordsFor,
  type FaceInput,
  CHAT_MAX,
  CHAT_MIN,
  ROSTER_ROOM,
  SYSTEM_RED,
  THUMB_GAP,
  NOTICE_GAP,
  NOTICE_PX,
  THUMB_PX,
  canSend,
  chatSizeFor,
  chatSizeInWindow,
  hoverShapeFor,
  islandEscapeStep,
  escapeIsRusts,
  HOVER_BUTTONS_MAX,
  islandMaxFor,
  SUGGESTION_GAP,
  SUGGESTION_LIST_PAD,
  SUGGESTION_ROOM,
  SUGGESTION_ROWS,
  SUGGESTION_ROW_H,
  islandRestFrame,
  islandFrameFor,
  ROSTER_GAP,
  rosterShown,
  rosterWidthFor,
} from "../islandModel";
import { steadyLayout, contentRect, dockedEdges, roomForContent } from "@/lib/steadyFrame";
import { computeWells } from "@/lib/snapWells";

const EVERY_STATE = Object.entries(UI)
  .filter(([k]) => k.startsWith("BAR_STATES_"))
  .map(([, v]) => v as string);

const at = (state: string, extra: Partial<FaceInput> = {}) =>
  faceFor({ state, answerOpen: false, componentShown: false, composerActive: false, dictation: false, ...extra });

const RESTING: readonly string[] = [
  UI.BAR_STATES_DEFAULT,
  UI.BAR_STATES_DICTATION_READY,
  UI.BAR_STATES_SHRINKING,
  UI.BAR_STATES_ALWAYS_LISTENING,
];

describe("face", () => {
  it("rests as the capsule, and past rest the island is the text box in every state", () => {
    for (const state of EVERY_STATE) {
      expect(at(state)).toBe(RESTING.includes(state) ? "idle" : "compose");
    }
  });

  it("a draft, the caret or a step back keeps the composer up at rest", () => {
    expect(at(UI.BAR_STATES_DEFAULT, { composerActive: true })).toBe("compose");
    expect(at(UI.BAR_STATES_ALWAYS_LISTENING, { composerActive: true })).toBe("compose");
  });

  it("an open answer shows, as a component when it is one", () => {
    expect(at(UI.BAR_STATES_DEFAULT, { answerOpen: true })).toBe("answer");
    expect(at(UI.BAR_STATES_AGENT_RESPONDING, { answerOpen: true })).toBe("answer");
    expect(at(UI.BAR_STATES_INPUT, { answerOpen: true })).toBe("answer");
    expect(at(UI.BAR_STATES_DEFAULT, { answerOpen: true, componentShown: true })).toBe("component");
  });

  it("a spoken turn to Juno turns the answer back into the composer", () => {
    expect(at(UI.BAR_STATES_LISTENING, { answerOpen: true })).toBe("compose");
    expect(at(UI.BAR_STATES_LISTENING, { answerOpen: true, componentShown: true })).toBe("compose");
    // The wake phrase merely armed is rest, not a turn.
    expect(at(UI.BAR_STATES_ALWAYS_LISTENING, { answerOpen: true })).toBe("answer");
  });

  it("a dictation leaves the answer up, so the follow-up field it types into stays", () => {
    expect(at(UI.BAR_STATES_DICTATING, { answerOpen: true, dictation: true })).toBe("answer");
    expect(at(UI.BAR_STATES_LISTENING, { answerOpen: true, dictation: true })).toBe("answer");
    expect(at(UI.BAR_STATES_TRANSCRIBING, { answerOpen: true, dictation: true })).toBe("answer");
  });
});

describe("shape", () => {
  const base = { hovered: false, composerHeight: composerHeightFor(COMPOSER_LINE_PX), contentHeight: 0 };

  it("the capsule is a mark, and hover grows it only as far as its controls need", () => {
    expect(shapeFor("idle", base)).toEqual(IDLE_SHAPE);
    expect(shapeFor("idle", { ...base, hovered: true })).toEqual(HOVER_SHAPE);
    expect(IDLE_SHAPE.radius).toBe(IDLE_SHAPE.height / 2);
    // The 24px controls, with 2px above and below.
    expect(HOVER_SHAPE.height).toBe(28);
    expect(IDLE_SHAPE.height).toBeLessThan(HOVER_SHAPE.height);
  });

  it("every face past idle is one width, so the composer never changes width", () => {
    for (const face of ["compose", "answer", "component"] as const) {
      expect(shapeFor(face, { ...base, contentHeight: 120 }).width).toBe(ISLAND_WIDTH);
    }
  });

  it("the composer grows with its text to four lines", () => {
    expect(composerHeightFor(0)).toBe(36);
    expect(composerHeightFor(COMPOSER_LINE_PX * 2)).toBe(54);
    expect(composerHeightFor(9000)).toBe(COMPOSER_MAX_TEXT_PX + 18);
    expect(shapeFor("compose", { ...base, composerHeight: 54 }).height).toBe(54);
  });

  it("an answer is its content plus the composer, up to the cap", () => {
    expect(shapeFor("answer", { ...base, contentHeight: 120 }).height).toBe(156);
    expect(shapeFor("answer", { ...base, contentHeight: 9000 }).height).toBe(SHAPE_MAX_HEIGHT);
  });

  it("the window holds the largest face once, and wells are the capsule's", () => {
    expect(ISLAND_STEADY_SPEC.rest).toEqual({
      width: IDLE_SHAPE.width + 2 * SHADOW_PAD,
      height: IDLE_SHAPE.height + 2 * SHADOW_PAD,
    });
    // The window now holds the chat face, with the roster's room beside it.
    const display = { position: { x: 0, y: 0 }, size: { width: 1440, height: 900 } };
    expect(ISLAND_STEADY_SPEC.max).toEqual(islandMaxFor(display));
    expect(ISLAND_STEADY_SPEC.max.width).toBe(chatSizeFor(display).width + 2 * ROSTER_ROOM + 2 * SHADOW_PAD);
    expect(ISLAND_STEADY_SPEC.max.height).toBeGreaterThanOrEqual(SHAPE_MAX_HEIGHT + 2 * SHADOW_PAD);
  });
});

describe("chat face", () => {
  const base = { hovered: false, composerHeight: composerHeightFor(COMPOSER_LINE_PX), contentHeight: 0 };
  const display = (width: number, height: number) => ({ position: { x: 0, y: 0 }, size: { width, height } });

  it("is 60% of the display both ways, clamped", () => {
    expect(chatSizeFor(display(1440, 900))).toEqual({ width: 864, height: 540 });
    expect(chatSizeFor(display(5120, 2880))).toEqual(CHAT_MAX);
    // A small display: the minimum, and never more than the window can be given there.
    const small = chatSizeFor(display(1280, 720));
    expect(small.width).toBeGreaterThanOrEqual(ISLAND_WIDTH);
    expect(small.height).toBeGreaterThanOrEqual(CHAT_MIN.height);
    const max = islandMaxFor(display(1280, 720));
    expect(max.width).toBeLessThanOrEqual(1280);
    expect(max.height).toBeLessThanOrEqual(720);
  });

  it("is read back from the placed window, whatever placed it", () => {
    for (const [w, h] of [
      [1440, 900],
      [1920, 1080],
      [2560, 1440],
    ]) {
      const max = islandMaxFor(display(w, h));
      // steadyLayout may add a pixel so a centred column sits on a whole pixel.
      const back = chatSizeInWindow({ width: max.width + 1, height: max.height });
      const want = chatSizeFor(display(w, h));
      expect(Math.abs(back.width - want.width)).toBeLessThanOrEqual(1);
      expect(back.height).toBe(want.height);
    }
  });

  it("the shape is the chat size, holding the composer", () => {
    const chat = { width: 864, height: 540 };
    expect(shapeFor("chat", { ...base, chat })).toEqual({ width: 864, height: 540, radius: 22 });
  });

  it("the whole conversation stays up through every state, and wins over an answer", () => {
    for (const state of EVERY_STATE) {
      expect(at(state, { chatOpen: true, answerOpen: true }), state).toBe("chat");
    }
  });

  it("grows away from the docked edge in every well, inside the window", () => {
    const mon = display(1440, 900);
    const wells = computeWells([mon], {
      windowWidth: ISLAND_STEADY_SPEC.rest.width,
      windowHeight: ISLAND_STEADY_SPEC.rest.height,
      includeCenter: true,
    });
    for (const well of wells) {
      const layout = steadyLayout(well, mon, ISLAND_STEADY_SPEC);
      const chat = chatSizeInWindow(layout.size, roomForContent(layout));
      // Full size wherever the well leaves room; the middle of a side caps it.
      if (well.fy !== 0.5) expect(chat.height).toBe(540);
      const block = { width: chat.width + 2 * SHADOW_PAD, height: chat.height + 2 * SHADOW_PAD };
      const rest = ISLAND_STEADY_SPEC.rest;
      expect(dockedEdges(layout, block), `${well.fx},${well.fy}`).toEqual(dockedEdges(layout, rest));
      const r = contentRect(layout, block);
      expect(r.x).toBeGreaterThanOrEqual(0);
      expect(r.y).toBeGreaterThanOrEqual(0);
      expect(r.x + r.width).toBeLessThanOrEqual(layout.size.width);
      expect(r.y + r.height).toBeLessThanOrEqual(layout.size.height);
    }
  });
});

describe("escape rungs", () => {
  it("chat steps down to the answer it grew from, or the composer when there is none", () => {
    expect(islandEscapeStep("chat", { answerShown: true })).toBe("answer");
    expect(islandEscapeStep("chat", { answerShown: false })).toBe("compose");
  });
  it("a component steps back to the composer; an answer and the composer settle", () => {
    expect(islandEscapeStep("component", { answerShown: true })).toBe("compose");
    expect(islandEscapeStep("answer", { answerShown: true })).toBe("idle");
    expect(islandEscapeStep("compose", { answerShown: false })).toBe("idle");
  });
  it("while Rust is busy the press is Rust's: the work comes off before any face", () => {
    for (const busy of [
      UI.BAR_STATES_DICTATING,
      UI.BAR_STATES_LISTENING,
      UI.BAR_STATES_TRANSCRIBING,
      UI.BAR_STATES_SUBMITTING,
      UI.BAR_STATES_LOADING,
      UI.BAR_STATES_AGENT_RESPONDING,
      UI.BAR_STATES_SPEAKING,
      UI.BAR_STATES_FINISHING,
      UI.BAR_STATES_SUCCESS,
      UI.BAR_STATES_ERROR,
      UI.BAR_STATES_STOPPING,
    ]) {
      expect(escapeIsRusts(busy), busy).toBe(true);
    }
    for (const quiet of [
      UI.BAR_STATES_DEFAULT,
      UI.BAR_STATES_DICTATION_READY,
      UI.BAR_STATES_ALWAYS_LISTENING,
      UI.BAR_STATES_SHRINKING,
      UI.BAR_STATES_INPUT,
      UI.BAR_STATES_EXPANDING,
    ]) {
      expect(escapeIsRusts(quiet), quiet).toBe(false);
    }
  });
  it("a composer put away is the capsule at rest, draft or not, until it is opened again", () => {
    const put = { answerOpen: false, componentShown: false, composerActive: true, dictation: false, dismissed: true };
    expect(faceFor({ ...put, state: UI.BAR_STATES_DEFAULT })).toBe("idle");
    expect(faceFor({ ...put, state: UI.BAR_STATES_INPUT })).toBe("idle");
    expect(faceFor({ ...put, state: UI.BAR_STATES_SHRINKING })).toBe("idle");
    // A new turn is still the text box, and an answer still shows.
    expect(faceFor({ ...put, state: UI.BAR_STATES_LISTENING })).toBe("compose");
    expect(faceFor({ ...put, state: UI.BAR_STATES_DEFAULT, answerOpen: true })).toBe("answer");
    expect(faceFor({ ...put, state: UI.BAR_STATES_DEFAULT, dismissed: false })).toBe("compose");
  });
});

describe("pasted images", () => {
  it("a picture on its own can be sent, and counts as a draft for the small bar", () => {
    expect(canSend({ draft: "", images: 1 })).toBe(true);
    expect(canSend({ draft: "  ", images: 0 })).toBe(false);
    // The island passes a pasted picture as composerActive.
    expect(composeIsCompact({ face: "compose", state: UI.BAR_STATES_DEFAULT, composerActive: true, livePartials: false })).toBe(false);
    expect(at(UI.BAR_STATES_DEFAULT, { composerActive: true })).toBe("compose");
  });
  it("the thumbnails add one row above the text", () => {
    expect(composerHeightFor(COMPOSER_LINE_PX, 2) - composerHeightFor(COMPOSER_LINE_PX)).toBe(THUMB_PX + THUMB_GAP);
  });
  it("the too-big notice adds one line under the thumbnails, and only when there are thumbnails", () => {
    expect(composerHeightFor(COMPOSER_LINE_PX, 2, true) - composerHeightFor(COMPOSER_LINE_PX, 2)).toBe(
      NOTICE_PX + NOTICE_GAP,
    );
    expect(composerHeightFor(COMPOSER_LINE_PX, 0, true)).toBe(composerHeightFor(COMPOSER_LINE_PX));
  });
});

describe("hover, dot and roster", () => {
  it("a fourth hover control (the wake phrase) widens the capsule by one", () => {
    expect(hoverShapeFor(2)).toEqual(HOVER_SHAPE);
    expect(hoverShapeFor(3).width).toBeGreaterThan(HOVER_SHAPE.width);
    expect(hoverShapeFor(3).height).toBe(HOVER_SHAPE.height);
  });

  it("the dot is system red when Juno cannot answer, except while a mic is open", () => {
    const offline = { status: "offline" as const, label: "Network unavailable", provider: "Claude" };
    expect(dotFor(UI.BAR_STATES_DEFAULT, false, offline)).toMatchObject({ color: SYSTEM_RED, motion: "still" });
    expect(dotFor(UI.BAR_STATES_LISTENING, false, offline).color).not.toBe(SYSTEM_RED);
    const fine = { status: "connected" as const, label: "Connected to Claude", provider: "Claude" };
    expect(dotFor(UI.BAR_STATES_DEFAULT, false, fine).color).not.toBe(SYSTEM_RED);
  });

  it("the roster shows from two agents, sized for the dots it shows", () => {
    expect(rosterShown(1)).toBe(false);
    expect(rosterShown(2)).toBe(true);
    expect(rosterWidthFor(3)).toBeGreaterThan(rosterWidthFor(2));
    expect(rosterWidthFor(20)).toBeLessThanOrEqual(ROSTER_ROOM);
  });
});

/**
 * LAC-4832: the window the Island rests in. macOS lists a window by its frame,
 * so the resting frame is what a screen-share picker sees nearly all the time.
 */
const displaysForFrame = { position: { x: 0, y: 0 }, size: { width: 1440, height: 900 }, scaleFactor: 1 };

describe("islandRestFrame", () => {
  const displays = [
    { position: { x: 0, y: 0 }, size: { width: 1440, height: 900 }, scaleFactor: 1 },
    { position: { x: 0, y: 0 }, size: { width: 3840, height: 2160 }, scaleFactor: 2 },
    { position: { x: 0, y: 0 }, size: { width: 1280, height: 800 }, scaleFactor: 1 },
  ];

  it("is a small fraction of every display the full window would fill", () => {
    const rest = islandRestFrame(0);
    for (const display of displays) {
      const full = islandMaxFor(display);
      expect(rest.width).toBeLessThan(full.width);
      expect(rest.height).toBeLessThan(full.height);
      const area = display.size.width * display.size.height;
      expect((rest.width * rest.height) / area).toBeLessThan(0.03);
    }
  });

  it("holds the hover capsule with every control, so hover is never a window change", () => {
    const rest = islandRestFrame(0);
    const widest = hoverShapeFor(HOVER_BUTTONS_MAX);
    expect(rest.width).toBeGreaterThanOrEqual(widest.width + 2 * SHADOW_PAD);
    expect(rest.height).toBeGreaterThanOrEqual(widest.height + 2 * SHADOW_PAD);
    // And the capsule itself, which is wider than the hover shape in neither
    // direction today but must not be able to outgrow the frame unnoticed.
    expect(rest.width).toBeGreaterThanOrEqual(IDLE_SHAPE.width + 2 * SHADOW_PAD);
    expect(rest.height).toBeGreaterThanOrEqual(IDLE_SHAPE.height + 2 * SHADOW_PAD);
  });

  it("keeps the roster bubble's room on both sides once a roster shows", () => {
    expect(islandRestFrame(1)).toEqual(islandRestFrame(0));
    const two = islandRestFrame(2);
    expect(two.width).toBe(islandRestFrame(0).width + 2 * (ROSTER_GAP + rosterWidthFor(2)));
    expect(two.height).toBe(islandRestFrame(0).height);
    expect(islandRestFrame(9).width).toBeGreaterThan(two.width);
  });

  it("leaves room for the tallest face with a full suggestion list", () => {
    // The invariant the clipped-render guard depends on: if the tallest thing
    // the island can draw does not fit its own window, that guard hides the
    // island instead of clipping it by a pixel. SUGGESTION_ROOM was 200
    // against a list needing 202, which is exactly that.
    // The window's budget must cover the list's own cap.
    expect(SUGGESTION_ROWS).toBeGreaterThanOrEqual(MAX_SUGGESTIONS);
    const fullList = SUGGESTION_GAP + MAX_SUGGESTIONS * SUGGESTION_ROW_H + SUGGESTION_LIST_PAD;
    expect(SUGGESTION_ROOM).toBeGreaterThanOrEqual(fullList);
    for (const display of displays) {
      const window = islandMaxFor(display);
      const chat = chatSizeInWindow(window);
      const tallest = Math.max(chat.height, SHAPE_MAX_HEIGHT) + 2 * SHADOW_PAD + fullList;
      expect(tallest).toBeLessThanOrEqual(window.height);
    }
  });

  it("still fits inside the full window with the widest roster on a small display", () => {
    const full = islandMaxFor(displays[2]);
    const rest = islandRestFrame(99);
    expect(rest.width).toBeLessThanOrEqual(full.width);
    expect(rest.height).toBeLessThanOrEqual(full.height);
  });
});

describe("islandFrameFor: the window is only what the moment needs", () => {
  const base = { small: false, agents: 0, suggestions: false };
  const fits = (shape: { width: number; height: number }, frame: { width: number; height: number }) => {
    expect(frame.width).toBeGreaterThanOrEqual(shape.width + 2 * SHADOW_PAD);
    expect(frame.height).toBeGreaterThanOrEqual(shape.height + 2 * SHADOW_PAD);
  };
  const small = islandRestFrame(0);

  it("holds a whole spoken turn up to the answer in one window", () => {
    const moments = [
      { face: "idle" as const, shape: IDLE_SHAPE, small: false },
      { face: "idle" as const, shape: hoverShapeFor(HOVER_BUTTONS_MAX), small: false },
      { face: "compose" as const, shape: miniShapeFor(true, 2), small: true },
      { face: "compose" as const, shape: { width: COMPACT_COMPOSE_WIDTH, height: 36 }, small: true },
    ];
    for (const m of moments) {
      const frame = islandFrameFor({ ...base, ...m });
      expect(frame).toEqual(small);
      fits(m.shape, frame);
    }
  });

  it("the composer and a short answer share a card a fraction of the display", () => {
    const composer = islandFrameFor({ ...base, face: "compose", shape: { width: ISLAND_WIDTH, height: 36 } });
    const short = islandFrameFor({ ...base, face: "answer", shape: { width: ISLAND_WIDTH, height: 120 } });
    expect(short).toEqual(composer);
    fits({ width: ISLAND_WIDTH, height: composerHeightFor(COMPOSER_MAX_TEXT_PX, 3, true) }, composer);
    expect((composer.width * composer.height) / (1440 * 900)).toBeLessThan(0.08);
  });

  it("a long answer gets the tall card, never more", () => {
    const tall = islandFrameFor({ ...base, face: "component", shape: { width: ISLAND_WIDTH, height: 300 } });
    fits({ width: ISLAND_WIDTH, height: SHAPE_MAX_HEIGHT }, tall);
    expect((tall.width * tall.height) / (1440 * 900)).toBeLessThan(0.16);
  });

  it("the chat face has no room beside it that nothing is using", () => {
    const shape = { width: 864, height: 540 };
    const chat = islandFrameFor({ ...base, face: "chat", shape });
    fits(shape, chat);
    expect(chat.width).toBe(shape.width + 2 * SHADOW_PAD);
    expect(chat.width).toBeLessThan(islandMaxFor(displaysForFrame).width);
    const withRoster = islandFrameFor({ ...base, face: "chat", shape, agents: 3 });
    expect(withRoster.width).toBe(chat.width + 2 * (ROSTER_GAP + rosterWidthFor(3)));
  });

  it("makes room for the suggestions only while they are open", () => {
    const shut = islandFrameFor({ ...base, face: "compose", shape: { width: ISLAND_WIDTH, height: 36 } });
    const open = islandFrameFor({ ...base, face: "compose", shape: { width: ISLAND_WIDTH, height: 36 }, suggestions: true });
    expect(open.height).toBe(shut.height + SUGGESTION_ROOM);
  });

  it("still holds a shape that outgrows the small window", () => {
    const shape = { width: 400, height: 90 };
    fits(shape, islandFrameFor({ ...base, face: "compose", shape, small: true }));
  });
});

describe("small bar", () => {
  const base = { face: "compose" as const, composerActive: false, livePartials: false };
  it("is the small bar while listening, working, on an error and while speaking", () => {
    for (const state of [
      UI.BAR_STATES_LISTENING,
      UI.BAR_STATES_DICTATING,
      UI.BAR_STATES_TRANSCRIBING,
      UI.BAR_STATES_LOADING,
      UI.BAR_STATES_AGENT_RESPONDING,
      UI.BAR_STATES_ERROR,
      UI.BAR_STATES_SPEAKING,
    ]) {
      expect(composeIsCompact({ ...base, state }), state).toBe(true);
    }
  });
  it("is the full box while writing: a draft, the caret, or Rust's input state", () => {
    expect(composeIsCompact({ ...base, state: UI.BAR_STATES_LOADING, composerActive: true })).toBe(false);
    expect(composeIsCompact({ ...base, state: UI.BAR_STATES_INPUT })).toBe(false);
  });
  it("is the full box while recording when dictated text shows as you speak", () => {
    expect(composeIsCompact({ ...base, state: UI.BAR_STATES_LISTENING, livePartials: true })).toBe(false);
    // The setting is about words while you speak; work and errors stay small.
    expect(composeIsCompact({ ...base, state: UI.BAR_STATES_LOADING, livePartials: true })).toBe(true);
  });
  it("only applies to the compose face", () => {
    expect(composeIsCompact({ ...base, face: "answer", state: UI.BAR_STATES_LOADING })).toBe(false);
  });
  it("narrows the shape without changing its height", () => {
    const full = shapeFor("compose", { hovered: false, composerHeight: 36, contentHeight: 0 });
    const small = shapeFor("compose", { hovered: false, compact: true, composerHeight: 36, contentHeight: 0 });
    expect(small.width).toBe(COMPACT_COMPOSE_WIDTH);
    expect(small.width).toBeLessThan(full.width);
    expect(small.height).toBe(full.height);
  });
});

describe("placeholder", () => {
  const base = {
    transcriptionText: "",
    spokenText: "",
    currentError: null,
    working: false,
    answerShown: false,
  };
  const say = (state: string, extra: Partial<Parameters<typeof composerPlaceholder>[0]> = {}) =>
    composerPlaceholder({ ...base, state, ...extra });

  it("says what is happening, in sentence case", () => {
    expect(say(UI.BAR_STATES_DEFAULT).text).toBe("Ask Juno");
    expect(say(UI.BAR_STATES_INPUT, { answerShown: true }).text).toBe("Follow up");
    expect(say(UI.BAR_STATES_LISTENING).text).toBe("Listening…");
    expect(say(UI.BAR_STATES_TRANSCRIBING).text).toBe("Transcribing…");
    expect(say(UI.BAR_STATES_SUBMITTING).text).toBe("Sending…");
    expect(say(UI.BAR_STATES_LOADING).text).toBe("Thinking…");
    expect(say(UI.BAR_STATES_LOADING, { runningTool: "Reading the page" }).text).toBe("Reading the page");
    expect(say(UI.BAR_STATES_STOPPING).text).toBe("Stopping…");
    expect(say(UI.BAR_STATES_ERROR, { currentError: "Connection unavailable" })).toEqual({
      text: "Connection unavailable",
      tone: "error",
    });
  });

  it("shows your words live while the mic is open", () => {
    expect(say(UI.BAR_STATES_LISTENING, { transcriptionText: "Send the draft" })).toEqual({
      text: "Send the draft",
      tone: "live",
    });
    expect(
      say(UI.BAR_STATES_TRANSCRIBING, { transcriptionText: "Send the", transcriptionProvisional: true }),
    ).toEqual({ text: "Send the", tone: "provisional" });
  });

  it("speaks the spoken sentence when there is no answer to read, and names the driving", () => {
    expect(say(UI.BAR_STATES_SPEAKING, { spokenText: "Here you go." }).text).toBe("Here you go.");
    expect(say(UI.BAR_STATES_SPEAKING, { spokenText: "Here you go.", answerShown: true }).text).toBe("Follow up");
    expect(say(UI.BAR_STATES_LOADING, { drivingLabel: "using the mouse" }).text).toBe("Juno is using the mouse");
  });
});

describe("stop control", () => {
  const stop = (extra: Partial<Parameters<typeof stopControl>[0]>) =>
    stopControl({ face: "compose", state: UI.BAR_STATES_INPUT, working: false, driving: false, ...extra });

  it("is named for what it stops", () => {
    expect(stop({ state: UI.BAR_STATES_LISTENING })).toBe("cancel");
    expect(stop({ state: UI.BAR_STATES_TRANSCRIBING, provisional: true })).toBe("cancel");
    expect(stop({ state: UI.BAR_STATES_LOADING, working: true })).toBe("stop");
    expect(stop({ driving: true })).toBe("stop");
    expect(stop({})).toBe("close");
    expect(STOP_LABELS.cancel).toBe("Cancel without sending");
    expect(STOP_LABELS.stop).toBe("Stop Juno");
  });

  it("leaves an answer with nothing running to its own close control", () => {
    expect(stop({ face: "answer", state: UI.BAR_STATES_DEFAULT })).toBeNull();
  });
});

describe("linger", () => {
  const run = (extra: Partial<Parameters<typeof lingerShouldRun>[0]>) =>
    lingerShouldRun({
      face: "answer",
      streaming: false,
      working: false,
      approvalPending: false,
      composerEngaged: false,
      ...extra,
    });

  it("counts on a finished answer or component only", () => {
    expect(run({})).toBe(true);
    expect(run({ face: "component" })).toBe(true);
    expect(run({ face: "compose" })).toBe(false);
    expect(run({ face: "idle" })).toBe(false);
  });

  it("never while it streams, Juno works, a tool waits, or the composer is in use", () => {
    expect(run({ streaming: true })).toBe(false);
    expect(run({ working: true })).toBe(false);
    expect(run({ approvalPending: true })).toBe(false);
    expect(run({ composerEngaged: true })).toBe(false);
  });
});

describe("dot", () => {
  it("speaks the language: blue is Juno listening, green is your words, red is failure", () => {
    expect(dotFor(UI.BAR_STATES_LISTENING).color).toBe("#0A84FF");
    expect(dotFor(UI.BAR_STATES_DICTATING).color).toBe("#30D158");
    expect(dotFor(UI.BAR_STATES_ERROR).color).toBe("#FF453A");
    expect(dotFor(UI.BAR_STATES_ERROR).motion).toBe("shake");
    expect(dotFor(UI.BAR_STATES_LOADING).motion).toBe("orbit");
    expect(dotFor(UI.BAR_STATES_DEFAULT).motion).toBe("slow");
  });

  it("has a look for every state", () => {
    for (const state of EVERY_STATE) {
      const d = dotFor(state);
      expect(d.color).toMatch(/^#/);
      expect(d.opacity).toBeGreaterThan(0);
    }
  });
});

describe("words", () => {
  const base = {
    transcriptionText: "",
    spokenText: "",
    currentError: null,
    question: "",
  };

  it("shows nothing while resting and typing", () => {
    expect(wordsFor({ ...base, state: UI.BAR_STATES_DEFAULT })).toBeNull();
    expect(wordsFor({ ...base, state: UI.BAR_STATES_INPUT })).toBeNull();
  });

  it("shows your words as you speak, and a quiet label before any arrive", () => {
    expect(wordsFor({ ...base, state: UI.BAR_STATES_LISTENING })).toEqual({ text: "Listening", tone: "dim" });
    expect(
      wordsFor({ ...base, state: UI.BAR_STATES_LISTENING, transcriptionText: "Send the draft" }),
    ).toEqual({ text: "Send the draft", tone: "live" });
    expect(
      wordsFor({
        ...base,
        state: UI.BAR_STATES_DICTATING,
        transcriptionText: "Send the",
        transcriptionProvisional: true,
      }),
    ).toEqual({ text: "Send the", tone: "provisional" });
  });

  it("keeps what you asked in view while Juno works, and names a running tool", () => {
    expect(wordsFor({ ...base, state: UI.BAR_STATES_SUBMITTING, question: "Send it" })).toEqual({
      text: "Send it",
      tone: "dim",
    });
    expect(
      wordsFor({ ...base, state: UI.BAR_STATES_LOADING, question: "Send it", runningTool: "Reading the page" }),
    ).toEqual({ text: "Reading the page", tone: "plain" });
    expect(wordsFor({ ...base, state: UI.BAR_STATES_LOADING })).toEqual({ text: "Thinking…", tone: "dim" });
  });

  it("says what went wrong, in red, and stays in sentence case", () => {
    expect(wordsFor({ ...base, state: UI.BAR_STATES_ERROR, currentError: "Connection unavailable" })).toEqual({
      text: "Connection unavailable",
      tone: "error",
    });
    expect(wordsFor({ ...base, state: UI.BAR_STATES_STOPPING })?.text).toBe("Stopping");
    expect(wordsFor({ ...base, state: UI.BAR_STATES_SUCCESS })?.text).toBe("Done");
  });

  it("the driving label wins over everything", () => {
    expect(wordsFor({ ...base, state: UI.BAR_STATES_LISTENING, drivingLabel: "using the mouse" })).toEqual({
      text: "using the mouse",
      tone: "plain",
    });
  });
});


describe("latestTurn", () => {
  const user = (content: string): ChatMessage => ({ role: "user", content, timestamp: 1 });
  const assistant = (content: string, extra: Partial<ChatMessage> = {}): ChatMessage => ({
    role: "assistant",
    content,
    timestamp: 2,
    ...extra,
  });
  const tool = (content: string, extra: Partial<ChatMessage> = {}): ChatMessage => ({
    role: "tool_call_request",
    content,
    tool_name: "browser",
    tool_id: "t1",
    ...extra,
  });

  it("is the last question and everything since it", () => {
    const turn = latestTurn([
      user("First"),
      assistant("Old answer", { messageId: "m1" }),
      user("Second"),
      assistant("New answer", { messageId: "m2" }),
    ]);
    expect(turn.question).toBe("Second");
    expect(turn.answer?.messageId).toBe("m2");
    expect(turn.approval).toBeNull();
    expect(turn.runningTool).toBeNull();
  });

  it("finds a tool waiting on you, and a tool still running", () => {
    expect(latestTurn([user("Go"), tool("open the page", { approval_state: "pending" })]).approval?.content).toBe(
      "open the page",
    );
    expect(latestTurn([user("Go"), tool("Reading the page")]).runningTool).toBe("Reading the page");
    expect(latestTurn([user("Go"), tool("Reading the page", { success: true })]).runningTool).toBeNull();
    expect(latestTurn([user("Go"), tool("Reading", { approval_state: "denied" })]).runningTool).toBeNull();
  });

  it("counts a spoken-only reply as an answer, and ignores notices", () => {
    const spoken = assistant("", {
      messageId: "s",
      tts_metadata: { has_spoken_content: true, tts_parts: ["Done."], total_spoken_text: "Done." },
    });
    expect(latestTurn([user("Go"), spoken]).answer?.messageId).toBe("s");
    expect(latestTurn([user("Go"), assistant("Welcome to Juno", { notice: true })]).answer).toBeNull();
  });

  it("keys an answer by its message id so growth is not a new answer", () => {
    const a = latestTurn([user("Go"), assistant("Hel", { messageId: "m" })]);
    const b = latestTurn([user("Go"), assistant("Hello", { messageId: "m" })]);
    expect(answerKey(a)).toBe(answerKey(b));
    expect(answerKey(latestTurn([]))).toBe("");
  });
});

describe("the mini voice capsule", () => {
  const base = { face: "compose" as const, compact: true };
  it("is listening or transcribing in the small bar, and nothing else", () => {
    expect(miniVoiceFor({ ...base, state: UI.BAR_STATES_LISTENING })).toBe("listening");
    expect(miniVoiceFor({ ...base, state: UI.BAR_STATES_DICTATING })).toBe("listening");
    expect(miniVoiceFor({ ...base, state: UI.BAR_STATES_TRANSCRIBING, provisional: true })).toBe("listening");
    expect(miniVoiceFor({ ...base, state: UI.BAR_STATES_TRANSCRIBING })).toBe("transcribing");
    expect(miniVoiceFor({ ...base, state: UI.BAR_STATES_LOADING })).toBeNull();
    expect(miniVoiceFor({ ...base, state: UI.BAR_STATES_ERROR })).toBeNull();
    expect(miniVoiceFor({ ...base, compact: false, state: UI.BAR_STATES_LISTENING })).toBeNull();
    expect(miniVoiceFor({ face: "chat", compact: true, state: UI.BAR_STATES_LISTENING })).toBeNull();
  });
  it("is smaller than the small bar at rest, and grows only for its controls", () => {
    const rest = shapeFor("compose", { hovered: false, compact: true, composerHeight: 36, contentHeight: 0, mini: { revealed: false, buttons: 2 } });
    expect(rest).toEqual(MINI_SHAPE);
    expect(rest.width).toBeLessThan(COMPACT_COMPOSE_WIDTH);
    expect(miniShapeFor(true, 2).width).toBeGreaterThan(MINI_SHAPE.width);
    expect(miniShapeFor(true, 2).width).toBeLessThan(COMPACT_COMPOSE_WIDTH);
    expect(miniShapeFor(true, 0)).toEqual(MINI_SHAPE);
    // The rest is too thin for a 24px control: revealed, it is the hover capsule's height.
    expect(miniShapeFor(true, 2).height).toBe(HOVER_SHAPE.height);
    expect(miniShapeFor(true, 2).radius).toBe(HOVER_SHAPE.radius);
  });
});
