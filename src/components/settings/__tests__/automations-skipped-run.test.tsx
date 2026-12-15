import { render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
  emit: vi.fn(),
}));
vi.mock("sonner", () => ({
  toast: { error: vi.fn(), success: vi.fn(), info: vi.fn() },
}));

import { COMMANDS } from "@/lib/constants.generated";
import AutomationsSettings from "@/components/settings/sections/AutomationsSettings";
import { AdvancedSettingsProvider } from "@/components/settings/AdvancedSettingsContext";

/** The exact sentence `scheduler.rs` writes into `last_result` on a skip. */
const SKIPPED_RESULT = "skipped: too late to run after a missed schedule";

type Automation = {
  id: string;
  name: string;
  query: string;
  cron: string;
  natural_language: string | null;
  enabled: boolean;
  notify: boolean;
  created_at: number;
  last_run_at: number | null;
  next_run_at: number | null;
  last_result: string | null;
};

const automation = (lastResult: string | null): Automation => ({
  id: "a1",
  name: "Morning email check",
  query: "check my emails",
  cron: "0 9 * * *",
  natural_language: "every day at 9am",
  enabled: true,
  notify: true,
  created_at: 1_700_000_000,
  // A skip leaves last_run_at alone, so the row still carries an older real run.
  last_run_at: 1_700_000_000,
  next_run_at: 1_800_000_000,
  last_result: lastResult,
});

const renderWith = async (lastResult: string | null) => {
  invoke.mockImplementation((command: string) => {
    if (command === COMMANDS.SCHEDULER_LIST_SCHEDULED_TASKS) {
      return Promise.resolve([automation(lastResult)]);
    }
    // The advanced-settings flag, and anything else the section asks for.
    return Promise.resolve(false);
  });
  render(
    <AdvancedSettingsProvider>
      <AutomationsSettings />
    </AdvancedSettingsProvider>,
  );
  // The list arrives from an awaited invoke, so wait for the row itself.
  await screen.findByText("Morning email check");
};

describe("AutomationsSettings: a skipped missed run", () => {
  beforeEach(() => {
    invoke.mockReset();
  });

  it("says the run was skipped, with the reason, and not as a failure", async () => {
    await renderWith(SKIPPED_RESULT);

    const badge = screen.getByText("Run skipped");
    expect(badge).toBeInTheDocument();
    // The whole point: a skip is a state, not an error. `bg-destructive` is the
    // discriminator: every badge variant's base classes mention destructive in
    // its aria-invalid rules, so a bare "destructive" assert passes vacuously.
    expect(badge.className).not.toContain("bg-destructive");
    expect(screen.queryByText("Last run failed")).not.toBeInTheDocument();

    expect(
      screen.getByText("Skipped: too late to run after a missed schedule."),
    ).toBeInTheDocument();
  });

  it("still marks a failed run as failed", async () => {
    await renderWith("error: provider unreachable");

    const badge = screen.getByText("Last run failed");
    expect(badge.className).toContain("bg-destructive");
    expect(screen.queryByText("Run skipped")).not.toBeInTheDocument();
  });

  it("falls back to a bare sentence when the skip carries no reason", async () => {
    await renderWith("skipped:");

    expect(screen.getByText("Run skipped")).toBeInTheDocument();
    expect(screen.getByText("The scheduled run was skipped.")).toBeInTheDocument();
  });

  it("does not read an unrelated result that merely starts with the word", async () => {
    await renderWith("skippedfoo");

    expect(screen.queryByText("Run skipped")).not.toBeInTheDocument();
  });

  it("says nothing extra when the last run was submitted", async () => {
    await renderWith("submitted");

    expect(screen.queryByText("Run skipped")).not.toBeInTheDocument();
    expect(screen.queryByText("Last run failed")).not.toBeInTheDocument();
    expect(screen.queryByText(/too late to run/i)).not.toBeInTheDocument();
  });
});
