import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { PromptInput } from "@/components/ai-elements/prompt-input";
import { ComposerDraft } from "@/components/chat/ComposerDraft";
import { COMMANDS } from "@/lib/constants.generated";

const invoke = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invoke(...args),
}));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ label: "main" }),
}));
vi.mock("@/hooks/useEventListener", () => ({ useEventListener: () => {} }));

const PICTURE = "data:image/png;base64,AA==";

beforeEach(() => {
  URL.createObjectURL = vi.fn(() => "blob:picture");
  URL.revokeObjectURL = vi.fn();
  // jsdom cannot read an object URL back.
  vi.stubGlobal(
    "fetch",
    vi.fn(async () => ({
      blob: async () => new Blob([new Uint8Array([0])], { type: "image/png" }),
    })),
  );
  invoke.mockReset();
  invoke.mockImplementation(async (command: string) =>
    command === COMMANDS.DRAFTS_GET_DRAFT
      ? { conversationId: "one", text: "look", images: [PICTURE], source: null }
      : undefined,
  );
});

describe("ComposerDraft", () => {
  it("shows a restored picture, and removing it removes it from the draft", async () => {
    const onQueryChange = vi.fn();
    render(
      <PromptInput onSubmit={() => {}}>
        <ComposerDraft query="" onQueryChange={onQueryChange} />
      </PromptInput>,
    );

    expect(await screen.findByAltText("Attachment 1")).toBeInTheDocument();
    expect(onQueryChange).toHaveBeenCalledWith("look");

    fireEvent.click(screen.getByRole("button", { name: "Remove picture 1" }));

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith(COMMANDS.DRAFTS_SAVE_DRAFT, {
        conversationId: "one",
        text: "",
        images: [],
      }),
    );
  });
});
