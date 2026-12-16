import { act, fireEvent, render, screen } from "@testing-library/react";
import { beforeAll, describe, expect, it, vi } from "vitest";
import { ChatInput } from "@/components/chat/ChatInput";
import { TooltipProvider } from "@/components/ui/tooltip";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(() => Promise.resolve(() => {})), emit: vi.fn() }));
vi.mock("@/contexts/SettingsContext", () => ({
  useSettingsContext: () => ({
    providers: [],
    formData: {},
    activeProvider: "",
    agentMode: "single",
    isLoading: false,
  }),
}));

describe("ChatInput while Juno works", () => {
  const draw = (isProcessing: boolean, onSubmit = vi.fn(), onStop = vi.fn()) => {
    render(
      <TooltipProvider>
      <ChatInput
        query="and then open Mail"
        isProcessing={isProcessing}
        canSubmit
        onQueryChange={() => {}}
        onSubmit={onSubmit}
        onStop={onStop}
      />
      </TooltipProvider>,
    );
    return { onSubmit, onStop };
  };

  it("keeps the box enabled and sends on Enter", async () => {
    const { onSubmit, onStop } = draw(true);
    const box = screen.getByPlaceholderText("Type your next message...");
    expect((box as HTMLTextAreaElement).disabled).toBe(false);
    fireEvent.keyDown(box, { key: "Enter" });
    await vi.waitFor(() => expect(onSubmit).toHaveBeenCalledWith("and then open Mail", []));
    expect(onStop).not.toHaveBeenCalled();
  });

  it("offers Stop beside Send, only while working", () => {
    const { onStop } = draw(true);
    expect(screen.getByLabelText("Send when Juno is done")).toBeTruthy();
    fireEvent.click(screen.getByLabelText("Stop"));
    expect(onStop).toHaveBeenCalledTimes(1);
  });

  it("has one button at rest", () => {
    draw(false);
    expect(screen.queryByLabelText("Stop")).toBeNull();
    expect(screen.getByLabelText("Submit")).toBeTruthy();
  });
});

// A send the backend refused (a rate-limit rejection, a disconnected backend)
// resolves `false`. `PromptInput` clears the pictures only when its submit
// resolves, so ChatInput throws to hand them back (LAC-9457, LAC-10125).
describe("ChatInput when a send fails", () => {
  beforeAll(() => {
    let n = 0;
    URL.createObjectURL = vi.fn(() => `blob:picture-${++n}`);
    URL.revokeObjectURL = vi.fn();
  });

  const sendWithPicture = async (answer: boolean) => {
    const onSubmit = vi.fn(() => Promise.resolve(answer));
    render(
      <TooltipProvider>
        <ChatInput
          query="look at this"
          isProcessing={false}
          canSubmit
          onQueryChange={() => {}}
          onSubmit={onSubmit}
          onStop={() => {}}
        />
      </TooltipProvider>,
    );
    const picture = new File(["x"], "shot.png", { type: "image/png" });
    fireEvent.change(screen.getByLabelText("Upload files"), { target: { files: [picture] } });
    expect(await screen.findByRole("img", { name: "Attachment 1" })).toBeTruthy();
    fireEvent.keyDown(screen.getByPlaceholderText("Ask anything..."), { key: "Enter" });
    await vi.waitFor(() => expect(onSubmit).toHaveBeenCalledTimes(1));
    // Let PromptInput settle on the answer.
    await act(async () => {});
  };

  it("keeps the picture in the box when the send resolves false", async () => {
    await sendWithPicture(false);
    expect(screen.getByRole("img", { name: "Attachment 1" })).toBeTruthy();
  });

  it("clears the picture once the send resolves true", async () => {
    await sendWithPicture(true);
    await vi.waitFor(() => expect(screen.queryByRole("img", { name: "Attachment 1" })).toBeNull());
  });
});
