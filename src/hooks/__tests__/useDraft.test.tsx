import { act, renderHook, waitFor } from "@testing-library/react";
import { useEffect, useState } from "react";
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

function box(onRestore?: () => void) {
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
    expect(onRestore).toHaveBeenCalled();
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

  it("says so when Rust left a picture out for being too big", async () => {
    const onSkipped = vi.fn();
    invoke.mockImplementation((command: string) =>
      command === COMMANDS.DRAFTS_GET_DRAFT
        ? new Promise((resolve) => {
            answer = resolve;
          })
        : Promise.resolve({ skipped: 1 }),
    );
    const { result } = renderHook(() => {
      const [text, setText] = useState("");
      const [images, setImages] = useState<string[]>([]);
      useDraft(text, setText, { images, replace: setImages }, undefined, onSkipped);
      return { setImages };
    });
    await give(draft());
    act(() => result.current.setImages(["data:image/png;base64,AA=="]));
    await waitFor(() => expect(onSkipped).toHaveBeenCalledWith(1));
  });

  it("stays quiet when nothing was left out", async () => {
    const onSkipped = vi.fn();
    invoke.mockImplementation((command: string) =>
      command === COMMANDS.DRAFTS_GET_DRAFT
        ? new Promise((resolve) => {
            answer = resolve;
          })
        : Promise.resolve({ skipped: 0 }),
    );
    const { result } = renderHook(() => {
      const [text, setText] = useState("");
      useDraft(text, setText, undefined, undefined, onSkipped);
      return { setText };
    });
    await give(draft());
    act(() => result.current.setText("hi"));
    await waitFor(() => expect(saves()).toHaveLength(1));
    expect(onSkipped).not.toHaveBeenCalled();
  });

  // LAC-9457 item 4. The Pill used to copy a non-empty `barState.inputValue`
  // (Rust's mirror, last written by another look) into its box on mount. That
  // reads as typing before Rust has answered, so it beat the saved draft.
  it("a mirror copied in on mount beats the saved draft (why the Pill stopped doing it)", async () => {
    const { result } = renderHook(() => {
      const [text, setText] = useState("");
      useEffect(() => {
        setText("stale mirror");
      }, []);
      useDraft(text, setText);
      return { text };
    });
    await give(draft({ text: "saved draft" }));
    await waitFor(() => expect(saves()).toHaveLength(1));
    expect(result.current.text).toBe("stale mirror");
    expect(saves()[0]).toMatchObject({ text: "stale mirror" });
  });

  it("without the copy, the saved draft is what the box shows", async () => {
    const { result } = box();
    await give(draft({ text: "saved draft" }));
    expect(result.current.text).toBe("saved draft");
    expect(saves()).toEqual([]);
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

  it("keeps the saved text when a picture is pasted before Rust answers", async () => {
    const { result } = box();
    act(() => result.current.setImages(["data:image/png;base64,AA=="]));
    await give(draft({ text: "older words", images: [] }));
    expect(result.current.text).toBe("older words");
    expect(result.current.images).toEqual(["data:image/png;base64,AA=="]);
    expect(saves()).toEqual([
      { conversationId: "one", text: "older words", images: ["data:image/png;base64,AA=="] },
    ]);
  });

  it("brings saved pictures back around text typed before Rust answers", async () => {
    const onRestore = vi.fn();
    const { result } = box(onRestore);
    act(() => result.current.setText("quick"));
    await give(draft({ text: "older", images: ["data:image/png;base64,AA=="] }));
    expect(result.current.text).toBe("quick");
    expect(result.current.images).toEqual(["data:image/png;base64,AA=="]);
    expect(saves()).toEqual([{ conversationId: "one", text: "quick", images: null }]);
  });

  it("reports a restored draft that is only pictures", async () => {
    const onRestore = vi.fn();
    box(onRestore);
    await give(draft({ images: ["data:image/png;base64,AA=="] }));
    expect(onRestore).toHaveBeenCalledTimes(1);
  });

  it("does not report an empty draft", async () => {
    const onRestore = vi.fn();
    box(onRestore);
    await give(draft());
    expect(onRestore).not.toHaveBeenCalled();
  });

  it("leaves the box alone when the answer is not a draft", async () => {
    const { result } = box();
    await give({ success: true });
    act(() => result.current.setText("still works"));
    expect(result.current.text).toBe("still works");
    expect(saves()).toEqual([]);
  });
});
