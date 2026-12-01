import { act, renderHook, waitFor } from "@testing-library/react";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { useDraft } from "@/hooks/useDraft";
import { COMMANDS, EVENTS } from "@/lib/constants.generated";

const invoke = vi.fn();
const handlers = new Map<string, (payload: unknown) => void>();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invoke(...args),
}));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ label: "main" }),
}));
vi.mock("@/hooks/useEventListener", () => ({
  useEventListener: (name: string, handler: (payload: unknown) => void) => {
    handlers.set(name, handler);
  },
}));

const draft = (over: Record<string, unknown> = {}) => ({
  conversationId: "one",
  text: "",
  images: [],
  source: null,
  ...over,
});

const saves = () =>
  invoke.mock.calls
    .filter(([command]) => command === COMMANDS.DRAFTS_SAVE_DRAFT)
    .map(([, args]) => args);

/** Rust's answer to `get_draft`, held until the test gives it. */
let answer: (value: unknown) => void;

beforeEach(() => {
  handlers.clear();
  invoke.mockReset();
  invoke.mockImplementation((command: string) =>
    command === COMMANDS.DRAFTS_GET_DRAFT
      ? new Promise((resolve) => {
          answer = resolve;
        })
      : Promise.resolve(),
  );
});

function box(onRestore?: (text: string) => void) {
  return renderHook(() => {
    const [text, setText] = useState("");
    const [images, setImages] = useState<string[]>([]);
    useDraft(text, setText, { images, replace: setImages }, onRestore);
    return { text, setText, images, setImages };
  });
}

const give = (value: unknown) => act(async () => answer(value));
const tell = (value: unknown) =>
  act(async () => {
    const handler = handlers.get(EVENTS.MESSAGES_DRAFT_CHANGED);
    if (!handler) throw new Error("not listening for drafts");
    handler(value);
  });

describe("useDraft", () => {
  it("puts the saved draft back without saving it again", async () => {
    const onRestore = vi.fn();
    const { result } = box(onRestore);
    await give(draft({ text: "half a thought", images: ["data:image/png;base64,AA=="] }));
    expect(result.current.text).toBe("half a thought");
    expect(result.current.images).toEqual(["data:image/png;base64,AA=="]);
    expect(onRestore).toHaveBeenCalledWith("half a thought");
    expect(saves()).toEqual([]);
  });

  it("saves each change under the conversation, and an emptied box", async () => {
    const { result } = box();
    await give(draft());
    act(() => result.current.setText("h"));
    act(() => result.current.setText("hi"));
    act(() => result.current.setText(""));
    expect(saves()).toEqual([
      { conversationId: "one", text: "h", images: null },
      { conversationId: "one", text: "hi", images: null },
      { conversationId: "one", text: "", images: null },
    ]);
  });

  it("sends pictures only when they change", async () => {
    const { result } = box();
    await give(draft({ text: "look" }));
    act(() => result.current.setImages(["data:image/png;base64,AA=="]));
    expect(saves()).toEqual([
      { conversationId: "one", text: "look", images: ["data:image/png;base64,AA=="] },
    ]);
  });

  it("keeps what was typed before Rust answered", async () => {
    const { result } = box();
    act(() => result.current.setText("quick"));
    expect(saves()).toEqual([]);
    await give(draft({ text: "older" }));
    await waitFor(() => expect(saves()).toHaveLength(1));
    expect(result.current.text).toBe("quick");
    expect(saves()[0]).toEqual({ conversationId: "one", text: "quick", images: null });
  });

  it("swaps drafts with the conversation and leaves the old one saved", async () => {
    const { result } = box();
    await give(draft());
    act(() => result.current.setText("for the first"));
    await tell(draft({ conversationId: "two", text: "for the second" }));
    expect(result.current.text).toBe("for the second");
    await tell(draft({ conversationId: "three" }));
    expect(result.current.text).toBe("");
    // Nothing was written but the one thing typed.
    expect(saves()).toHaveLength(1);
    act(() => result.current.setText("third"));
    expect(saves()[1]).toMatchObject({ conversationId: "three", text: "third" });
  });

  it("follows another window in the same conversation only", async () => {
    const { result } = box();
    await give(draft());
    await tell(draft({ text: "typed in the bar", images: null, source: "floating-bar" }));
    expect(result.current.text).toBe("typed in the bar");
    await tell(draft({ conversationId: "two", text: "elsewhere", source: "floating-bar" }));
    await tell(draft({ text: "my own echo", source: "main" }));
    expect(result.current.text).toBe("typed in the bar");
    expect(saves()).toEqual([]);
  });

  it("ends on the newest of two updates that arrive together", async () => {
    const { result } = box();
    await give(draft());
    await act(async () => {
      const handler = handlers.get(EVENTS.MESSAGES_DRAFT_CHANGED);
      if (!handler) throw new Error("not listening for drafts");
      handler(draft({ text: "x", images: null, source: "floating-bar" }));
      handler(draft({ text: "", images: null, source: "floating-bar" }));
    });
    expect(result.current.text).toBe("");
    expect(saves()).toEqual([]);
  });

  it("empties the box when its text is sent from somewhere else", async () => {
    const { result } = box();
    await give(draft({ text: "send me " }));
    const submitted = (content: string) =>
      act(async () => {
        const handler = handlers.get(EVENTS.MESSAGES_USER_MESSAGE_SUBMITTED);
        if (!handler) throw new Error("not listening for sent messages");
        handler({ content });
      });
    await submitted("something said aloud");
    expect(result.current.text).toBe("send me ");
    await submitted("send me");
    expect(result.current.text).toBe("");
    expect(saves()).toEqual([{ conversationId: "one", text: "", images: null }]);
  });

  it("leaves the box alone when the answer is not a draft", async () => {
    const { result } = box();
    await give({ success: true });
    act(() => result.current.setText("still works"));
    expect(result.current.text).toBe("still works");
    expect(saves()).toEqual([]);
  });
});
