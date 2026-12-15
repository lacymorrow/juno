import { act, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { ChatContainerV2 } from "../chat/ChatContainerV2";
import type { ChatMessage } from "@/types/chat";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(() => Promise.resolve(undefined)),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
  emit: vi.fn(),
}));
vi.mock("@tauri-apps/plugin-process", () => ({ exit: vi.fn() }));
vi.mock("@/hooks/useEventListener", () => ({ useEventListener: vi.fn() }));
vi.mock("@/lib", () => ({ isDevelopment: vi.fn(async () => false) }));

const msg = (role: "user" | "assistant", content: string, n: number): ChatMessage => ({
  role,
  content,
  timestamp: n,
  messageId: `m${n}`,
});

const props = (conversation: ChatMessage[]) => ({
  conversation,
  copiedMessageId: null,
  onCopyResponse: vi.fn(),
  onShareResponse: vi.fn(),
  onExamplePromptSelect: vi.fn(),
});

let focused = true;
const setFocus = (value: boolean) => {
  focused = value;
  act(() => {
    window.dispatchEvent(new Event(value ? "focus" : "blur"));
  });
};

describe("New messages line", () => {
  beforeEach(() => {
    focused = true;
    vi.spyOn(document, "hasFocus").mockImplementation(() => focused);
    vi.mocked(invoke).mockReset();
    vi.mocked(invoke).mockImplementation((cmd: string) =>
      Promise.resolve(cmd === "conversation_unseen_since" ? 2 : undefined),
    );
  });

  const before = [msg("user", "hi", 1), msg("assistant", "hello", 2)];
  const after = [...before, msg("assistant", "while you were out", 3)];

  it("reports what was seen on leaving, and draws the line Rust names on return", async () => {
    const view = render(<ChatContainerV2 {...props(before)} />);
    setFocus(false);
    expect(invoke).toHaveBeenCalledWith("conversation_seen_commit", {
      count: 2,
      tailChars: 5,
    });

    view.rerender(<ChatContainerV2 {...props(after)} />);
    setFocus(true);

    await waitFor(() => expect(screen.getByRole("separator", { name: "New messages" })).toBeTruthy());
    expect(invoke).toHaveBeenCalledWith("conversation_unseen_since", {
      count: 3,
      tailChars: 18,
    });
  });

  it("draws the line above the first reply of a chat that was empty when the window blurred", async () => {
    // Rust says index 0 (the baseline was an empty conversation).
    vi.mocked(invoke).mockImplementation((cmd: string) =>
      Promise.resolve(cmd === "conversation_unseen_since" ? 0 : undefined),
    );
    Element.prototype.scrollIntoView = vi.fn();
    const sent = [{ role: "user", content: "story", timestamp: 1 } as ChatMessage];
    const replied: ChatMessage[] = [
      ...sent,
      { role: "assistant", content: "Once upon a harbor", timestamp: 2, messageId: "a2" },
    ];
    const view = render(<ChatContainerV2 {...props([])} />);
    setFocus(false);
    expect(invoke).toHaveBeenCalledWith("conversation_seen_commit", { count: 0, tailChars: 0 });

    view.rerender(<ChatContainerV2 {...props(sent)} />);
    // The first message later gains an id; same chat, not a switch.
    view.rerender(<ChatContainerV2 {...props(replied)} />);
    setFocus(true);

    await waitFor(() => expect(screen.getByRole("separator", { name: "New messages" })).toBeTruthy());
    const line = screen.getByRole("separator", { name: "New messages" });
    expect(line.nextElementSibling?.textContent ?? line.parentElement?.nextElementSibling?.textContent ?? "").toContain("harbor");
  });

  it("draws no line when Rust finds nothing new", async () => {
    vi.mocked(invoke).mockImplementation(() => Promise.resolve(null));
    render(<ChatContainerV2 {...props(before)} />);
    setFocus(false);
    setFocus(true);
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("conversation_unseen_since", expect.anything()));
    expect(screen.queryByRole("separator", { name: "New messages" })).toBeNull();
  });

  it("clears the line when the person sends", async () => {
    const view = render(<ChatContainerV2 {...props(before)} />);
    setFocus(false);
    view.rerender(<ChatContainerV2 {...props(after)} />);
    setFocus(true);
    await screen.findByRole("separator", { name: "New messages" });

    view.rerender(<ChatContainerV2 {...props([...after, msg("user", "thanks", 4)])} />);
    await waitFor(() => expect(screen.queryByRole("separator", { name: "New messages" })).toBeNull());
  });
  it("drops an answer that lands after the person sent", async () => {
    let resolve: (value: number) => void = () => {};
    vi.mocked(invoke).mockImplementation((cmd: string) =>
      cmd === "conversation_unseen_since"
        ? new Promise<number>((r) => {
            resolve = r;
          })
        : Promise.resolve(undefined),
    );
    const view = render(<ChatContainerV2 {...props(before)} />);
    setFocus(false);
    view.rerender(<ChatContainerV2 {...props(after)} />);
    setFocus(true);
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("conversation_unseen_since", expect.anything()));

    view.rerender(<ChatContainerV2 {...props([...after, msg("user", "thanks", 4)])} />);
    await act(async () => {
      resolve(2);
    });
    expect(screen.queryByRole("separator", { name: "New messages" })).toBeNull();
  });

  it("clears the line when the conversation changes", async () => {
    const view = render(<ChatContainerV2 {...props(before)} />);
    setFocus(false);
    view.rerender(<ChatContainerV2 {...props(after)} />);
    setFocus(true);
    await screen.findByRole("separator", { name: "New messages" });

    view.rerender(
      <ChatContainerV2 {...props([msg("user", "another chat", 10), msg("assistant", "sure", 11)])} />,
    );
    await waitFor(() => expect(screen.queryByRole("separator", { name: "New messages" })).toBeNull());
  });

  describe("scrolling to the line", () => {
    const scrollIntoView = vi.fn();
    beforeEach(() => {
      scrollIntoView.mockReset();
      Element.prototype.scrollIntoView = scrollIntoView;
    });

    it("scrolls to the line for a reader at the end", async () => {
      const view = render(<ChatContainerV2 {...props(before)} />);
      setFocus(false);
      view.rerender(<ChatContainerV2 {...props(after)} />);
      setFocus(true);
      await screen.findByRole("separator", { name: "New messages" });
      await waitFor(() => expect(scrollIntoView).toHaveBeenCalledTimes(1));
    });

    it("keeps the place of a reader who scrolled up", async () => {
      const view = render(<ChatContainerV2 {...props(before)} />);
      const scroller = document.querySelector("[role='log'] .overflow-y-auto") as HTMLElement | null;
      expect(scroller).not.toBeNull();
      if (scroller) {
        Object.defineProperty(scroller, "scrollHeight", { configurable: true, value: 2000 });
        Object.defineProperty(scroller, "clientHeight", { configurable: true, value: 400 });
        scroller.scrollTop = 0;
        // Past the grace window that treats a scroll as our own echo.
        const now = vi.spyOn(performance, "now").mockReturnValue(1e9);
        act(() => {
          scroller.dispatchEvent(new Event("scroll"));
        });
        now.mockRestore();
      }
      setFocus(false);
      view.rerender(<ChatContainerV2 {...props(after)} />);
      setFocus(true);
      await screen.findByRole("separator", { name: "New messages" });
      expect(scrollIntoView).not.toHaveBeenCalled();
    });
  });
});
