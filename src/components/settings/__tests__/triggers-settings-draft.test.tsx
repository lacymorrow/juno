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

  it("deleting a wake phrase draft saves nothing", async () => {
    await mount();
    fireEvent.click(screen.getByRole("button", { name: /Add wake phrase/ }));
    await screen.findByLabelText("Wake phrase");
    fireEvent.click(screen.getByRole("button", { name: /^Delete Say/ }));
    expect(screen.queryByLabelText("Wake phrase")).toBeNull();
    expect(saves()).toHaveLength(0);
  });
});
