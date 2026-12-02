import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

// SH-35: a render error stays inside one surface. Each test throws inside one
// boundary and checks that the rest of that window still renders.

/** Names of the surfaces that throw when rendered. */
const broken = vi.hoisted(() => new Set<string>());

/** A stand-in surface that renders its name, or throws while it is "broken". */
const surface = vi.hoisted(() => (name: string) => () => {
  if (broken.has(name)) throw new Error(`${name} broke`);
  return <div data-testid={name}>{name}</div>;
});

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
  emit: vi.fn(),
}));
vi.mock("@tauri-apps/api/app", () => ({ getVersion: vi.fn(async () => "0.0.0") }));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    label: "main",
    setTitle: vi.fn(() => Promise.resolve()),
    theme: vi.fn(() => Promise.resolve("light")),
    onThemeChanged: vi.fn(() => Promise.resolve(() => {})),
    startDragging: vi.fn(() => Promise.resolve()),
  }),
}));

// Providers and chrome around every window.
vi.mock("@/contexts/VoiceContext", () => ({
  VoiceProvider: ({ children }: { children: React.ReactNode }) => {
    if (broken.has("voice-provider")) throw new Error("voice provider broke");
    return children;
  },
}));
vi.mock("@/contexts/SettingsContext", () => ({
  SettingsProvider: ({ children }: { children: React.ReactNode }) => children,
  // A new object every render, like the real hook.
  useSettingsContext: () => ({ loadAllSettings: vi.fn(async () => {}) }),
}));
vi.mock("@/components/ui/sonner", () => ({ Toaster: surface("toaster") }));

// One stand-in per window.
vi.mock("@/FloatingPanel", () => ({ default: surface("floating-panel") }));
vi.mock("@/OnboardingWindow", () => ({ default: surface("onboarding") }));
vi.mock("@/components/DesktopCursorOverlay", () => ({ default: surface("cursor-overlay") }));
vi.mock("@/components/SnapWellsOverlay", () => ({ default: surface("snap-wells") }));
vi.mock("@/components/ListeningGlow", () => ({ default: surface("listening-glow") }));
vi.mock("@/components/intro/IntroReveal", () => ({ IntroReveal: surface("intro") }));

// The main and settings windows throw above their panel boundaries.
vi.mock("@/hooks/useEscapeStepsDown", () => ({
  useEscapeStepsDown: () => {
    if (broken.has("main-window") || broken.has("settings-window")) {
      throw new Error("window broke");
    }
  },
}));

// The bar's default look.
vi.mock("@/components/bar/island/IslandBar", () => ({ IslandBar: surface("island") }));
vi.mock("@/lib/barBoot", () => ({
  bootBarConfig: () => {
    if (broken.has("bar-host")) throw new Error("bar host broke");
    return { bar_appearance: "dynamic" };
  },
}));

// Main window panels.
vi.mock("@/hooks/useAgentSessions", () => ({
  useAgentSessions: () => ({ sessions: [], focusSession: () => {}, cancelSession: () => {} }),
}));
vi.mock("@/hooks/useOnboardingState", () => ({
  useOnboardingState: () => ({ state: null, isOnboardingActive: false }),
}));
// The header's stand-in keeps the two switches the panel tests need.
vi.mock("@/components/AppHeader", () => ({
  AppHeader: (props: { onViewChange: (view: string) => void; onToggleDevPanel: () => void }) => {
    if (broken.has("header")) throw new Error("header broke");
    return (
      <div data-testid="header">
        <button onClick={() => props.onViewChange("history")}>History</button>
        <button onClick={() => props.onViewChange("chat")}>Chat</button>
        <button onClick={props.onToggleDevPanel}>Developer</button>
      </div>
    );
  },
}));
vi.mock("@/components/chat/ChatInput", () => ({ ChatInput: surface("composer-input") }));
vi.mock("@/components/HistoryView", () => ({ HistoryView: surface("history") }));
vi.mock("@/components/DevToolsPanel", () => ({ default: surface("dev-panel") }));
vi.mock("@/components/ModalSystem", () => ({ ModalSystem: surface("dialogs") }));
vi.mock("@/components/ClickVisualizer", () => ({ default: surface("click-overlay") }));
vi.mock("@/components/CommandOverlay", () => ({ default: () => null }));
vi.mock("@/components/KeyPressOverlay", () => ({ default: () => null }));

// Pieces of the chat pane.
vi.mock("@/components/chat/ReplyChips", () => ({ ReplyChips: surface("reply-chips") }));
vi.mock("@/components/input-control/InputControlNotices", () => ({
  InputControlNotices: () => null,
}));
vi.mock("@/components/permissions/PermissionNotice", () => ({ PermissionNotice: () => null }));
vi.mock("@/components/ChatMessageV2", () => ({
  ChatMessageComponent: ({ msg }: { msg: { content: string } }) => {
    if (broken.has(msg.content)) throw new Error("message broke");
    return <div data-testid="rich-message">{msg.content}</div>;
  },
  awaitsApproval: () => false,
  isToolRow: () => false,
}));

// A piece an agent's card can be built from.
vi.mock("@/components/ui/badge", () => ({ Badge: surface("badge") }));

// Settings sections.
vi.mock("@/components/settings/index", () => ({
  GeneralSettings: surface("section-general"),
  TriggersSettings: surface("section-triggers"),
  VoiceSettings: surface("section-voice"),
  AIProviderSettings: surface("section-ai"),
  ModelsSettings: surface("section-models"),
  ToolsSettings: surface("section-tools"),
  AutomationsSettings: surface("section-automations"),
  NetworkSettings: surface("section-network"),
  SecuritySettings: surface("section-security"),
  AdvancedSettings: surface("section-advanced"),
}));

import App from "@/App";
import { AppRoot } from "@/AppRoot";
import { RecoverableBoundary, RETRY_WINDOW_MS } from "@/components/RecoverableBoundary";
import { AgentRosterStrip } from "@/components/AgentRosterStrip";
import { AgentSessionRows } from "@/components/AgentSessionRows";
import { AgentSessionSwitcher } from "@/components/AgentSessionSwitcher";
import { BarHost } from "@/components/bar/BarHost";
import { ChatContainerV2 } from "@/components/chat/ChatContainerV2";
import { JsxMessageRenderer } from "@/components/ui/jsx-message-renderer";
import ModularSettingsWindow from "@/components/settings/ModularSettingsWindow";
import { COMMANDS, EVENTS } from "@/lib/constants.generated";
import type { AgentSessionInfo } from "@/hooks/useAgentSessions";
import type { ChatMessage } from "@/types/chat";

const invokeMock = vi.mocked(invoke);
const listenMock = vi.mocked(listen);

/** Every line the boundaries sent to Juno's log. */
function logged(): string[] {
  return invokeMock.mock.calls
    .filter(([command]) => command === COMMANDS.APP_FRONTEND_LOG)
    .flatMap(([, args]) => (args as { entries: { message: string }[] }).entries)
    .map((entry) => entry.message);
}

/** Fire a backend event at whoever is listening for it, once someone is. */
async function emitBackend(name: string) {
  const find = () => listenMock.mock.calls.filter(([event]) => event === name);
  await waitFor(() => expect(find().length).toBeGreaterThan(0));
  act(() => {
    for (const [, handler] of find()) handler({ event: name, id: 0, payload: null });
  });
}

// React reports every caught error to the console; the assertions here are
// about the screen and the log, so the noise is muted.
const consoleError = vi.spyOn(console, "error");
beforeAll(() => {
  consoleError.mockImplementation(() => {});
  window.matchMedia ??= ((query: string) => ({
    matches: false,
    media: query,
    addEventListener: () => {},
    removeEventListener: () => {},
  })) as unknown as typeof window.matchMedia;
});
afterAll(() => consoleError.mockRestore());

beforeEach(() => {
  broken.clear();
  invokeMock.mockReset();
  invokeMock.mockImplementation(async () => undefined);
  listenMock.mockClear();
  window.history.pushState({}, "", "/");
});

describe("RecoverableBoundary", () => {
  const Surface = surface("panel");

  it("retries quietly once, so a passing failure is never seen", () => {
    // Fails until the boundary has heard of it (it logs, then retries).
    let ready = false;
    invokeMock.mockImplementation(async () => {
      ready = true;
    });
    function Flaky() {
      if (!ready) throw new Error("not ready");
      return <div>ready</div>;
    }
    render(
      <RecoverableBoundary surface="flaky" fallback={<div>empty</div>}>
        <Flaky />
      </RecoverableBoundary>,
    );
    expect(screen.getByText("ready")).toBeInTheDocument();
  });

  it("logs the error once, with the component stack, through frontend_log", async () => {
    broken.add("panel");
    const view = (key: number) => (
      <RecoverableBoundary surface="test panel" resetKeys={[key]}>
        <Surface />
      </RecoverableBoundary>
    );
    const { rerender } = render(view(0));
    rerender(view(1));
    rerender(view(2));
    await waitFor(() => expect(logged()).toHaveLength(1));
    expect(logged()[0]).toContain("[render] test panel failed:");
    expect(logged()[0]).toMatch(/\bat\b/);
    expect(logged()[0]).toContain("panel broke");
  });

  it("keeps the error inside Rust's line cap under a very long component stack", async () => {
    broken.add("panel");
    function Deep({ depth }: { depth: number }): React.ReactNode {
      return depth === 0 ? <Surface /> : <Deep depth={depth - 1} />;
    }
    render(
      <RecoverableBoundary surface="deep">
        <Deep depth={400} />
      </RecoverableBoundary>,
    );
    await waitFor(() => expect(logged()).toHaveLength(1));
    // MAX_MESSAGE_CHARS in frontend_log.rs.
    expect(logged()[0].length).toBeGreaterThan(4000);
    expect(logged()[0].slice(0, 4000)).toContain("Error: panel broke");
  });

  it("settles on the empty state and tries again when new data arrives", () => {
    broken.add("panel");
    const view = (key: number) => (
      <RecoverableBoundary surface="panel" resetKeys={[key]} fallback={<div>empty</div>}>
        <Surface />
      </RecoverableBoundary>
    );
    const { rerender } = render(view(0));
    expect(screen.getByText("empty")).toBeInTheDocument();

    broken.clear();
    rerender(view(0));
    expect(screen.getByText("empty")).toBeInTheDocument();
    rerender(view(1));
    expect(screen.getByTestId("panel")).toBeInTheDocument();
  });

  it("tries again on a backend event", async () => {
    broken.add("panel");
    render(
      <RecoverableBoundary surface="panel" resetOnEvents={["something-new"]}>
        <Surface />
      </RecoverableBoundary>,
    );
    broken.clear();
    await emitBackend("something-new");
    expect(screen.getByTestId("panel")).toBeInTheDocument();
  });

  it("does not loop on a surface that throws from an effect", async () => {
    const { useEffect } = await import("react");
    let mounts = 0;
    function BadEffect() {
      useEffect(() => {
        mounts++;
        throw new Error("effect broke");
      }, []);
      return <div>flash</div>;
    }
    render(
      <RecoverableBoundary surface="effect" fallback={<div>empty</div>}>
        <BadEffect />
      </RecoverableBoundary>,
    );
    expect(screen.getByText("empty")).toBeInTheDocument();
    expect(mounts).toBe(2);
    expect(RETRY_WINDOW_MS).toBeGreaterThan(0);
  });
});

describe("window roots", () => {
  it.each([
    ["/onboarding", "onboarding"],
    ["/settings", "settings-window"],
    ["/", "main-window"],
  ])("%s keeps a background and a Reload button, never a bug report", async (path, name) => {
    window.history.pushState({}, "", path);
    broken.add(name);
    render(<AppRoot />);
    expect(await screen.findByRole("button", { name: "Reload" })).toBeInTheDocument();
    expect(screen.getByTestId("toaster")).toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/error|wrong|crash|broke/i);
  });

  it("brings a titled window back when the person returns to it", async () => {
    window.history.pushState({}, "", "/onboarding");
    broken.add("onboarding");
    render(<AppRoot />);
    await screen.findByRole("button", { name: "Reload" });
    broken.clear();
    act(() => void window.dispatchEvent(new Event("focus")));
    expect(await screen.findByTestId("onboarding")).toBeInTheDocument();
  });

  it.each([
    ["/floating-panel", "floating-panel"],
    ["/desktop-cursor-overlay", "cursor-overlay"],
    ["/snap-wells-overlay", "snap-wells"],
    ["/listening-overlay", "listening-glow"],
    ["/intro", "intro"],
  ])("%s stays transparent and leaves the rest running", async (path, name) => {
    window.history.pushState({}, "", path);
    broken.add(name);
    render(<AppRoot />);
    await waitFor(() => expect(logged().join()).toContain(`window ${path} failed`));
    expect(screen.getByTestId("toaster")).toBeInTheDocument();
    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });

  it("contains a failure of the bar window itself", async () => {
    window.history.pushState({}, "", "/floating-bar");
    broken.add("bar-host");
    render(<AppRoot />);
    await waitFor(() => expect(logged().join()).toContain("window /floating-bar failed"));
    expect(screen.getByTestId("toaster")).toBeInTheDocument();
  });

  // Above the routes no window boundary can help: only the app root is left.
  it("keeps a titled window's Reload button when a provider throws", () => {
    window.history.pushState({}, "", "/onboarding");
    broken.add("voice-provider");
    render(<AppRoot />);
    expect(screen.getByRole("button", { name: "Reload" })).toBeInTheDocument();
    expect(logged().join()).toContain("app root failed");
  });

  it("paints nothing in a transparent window when a provider throws", () => {
    window.history.pushState({}, "", "/floating-panel");
    broken.add("voice-provider");
    const { container } = render(<AppRoot />);
    expect(container).toBeEmptyDOMElement();
    expect(logged().join()).toContain("app root failed");
  });

  it("loses only the toasts when the toaster throws", () => {
    window.history.pushState({}, "", "/intro");
    broken.add("toaster");
    render(<AppRoot />);
    expect(screen.getByTestId("intro")).toBeInTheDocument();
  });

  it("brings the toasts back when the person returns to the window", () => {
    window.history.pushState({}, "", "/intro");
    broken.add("toaster");
    render(<AppRoot />);
    expect(screen.queryByTestId("toaster")).not.toBeInTheDocument();
    broken.clear();
    act(() => void window.dispatchEvent(new Event("focus")));
    expect(screen.getByTestId("toaster")).toBeInTheDocument();
  });

  it("brings the toasts back on a bar event, with no focus", async () => {
    window.history.pushState({}, "", "/intro");
    broken.add("toaster");
    render(<AppRoot />);
    broken.clear();
    await emitBackend(EVENTS.BAR_STATE_UPDATE);
    expect(screen.getByTestId("toaster")).toBeInTheDocument();
  });
});

describe("bar", () => {
  it("contains a broken look and redraws it on the next bar event", async () => {
    broken.add("island");
    render(
      <>
        <div data-testid="beside" />
        <BarHost />
      </>,
    );
    expect(screen.getByTestId("beside")).toBeInTheDocument();
    expect(screen.queryByTestId("island")).not.toBeInTheDocument();
    broken.clear();
    await emitBackend(EVENTS.BAR_STATE_UPDATE);
    expect(screen.getByTestId("island")).toBeInTheDocument();
  });
});

const message = (role: ChatMessage["role"], content: string): ChatMessage =>
  ({ role, content, messageId: content }) as ChatMessage;

const chat = (conversation: ChatMessage[]) => (
  <>
    <div data-testid="composer" />
    <ChatContainerV2
      conversation={conversation}
      copiedMessageId={null}
      onCopyResponse={() => {}}
      onShareResponse={() => {}}
      onExamplePromptSelect={() => {}}
    />
  </>
);

describe("chat pane", () => {
  it("contains a broken pane and redraws it when the conversation changes", () => {
    broken.add("reply-chips");
    const { rerender } = render(chat([message("user", "hello")]));
    expect(screen.getByTestId("composer")).toBeInTheDocument();
    expect(screen.queryByTestId("rich-message")).not.toBeInTheDocument();

    broken.clear();
    rerender(chat([message("user", "hello"), message("assistant", "hi")]));
    expect(screen.getAllByTestId("rich-message")).toHaveLength(2);
  });

  it("shows one broken reply as plain words and leaves the others alone", () => {
    broken.add("the bad reply");
    render(chat([message("user", "hello"), message("assistant", "the bad reply")]));
    expect(screen.getByTestId("rich-message")).toHaveTextContent("hello");
    expect(screen.getByText("the bad reply")).toBeInTheDocument();
    expect(screen.getByTestId("reply-chips")).toBeInTheDocument();
  });
});

describe("settings section", () => {
  it("keeps the sidebar, and another section still opens", async () => {
    broken.add("section-general");
    render(<ModularSettingsWindow />);
    expect(screen.getByRole("navigation", { name: "Settings sections" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Audio" }));
    expect(screen.getByTestId("section-voice")).toBeInTheDocument();

    broken.clear();
    fireEvent.click(screen.getByRole("button", { name: "General" }));
    expect(screen.getByTestId("section-general")).toBeInTheDocument();
  });
});

describe("agent card", () => {
  const card = (jsx: string) => (
    <>
      <div data-testid="beside" />
      <JsxMessageRenderer jsx={jsx} />
    </>
  );

  it("contains a card that throws and redraws it when new markup arrives", () => {
    broken.add("badge");
    const { rerender } = render(card("<Badge>one</Badge>"));
    expect(screen.getByTestId("beside")).toBeInTheDocument();
    expect(screen.queryByTestId("badge")).not.toBeInTheDocument();
    expect(logged().join()).toContain("agent card failed");

    broken.clear();
    rerender(card("<Badge>two</Badge>"));
    expect(screen.getByTestId("badge")).toBeInTheDocument();
  });
});

/** A session list that throws as soon as anything reads it. */
const badSessions = new Proxy([] as AgentSessionInfo[], {
  get() {
    throw new Error("bad sessions");
  },
});

describe("agent session cards", () => {
  it.each([
    ["switcher", <AgentSessionSwitcher sessions={badSessions} onFocus={() => {}} onCancel={() => {}} />],
    ["roster", <AgentRosterStrip sessions={badSessions} onFocus={() => {}} />],
    ["rows", <AgentSessionRows sessions={badSessions} onFocus={() => {}} />],
  ])("a broken session %s leaves its surroundings", (_name, card) => {
    render(
      <>
        <div data-testid="beside" />
        {card}
      </>,
    );
    expect(screen.getByTestId("beside")).toBeInTheDocument();
    expect(logged().join()).toContain("agent sessions failed");
  });
});

describe("main window panels", () => {
  it.each(["header", "click-overlay", "dialogs"])(
    "a broken %s leaves the composer",
    (name) => {
      broken.add(name);
      render(<App />);
      expect(screen.getByTestId("composer-input")).toBeInTheDocument();
      expect(logged().join()).toContain(`${name} broke`);
    },
  );

  it("a broken view leaves the header, and changing view recovers", () => {
    broken.add("history");
    render(<App />);
    fireEvent.click(screen.getByRole("button", { name: "History" }));
    expect(screen.getByTestId("header")).toBeInTheDocument();
    expect(screen.queryByTestId("history")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Chat" }));
    expect(screen.getByTestId("composer-input")).toBeInTheDocument();
  });

  it("draws a dialog that failed when the same menu item is chosen again", async () => {
    render(<App />);
    broken.add("dialogs");
    await emitBackend(EVENTS.MENU_SHOW_HELP);
    expect(screen.queryByTestId("dialogs")).not.toBeInTheDocument();
    broken.clear();
    await emitBackend(EVENTS.MENU_SHOW_HELP);
    expect(screen.getByTestId("dialogs")).toBeInTheDocument();
  });

  it("a broken developer panel leaves the composer", () => {
    broken.add("dev-panel");
    render(<App />);
    fireEvent.click(screen.getByRole("button", { name: "Developer" }));
    expect(screen.getByTestId("composer-input")).toBeInTheDocument();
    expect(logged().join()).toContain("developer panel failed");
  });
});
