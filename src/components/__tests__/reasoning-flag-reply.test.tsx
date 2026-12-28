/**
 * The reply Rust writes when Claude declines a turn as a request for its
 * reasoning (`agent/reasoning_flag.rs`): a plain line and a "Start new chat"
 * button. The press moves to a new conversation and sends nothing.
 */
import { act, fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const calls = vi.hoisted(() => [] as string[]);
const fail = vi.hoisted(() => ({ on: false }));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async (command: string) => {
    calls.push(command);
    if (fail.on) throw new Error("no");
  }),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
  emit: vi.fn(async (event: string) => {
    calls.push(event);
  }),
}));

import { MixedContentRenderer } from "@/components/ui/mixed-content-renderer";

const LINE =
  "Claude mistook that for a request to see its private reasoning, so it didn't answer. Start a new chat and ask again.";
const REPLY = `${LINE}\n\n<NewChatButton label="Start new chat" primary />`;

describe("the reply to a flagged turn", () => {
  beforeEach(() => {
    calls.length = 0;
    fail.on = false;
  });

  it("starts a new chat and sends nothing", async () => {
    render(<MixedContentRenderer content={REPLY} isStreaming={false} />);
    expect(screen.getByText(LINE)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Start new chat" }));
    await act(async () => {});
    // Rust moves first, so the view is never cleared over the old conversation.
    expect(calls).toEqual(["new_conversation", "new-chat-requested"]);
  });

  it("says so when it cannot, and leaves the chat alone", async () => {
    fail.on = true;
    render(<MixedContentRenderer content={REPLY} isStreaming={false} />);
    fireEvent.click(screen.getByRole("button", { name: "Start new chat" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Could not start a new chat");
    expect(calls).toEqual(["new_conversation"]);
    expect(screen.getByRole("button", { name: "Start new chat" })).toBeEnabled();
  });
});
