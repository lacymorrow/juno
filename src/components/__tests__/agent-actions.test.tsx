import { render, screen, fireEvent, waitFor, act } from "@testing-library/react";
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { Actions, CliSetupButton, OpenButton, QueryButton } from "@/components/ui/agent-actions";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

const mockedInvoke = vi.mocked(invoke);

describe("QueryButton", () => {
  beforeEach(() => {
    mockedInvoke.mockReset();
    vi.useFakeTimers({ shouldAdvanceTime: true });
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("routes the query through the unified submission pipeline", async () => {
    mockedInvoke.mockResolvedValue(undefined);

    render(<QueryButton query="Play my liked songs on Spotify" label="Play Liked Songs" />);
    fireEvent.click(screen.getByRole("button", { name: /play liked songs/i }));

    await waitFor(() => {
      expect(mockedInvoke).toHaveBeenCalledWith("dispatch_query", {
        query: "Play my liked songs on Spotify",
      });
    });
    expect(mockedInvoke).not.toHaveBeenCalledWith("submit_query", expect.anything());
  });

  it("leaves the loading state and re-enables after a successful submit", async () => {
    mockedInvoke.mockResolvedValue(undefined);

    render(<QueryButton query="Resume playback on Spotify" label="Resume" />);
    const button = screen.getByRole("button", { name: /resume/i });

    fireEvent.click(button);
    // Disabled while the submit is in flight
    expect(button).toBeDisabled();

    // Re-enabled as soon as the backend accepts the query
    await waitFor(() => expect(button).not.toBeDisabled());

    // Transient "sent" confirmation returns to idle
    await act(async () => {
      vi.advanceTimersByTime(1500);
    });
    expect(button).not.toBeDisabled();
    expect(button).toHaveTextContent("Resume");
  });

  it("recovers to idle after a failed submit", async () => {
    mockedInvoke.mockRejectedValue(new Error("UI Manager not initialized"));
    const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});

    render(<QueryButton query="Skip to next track" />);
    const button = screen.getByRole("button", { name: /skip to next track/i });

    fireEvent.click(button);
    await waitFor(() => expect(button).not.toBeDisabled());
    expect(errorSpy).toHaveBeenCalled();

    await act(async () => {
      vi.advanceTimersByTime(3000);
    });
    expect(button).not.toBeDisabled();

    errorSpy.mockRestore();
  });
});

describe("Actions", () => {
  it("keeps only the first primary button primary", () => {
    render(
      <Actions>
        <QueryButton query="a" label="First" primary />
        <QueryButton query="b" label="Second" primary />
        <OpenButton path="~/Downloads" label="Third" />
      </Actions>,
    );
    expect(screen.getByRole("button", { name: "First" })).toHaveAttribute("data-variant", "default");
    expect(screen.getByRole("button", { name: "Second" })).toHaveAttribute("data-variant", "secondary");
    expect(screen.getByRole("button", { name: "Third" })).toHaveAttribute("data-variant", "secondary");
  });

  it("draws buttons at the card size without an icon", () => {
    render(<QueryButton query="a" label="Go" />);
    const button = screen.getByRole("button", { name: "Go" });
    expect(button).toHaveAttribute("data-size", "card");
    expect(button.querySelector("svg")).toBeNull();
  });
});

describe("CliSetupButton", () => {
  beforeEach(() => mockedInvoke.mockReset());

  it("ignores a model-set label: the text comes from the problem (LAC-9836)", () => {
    const { unmount } = render(<CliSetupButton tool="claude" problem="missing" label="Continue" />);
    expect(screen.getByRole("button", { name: "Install" })).toBeTruthy();
    expect(screen.queryByText("Continue")).toBeNull();
    unmount();
    render(<CliSetupButton tool="claude" problem="signed_out" label="Continue" />);
    expect(screen.getByRole("button", { name: "Sign in" })).toBeTruthy();
  });

  it("says neutral \"Set up\" for an absent or unrecognized problem (LAC-9969)", () => {
    const { unmount } = render(<CliSetupButton tool="claude" />);
    expect(screen.getByRole("button", { name: "Set up" })).toBeTruthy();
    unmount();
    render(<CliSetupButton tool="claude" problem="whatever" />);
    expect(screen.getByRole("button", { name: "Set up" })).toBeTruthy();
  });

  it("says neutral \"Setting up…\" while working on an unrecognized problem (LAC-10041)", async () => {
    let finish: (value: unknown) => void = () => {};
    mockedInvoke.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
    render(<CliSetupButton tool="claude" problem="whatever" />);
    fireEvent.click(screen.getByRole("button", { name: "Set up" }));
    expect(await screen.findByRole("button", { name: "Setting up…" })).toBeTruthy();
    expect(screen.queryByText("Waiting for sign in…")).toBeNull();
    await act(async () => finish("busy"));
  });

  it("runs the setup in Rust and sends the refused message again", async () => {
    mockedInvoke.mockImplementation(async (cmd: string) =>
      cmd === "cli_setup_run" ? { ready: { retry: "what is on my screen", conversation: "conv-a" } } : undefined,
    );
    render(<CliSetupButton tool="claude" problem="signed_out" label="Sign in" retry="r-1" primary />);
    fireEvent.click(screen.getByRole("button", { name: "Sign in" }));
    await waitFor(() =>
      expect(mockedInvoke).toHaveBeenCalledWith("dispatch_query", {
        query: "what is on my screen",
        conversation: "conv-a",
        retryId: "r-1",
      }),
    );
    expect(mockedInvoke).toHaveBeenCalledWith("cli_setup_run", { tool: "claude", retry: "r-1" });
  });

  it("sends each card's message to its own conversation, not the one on screen (LAC-9837)", async () => {
    mockedInvoke.mockImplementation(async (cmd: string, args?: unknown) => {
      if (cmd !== "cli_setup_run") return undefined;
      const retry = (args as { retry: string }).retry;
      return retry === "r-a"
        ? { ready: { retry: "from a", conversation: "conv-a" } }
        : { ready: { retry: "from b", conversation: "conv-b" } };
    });
    render(
      <>
        <CliSetupButton tool="claude" problem="signed_out" label="Sign in A" retry="r-a" />
        <CliSetupButton tool="claude" problem="signed_out" label="Sign in B" retry="r-b" />
      </>,
    );
    const [buttonA, buttonB] = screen.getAllByRole("button", { name: "Sign in" });
    fireEvent.click(buttonA);
    await waitFor(() =>
      expect(mockedInvoke).toHaveBeenCalledWith("dispatch_query", { query: "from a", conversation: "conv-a", retryId: "r-a" }),
    );
    expect(mockedInvoke).not.toHaveBeenCalledWith("dispatch_query", { query: "from a" });
    fireEvent.click(buttonB);
    await waitFor(() =>
      expect(mockedInvoke).toHaveBeenCalledWith("dispatch_query", { query: "from b", conversation: "conv-b", retryId: "r-b" }),
    );
  });

  it("keeps the card pressable when the send is refused, and presses again (LAC-9849)", async () => {
    let refuse = true;
    mockedInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "cli_setup_run") return { ready: { retry: "keep me", conversation: "conv-a" } };
      if (cmd === "dispatch_query" && refuse) throw new Error("could not open it");
      return undefined;
    });
    render(<CliSetupButton tool="claude" problem="signed_out" label="Sign in" retry="r-1" />);
    fireEvent.click(screen.getByRole("button", { name: "Sign in" }));
    expect(await screen.findByText("Couldn't send your message. Try again.")).toBeTruthy();
    refuse = false;
    fireEvent.click(screen.getByRole("button", { name: "Sign in" }));
    await waitFor(() =>
      expect(mockedInvoke.mock.calls.filter(([cmd]) => cmd === "dispatch_query")).toHaveLength(2),
    );
    expect(mockedInvoke).toHaveBeenLastCalledWith("dispatch_query", {
      query: "keep me",
      conversation: "conv-a",
      retryId: "r-1",
    });
  });

  it("says so when the card's conversation was deleted, and logs the shape not the text (LAC-9854)", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    mockedInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "cli_setup_run") return { ready: { retry: "secret words", conversation: "conv-a" } };
      if (cmd === "dispatch_query") throw "conversation_gone";
      return undefined;
    });
    render(<CliSetupButton tool="claude" problem="signed_out" label="Sign in" retry="r-1" />);
    fireEvent.click(screen.getByRole("button", { name: "Sign in" }));
    expect(await screen.findByText("That conversation is gone.")).toBeTruthy();
    expect(warn).toHaveBeenCalledWith("CliSetupButton: send failed", "string(17)");
    warn.mockRestore();
  });

  it("says to try again when sign in did not finish, and sends nothing", async () => {
    mockedInvoke.mockResolvedValue("still_signed_out");
    render(<CliSetupButton tool="codex" problem="signed_out" label="Sign in" />);
    fireEvent.click(screen.getByRole("button", { name: "Sign in" }));
    expect(await screen.findByText(/try again/i)).toBeTruthy();
    expect(mockedInvoke).not.toHaveBeenCalledWith("dispatch_query", expect.anything());
  });

  it("says the install did not finish, and sends nothing", async () => {
    mockedInvoke.mockResolvedValue("install_failed");
    render(<CliSetupButton tool="codex" problem="missing" label="Install" primary />);
    fireEvent.click(screen.getByRole("button", { name: "Install" }));
    expect(await screen.findByText(/didn't install/i)).toBeTruthy();
    expect(mockedInvoke).not.toHaveBeenCalledWith("dispatch_query", expect.anything());
  });

  it("says it is already working when another press holds the tool", async () => {
    mockedInvoke.mockResolvedValue("busy");
    render(<CliSetupButton tool="claude" problem="signed_out" label="Sign in" retry="r-2" />);
    fireEvent.click(screen.getByRole("button", { name: "Sign in" }));
    expect(await screen.findByText("Already working on it.")).toBeTruthy();
    expect(mockedInvoke).not.toHaveBeenCalledWith("dispatch_query", expect.anything());
  });

  it("falls back to a generic line when the command throws, whatever the problem", async () => {
    mockedInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "cli_setup_run") throw new Error("boom");
      return undefined;
    });
    render(<CliSetupButton tool="codex" problem="missing" label="Install" />);
    fireEvent.click(screen.getByRole("button", { name: "Install" }));
    expect(await screen.findByText("That didn't finish. Try again.")).toBeTruthy();
    expect(screen.queryByText(/didn't install/i)).toBeNull();
  });

  it("sends nothing when ready comes back with no message to retry", async () => {
    mockedInvoke.mockResolvedValue({ ready: { retry: null, conversation: null } });
    render(<CliSetupButton tool="claude" problem="signed_out" label="Sign in" retry="gone" />);
    fireEvent.click(screen.getByRole("button", { name: "Sign in" }));
    await waitFor(() => expect(mockedInvoke).toHaveBeenCalledWith("cli_setup_run", expect.anything()));
    await waitFor(() => expect(screen.getByRole("button", { name: "Sign in" })).toBeTruthy());
    expect(mockedInvoke).not.toHaveBeenCalledWith("dispatch_query", expect.anything());
  });
});
