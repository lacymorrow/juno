import { fireEvent, render, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
  emit: vi.fn(),
}));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));
vi.mock("@/lib/permissions-service", () => ({
  getPermissionsStatus: vi.fn(async () => ({ all_granted: true })),
  invalidatePermissionsCache: vi.fn(),
}));
vi.mock("../../UpdatesGroup", () => ({
  UpdatesGroup: () => <h3>Updates</h3>,
}));
vi.mock("../../AppearancePicker", () => ({
  AppearancePicker: () => <div />,
}));
vi.mock("../../useBarAppearance", () => ({
  useBarAppearance: () => ({ value: "avatar", saving: false, change: vi.fn() }),
}));

import { invoke } from "@tauri-apps/api/core";
import GeneralSettings from "../GeneralSettings";
import { COMMANDS } from "@/lib/constants.generated";
import { AdvancedSettingsProvider } from "../../AdvancedSettingsContext";
import type { SettingsSectionProps } from "../../types";

/// The switch's id is also the anchor the settings registry deep-links to
/// (`general.launch_animation` -> "launch-animation"), so finding it by id
/// keeps the two from drifting apart.
const SWITCH_ID = "launch-animation";

/** The backend as the row sees it, with the saved switch and a save that may refuse. */
function backend(saved: boolean, save: () => Promise<unknown> = async () => undefined) {
  vi.mocked(invoke).mockImplementation(async (command: string) => {
    if (command === COMMANDS.SETTINGS_GET_FLOATING_BAR_SETTINGS) {
      return { launch_animation: saved };
    }
    if (command === COMMANDS.INTRO_SET_LAUNCH_ANIMATION) return save();
    if (command === COMMANDS.SETTINGS_GET_ADVANCED_SETTINGS_ENABLED) return false;
    return undefined;
  });
}

function show() {
  const { container } = render(
    <AdvancedSettingsProvider>
      <GeneralSettings settings={{} as SettingsSectionProps["settings"]} />
    </AdvancedSettingsProvider>,
  );
  return () => container.querySelector(`#${SWITCH_ID}`);
}

describe("the launch animation switch", () => {
  it("shows the saved answer, so turning it off survives a restart", async () => {
    backend(false);
    const found = show();
    // The side effect, not the node: the row renders on at first and the
    // saved answer arrives with the settings read.
    await waitFor(() => expect(found()?.getAttribute("aria-checked")).toBe("false"));
  });

  it("saves through the backend, never in the page", async () => {
    backend(true);
    const found = show();
    await waitFor(() => expect(found()?.getAttribute("aria-checked")).toBe("true"));

    const control = found();
    if (!control) throw new Error("the launch animation switch never rendered");
    fireEvent.click(control);

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith(COMMANDS.INTRO_SET_LAUNCH_ANIMATION, {
        enabled: false,
      }),
    );
  });

  it("puts the switch back when the save is refused", async () => {
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
    backend(true, async () => {
      throw new Error("the store is unwritable");
    });
    const found = show();
    await waitFor(() => expect(found()?.getAttribute("aria-checked")).toBe("true"));

    const control = found();
    if (!control) throw new Error("the launch animation switch never rendered");
    fireEvent.click(control);

    // Optimistic, so it shows off first, then comes back: what must not
    // happen is the row claiming a setting the backend did not take.
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith(COMMANDS.INTRO_SET_LAUNCH_ANIMATION, {
        enabled: false,
      }),
    );
    await waitFor(() => expect(found()?.getAttribute("aria-checked")).toBe("true"));
    quiet.mockRestore();
  });
});
