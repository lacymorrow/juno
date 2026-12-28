import { render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { CliSignedOutRow } from "../CliSignedOutRow";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@/components/ui/agent-actions", () => ({
  CliSetupButton: ({ tool }: { tool: string }) => <button>Sign in {tool}</button>,
}));

const mockedInvoke = vi.mocked(invoke);

describe("CliSignedOutRow", () => {
  beforeEach(() => mockedInvoke.mockReset());

  it("shows Signed out with the sign-in button when the CLI is signed out", async () => {
    mockedInvoke.mockResolvedValue("signed_out");
    render(<CliSignedOutRow tool="codex" name="Codex" />);
    expect(await screen.findByText("Signed out")).toBeTruthy();
    expect(screen.getByText("Sign in codex")).toBeTruthy();
    expect(mockedInvoke).toHaveBeenCalledWith("cli_setup_status", { tool: "codex", fresh: false });
  });

  it.each(["ready", "missing", "unknown", "busy"])("renders nothing when %s", async (state) => {
    mockedInvoke.mockResolvedValue(state);
    const { container } = render(<CliSignedOutRow tool="claude" name="Claude Code" />);
    await waitFor(() => expect(mockedInvoke).toHaveBeenCalled());
    expect(container.textContent).toBe("");
  });

  it("renders nothing when the read fails", async () => {
    mockedInvoke.mockRejectedValue(new Error("x"));
    const { container } = render(<CliSignedOutRow tool="claude" name="Claude Code" />);
    await waitFor(() => expect(mockedInvoke).toHaveBeenCalled());
    expect(container.textContent).toBe("");
  });
});
