import { act, fireEvent, screen } from "@testing-library/react";
import { describe, expect, it, type Mock } from "vitest";
import { EVENTS, UI } from "@/lib/constants.generated";

interface Look {
  mount: () => unknown;
  /** Put the message box on screen, the way Rust does. */
  open: () => Promise<unknown>;
  invoke: Mock<(...args: unknown[]) => Promise<unknown>>;
  eventHandlers: Map<string, (payload: unknown) => void>;
}

/**
 * Cmd+Enter sends what the message box shows, and only while it is on screen.
 * Every look that binds the shortcut runs these.
 */
export function describeCommandEnter({ mount, open, invoke, eventHandlers }: Look) {
  /** Anything that asks Rust to send: a submit, or the retired bare "enter". */
  const sends = () =>
    invoke.mock.calls
      .filter(([command]) => command === "ui_handle_interaction")
      .map(
        ([, args]) =>
          (args as { interaction: { interaction_type: string; data?: unknown } }).interaction,
      )
      .filter((i) => [UI.INTERACTION_TYPES_SUBMIT, "enter"].includes(i.interaction_type as never))
      .map((i) => [i.interaction_type, i.data]);

  const submitted = (value: string) => [[UI.INTERACTION_TYPES_SUBMIT, { value }]];

  /** The box is filled by Rust: a restart, another window, another conversation. */
  const draftArrives = (text: string) =>
    act(async () => {
      const handler = eventHandlers.get(EVENTS.MESSAGES_DRAFT_CHANGED);
      if (!handler) throw new Error("not listening for drafts");
      handler({ conversationId: "one", text, images: [], source: null });
    });

  const commandEnter = (target: Element = document.body) =>
    act(async () => {
      fireEvent.keyDown(target, { key: "Enter", metaKey: true });
    });

  const textbox = () => screen.getByRole("textbox", { name: "Ask Juno" });

  describe("Cmd+Enter", () => {
    it("sends a restored draft as the box shows it", async () => {
      mount();
      await draftArrives("from yesterday");
      await open();
      await commandEnter();
      expect(sends()).toEqual(submitted("from yesterday"));
    });

    it("sends what replaced the typed text, once, never the typed text", async () => {
      mount();
      await open();
      act(() => textbox().focus());
      fireEvent.change(textbox(), { target: { value: "typed here" } });
      await draftArrives("edited in the chat window");
      await commandEnter(textbox());
      expect(sends()).toEqual(submitted("edited in the chat window"));
    });

    it("sends nothing from an empty box", async () => {
      mount();
      await open();
      act(() => textbox().focus());
      fireEvent.change(textbox(), { target: { value: "never mind" } });
      await draftArrives("");
      await commandEnter();
      expect(sends()).toEqual([]);
    });

    it("never sends a draft that is out of sight", async () => {
      mount();
      await draftArrives("put away");
      await commandEnter();
      expect(sends()).toEqual([]);
    });
  });
}
