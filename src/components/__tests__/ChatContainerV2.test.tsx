import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ChatContainerV2 } from "../chat/ChatContainerV2";
import type { ChatMessage } from "@/types/chat";

const STARTER = vi.hoisted(() => ({
  id: "chess",
  title: "Play chess with me",
  prompt: "Play chess with me. Open Chess and make the first move as white.",
}));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn((cmd: string) =>
    Promise.resolve(cmd === "get_starters" ? [STARTER] : undefined),
  ),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
  emit: vi.fn(),
}));
vi.mock("@tauri-apps/plugin-process", () => ({ exit: vi.fn() }));
vi.mock("@/hooks/useEventListener", () => ({ useEventListener: vi.fn() }));

const CONNECTED = "Connected. Enter your query below.";

const user = (content: string, timestamp: number): ChatMessage => ({
  role: "user",
  content,
  timestamp,
});

const toolCall = (toolName: string, timestamp: number): ChatMessage => ({
  role: "tool_call_request",
  content: `Using tool: ${toolName}`,
  tool_name: toolName,
  tool_args: { action: "screenshot" },
  timestamp,
});

/** A capture that came back, as the tool row carries it. */
const capture = (base64: string, timestamp: number): ChatMessage => ({
  role: "tool_call_request",
  content: "Using tool: computer",
  tool_name: "computer",
  tool_args: { action: "screenshot" },
  screenshot_base64: base64,
  success: true,
  timestamp,
});

const pendingApproval = (timestamp: number): ChatMessage => ({
  role: "tool_call_request",
  content: "Run bash: rm -rf /tmp/scratch",
  tool_name: "bash",
  tool_args: { command: "rm -rf /tmp/scratch" },
  tool_id: "tool-7",
  approval_state: "pending",
  risk_level: "high",
  target_app: "Terminal",
  approval_timeout_seconds: 60,
  timestamp,
});

const system = (content: string, timestamp: number): ChatMessage => ({
  role: "system",
  content,
  timestamp,
});

/**
 * The rows the message list actually lays out.
 *
 * Load-bearing for the layer this fix picked: a row that renders `null` is
 * still a child of a `gap-6` column, so it keeps its 24px of space. Hiding has
 * to happen before the row is built, not inside it.
 */
const messageRows = (container: HTMLElement): Element[] => {
  const list = container.querySelector(".gap-6");
  if (!list) throw new Error("message list not found");
  return Array.from(list.children);
};

const renderChat = (conversation: ChatMessage[], onExamplePromptSelect = vi.fn()) =>
  render(
    <ChatContainerV2
      conversation={conversation}
      copiedMessageId={null}
      onCopyResponse={vi.fn()}
      onShareResponse={vi.fn()}
      onExamplePromptSelect={onExamplePromptSelect}
    />,
  );

describe("ChatContainerV2 empty state", () => {
  it("keeps the example prompts up when only the app has spoken", async () => {
    // The backend's "Connected" note used to count as a conversation and
    // replace the prompts the moment anything could actually be sent.
    renderChat([system(CONNECTED, 1_700_000_000_000)]);

    expect(screen.getByText("Let's get something done.")).toBeInTheDocument();
    expect(await screen.findByRole("button", { name: STARTER.title })).toBeInTheDocument();
    expect(screen.queryByText(CONNECTED)).not.toBeInTheDocument();
  });

  it("sends a starter as the request when it is tapped", async () => {
    const onExamplePromptSelect = vi.fn();
    renderChat([], onExamplePromptSelect);

    fireEvent.click(await screen.findByRole("button", { name: STARTER.title }));

    expect(onExamplePromptSelect).toHaveBeenCalledTimes(1);
    expect(onExamplePromptSelect).toHaveBeenCalledWith(STARTER.prompt);
  });

  it("shows the conversation, system notes included, once the person has sent something", () => {
    renderChat([
      system(CONNECTED, 1_700_000_000_000),
      { role: "user", content: "Open Safari", timestamp: 1_700_000_001_000 },
      system("Stopped by the person.", 1_700_000_002_000),
    ]);

    expect(screen.queryByText("Let's get something done.")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: STARTER.title })).not.toBeInTheDocument();
    expect(screen.getByText("Open Safari")).toBeInTheDocument();
    expect(screen.getByText(CONNECTED)).toBeInTheDocument();
    expect(screen.getByText("Stopped by the person.")).toBeInTheDocument();
  });
});

describe("the activity block", () => {
  it("lists each step of a finished turn under one fold, in every build", async () => {
    const { container } = renderChat([
      user("Take a screenshot", 1_700_000_000_000),
      { ...toolCall("computer", 1_700_000_001_000), title: "Taking a screenshot", success: true, duration_ms: 300 },
      { role: "assistant", content: "Here it is.", timestamp: 1_700_000_002_000 },
    ]);

    expect(screen.getByText("Take a screenshot")).toBeInTheDocument();
    expect(screen.getByText("Here it is.")).toBeInTheDocument();
    // The reply landed and nothing failed, so the block is folded to its header.
    expect(screen.getByRole("button", { name: /Worked for 0\.3s · 1 step/ })).toBeInTheDocument();
    expect(screen.queryByText("Taking a screenshot")).not.toBeInTheDocument();
    // Question, block, reply: no hole in the list.
    const rows = messageRows(container);
    expect(rows).toHaveLength(3);
    for (const row of rows) expect(row.textContent?.trim()).not.toBe("");
    fireEvent.click(screen.getByRole("button", { name: /Worked for/ }));
    expect(screen.getByText("Taking a screenshot")).toBeInTheDocument();
  });

  it("stays open and ticks while a step runs, with no bare 'Working...' line", () => {
    renderChat([
      user("Open Safari and read the page", 1_700_000_000_000),
      { ...toolCall("computer", Date.now()), title: "Reading cleanup.rs", requested_at: Date.now() },
    ]);
    expect(screen.getByRole("button", { name: /Working · 1 step/ })).toBeInTheDocument();
    expect(screen.getByText("Reading cleanup.rs")).toBeInTheDocument();
    expect(screen.queryByText("Working...")).not.toBeInTheDocument();
  });

  it("keeps a failed step open after the reply, red, with the first error line", () => {
    renderChat([
      user("Run the tests", 1_700_000_000_000),
      {
        ...toolCall("bash", 1_700_000_001_000),
        title: "Running `cargo test`",
        success: false,
        duration_ms: 8000,
        result_content: "error: test failed\nsecond line",
      },
      { role: "assistant", content: "One failed.", timestamp: 1_700_000_010_000 },
    ]);
    expect(screen.getByRole("button", { name: /Worked for 8s · 1 step · 1 failed/ })).toBeInTheDocument();
    expect(screen.getByText("error: test failed")).toBeInTheDocument();
    expect(screen.queryByText(/second line/)).not.toBeInTheDocument();
  });

  it("draws a stopped row from the backend's word and says Stopped", () => {
    renderChat([
      user("Run the tests", 1_700_000_000_000),
      {
        ...toolCall("bash", 1_700_000_001_000),
        title: "Running `cargo test`",
        success: false,
        stopped: true,
        duration_ms: 9000,
      },
    ]);
    expect(screen.getByRole("button", { name: /Stopped after 9s · 1 step/ })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Running `cargo test`, stopped/ })).toBeInTheDocument();
  });

  it("keeps the approval question at the top level, outside the block", async () => {
    renderChat([
      user("Clean up the scratch folder", 1_700_000_000_000),
      { ...toolCall("computer", 1_700_000_000_500), title: "Reading cleanup.rs", success: true, duration_ms: 200 },
      pendingApproval(1_700_000_001_000),
    ]);
    await waitFor(() => {
      expect(screen.getByText("Juno needs your OK")).toBeInTheDocument();
    });
    expect(screen.getByRole("button", { name: "Allow" })).toBeInTheDocument();
    expect(screen.getByRole("region", { name: "What Juno did" })).not.toHaveTextContent("Juno needs your OK");
  });

  it("draws a stored result with no verdict neutral, counted but never failed", () => {
    renderChat([
      user("Run the tests", 1_700_000_000_000),
      { role: "tool_call_result", content: "ok", tool_name: "bash", timestamp: 1_700_000_001_000 },
      { role: "assistant", content: "Done.", timestamp: 1_700_000_002_000 },
    ]);
    const header = screen.getByRole("button", { name: /1 step/ });
    expect(header).not.toHaveTextContent("failed");
    fireEvent.click(header);
    expect(screen.getByRole("button", { name: /bash, finished/ })).toBeInTheDocument();
  });

  it("leaves a thought with no tool calls standing alone", () => {
    renderChat([
      user("Why?", 1_700_000_000_000),
      { role: "thinking", content: "hmm", timestamp: 1_700_000_001_000 },
      { role: "assistant", content: "Because.", timestamp: 1_700_000_002_000 },
    ]);
    expect(screen.queryByRole("region", { name: "What Juno did" })).not.toBeInTheDocument();
  });
});

/**
 * The screenshots a turn took, in the transcript an ordinary person reads.
 *
 * This is the regression the feature exists for: the images only ever rode on
 * tool rows, every tool row is filtered out of the transcript outside
 * development, and the one renderer that sat on the reply bubble read a field
 * Rust never sent. Three renderers, nothing on screen. These tests fail if the
 * disclosure ever loses its way back to the reply.
 */
describe("screenshots outside development", () => {
  it("offers what the agent saw on the reply, with the tool rows still hidden", async () => {
    renderChat([
      user("What is on my screen?", 1_700_000_000_000),
      capture("aGVsbG8=", 1_700_000_001_000),
      { role: "assistant", content: "Your inbox.", timestamp: 1_700_000_002_000 },
    ]);

    const trigger = await waitFor(() =>
      screen.getByRole("button", { name: "Saw the screen" }),
    );
    // The tool card it came from is still gone.
    expect(screen.queryByText("computer")).not.toBeInTheDocument();
    // Closed means no image in the DOM at all, so nothing is decoded until asked.
    expect(screen.queryByRole("img")).not.toBeInTheDocument();
    expect(trigger).toHaveAttribute("aria-expanded", "false");

    fireEvent.click(trigger);

    expect(trigger).toHaveAttribute("aria-expanded", "true");
    const image = screen.getByRole("img", { name: "Screenshot from computer" });
    expect(image).toHaveAttribute("src", "data:image/png;base64,aGVsbG8=");

    fireEvent.click(trigger);
    expect(screen.queryByRole("img")).not.toBeInTheDocument();
  });

  it("counts several captures and stacks them in the order they happened", async () => {
    // The normal shape of a computer-use task. Rendering the first and dropping
    // the rest was the other way this could have gone wrong.
    renderChat([
      user("Reply to the top email", 1_700_000_000_000),
      capture("b25l", 1_700_000_001_000),
      capture("dHdv", 1_700_000_002_000),
      capture("dGhyZWU=", 1_700_000_003_000),
      { role: "assistant", content: "Sent.", timestamp: 1_700_000_004_000 },
    ]);

    const trigger = await waitFor(() =>
      screen.getByRole("button", { name: "Saw the screen 3 times" }),
    );
    fireEvent.click(trigger);

    const sources = screen.getAllByRole("img").map((img) => img.getAttribute("src"));
    expect(sources).toEqual([
      "data:image/png;base64,b25l",
      "data:image/png;base64,dHdv",
      "data:image/png;base64,dGhyZWU=",
    ]);
  });

  it("says a capture did not come back instead of offering an empty drawer", async () => {
    // A denied screen-recording permission looks exactly like this: the call
    // happened, no image arrived. There is nothing to open, so there is no
    // disclosure to open, and the label never claims Juno saw anything.
    renderChat([
      user("What is on my screen?", 1_700_000_000_000),
      {
        role: "tool_call_request",
        content: "Using tool: capture_screenshot",
        tool_name: "capture_screenshot",
        success: false,
        timestamp: 1_700_000_001_000,
      },
      { role: "assistant", content: "I could not see it.", timestamp: 1_700_000_002_000 },
    ]);

    await waitFor(() => {
      expect(
        screen.getByText("A screen capture did not come back."),
      ).toBeInTheDocument();
    });
    expect(screen.queryByRole("button", { name: /Saw the screen/ })).not.toBeInTheDocument();
  });

  it("names the captures that went missing alongside the ones that did not", async () => {
    renderChat([
      user("Walk through setup", 1_700_000_000_000),
      capture("b25l", 1_700_000_001_000),
      {
        role: "tool_call_request",
        content: "Using tool: capture_screenshot",
        tool_name: "capture_screenshot",
        success: false,
        timestamp: 1_700_000_002_000,
      },
      { role: "assistant", content: "Done.", timestamp: 1_700_000_003_000 },
    ]);

    // The label counts what there is to look at, not what was attempted.
    const trigger = await waitFor(() =>
      screen.getByRole("button", { name: "Saw the screen" }),
    );
    fireEvent.click(trigger);

    expect(screen.getAllByRole("img")).toHaveLength(1);
    expect(
      screen.getByText("One more capture did not come back."),
    ).toBeInTheDocument();
  });

  it("falls back to words when the browser refuses the image", async () => {
    // A truncated or malformed data URI otherwise leaves the broken-image glyph
    // sitting in the transcript.
    renderChat([
      user("What is on my screen?", 1_700_000_000_000),
      capture("not-base64", 1_700_000_001_000),
      { role: "assistant", content: "Your inbox.", timestamp: 1_700_000_002_000 },
    ]);

    const trigger = await waitFor(() =>
      screen.getByRole("button", { name: "Saw the screen" }),
    );
    fireEvent.click(trigger);

    fireEvent.error(screen.getByRole("img"));

    expect(screen.queryByRole("img")).not.toBeInTheDocument();
    expect(
      screen.getByText("This capture could not be shown."),
    ).toBeInTheDocument();
  });

  it("stays out of a turn that took no captures", async () => {
    renderChat([
      user("What is the capital of Spain?", 1_700_000_000_000),
      { role: "assistant", content: "Madrid.", timestamp: 1_700_000_001_000 },
    ]);

    await waitFor(() => expect(screen.getByText("Madrid.")).toBeInTheDocument());
    expect(screen.queryByRole("button", { name: /Saw the screen/ })).not.toBeInTheDocument();
    expect(screen.queryByText(/did not come back/)).not.toBeInTheDocument();
  });

  it("keeps each turn's captures on its own reply", async () => {
    renderChat([
      user("First", 1_700_000_000_000),
      capture("Zmlyc3Q=", 1_700_000_001_000),
      { role: "assistant", content: "One.", timestamp: 1_700_000_002_000 },
      user("Second", 1_700_000_003_000),
      capture("c2Vjb25k", 1_700_000_004_000),
      capture("dGhpcmQ=", 1_700_000_005_000),
      { role: "assistant", content: "Two.", timestamp: 1_700_000_006_000 },
    ]);

    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Saw the screen" })).toBeInTheDocument();
    });
    expect(
      screen.getByRole("button", { name: "Saw the screen 2 times" }),
    ).toBeInTheDocument();
  });
});

/**
 * The photo the person attached, in their own bubble.
 *
 * The bug this guards (LAC-4183) was a silent drop: the image travelled all the
 * way to Rust and only one provider ever used it, so a pasted photo left no
 * trace anywhere a person could see. The thumbnail is how they know it went.
 * It renders from `msg.images`, which nothing else on the bubble reads, so a
 * refactor that drops the field puts the silence back without failing a thing.
 */
describe("the person's own attachments", () => {
  const PIXEL = "data:image/png;base64,aGVsbG8=";

  it("shows the attached photo alongside what they typed", async () => {
    renderChat([
      { ...user("What is this?", 1_700_000_000_000), images: [PIXEL] },
    ]);

    const image = await waitFor(() =>
      screen.getByRole("img", { name: "Attached image" }),
    );
    expect(image).toHaveAttribute("src", PIXEL);
    // The text is still theirs to read; the photo is added to it, not swapped in.
    expect(screen.getByText("What is this?")).toBeInTheDocument();
  });

  it("shows every attachment, in the order they attached them", async () => {
    // Rendering the first and dropping the rest is the other way this goes wrong.
    const second = "data:image/png;base64,d29ybGQ=";
    renderChat([
      { ...user("Compare these two", 1_700_000_000_000), images: [PIXEL, second] },
    ]);

    await waitFor(() => expect(screen.getAllByRole("img")).toHaveLength(2));
    expect(screen.getAllByRole("img").map((img) => img.getAttribute("src"))).toEqual([
      PIXEL,
      second,
    ]);
  });

  it("leaves a plain typed message with no image in it", async () => {
    renderChat([user("What is the capital of Spain?", 1_700_000_000_000)]);

    await waitFor(() => {
      expect(screen.getByText("What is the capital of Spain?")).toBeInTheDocument();
    });
    expect(screen.queryByRole("img")).not.toBeInTheDocument();
  });
});
