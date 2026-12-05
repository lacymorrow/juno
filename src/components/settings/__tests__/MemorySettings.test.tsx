import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { beforeEach, describe, expect, it, vi } from "vitest";
import MemorySettings from "../sections/MemorySettings";
import { COMMANDS } from "@/lib/constants.generated";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
  emit: vi.fn(),
}));

const GET = COMMANDS.PERSISTENT_MEMORY_GET_PERSISTENT_MEMORY;
const DELETE = COMMANDS.PERSISTENT_MEMORY_DELETE_PERSISTENT_MEMORY;
const CLEAR = COMMANDS.PERSISTENT_MEMORY_CLEAR_PERSISTENT_MEMORY;
const NOTE = COMMANDS.PERSISTENT_MEMORY_GET_MEMORY_PANE_NOTE;

let paneNote: string | null = null;

let stored: { id: string; content: string }[] = [];

beforeEach(() => {
  paneNote = null;
  stored = [
    { id: "a", content: "Prefers short answers" },
    { id: "b", content: "Uses bun, not npm" },
  ];
  vi.mocked(invoke).mockReset();
  vi.mocked(invoke).mockImplementation(async (command, args) => {
    if (command === GET) return [...stored];
    if (command === NOTE) return paneNote;
    if (command === DELETE) {
      stored = stored.filter((l) => l.id !== (args as { id: string }).id);
    }
    if (command === CLEAR) stored = [];
    return undefined;
  });
});

describe("MemorySettings", () => {
  it("says what will appear when nothing is remembered", async () => {
    stored = [];
    render(<MemorySettings />);

    expect(await screen.findByText("Nothing remembered yet")).toBeTruthy();
    expect(
      screen.getByText(
        'Say "Remember that I use bun, not npm" and it shows up here.',
      ),
    ).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Clear all…" })).toBeNull();
  });

  it("promises Juno only adds when asked, and says the lines go to the model", async () => {
    render(<MemorySettings />);

    const footer = await screen.findByText(/Juno only adds to this list/);
    expect(footer.textContent).toContain(
      "These lines are sent to your AI model with your requests.",
    );
    expect(footer.textContent).toContain(
      "A deleted line is left out of new conversations.",
    );
    expect(footer.textContent).not.toContain("Claude Code");
  });

  it("shows the Claude Code line only when the backend sends it", async () => {
    paneNote = "Claude Code also keeps its own notes. They aren't listed here.";
    render(<MemorySettings />);

    await waitFor(() =>
      expect(
        screen.getByText(/Claude Code also keeps its own notes/),
      ).toBeTruthy(),
    );
  });

  it("deletes one line and keeps the rest", async () => {
    render(<MemorySettings />);

    fireEvent.click(
      await screen.findByRole("button", {
        name: 'Delete "Prefers short answers"',
      }),
    );

    await waitFor(() =>
      expect(screen.queryByText("Prefers short answers")).toBeNull(),
    );
    expect(screen.getByText("Uses bun, not npm")).toBeTruthy();
    expect(invoke).toHaveBeenCalledWith(DELETE, { id: "a" });
  });

  it("asks once before clearing everything", async () => {
    render(<MemorySettings />);

    fireEvent.click(await screen.findByRole("button", { name: "Clear all…" }));
    expect(invoke).not.toHaveBeenCalledWith(CLEAR);

    fireEvent.click(screen.getByRole("button", { name: "Clear all" }));

    expect(await screen.findByText("Nothing remembered yet")).toBeTruthy();
    expect(invoke).toHaveBeenCalledWith(CLEAR);
  });

  it("says a delete failed until one succeeds", async () => {
    render(<MemorySettings />);
    const button = await screen.findByRole("button", {
      name: 'Delete "Prefers short answers"',
    });
    vi.mocked(invoke).mockRejectedValueOnce("disk full");
    fireEvent.click(button);

    expect((await screen.findByRole("alert")).textContent).toBe(
      "Juno couldn't delete that. Try again.",
    );
    expect(screen.getByText("Prefers short answers")).toBeTruthy();

    fireEvent.click(button);

    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    expect(screen.queryByText("Prefers short answers")).toBeNull();
  });

  it("offers another try when memory cannot be read", async () => {
    vi.mocked(invoke).mockRejectedValueOnce("broken");
    render(<MemorySettings />);

    fireEvent.click(await screen.findByRole("button", { name: "Try again" }));

    expect(await screen.findByText("Uses bun, not npm")).toBeTruthy();
  });
});
