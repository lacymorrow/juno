import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { QueuedMessages } from "@/components/chat/QueuedMessages";
import { useMessageQueue } from "@/hooks/useMessageQueue";
import { COMMANDS, EVENTS } from "@/lib/constants.generated";
import { dataUrlToFile } from "@/lib/dataUrlToFile";
import { joinDrafts, queuedHeight, type ReturnedDraft } from "@/lib/queuedMessages";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(), emit: vi.fn() }));

const card = (id: string, text: string, imageCount = 0) => ({ id, text, imageCount });

const handlers = new Map<string, (event: { payload: unknown }) => void>();
const emit = (payload: unknown) =>
  act(() => handlers.get(EVENTS.MESSAGES_QUEUE_CHANGED)?.({ payload }));

beforeEach(() => {
  handlers.clear();
  vi.mocked(invoke).mockReset();
  vi.mocked(listen).mockImplementation((name, handler) => {
    handlers.set(name, handler as (event: { payload: unknown }) => void);
    return Promise.resolve(() => {});
  });
});

describe("QueuedMessages", () => {
  it("draws nothing when nothing waits", () => {
    const { container } = render(<QueuedMessages items={[]} />);
    expect(container.firstChild).toBeNull();
  });

  it("says one message waits, and offers no move for it", () => {
    render(<QueuedMessages items={[card("a", "then open Mail")]} />);
    expect(screen.getByRole("status").textContent).toBe("Sends when Juno is done");
    expect(screen.queryByLabelText("Move up")).toBeNull();
  });

  it("lists several in order and moves all but the first", () => {
    render(<QueuedMessages items={[card("a", "one"), card("b", "", 2)]} />);
    expect(screen.getByRole("status").textContent).toContain("2 queued");
    expect(screen.getAllByRole("listitem").map((li) => li.textContent)).toEqual(["one", "Image2"]);
    expect(screen.getAllByLabelText("Move up")).toHaveLength(1);
  });

  it.each([
    ["Stop and send now", COMMANDS.MESSAGE_QUEUE_SEND_NOW],
    ["Move up", COMMANDS.MESSAGE_QUEUE_MOVE_UP],
    ["Edit", COMMANDS.MESSAGE_QUEUE_EDIT],
    ["Delete", COMMANDS.MESSAGE_QUEUE_REMOVE],
  ])("%s asks Rust about that card", (label, command) => {
    render(<QueuedMessages items={[card("a", "one"), card("b", "two")]} />);
    const buttons = screen.getAllByLabelText(label);
    fireEvent.click(buttons[buttons.length - 1]);
    expect(invoke).toHaveBeenCalledWith(command, { id: "b" });
  });
});

describe("useMessageQueue", () => {
  const onReturned = vi.fn<(draft: ReturnedDraft) => void>();
  function Box() {
    const items = useMessageQueue("main", onReturned);
    return <QueuedMessages items={items} />;
  }

  beforeEach(() => onReturned.mockReset());

  it("shows what was already waiting when the box opens", async () => {
    vi.mocked(invoke).mockResolvedValue({ revision: 3, items: [card("a", "waiting")], returnedTo: null });
    render(<Box />);
    expect(await screen.findByText("waiting")).toBeTruthy();
  });

  it("ignores an older snapshot arriving late", async () => {
    vi.mocked(invoke).mockResolvedValue({ revision: 5, items: [card("a", "newer")], returnedTo: null });
    render(<Box />);
    await screen.findByText("newer");
    await emit({ revision: 4, items: [], returnedTo: null });
    expect(screen.getByText("newer")).toBeTruthy();
  });

  it("takes back text handed to this box, and not text meant for the other", async () => {
    vi.mocked(invoke).mockImplementation((command) =>
      Promise.resolve(
        command === COMMANDS.MESSAGE_QUEUE_TAKE_RETURNED
          ? { text: "come back", images: [] }
          : { revision: 1, items: [], returnedTo: "bar" },
      ),
    );
    render(<Box />);
    await waitFor(() => expect(handlers.has(EVENTS.MESSAGES_QUEUE_CHANGED)).toBe(true));
    expect(invoke).not.toHaveBeenCalledWith(COMMANDS.MESSAGE_QUEUE_TAKE_RETURNED);
    await emit({ revision: 2, items: [], returnedTo: "main" });
    await waitFor(() => expect(onReturned).toHaveBeenCalledWith({ text: "come back", images: [] }));
  });
});

describe("queue helpers", () => {
  it("takes no room empty and stops growing at three rows", () => {
    expect(queuedHeight(0)).toBe(0);
    expect(queuedHeight(2)).toBeGreaterThan(queuedHeight(1));
    expect(queuedHeight(9)).toBe(queuedHeight(3));
  });

  it("puts returned text ahead of what is being typed", () => {
    expect(joinDrafts("queued", "draft")).toBe("queued\n\ndraft");
    expect(joinDrafts("queued", "")).toBe("queued");
  });

  it("rebuilds a pasted picture and refuses anything else", () => {
    const file = dataUrlToFile("data:image/png;base64,AAAA");
    expect(file?.type).toBe("image/png");
    expect(file?.size).toBe(3);
    expect(dataUrlToFile("https://example.com/x.png")).toBeNull();
  });
});
