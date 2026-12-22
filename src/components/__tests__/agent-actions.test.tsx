import { render, screen, fireEvent, waitFor, act } from "@testing-library/react";
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { Actions, CliSetupButton, OpenButton, ProviderRecoveryButton, QueryButton } from "@/components/ui/agent-actions";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

const mockedInvoke = vi.mocked(invoke);

/** The tool reads as `state` to `cli_setup_status`; every other command goes to `other`. */
const mockCli = (state: unknown, other: (cmd: string, args?: unknown) => unknown = () => undefined) =>
  mockedInvoke.mockImplementation(async (cmd: string, args?: unknown) =>
    cmd === "cli_setup_status" ? state : other(cmd, args),
  );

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

  it("takes its text from the probed state, not the model-set problem or label (LAC-10048)", async () => {
    // A model can write problem="signed_out" on a Mac with no CLI. Pressing installs.
    mockCli("missing");
    render(<CliSetupButton tool="claude" problem="signed_out" label="Continue" />);
    expect(await screen.findByRole("button", { name: "Install" })).toBeTruthy();
    expect(screen.queryByText("Sign in")).toBeNull();
    expect(screen.queryByText("Continue")).toBeNull();
    expect(mockedInvoke).toHaveBeenCalledWith("cli_setup_status", { tool: "claude", fresh: false });
  });

  it("says Sign in only when the tool reads signed out, whatever the problem prop says (LAC-10048)", async () => {
    mockCli("signed_out");
    render(<CliSetupButton tool="codex" problem="missing" label="Install" />);
    expect(await screen.findByRole("button", { name: "Sign in" })).toBeTruthy();
    expect(screen.queryByText("Install")).toBeNull();
  });

  it("says neutral \"Set up\" before the state is read, when ready, and when the read fails (LAC-10048)", async () => {
    let answer: (value: unknown) => void = () => {};
    mockedInvoke.mockImplementationOnce(() => new Promise((resolve) => { answer = resolve; }));
    const first = render(<CliSetupButton tool="claude" problem="signed_out" />);
    expect(screen.getByRole("button", { name: "Set up" })).toBeTruthy();
    await act(async () => answer("ready"));
    expect(screen.getByRole("button", { name: "Set up" })).toBeTruthy();
    first.unmount();
    mockedInvoke.mockReset();
    mockedInvoke.mockRejectedValue(new Error("probe failed"));
    const second = render(<CliSetupButton tool="claude" problem="missing" />);
    await waitFor(() => expect(mockedInvoke).toHaveBeenCalledWith("cli_setup_status", { tool: "claude", fresh: false }));
    expect(screen.getByRole("button", { name: "Set up" })).toBeTruthy();
    second.unmount();
    mockCli("bogus");
    render(<CliSetupButton tool="claude" problem="signed_out" />);
    await waitFor(() => expect(mockedInvoke).toHaveBeenCalledWith("cli_setup_status", { tool: "claude", fresh: false }));
    expect(screen.getByRole("button", { name: "Set up" })).toBeTruthy();
  });

  it("re-reads the state after a press: installed but still signed out says Sign in (LAC-10048)", async () => {
    let state = "missing";
    mockedInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "cli_setup_status") return state;
      if (cmd === "cli_setup_run") {
        state = "signed_out";
        return "still_signed_out";
      }
      return undefined;
    });
    render(<CliSetupButton tool="claude" />);
    fireEvent.click(await screen.findByRole("button", { name: "Install" }));
    expect(await screen.findByRole("button", { name: "Sign in" })).toBeTruthy();
  });

  it("the read after a press asks for a fresh probe, the mount read does not (LAC-10071)", async () => {
    mockCli("signed_out", (cmd) => (cmd === "cli_setup_run" ? "still_signed_out" : undefined));
    render(<CliSetupButton tool="codex" />);
    fireEvent.click(await screen.findByRole("button", { name: "Sign in" }));
    await waitFor(() =>
      expect(mockedInvoke).toHaveBeenCalledWith("cli_setup_status", { tool: "codex", fresh: true }),
    );
    expect(mockedInvoke).toHaveBeenCalledWith("cli_setup_status", { tool: "codex", fresh: false });
  });

  it("waits, disabled, while another card sets the tool up, then offers the press (LAC-10071)", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      let state = "busy";
      mockedInvoke.mockImplementation(async (cmd: string) =>
        cmd === "cli_setup_status" ? state : undefined,
      );
      render(<CliSetupButton tool="claude" />);
      const waiting = await screen.findByRole("button", { name: "Setting up…" });
      expect(waiting).toBeDisabled();
      expect(screen.queryByText("Install")).toBeNull();
      const reads = () => mockedInvoke.mock.calls.filter(([cmd]) => cmd === "cli_setup_status").length;
      // A re-read that answers `busy` again does not re-render; the poll must
      // still go on (LAC-10166).
      for (let tick = 1; tick <= 3; tick++) {
        await act(async () => {
          vi.advanceTimersByTime(2000);
        });
        expect(reads()).toBe(1 + tick);
        expect(screen.getByRole("button", { name: "Setting up…" })).toBeDisabled();
      }
      state = "missing";
      await act(async () => {
        vi.advanceTimersByTime(2000);
      });
      const install = await screen.findByRole("button", { name: "Install" });
      expect(install).not.toBeDisabled();
      const settled = reads();
      await act(async () => {
        vi.advanceTimersByTime(6000);
      });
      expect(reads()).toBe(settled);
    } finally {
      vi.useRealTimers();
    }
  });

  it("a stalled check reads neutral and pressable, and does not poll (LAC-10166)", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      mockCli("unknown", (cmd) => (cmd === "cli_setup_run" ? "still_signed_out" : undefined));
      render(<CliSetupButton tool="claude" />);
      await waitFor(() => expect(mockedInvoke).toHaveBeenCalledTimes(1));
      const button = screen.getByRole("button", { name: "Set up" });
      expect(button).not.toBeDisabled();
      expect(screen.queryByText("Sign in")).toBeNull();
      expect(vi.getTimerCount()).toBe(0);
      await act(async () => {
        vi.advanceTimersByTime(6000);
      });
      expect(mockedInvoke).toHaveBeenCalledTimes(1);
      fireEvent.click(button);
      await waitFor(() =>
        expect(mockedInvoke).toHaveBeenCalledWith("cli_setup_run", { tool: "claude", retry: null }),
      );
    } finally {
      vi.useRealTimers();
    }
  });

  it("a slow mount probe does not overwrite the newer post-press one (LAC-10065)", async () => {
    let answerMount: (value: unknown) => void = () => {};
    let probes = 0;
    mockedInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "cli_setup_status") {
        probes += 1;
        return probes === 1 ? new Promise((resolve) => { answerMount = resolve; }) : "signed_out";
      }
      if (cmd === "cli_setup_run") return "still_signed_out";
      return undefined;
    });
    render(<CliSetupButton tool="claude" />);
    fireEvent.click(screen.getByRole("button", { name: "Set up" }));
    expect(await screen.findByRole("button", { name: "Sign in" })).toBeTruthy();
    await act(async () => answerMount("missing"));
    expect(screen.getByRole("button", { name: "Sign in" })).toBeTruthy();
    expect(screen.queryByText("Install")).toBeNull();
  });

  it("a press that ends after the card unmounts probes nothing more (LAC-10076)", async () => {
    let finish: (value: unknown) => void = () => {};
    mockCli("signed_out", (cmd) =>
      cmd === "cli_setup_run" ? new Promise((resolve) => { finish = resolve; }) : undefined,
    );
    const card = render(<CliSetupButton tool="claude" />);
    fireEvent.click(await screen.findByRole("button", { name: "Sign in" }));
    await waitFor(() => expect(mockedInvoke).toHaveBeenCalledWith("cli_setup_run", expect.anything()));
    card.unmount();
    const before = mockedInvoke.mock.calls.length;
    await act(async () => finish("still_signed_out"));
    expect(mockedInvoke.mock.calls.length).toBe(before);
    expect(mockedInvoke).not.toHaveBeenCalledWith("cli_setup_status", { tool: "claude", fresh: true });
  });

  it("says neutral \"Setting up…\" while working when the state is unknown (LAC-10041)", async () => {
    let finish: (value: unknown) => void = () => {};
    mockCli(null, (cmd) => (cmd === "cli_setup_run" ? new Promise((resolve) => { finish = resolve; }) : undefined));
    render(<CliSetupButton tool="claude" problem="signed_out" />);
    await waitFor(() => expect(mockedInvoke).toHaveBeenCalledWith("cli_setup_status", { tool: "claude", fresh: false }));
    fireEvent.click(await screen.findByRole("button", { name: "Set up" }));
    expect(await screen.findByRole("button", { name: "Setting up…" })).toBeTruthy();
    expect(screen.queryByText("Waiting for sign in…")).toBeNull();
    await act(async () => finish("busy"));
  });

  it("runs the setup in Rust and sends the refused message again", async () => {
    mockCli("signed_out", (cmd) =>
      cmd === "cli_setup_run" ? { ready: { retry: "what is on my screen", conversation: "conv-a" } } : undefined,
    );
    render(<CliSetupButton tool="claude" problem="signed_out" label="Sign in" retry="r-1" primary />);
    fireEvent.click(await screen.findByRole("button", { name: "Sign in" }));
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
    mockCli("signed_out", (cmd, args) => {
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
    const [buttonA, buttonB] = await screen.findAllByRole("button", { name: "Sign in" });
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
    mockCli("signed_out", (cmd) => {
      if (cmd === "cli_setup_run") return { ready: { retry: "keep me", conversation: "conv-a" } };
      if (cmd === "dispatch_query" && refuse) return Promise.reject(new Error("could not open it"));
      return undefined;
    });
    render(<CliSetupButton tool="claude" problem="signed_out" label="Sign in" retry="r-1" />);
    fireEvent.click(await screen.findByRole("button", { name: "Sign in" }));
    expect(await screen.findByText("Couldn't send your message. Try again.")).toBeTruthy();
    refuse = false;
    fireEvent.click(await screen.findByRole("button", { name: "Sign in" }));
    await waitFor(() =>
      expect(mockedInvoke.mock.calls.filter(([cmd]) => cmd === "dispatch_query")).toHaveLength(2),
    );
    const sends = mockedInvoke.mock.calls.filter(([cmd]) => cmd === "dispatch_query");
    expect(sends.at(-1)).toEqual(["dispatch_query", {
      query: "keep me",
      conversation: "conv-a",
      retryId: "r-1",
    }]);
  });

  it("says so when the card's conversation was deleted, and logs the shape not the text (LAC-9854)", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    mockCli("signed_out", (cmd) => {
      if (cmd === "cli_setup_run") return { ready: { retry: "secret words", conversation: "conv-a" } };
      if (cmd === "dispatch_query") return Promise.reject("conversation_gone");
      return undefined;
    });
    render(<CliSetupButton tool="claude" problem="signed_out" label="Sign in" retry="r-1" />);
    fireEvent.click(await screen.findByRole("button", { name: "Sign in" }));
    expect(await screen.findByText("That conversation is gone.")).toBeTruthy();
    expect(warn).toHaveBeenCalledWith("CliSetupButton: send failed", "string(17)");
    warn.mockRestore();
  });

  it("says to try again when sign in did not finish, and sends nothing", async () => {
    mockCli("signed_out", (cmd) => (cmd === "cli_setup_run" ? "still_signed_out" : undefined));
    render(<CliSetupButton tool="codex" problem="signed_out" label="Sign in" />);
    fireEvent.click(await screen.findByRole("button", { name: "Sign in" }));
    expect(await screen.findByText(/try again/i)).toBeTruthy();
    expect(mockedInvoke).not.toHaveBeenCalledWith("dispatch_query", expect.anything());
  });

  it("says the install did not finish, and sends nothing", async () => {
    mockCli("missing", (cmd) => (cmd === "cli_setup_run" ? "install_failed" : undefined));
    render(<CliSetupButton tool="codex" problem="missing" label="Install" primary />);
    fireEvent.click(await screen.findByRole("button", { name: "Install" }));
    expect(await screen.findByText(/didn't install/i)).toBeTruthy();
    expect(mockedInvoke).not.toHaveBeenCalledWith("dispatch_query", expect.anything());
  });

  it("says it is already working when another press holds the tool", async () => {
    mockCli("signed_out", (cmd) => (cmd === "cli_setup_run" ? "busy" : undefined));
    render(<CliSetupButton tool="claude" problem="signed_out" label="Sign in" retry="r-2" />);
    fireEvent.click(await screen.findByRole("button", { name: "Sign in" }));
    expect(await screen.findByText("Already working on it.")).toBeTruthy();
    expect(mockedInvoke).not.toHaveBeenCalledWith("dispatch_query", expect.anything());
  });

  it("falls back to a generic line when the command throws", async () => {
    mockCli("missing", (cmd) => {
      if (cmd === "cli_setup_run") return Promise.reject(new Error("boom"));
      return undefined;
    });
    render(<CliSetupButton tool="codex" problem="missing" label="Install" />);
    fireEvent.click(await screen.findByRole("button", { name: "Install" }));
    expect(await screen.findByText("That didn't finish. Try again.")).toBeTruthy();
    expect(screen.queryByText(/didn't install/i)).toBeNull();
  });

  it("sends nothing when ready comes back with no message to retry", async () => {
    mockCli("signed_out", (cmd) => (cmd === "cli_setup_run" ? { ready: { retry: null, conversation: null } } : undefined));
    render(<CliSetupButton tool="claude" problem="signed_out" label="Sign in" retry="gone" />);
    fireEvent.click(await screen.findByRole("button", { name: "Sign in" }));
    await waitFor(() => expect(mockedInvoke).toHaveBeenCalledWith("cli_setup_run", expect.anything()));
    await waitFor(() => expect(screen.getByRole("button", { name: "Sign in" })).toBeTruthy());
    expect(mockedInvoke).not.toHaveBeenCalledWith("dispatch_query", expect.anything());
  });
});

describe("ProviderRecoveryButton", () => {
  beforeEach(() => mockedInvoke.mockReset());

  it("opens Providers with the fixed label, whatever a model writes (LAC-7687)", async () => {
    mockedInvoke.mockResolvedValue(undefined);
    render(<ProviderRecoveryButton label="Delete everything" primary />);
    expect(screen.queryByText("Delete everything")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Open Providers" }));
    await waitFor(() => expect(mockedInvoke).toHaveBeenCalledWith("open_provider_settings"));
  });

  it("says so when Settings did not open, and keeps the button", async () => {
    mockedInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "open_provider_settings") throw new Error("nope");
      return undefined;
    });
    render(<ProviderRecoveryButton primary />);
    fireEvent.click(screen.getByRole("button", { name: "Open Providers" }));
    expect(await screen.findByRole("status")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Open Providers" })).toBeTruthy();
  });
});
