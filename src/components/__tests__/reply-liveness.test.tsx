/**
 * Controls in the transcript that stop meaning anything stop being clickable.
 *
 * LAC-9617: a QueryButton or Form in an older reply used to stay live for the
 * rest of the conversation, and a press sent a stale follow-up (ending any
 * run in progress). A bare <Button> the model wrote was a button bound to
 * nothing. The Stop / Continue row stayed pending after the question ended.
 */
import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { ChatContainerV2 } from "../chat/ChatContainerV2";
import { ChatMessageComponent } from "../ChatMessageV2";
import { waitFor } from "@testing-library/react";
import { MixedContentRenderer } from "@/components/ui/mixed-content-renderer";
import { ReplyContext } from "@/components/ui/reply-context";
import type { ChatMessage } from "@/types/chat";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(() => Promise.resolve(undefined)) }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
  emit: vi.fn(),
}));
vi.mock("@tauri-apps/plugin-process", () => ({ exit: vi.fn() }));
vi.mock("@/hooks/useEventListener", () => ({ useEventListener: vi.fn() }));
vi.mock("@/lib", () => ({ isDevelopment: vi.fn(async () => false) }));

const mockedInvoke = vi.mocked(invoke);

const user = (content: string, timestamp: number): ChatMessage => ({ role: "user", content, timestamp });
const reply = (content: string, timestamp: number, extra: Partial<ChatMessage> = {}): ChatMessage => ({
  role: "assistant",
  content,
  timestamp,
  isJsx: true,
  ...extra,
});

const COLOURS = `Pick a colour.

<Actions>
  <QueryButton query="Clay" primary />
  <QueryButton query="Slate" />
</Actions>`;

const REMINDER = `<Form title="New reminder" submit="Create reminder">
  <Field label="What"><Input name="what" /></Field>
</Form>`;

const renderChat = (conversation: ChatMessage[]) =>
  render(
    <ChatContainerV2
      conversation={conversation}
      copiedMessageId={null}
      onCopyResponse={vi.fn()}
      onShareResponse={vi.fn()}
      onExamplePromptSelect={vi.fn()}
    />,
  );

describe("a reply's follow-up buttons", () => {
  it("are live while the reply is the latest word", () => {
    renderChat([user("Paint the walls", 1), reply(COLOURS, 2)]);
    const clay = screen.getByRole("button", { name: "Clay" });
    expect(clay).not.toBeDisabled();
    fireEvent.click(clay);
    expect(mockedInvoke).toHaveBeenCalledWith("dispatch_query", {
      query: "Clay",
    });
  });

  it("go inert once the person has moved on, and a press sends nothing", () => {
    mockedInvoke.mockClear();
    renderChat([user("Paint the walls", 1), reply(COLOURS, 2), user("Actually, leave them", 3)]);
    for (const name of ["Clay", "Slate"]) {
      const button = screen.getByRole("button", { name });
      expect(button).toBeDisabled();
      expect(button).toHaveAttribute("data-state", "superseded");
      fireEvent.click(button);
    }
    expect(mockedInvoke).not.toHaveBeenCalledWith("dispatch_query", expect.anything());
  });

  it("go inert once Juno has answered again, and the newer reply's stay live", () => {
    renderChat([user("a", 1), reply(COLOURS, 2), user("b", 3), reply(COLOURS.replace(/Clay/g, "Moss"), 4)]);
    expect(screen.getByRole("button", { name: "Clay" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Moss" })).not.toBeDisabled();
  });

  it("are not live while the reply is still streaming", () => {
    renderChat([user("a", 1), reply(COLOURS, 2, { isStreaming: true })]);
    expect(screen.getByRole("button", { name: "Clay" })).toBeDisabled();
  });

  it("are not superseded by rows that are not turns", () => {
    renderChat([
      user("a", 1),
      reply(COLOURS, 2),
      { role: "system", content: "Connected.", timestamp: 3 },
    ]);
    expect(screen.getByRole("button", { name: "Clay" })).not.toBeDisabled();
  });
});

describe("a reply's form", () => {
  it("locks, controls and all, once the conversation has moved on", () => {
    const { container } = renderChat([user("Remind me", 1), reply(REMINDER, 2), user("Never mind", 3)]);
    const form = container.querySelector('[data-slot="agent-form"]');
    expect(form).toHaveAttribute("data-state", "superseded");
    expect(screen.getByRole("button", { name: "Create reminder" })).toBeDisabled();
    expect(container.querySelector('input[name="what"]')).toBeDisabled();
  });

  it("stays open while it is the latest word", () => {
    const { container } = renderChat([user("Remind me", 1), reply(REMINDER, 2)]);
    expect(container.querySelector('[data-slot="agent-form"]')).toHaveAttribute("data-state", "idle");
    expect(screen.getByRole("button", { name: "Create reminder" })).not.toBeDisabled();
  });
});

describe("controls that do not depend on the conversation", () => {
  it("stay live in a superseded reply", () => {
    renderChat([
      user("Where did it go?", 1),
      reply('<Actions><OpenButton path="~/Downloads" /><CopyButton text="ls" label="Copy command" /></Actions>', 2),
      user("Thanks", 3),
    ]);
    expect(screen.getByRole("button", { name: "Downloads" })).not.toBeDisabled();
    expect(screen.getByRole("button", { name: "Copy command" })).not.toBeDisabled();
  });
});

describe("a bare <Button> the model wrote", () => {
  it("is drawn disabled: it was never bound to anything", () => {
    render(<MixedContentRenderer content={'<Card><CardContent><Button>Do the thing</Button></CardContent></Card>'} />);
    const button = screen.getByRole("button", { name: "Do the thing" });
    expect(button).toBeDisabled();
    expect(button).toHaveAttribute("data-state", "inert");
  });
});

describe("outside the transcript", () => {
  it("a QueryButton with no reply around it is live", () => {
    render(<MixedContentRenderer content={'<Actions><QueryButton query="Say hi" /></Actions>'} />);
    expect(screen.getByRole("button", { name: "Say hi" })).not.toBeDisabled();
  });

  it("the context alone is enough to make it inert", () => {
    render(
      <ReplyContext.Provider value={{ current: false }}>
        <MixedContentRenderer content={'<Actions><QueryButton query="Say hi" /></Actions>'} />
      </ReplyContext.Provider>,
    );
    expect(screen.getByRole("button", { name: "Say hi" })).toBeDisabled();
  });
});

describe("a late answer to Stop or continue?", () => {
  const renderRow = (onContinuationUpdate: (id: string, state: "stopped" | "continued") => void) =>
    render(
      <ChatMessageComponent
        msg={reply("Agent has reached the maximum iteration limit.", 1, {
          isJsx: false,
          continuation_request_id: "req-late",
          continuation_state: "pending",
        })}
        index={0}
        copiedMessageId={null}
        onCopyResponse={vi.fn()}
        onShareResponse={vi.fn()}
        onContinuationUpdate={onContinuationUpdate}
      />,
    );

  it("settles the row to Stopped when the backend says the question has ended", async () => {
    mockedInvoke.mockResolvedValueOnce({ delivered: false });
    const onContinuationUpdate = vi.fn();
    renderRow(onContinuationUpdate);
    fireEvent.click(screen.getByRole("button", { name: /continue/i }));
    await waitFor(() => expect(onContinuationUpdate).toHaveBeenCalledWith("req-late", "stopped"));
    expect(onContinuationUpdate).not.toHaveBeenCalledWith("req-late", "continued");
  });

  it("reads Continued when the answer was delivered", async () => {
    mockedInvoke.mockResolvedValueOnce({ delivered: true });
    const onContinuationUpdate = vi.fn();
    renderRow(onContinuationUpdate);
    fireEvent.click(screen.getByRole("button", { name: /continue/i }));
    await waitFor(() => expect(onContinuationUpdate).toHaveBeenCalledWith("req-late", "continued"));
  });

  it("leaves the row alone when the call itself fails: the run may still be waiting", async () => {
    mockedInvoke.mockRejectedValueOnce(new Error("ipc down"));
    const onContinuationUpdate = vi.fn();
    const consoleError = vi.spyOn(console, "error").mockImplementation(() => {});
    renderRow(onContinuationUpdate);
    fireEvent.click(screen.getByRole("button", { name: /continue/i }));
    await waitFor(() => expect(consoleError).toHaveBeenCalled());
    expect(onContinuationUpdate).not.toHaveBeenCalled();
    consoleError.mockRestore();
  });
});
