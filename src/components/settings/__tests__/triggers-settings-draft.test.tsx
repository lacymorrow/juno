import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
  emit: vi.fn(),
}));
vi.mock("sonner", () => ({ toast: { error: vi.fn(), success: vi.fn() } }));

import { COMMANDS } from "@/lib/constants.generated";
import TriggersSettings from "@/components/settings/sections/TriggersSettings";
import { AdvancedSettingsProvider } from "@/components/settings/AdvancedSettingsContext";
import type { SettingsSectionProps } from "@/components/settings/types";

const STORED = [
  {
    id: "row-hold",
    gesture: "hold",
    target: "agent",
    binding: { kind: "keyboard", shortcut: "Fn" },
    phrase: null,
    require_hey_prefix: false,
    enabled: true,
  },
];

const settings = { alwaysListeningActive: false } as unknown as SettingsSectionProps["settings"];

const saves = () =>
  invoke.mock.calls.filter(([c]) => c === COMMANDS.TRIGGERS_SET_TRIGGERS);

describe("a new row is a draft until it is finished", () => {
  beforeEach(() => {
    invoke.mockReset();
    invoke.mockImplementation((command: string, args?: { triggers?: unknown[] }) => {
      switch (command) {
        case COMMANDS.SETTINGS_GET_ADVANCED_SETTINGS_ENABLED:
          return Promise.resolve(true);
        case COMMANDS.TRIGGERS_GET_TRIGGERS:
          return Promise.resolve(STORED);
        case COMMANDS.TRIGGERS_GET_TRIGGER_ISSUES:
          return Promise.resolve([]);
        case COMMANDS.TRIGGERS_SET_TRIGGERS:
          return Promise.resolve(
            (args?.triggers ?? []).map((t, i) => ({ ...(t as object), id: `saved-${i}` })),
          );
        default:
          return Promise.resolve(null);
      }
    });
  });

  const mount = async () => {
    render(
      <AdvancedSettingsProvider>
        <TriggersSettings settings={settings} />
      </AdvancedSettingsProvider>,
    );
    await screen.findByLabelText("Enable Hold to talk to Juno");
  };

  it("add shortcut then cancel saves nothing and leaves the list unchanged", async () => {
    await mount();
    fireEvent.click(screen.getByRole("button", { name: /Add shortcut/ }));
    fireEvent.click(await screen.findByRole("button", { name: /^Cancel/ }));
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: /Edit binding for Hold to dictate/ })).toBeNull(),
    );
    expect(saves()).toHaveLength(0);
  });

  it("add wake phrase saves nothing until a phrase is typed", async () => {
    await mount();
    fireEvent.click(screen.getByRole("button", { name: /Add wake phrase/ }));
    const input = await screen.findByLabelText("Wake phrase");
    expect((input as HTMLInputElement).value).toBe("");
    expect(saves()).toHaveLength(0);

    fireEvent.change(input, { target: { value: "computer" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(saves()).toHaveLength(1));
    expect((saves()[0][1] as { triggers: Array<{ phrase: string }> }).triggers[1].phrase).toBe(
      "computer",
    );
  });

  it("a Say draft says Return saves it, and the hint goes once it is saved", async () => {
    await mount();
    fireEvent.click(screen.getByRole("button", { name: /Add wake phrase/ }));
    const input = await screen.findByLabelText("Wake phrase");
    expect(screen.getByText("Press Return to save.")).toBeTruthy();
    const draftSwitch = screen.getByRole("switch", { name: /^Enable Say/ });
    expect((draftSwitch as HTMLButtonElement).disabled).toBe(true);
    // Nothing is saved, so nothing is listening: no chip, no mic note.
    expect(screen.queryByText(/Needs mic|^Listening$/)).toBeNull();
    expect(screen.queryByText(/microphone stays/)).toBeNull();

    fireEvent.change(input, { target: { value: "computer" } });
    expect(screen.getByText("Press Return to save.")).toBeTruthy();
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(saves()).toHaveLength(1));
    await waitFor(() => expect(screen.queryByText("Press Return to save.")).toBeNull());
    expect(
      (screen.getByRole("switch", { name: /^Enable Say/ }) as HTMLButtonElement).disabled,
    ).toBe(false);
    expect(screen.getByText(/Needs mic/)).toBeTruthy();
    expect(screen.getByText(/microphone stays/)).toBeTruthy();
  });

  it("deleting a wake phrase draft saves nothing", async () => {
    await mount();
    fireEvent.click(screen.getByRole("button", { name: /Add wake phrase/ }));
    await screen.findByLabelText("Wake phrase");
    fireEvent.click(screen.getByRole("button", { name: /^Delete Say/ }));
    expect(screen.queryByLabelText("Wake phrase")).toBeNull();
    expect(saves()).toHaveLength(0);
  });
  it("typing a phrase, blurring, then Delete saves nothing", async () => {
    await mount();
    fireEvent.click(screen.getByRole("button", { name: /Add wake phrase/ }));
    const input = await screen.findByLabelText("Wake phrase");
    fireEvent.change(input, { target: { value: "computer" } });
    fireEvent.blur(input);
    fireEvent.click(screen.getByRole("button", { name: /^Delete Say/ }));
    // Let any save a blur started resolve before asserting it never happened.
    await new Promise((r) => setTimeout(r, 20));
    expect(saves()).toHaveLength(0);
    expect(screen.queryByLabelText("Wake phrase")).toBeNull();
  });

  it("a keyboard draft commits through the recorder's save", async () => {
    await mount();
    fireEvent.click(screen.getByRole("button", { name: /Add shortcut/ }));
    const area = await screen.findByRole("textbox", { name: "Shortcut" });
    const press = { code: "KeyK", key: "k", metaKey: true };
    fireEvent.keyDown(area, press);
    fireEvent.keyUp(area, press);
    await waitFor(() => expect(saves()).toHaveLength(1));
    const sent = (saves()[0][1] as { triggers: Array<{ binding: { shortcut: string } }> }).triggers;
    expect(sent).toHaveLength(2);
    expect(sent[1].binding.shortcut).toMatch(/K/i);
  });

  it("a refused draft save keeps the editor open", async () => {
    const base = invoke.getMockImplementation();
    invoke.mockImplementation((command: string, args?: unknown) =>
      command === COMMANDS.TRIGGERS_SET_TRIGGERS
        ? Promise.reject("That shortcut is taken")
        : base?.(command, args),
    );
    await mount();
    fireEvent.click(screen.getByRole("button", { name: /Add shortcut/ }));
    const area = await screen.findByRole("textbox", { name: "Shortcut" });
    const press = { code: "KeyK", key: "k", metaKey: true };
    fireEvent.keyDown(area, press);
    fireEvent.keyUp(area, press);
    await waitFor(() => expect(saves()).toHaveLength(1));
    expect(await screen.findByRole("textbox", { name: "Shortcut" })).toBeTruthy();
  });
});
