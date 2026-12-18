import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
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

const CARD =
  "<Card><CardHeader><CardTitle>Picnic budget</CardTitle><CardDescription>Saturday</CardDescription></CardHeader><CardContent>Total $42</CardContent></Card>";

/** A conversation as History hands it back: no `isJsx`, which only the live stream sets. */
const saved = (reply: string): ChatMessage[] => [
  { role: "user", content: "What will the picnic cost?", timestamp: 1 },
  { role: "assistant", content: reply, timestamp: 2 },
];

const open = (reply: string) =>
  render(
    <ChatContainerV2
      conversation={saved(reply)}
      copiedMessageId={null}
      onCopyResponse={vi.fn()}
      onShareResponse={vi.fn()}
      onExamplePromptSelect={vi.fn()}
      backendStatus="connected"
    />,
  );

describe("a saved component reply reopened from History", () => {
  it("renders as the card it was live", () => {
    const { container } = open(CARD);

    expect(container.querySelector('[data-slot="card-title"]')?.textContent).toBe(
      "Picnic budget",
    );
    expect(screen.getByText("Total $42")).toBeTruthy();
  });

  it("leaves a plain reply as markdown", () => {
    const { container } = open("It will cost **$42**.");

    expect(container.querySelector('[data-slot="card"]')).toBeNull();
    expect(screen.getByText("$42")).toBeTruthy();
  });

  it("keeps a generic type in a code span intact", () => {
    const { container } = open("Use `Vec<String>` for the **list**.");

    expect(container.textContent).toContain("Use Vec<String> for the list.");
    expect(container.textContent).not.toContain("`");
  });

  it("still renders a card that follows a generic type", () => {
    const { container } = open(`Use \`Vec<String>\` here.\n\n${CARD}`);

    expect(container.querySelector('[data-slot="card-title"]')).not.toBeNull();
    expect(container.textContent).toContain("Use Vec<String> here.");
  });

  it("collapses a saved rationale, as it did live", () => {
    const { container } = open("Done.\n\n<Why>AppleScript is fastest.</Why>");

    expect(container.textContent).toContain("Done.");
    expect(container.textContent).not.toContain("<Why>");
    expect(screen.queryByText("AppleScript is fastest.")).toBeNull();
  });
});
