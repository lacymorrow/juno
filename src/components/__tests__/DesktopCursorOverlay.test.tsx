import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { EVENTS } from "@/lib/constants.generated";
import { FADE_OUT_MS, FOREGROUND_LINGER_MS, GHOST_IDLE_MS } from "@/lib/agentCursor";

// Capture every handler the overlay registers, so a test can play the part of
// the Rust backend and emit events at it.
const handlers = new Map<string, (payload: unknown) => void>();
vi.mock("@/hooks/useEventListener", () => ({
  useEventListener: (event: string, handler: (payload: unknown) => void) => {
    handlers.set(event, handler);
  },
}));

import { DesktopCursorOverlay } from "../DesktopCursorOverlay";

function emit(event: string, payload: unknown) {
  const handler = handlers.get(event);
  if (!handler) throw new Error(`overlay does not listen for ${event}`);
  act(() => handler(payload));
}

function cursorEl(container: HTMLElement, id: string): HTMLElement | null {
  return container.querySelector(`[data-agent-cursor="${id}"]`);
}

function translate(el: HTMLElement): [number, number] {
  const m = /translate3d\((-?[\d.]+)px, (-?[\d.]+)px/.exec(el.style.transform);
  if (!m) throw new Error(`no translate in ${el.style.transform}`);
  return [Number(m[1]), Number(m[2])];
}

describe("DesktopCursorOverlay", () => {
  beforeEach(() => {
    handlers.clear();
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("listens for the events Rust sends", () => {
    render(<DesktopCursorOverlay />);
    for (const event of [
      EVENTS.UI_AGENT_CURSOR_UPDATE,
      EVENTS.UI_AGENT_CURSOR_REMOVE,
      EVENTS.UI_AGENT_CURSOR_SHAPE,
    ]) {
      expect(handlers.has(event), event).toBe(true);
    }
  });

  it("an agent action makes the overlay visible at the right place", () => {
    const { container } = render(<DesktopCursorOverlay />);
    expect(cursorEl(container, "s1")).toBeNull();

    // Background action on a display to the left of the primary.
    emit(EVENTS.UI_AGENT_CURSOR_UPDATE, {
      agent_id: "s1",
      x: -1500,
      y: 400,
      state: "clicking",
      color: "#0A84FF",
      foreground: false,
      origin_x: -1920,
      origin_y: 0,
    });

    const el = cursorEl(container, "s1");
    expect(el).not.toBeNull();
    expect(el!.style.opacity).toBe("1");
    expect(el!.dataset.look).toBe("ghost");
    // Ghost arrow hotspot is (3, 2): the tip sits on (-1500 + 1920, 400).
    expect(translate(el!)).toEqual([420 - 3, 400 - 2]);
    // A ghost arrow is drawn, tinted glow behind it in the chosen color.
    expect(el!.querySelector("img")).not.toBeNull();
    const tint = el!.querySelector<HTMLElement>(".juno-glow-tint");
    expect(tint?.style.backgroundColor).toBe("rgb(10, 132, 255)");
    // The click pulses.
    expect(el!.querySelector(".juno-glow--pulse")).not.toBeNull();
  });

  it("names the session and its step on a tag beside the cursor (LAC-9902)", () => {
    const { container } = render(<DesktopCursorOverlay />);
    emit(EVENTS.UI_AGENT_CURSOR_UPDATE, {
      agent_id: "s1",
      x: 500,
      y: 300,
      state: "clicking",
      color: "#FF9F0A",
      foreground: false,
      origin_x: 0,
      origin_y: 0,
      label: { name: "Figma export", step: "Clicking Export", needs_you: false },
    });
    const tag = cursorEl(container, "s1")!.querySelector<HTMLElement>(".juno-cursor-tag");
    expect(tag).not.toBeNull();
    expect(tag!.textContent).toBe("Figma exportClicking Export");
    expect(tag!.getAttribute("aria-label")).toBe("Figma export: Clicking Export");
    // A live region would announce every step (LAC-10122).
    expect(tag!.getAttribute("role")).toBe("img");
    expect(tag!.getAttribute("aria-live")).toBeNull();
    expect(tag!.dataset.needsYou).toBe("false");
    // Black pill, the island hover pill's height and radius.
    expect(tag!.style.background).toBe("rgb(0, 0, 0)");
    expect(tag!.style.height).toBe("28px");
    expect(tag!.style.borderRadius).toBe("14px");
    // The ghost arrow wears the session color.
    const arrow = cursorEl(container, "s1")!.querySelector("img")!;
    expect(decodeURIComponent(arrow.getAttribute("src")!)).toContain('fill="#FF9F0A"');

    // Needs you: the tag turns solid in the session color.
    emit(EVENTS.UI_AGENT_CURSOR_UPDATE, {
      agent_id: "s1",
      x: 500,
      y: 300,
      state: "idle",
      color: "#FF9F0A",
      foreground: false,
      origin_x: 0,
      origin_y: 0,
      label: { name: "Stripe", step: "needs you: sign in", needs_you: true },
    });
    const solid = cursorEl(container, "s1")!.querySelector<HTMLElement>(".juno-cursor-tag")!;
    expect(solid.dataset.needsYou).toBe("true");
    expect(solid.style.background).toBe("rgb(255, 159, 10)");
    expect(solid.textContent).toBe("!Stripeneeds you: sign in");
  });

  it("keeps a cursor that needs the person on screen however long they take (LAC-9904)", () => {
    const { container } = render(<DesktopCursorOverlay />);
    const waiting = (agent_id: string, foreground: boolean) =>
      emit(EVENTS.UI_AGENT_CURSOR_UPDATE, {
        agent_id,
        x: 500,
        y: 300,
        state: "idle",
        color: "#FF9F0A",
        foreground,
        origin_x: 0,
        origin_y: 0,
        label: { name: "Stripe", step: "needs you: sign in", needs_you: true },
      });
    waiting("ghost", false);
    waiting("glow", true);
    act(() => {
      vi.advanceTimersByTime(GHOST_IDLE_MS * 4);
    });
    expect(cursorEl(container, "ghost")!.style.opacity).not.toBe("0");
    expect(cursorEl(container, "glow")!.style.opacity).not.toBe("0");

    // The wait ends: the ordinary idle fade applies again.
    emit(EVENTS.UI_AGENT_CURSOR_UPDATE, {
      agent_id: "ghost",
      x: 500,
      y: 300,
      state: "idle",
      color: "#FF9F0A",
      foreground: false,
      origin_x: 0,
      origin_y: 0,
      label: { name: "Stripe", step: "Signing in", needs_you: false },
    });
    act(() => {
      vi.advanceTimersByTime(GHOST_IDLE_MS + 1);
    });
    expect(cursorEl(container, "ghost")!.style.opacity).toBe("0");
  });

  it("draws no tag for a cursor no session owns", () => {
    const { container } = render(<DesktopCursorOverlay />);
    emit(EVENTS.UI_AGENT_CURSOR_UPDATE, {
      agent_id: "agent-1",
      x: 500,
      y: 300,
      state: "moving",
      color: "#0A84FF",
      foreground: false,
      origin_x: 0,
      origin_y: 0,
    });
    expect(cursorEl(container, "agent-1")).not.toBeNull();
    expect(container.querySelector(".juno-cursor-tag")).toBeNull();
  });

  it("glows behind the real cursor in its own shape when Juno moves it", () => {
    const { container } = render(<DesktopCursorOverlay />);
    emit(EVENTS.UI_AGENT_CURSOR_SHAPE, {
      image: "data:image/png;base64,AA==",
      hotspot_x: 4,
      hotspot_y: 9,
      width: 9,
      height: 18,
    });
    emit(EVENTS.UI_AGENT_CURSOR_UPDATE, {
      agent_id: "s1",
      x: 200,
      y: 100,
      state: "moving",
      color: "#30D158",
      foreground: true,
      origin_x: 0,
      origin_y: 0,
    });

    const el = cursorEl(container, "s1")!;
    expect(el.dataset.look).toBe("glow");
    // No second arrow over the real one.
    expect(el.querySelector("img")).toBeNull();
    expect(translate(el)).toEqual([200 - 4, 100 - 9]);
    expect(el.style.width).toBe("9px");
    // Same frame as the move: no glide on the glow.
    expect(el.style.transition).not.toContain("transform");
    const tint = el.querySelector<HTMLElement>(".juno-glow-tint")!;
    expect(tint.style.maskImage || tint.style.webkitMaskImage).toContain("data:image/png");

    // The person takes their cursor back; the glow does not stay behind.
    act(() => {
      vi.advanceTimersByTime(FOREGROUND_LINGER_MS + 1);
    });
    expect(cursorEl(container, "s1")!.style.opacity).toBe("0");
  });

  it("keeps the ghost until Juno lets go, then fades it out", () => {
    const { container } = render(<DesktopCursorOverlay />);
    emit(EVENTS.UI_AGENT_CURSOR_UPDATE, {
      agent_id: "s1",
      x: 10,
      y: 10,
      state: "idle",
      color: "#0A84FF",
      foreground: false,
      origin_x: 0,
      origin_y: 0,
    });
    act(() => {
      vi.advanceTimersByTime(FOREGROUND_LINGER_MS * 4);
    });
    expect(cursorEl(container, "s1")!.style.opacity).toBe("1");

    emit(EVENTS.UI_AGENT_CURSOR_REMOVE, { agent_id: "s1" });
    expect(cursorEl(container, "s1")!.style.opacity).toBe("0");
    act(() => {
      vi.advanceTimersByTime(FADE_OUT_MS + 1);
    });
    expect(cursorEl(container, "s1")).toBeNull();
  });

  it("the tag text follows a click, then a key press, with no cursor move (LAC-10402)", () => {
    const { container } = render(<DesktopCursorOverlay />);
    const id = "claude-cli:abcd1234";
    const base = { agent_id: id, x: 200, y: 300, color: "#0A84FF", foreground: true };
    const tag = () => container.querySelector(".juno-cursor-tag")?.getAttribute("aria-label");

    emit(EVENTS.UI_AGENT_CURSOR_UPDATE, {
      ...base,
      state: "clicking",
      label: { name: "Calculator", step: "Using computer/left click" },
    });
    expect(tag()).toBe("Calculator: Using computer/left click");
    const [x, y] = translate(cursorEl(container, id) as HTMLElement);

    emit(EVENTS.UI_AGENT_CURSOR_UPDATE, {
      ...base,
      state: "clicking",
      label_only: true,
      label: { name: "Calculator", step: "Using computer/press key()" },
    });
    expect(tag()).toBe("Calculator: Using computer/press key()");
    expect(container.querySelector(".juno-cursor-tag")?.textContent).toContain("press key()");
    expect(translate(cursorEl(container, id) as HTMLElement)).toEqual([x, y]);
  });
});
