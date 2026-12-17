import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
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
let draftChanged: ((payload: unknown) => void) | undefined;
vi.mock("@/hooks/useEventListener", () => ({
  useEventListener: (_name: string, handler: (payload: unknown) => void) => {
    draftChanged = handler;
  },
}));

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

  it("says so when a picture is too big to keep, and marks it", async () => {
    invoke.mockImplementation(async (command: string) => {
      if (command === COMMANDS.DRAFTS_GET_DRAFT) {
        return {
          conversationId: "one",
          text: "",
          images: [PICTURE, PICTURE],
          source: null,
        };
      }
      // Rust keeps one and names the position of the one it could not.
      return command === COMMANDS.DRAFTS_SAVE_DRAFT ? [0] : undefined;
    });
    render(
      <PromptInput onSubmit={() => {}}>
        <ComposerDraft query="" onQueryChange={() => {}} />
      </PromptInput>,
    );

    await screen.findByAltText("Attachment 2");
    fireEvent.click(screen.getByRole("button", { name: "Remove picture 2" }));

    expect(await screen.findByRole("status")).toHaveTextContent(
      "One picture was too big to keep with your draft",
    );
    expect(screen.getByAltText("Attachment 1").parentElement).toHaveAttribute(
      "data-too-big",
    );
  });

  it("drops the too-big notice when another conversation's draft is shown", async () => {
    // Each picture has to come back as itself, or the two drafts look alike.
    const blobs: Blob[] = [];
    URL.createObjectURL = vi.fn((blob: Blob) => `blob:${blobs.push(blob) - 1}`);
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) => {
        if (url.startsWith("blob:")) {
          return { blob: async () => blobs[Number(url.slice(5))] };
        }
        const bytes = Uint8Array.from(atob(url.split(",")[1]), (c) =>
          c.charCodeAt(0),
        );
        return { blob: async () => new Blob([bytes], { type: "image/png" }) };
      }),
    );
    invoke.mockImplementation(async (command: string) => {
      if (command === COMMANDS.DRAFTS_GET_DRAFT) {
        return {
          conversationId: "one",
          text: "",
          images: [PICTURE, PICTURE],
          source: null,
        };
      }
      return command === COMMANDS.DRAFTS_SAVE_DRAFT ? [0] : undefined;
    });
    render(
      <PromptInput onSubmit={() => {}}>
        <ComposerDraft query="" onQueryChange={() => {}} />
      </PromptInput>,
    );
    await screen.findByAltText("Attachment 2");
    fireEvent.click(screen.getByRole("button", { name: "Remove picture 2" }));
    await screen.findByRole("status");

    await act(async () => {
      draftChanged?.({
        conversationId: "two",
        text: "",
        images: ["data:image/png;base64,AQ=="],
        source: null,
      });
    });

    expect(await screen.findByAltText("Attachment 1")).toBeInTheDocument();
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
    expect(
      screen.getByAltText("Attachment 1").parentElement,
    ).not.toHaveAttribute("data-too-big");
  });
});
