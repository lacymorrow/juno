import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
  emit: vi.fn(),
}));

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import ModelsSettings from "../ModelsSettings";
import { AdvancedSettingsProvider } from "../../AdvancedSettingsContext";
import { COMMANDS, EVENTS } from "@/lib/constants.generated";
import type { SttModelInfo, SttModelsStatus } from "@/hooks/useSttModels";

const invokeMock = vi.mocked(invoke);

/** The catalog exactly as the backend returns it on Apple Silicon. */
function arm64Models(): SttModelInfo[] {
  return [
    row("tiny-en", "whisper", "Whisper tiny.en", 75, { downloaded: true, bundled: true, active: true, tier: "fast", tier_name: "Fast" }),
    row("parakeet-ctc", "parakeet", "Parakeet CTC 0.6B", 612, { tier: "balanced", tier_name: "Balanced", recommended: true }),
    row("large-v3", "whisper", "Whisper large-v3", 3100, { tier: "accurate", tier_name: "Most accurate" }),
    row("large-v3-turbo", "whisper", "Whisper large-v3-turbo", 600, {}),
    row("small-en", "whisper", "Whisper small.en", 466, {}),
  ];
}

/** ...and on Intel: no Parakeet row, turbo is Balanced. */
function intelModels(): SttModelInfo[] {
  return [
    row("tiny-en", "whisper", "Whisper tiny.en", 75, { downloaded: true, bundled: true, active: true, tier: "fast", tier_name: "Fast" }),
    row("large-v3-turbo", "whisper", "Whisper large-v3-turbo", 600, { tier: "balanced", tier_name: "Balanced", recommended: true }),
    row("large-v3", "whisper", "Whisper large-v3", 3100, { tier: "accurate", tier_name: "Most accurate" }),
    row("small-en", "whisper", "Whisper small.en", 466, {}),
  ];
}

function row(
  id: string,
  engine: SttModelInfo["engine"],
  name: string,
  size_mb: number,
  overrides: Partial<SttModelInfo>,
): SttModelInfo {
  return {
    id,
    engine,
    name,
    size_mb,
    downloaded: false,
    bundled: false,
    active: false,
    tier: null,
    tier_name: null,
    recommended: false,
    speed: 3,
    accuracy: 3,
    removal_activates: null,
    mirrored: false,
    ...overrides,
  };
}

function status(models: SttModelInfo[], extra: Partial<SttModelsStatus> = {}): SttModelsStatus {
  const active = models.find((m) => m.active);
  return {
    arch: models.some((m) => m.engine === "parakeet") ? "aarch64" : "x86_64",
    models,
    active_id: active?.id ?? "tiny-en",
    download: null,
    offer_recommended: false,
    quality_notice: null,
    network: "reachable",
    network_note: null,
    ...extra,
  };
}

/** The work-laptop case: the internet is up, Hugging Face is not reachable. */
function blockedStatus(models: SttModelInfo[]): SttModelsStatus {
  return status(models, { network: "blocked", network_note: "Not available on this network." });
}

function mockBackend(current: () => SttModelsStatus, advanced = false) {
  invokeMock.mockImplementation(async (command: string) => {
    if (command === COMMANDS.STT_MODELS_GET_STATUS) return current();
    if (command === COMMANDS.SETTINGS_GET_ADVANCED_SETTINGS_ENABLED) return advanced;
    return undefined;
  });
}

async function mount() {
  render(
    <AdvancedSettingsProvider>
      <ModelsSettings />
    </AdvancedSettingsProvider>,
  );
  await waitFor(() => expect(screen.getByTestId("model-row-tiny-en")).toBeInTheDocument());
}

function rowIds(): string[] {
  return screen
    .getAllByTestId(/^model-row-/)
    .map((el) => el.getAttribute("data-testid")!.replace("model-row-", ""));
}

/** The heading each row actually shows a person, in order. */
function rowTitles(): string[] {
  return screen
    .getAllByTestId(/^model-row-/)
    .map((el) => el.querySelector("span.font-semibold")!.textContent!.trim());
}

// src/test/setup.ts makes navigator.onLine writable (not configurable).
function setOnline(online: boolean) {
  (navigator as unknown as { onLine: boolean }).onLine = online;
}

beforeEach(() => {
  invokeMock.mockReset();
  setOnline(true);
});

describe("Models pane: one list, three tiers, full catalog under Advanced", () => {
  it("shows exactly Fast, Balanced, Most accurate on Apple Silicon with Parakeet as Balanced", async () => {
    mockBackend(() => status(arm64Models()));
    await mount();
    expect(rowIds()).toEqual(["tiny-en", "parakeet-ctc", "large-v3"]);
    const balanced = screen.getByTestId("model-row-parakeet-ctc");
    expect(within(balanced).getByText("Balanced")).toBeInTheDocument();
    expect(within(balanced).getByText("Recommended")).toBeInTheDocument();
    // The outcome, the size, and nothing else: the model's own name and the
    // engine behind it are not things a person chooses by.
    expect(within(balanced).getByText(/^612 MB$/)).toBeInTheDocument();
    expect(screen.queryByText(/Parakeet CTC/)).not.toBeInTheDocument();
    expect(screen.queryByText(/Whisper/)).not.toBeInTheDocument();
  });

  it("never renders a Parakeet row on Intel and recommends large-v3-turbo", async () => {
    mockBackend(() => status(intelModels()));
    await mount();
    expect(rowIds()).toEqual(["tiny-en", "large-v3-turbo", "large-v3"]);
    expect(screen.queryByText(/Parakeet/)).not.toBeInTheDocument();
    const balanced = screen.getByTestId("model-row-large-v3-turbo");
    expect(within(balanced).getByText("Balanced")).toBeInTheDocument();
    expect(within(balanced).getByText("Recommended")).toBeInTheDocument();
    // Same three outcome names as any other Mac. Nothing names the hardware,
    // and nothing says a model is missing: the row simply is not there.
    expect(rowTitles()).toEqual(["Fast", "Balanced", "Most accurate"]);
    expect(screen.queryByText(/Intel|Apple Silicon|arm64|x86_64/i)).not.toBeInTheDocument();
  });

  it("reveals the rest of the catalog as more rows in the same list when Advanced is on", async () => {
    mockBackend(() => status(arm64Models()), true);
    await mount();
    await waitFor(() => expect(rowIds()).toHaveLength(5));
    expect(rowIds()).toEqual(["tiny-en", "parakeet-ctc", "large-v3", "large-v3-turbo", "small-en"]);
    // Still one Active mark, no second section.
    expect(screen.getAllByText("Active")).toHaveLength(1);
    // And this is where the implementation appears: the model's own name and
    // the engine behind it, on the same rows, for whoever asked to see them.
    const balanced = screen.getByTestId("model-row-parakeet-ctc");
    expect(within(balanced).getByText("Balanced")).toBeInTheDocument();
    expect(
      within(balanced).getByText(/Parakeet CTC 0.6B · Parakeet · 612 MB/),
    ).toBeInTheDocument();
    // A row with no tier has no outcome name, so it keeps its own.
    expect(
      within(screen.getByTestId("model-row-small-en")).getByText("Whisper small.en"),
    ).toBeInTheDocument();
  });

  it("says once, for the whole section, that models run on the Mac", async () => {
    mockBackend(() => status(arm64Models()));
    await mount();
    expect(screen.getAllByText(/run on your Mac/)).toHaveLength(1);
  });
});

describe("Models pane: exactly one action per row state, exactly one Active", () => {
  it("renders Download for a model that is not on disk, and never a Use button", async () => {
    mockBackend(() => status(arm64Models()));
    await mount();
    const parakeet = screen.getByTestId("model-row-parakeet-ctc");
    expect(within(parakeet).getByRole("button", { name: "Download: Balanced" })).toBeEnabled();
    expect(within(parakeet).queryByRole("button", { name: /^Use/ })).not.toBeInTheDocument();
    expect(within(parakeet).queryByRole("button", { name: /Remove/ })).not.toBeInTheDocument();
  });

  it("renders a progress bar with a cancel while downloading, and disables other Downloads", async () => {
    const models = arm64Models();
    mockBackend(() =>
      status(models, {
        download: {
          model_id: "parakeet-ctc",
          bytes_downloaded: 306 * 1024 * 1024,
          total_bytes: 612 * 1024 * 1024,
          percent: 50,
          activate_when_done: false,
        },
      }),
    );
    await mount();
    const parakeet = screen.getByTestId("model-row-parakeet-ctc");
    expect(within(parakeet).getByLabelText("Download progress")).toBeInTheDocument();
    expect(within(parakeet).getByText(/50% · 306 of 612 MB/)).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent(/Downloading Balanced/);
    expect(within(parakeet).getByRole("button", { name: "Cancel download" })).toBeEnabled();
    expect(within(parakeet).queryByRole("button", { name: /Download:/ })).not.toBeInTheDocument();

    const large = screen.getByTestId("model-row-large-v3");
    expect(within(large).getByRole("button", { name: "Download: Most accurate" })).toBeDisabled();
  });

  it("renders Use (and a trash) for a downloaded, inactive model", async () => {
    const models = arm64Models();
    models[1].downloaded = true;
    mockBackend(() => status(models));
    await mount();
    const parakeet = screen.getByTestId("model-row-parakeet-ctc");
    expect(within(parakeet).getByRole("button", { name: "Use Balanced" })).toBeEnabled();
    expect(within(parakeet).getByRole("button", { name: "Remove Balanced" })).toBeEnabled();
    expect(within(parakeet).queryByRole("button", { name: /Download:/ })).not.toBeInTheDocument();
  });

  it("marks exactly one row Active, as a check and not a button", async () => {
    const models = arm64Models();
    models[0].active = false;
    models[1].downloaded = true;
    models[1].active = true;
    mockBackend(() => status(models, { active_id: "parakeet-ctc" }));
    await mount();
    expect(screen.getAllByText("Active")).toHaveLength(1);
    expect(screen.getByTestId("active-parakeet-ctc")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Active" })).not.toBeInTheDocument();
    // tiny.en is now downloaded-and-inactive: it gets Use, but being bundled, no trash.
    const tiny = screen.getByTestId("model-row-tiny-en");
    expect(within(tiny).getByRole("button", { name: "Use Fast" })).toBeEnabled();
    expect(within(tiny).queryByRole("button", { name: /Remove/ })).not.toBeInTheDocument();
  });

  it("uses a model through the one engine-agnostic command", async () => {
    const models = arm64Models();
    models[1].downloaded = true;
    mockBackend(() => status(models));
    await mount();
    fireEvent.click(screen.getByRole("button", { name: "Use Balanced" }));
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith(COMMANDS.STT_MODELS_USE, { modelId: "parakeet-ctc" }),
    );
  });

  it("shows Try again after a failed download, never a dialog", async () => {
    mockBackend(() => status(arm64Models()));
    invokeMock.mockImplementation(async (command: string) => {
      if (command === COMMANDS.STT_MODELS_GET_STATUS) return status(arm64Models());
      if (command === COMMANDS.STT_MODELS_DOWNLOAD) throw new Error("the host refused the request");
      return false;
    });
    await mount();
    fireEvent.click(screen.getByRole("button", { name: "Download: Balanced" }));
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Try again: Balanced" })).toBeEnabled(),
    );
    // A plain line, never the backend's reason (which can carry a URL).
    expect(screen.getByRole("alert")).toHaveTextContent("The download didn't start. Try again.");
    expect(screen.getByRole("alert")).not.toHaveTextContent(/host refused/);
  });

  it("says one calm line when the network blocks the model host, and never names it", async () => {
    mockBackend(() => blockedStatus(arm64Models()));
    await mount();
    const note = await screen.findByTestId("model-network-note");
    expect(note).toHaveTextContent("Not available on this network.");
    // Said once above the list, not repeated on each row it applies to.
    expect(screen.getAllByTestId("model-network-note")).toHaveLength(1);
    // Nothing names Hugging Face, and nothing is a dialog or an error.
    expect(document.body.textContent).not.toMatch(/hugging\s*face/i);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    // Downloaded models are untouched.
    expect(screen.getByTestId("active-tiny-en")).toBeInTheDocument();
  });

  it("offers Try again on a blocked network, and it re-checks rather than re-downloading", async () => {
    let network: SttModelsStatus["network"] = "blocked";
    invokeMock.mockImplementation(async (command: string) => {
      if (command === COMMANDS.STT_MODELS_GET_STATUS)
        return network === "blocked"
          ? blockedStatus(arm64Models())
          : status(arm64Models());
      if (command === COMMANDS.SETTINGS_GET_ADVANCED_SETTINGS_ENABLED) return false;
      if (command === COMMANDS.MODEL_HOST_RECHECK) {
        network = "reachable";
        return network;
      }
      return undefined;
    });
    await mount();
    const retry = await screen.findByRole("button", { name: "Try again: Balanced" });
    // Enabled: pressing it is how someone says "try this network again".
    expect(retry).toBeEnabled();
    fireEvent.click(retry);
    // It asks the network, not for the file: a download that cannot work is
    // not started just to fail.
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith(COMMANDS.MODEL_HOST_RECHECK));
    expect(invokeMock).not.toHaveBeenCalledWith(
      COMMANDS.STT_MODELS_DOWNLOAD,
      expect.anything(),
    );
    // Once the network answers, the row goes back to offering the download.
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Download: Balanced" })).toBeEnabled(),
    );
    expect(screen.queryByTestId("model-network-note")).not.toBeInTheDocument();
  });

  it("on a blocked network, a model Juno keeps a copy of still downloads", async () => {
    const models = arm64Models().map((m) => ({ ...m, mirrored: m.recommended }));
    mockBackend(() => blockedStatus(models));
    await mount();
    fireEvent.click(await screen.findByRole("button", { name: "Download: Balanced" }));
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith(COMMANDS.STT_MODELS_DOWNLOAD, expect.anything()),
    );
    expect(invokeMock).not.toHaveBeenCalledWith(COMMANDS.MODEL_HOST_RECHECK);
    // The others still say what they can do here.
    expect(screen.getByRole("button", { name: "Try again: Most accurate" })).toBeEnabled();
  });

  it("with no internet, the state reads offline and never blames the model host", async () => {
    setOnline(false);
    mockBackend(() => status(arm64Models(), { network: "offline", network_note: null }));
    await mount();
    expect(screen.getByText(/No internet connection/)).toBeInTheDocument();
    expect(screen.queryByTestId("model-network-note")).not.toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/this network/i);
  });

  it("disables Download with a reason when offline; downloaded models are unaffected", async () => {
    setOnline(false);
    const models = arm64Models();
    models[1].downloaded = true;
    mockBackend(() => status(models));
    await mount();
    expect(screen.getByRole("button", { name: "Download: Most accurate" })).toBeDisabled();
    expect(screen.getByText(/No internet connection/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Use Balanced" })).toBeEnabled();
  });
});

describe("Models pane: delete", () => {
  it("never offers the trash for the bundled model or the active model", async () => {
    const models = arm64Models();
    models[1].downloaded = true; // parakeet: downloaded, inactive -> deletable
    mockBackend(() => status(models));
    await mount();
    expect(screen.getAllByRole("button", { name: /^Remove / })).toHaveLength(1);
    expect(screen.getByRole("button", { name: "Remove Balanced" })).toBeInTheDocument();
  });

  it("confirms inline with one tap and then calls the one delete command", async () => {
    const models = arm64Models();
    models[1].downloaded = true;
    mockBackend(() => status(models));
    await mount();
    fireEvent.click(screen.getByRole("button", { name: "Remove Balanced" }));
    const confirm = screen.getByRole("group", { name: "Remove Balanced?" });
    expect(within(confirm).getByText("Remove?")).toBeInTheDocument();
    fireEvent.click(within(confirm).getByRole("button", { name: "Confirm remove Balanced" }));
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith(COMMANDS.STT_MODELS_DELETE, { modelId: "parakeet-ctc" }),
    );
  });

  it("Keep backs out without calling delete", async () => {
    const models = arm64Models();
    models[1].downloaded = true;
    mockBackend(() => status(models));
    await mount();
    fireEvent.click(screen.getByRole("button", { name: "Remove Balanced" }));
    fireEvent.click(screen.getByRole("button", { name: "Keep" }));
    expect(screen.getByRole("button", { name: "Use Balanced" })).toBeInTheDocument();
    expect(invokeMock).not.toHaveBeenCalledWith(COMMANDS.STT_MODELS_DELETE, expect.anything());
  });
});

describe("Models pane: a lost connection is a pause, not a dead end", () => {
  /** Capture the pane's event handlers so a test can play the backend. */
  function captureEvents() {
    const handlers = new Map<string, (event: { payload: unknown }) => void>();
    vi.mocked(listen).mockImplementation(async (event, handler) => {
      handlers.set(event as string, handler as (event: { payload: unknown }) => void);
      return () => {};
    });
    return (event: string, payload: unknown) => {
      const handler = handlers.get(event);
      if (!handler) throw new Error(`no listener for ${event}`);
      act(() => handler({ payload }));
    };
  }

  it("says it will try again while waiting for the network, and keeps Cancel", async () => {
    mockBackend(() =>
      status(arm64Models(), {
        download: {
          model_id: "parakeet-ctc",
          bytes_downloaded: 100 * 1024 * 1024,
          total_bytes: 612 * 1024 * 1024,
          percent: 16,
          activate_when_done: false,
          waiting: true,
        },
      }),
    );
    await mount();
    const parakeet = screen.getByTestId("model-row-parakeet-ctc");
    expect(within(parakeet).getByText("No internet connection. Juno will try again.")).toBeInTheDocument();
    expect(within(parakeet).queryByText(/16%/)).not.toBeInTheDocument();
    expect(within(parakeet).getByRole("button", { name: "Cancel download" })).toBeEnabled();
  });

  it("goes back to percent the moment bytes flow again", async () => {
    const emit = captureEvents();
    mockBackend(() => status(arm64Models()));
    await mount();
    await waitFor(() => expect(vi.mocked(listen)).toHaveBeenCalled());
    const progress = {
      model_id: "parakeet-ctc",
      bytes_downloaded: 0,
      total_bytes: 612 * 1024 * 1024,
      percent: 20,
      activate_when_done: false,
    };
    emit(EVENTS.STT_MODELS_DOWNLOAD_PROGRESS, { ...progress, waiting: true });
    const parakeet = screen.getByTestId("model-row-parakeet-ctc");
    expect(within(parakeet).getByText("No internet connection. Juno will try again.")).toBeInTheDocument();
    emit(EVENTS.STT_MODELS_DOWNLOAD_PROGRESS, { ...progress, waiting: false });
    expect(within(parakeet).queryByText(/Juno will try again/)).not.toBeInTheDocument();
    expect(within(parakeet).getByText(/20%/)).toBeInTheDocument();
  });

  it("returns to Try again after a failed download, with no spinner left behind", async () => {
    const emit = captureEvents();
    let current = status(arm64Models(), {
      download: {
        model_id: "parakeet-ctc",
        bytes_downloaded: 10,
        total_bytes: 612 * 1024 * 1024,
        percent: 1,
        activate_when_done: false,
      },
    });
    mockBackend(() => current);
    await mount();
    await waitFor(() =>
      expect(within(screen.getByTestId("model-row-parakeet-ctc")).getByLabelText("Download progress")).toBeInTheDocument(),
    );

    // The backend gives up: the in-flight slot is empty and the event says why.
    current = status(arm64Models());
    emit(EVENTS.STT_MODELS_DOWNLOAD_ERROR, {
      model_id: "parakeet-ctc",
      error: "No internet connection. Try again when you're back online.",
      cancelled: false,
    });

    const parakeet = screen.getByTestId("model-row-parakeet-ctc");
    await waitFor(() =>
      expect(within(parakeet).getByRole("button", { name: "Try again: Balanced" })).toBeEnabled(),
    );
    expect(within(parakeet).queryByLabelText("Download progress")).not.toBeInTheDocument();
    expect(screen.queryByText(/Downloading Balanced/)).not.toBeInTheDocument();
    expect(within(parakeet).getByRole("alert")).toHaveTextContent(
      "No internet connection. Try again when you're back online.",
    );
    expect(within(parakeet).getByRole("alert")).not.toHaveTextContent(/failed/i);
  });
});

describe("LAC-6448: a downgrade is never silent, and never forced", () => {
  it("offers to remove the active model and says what takes over", async () => {
    // Lacy's Mac on 10-30: Parakeet active, large-v3 also on disk. Before this
    // fix the active row had no trash icon at all, so freeing the space meant
    // tapping Use on the Fast row first — and that is the downgrade that stuck.
    const models = arm64Models().map((m) =>
      m.id === "parakeet-ctc"
        ? { ...m, downloaded: true, active: true, removal_activates: "Most accurate" }
        : m.id === "tiny-en"
          ? { ...m, active: false }
          : m.id === "large-v3"
            ? { ...m, downloaded: true }
            : m,
    );
    mockBackend(() => status(models), true);
    await mount();

    const activeRow = screen.getByTestId("model-row-parakeet-ctc");
    const trash = within(activeRow).getByRole("button", { name: /^Remove Balanced$/ });
    fireEvent.click(trash);

    expect(
      within(activeRow).getByText("Remove? Dictation switches to Most accurate."),
    ).toBeInTheDocument();

    fireEvent.click(within(activeRow).getByRole("button", { name: /Confirm remove Balanced/ }));
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith(COMMANDS.STT_MODELS_DELETE, {
        modelId: "parakeet-ctc",
      }),
    );
    // Nothing asked the person to pick a replacement first.
    expect(invokeMock).not.toHaveBeenCalledWith(COMMANDS.STT_MODELS_USE, expect.anything());
  });

  it("still refuses to remove the bundled model", async () => {
    mockBackend(() => status(arm64Models()), true);
    await mount();
    const bundled = screen.getByTestId("model-row-tiny-en");
    expect(within(bundled).queryByRole("button", { name: /^Remove / })).toBeNull();
  });

  it("prints the backend's quality notice verbatim, with no popup", async () => {
    const line = "Dictation has been on Fast for 3 days. Balanced is more accurate.";
    mockBackend(() => status(arm64Models(), { quality_notice: line }));
    await mount();

    expect(screen.getByTestId("model-quality-notice")).toHaveTextContent(line);
    // A notice, not an interruption: nothing modal, and nothing to dismiss.
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByRole("alertdialog")).toBeNull();
  });

  it("shows no notice when the backend sends none", async () => {
    mockBackend(() => status(arm64Models()));
    await mount();
    expect(screen.queryByTestId("model-quality-notice")).toBeNull();
  });
});

/**
 * A `juno://settings/models?suggest=<tier>` link offers a model. The link only
 * navigated; Rust handed the pane one option as display state. Everything here
 * is about the gap between "offered" and "changed" (LAC-9740).
 */
describe("a link's offer: one button, and nothing changes until it is pressed", () => {
  async function mountOffering(tier: string | null, onSettled = vi.fn()) {
    render(
      <AdvancedSettingsProvider>
        <ModelsSettings suggestedTier={tier} onOfferSettled={onSettled} />
      </AdvancedSettingsProvider>,
    );
    await waitFor(() => expect(screen.getByTestId("model-row-tiny-en")).toBeInTheDocument());
    return onSettled;
  }

  /** The commands that change something, as opposed to reading status. */
  function writeCalls() {
    return invokeMock.mock.calls.filter(
      ([command]) =>
        command === COMMANDS.STT_MODELS_USE || command === COMMANDS.STT_MODELS_DOWNLOAD,
    );
  }

  it("is the one row the registry anchors, so a highlight has something to point at", async () => {
    mockBackend(() => status(arm64Models()));
    await mountOffering(null);
    // `settings-row-dictation-model`: the anchor `revealRow` looks up and the
    // row `models.dictation_model` declares. A rename on either side without
    // the other is caught in Rust by `every_pane_and_row_exists_in_the_settings_window`.
    const anchor = document.getElementById("settings-row-dictation-model");
    expect(anchor).not.toBeNull();
    // With no offer it is a summary, which is what makes it an honest anchor.
    expect(within(anchor!).getByText("Using Fast.")).toBeInTheDocument();
    expect(screen.queryByTestId("take-suggestion")).toBeNull();
  });

  it("shows no write of any kind from merely showing an offer", async () => {
    mockBackend(() => status(arm64Models()));
    await mountOffering("balanced");
    // The whole point of the feature: the link navigated, the pane drew a
    // button, and the model is untouched.
    expect(screen.getByTestId("take-suggestion")).toBeInTheDocument();
    expect(writeCalls()).toEqual([]);
    expect(screen.getByTestId("active-tiny-en")).toBeInTheDocument();
  });

  it("offers Download and use for a model that is not on disk, and activates it on landing", async () => {
    mockBackend(() => status(arm64Models()));
    const onSettled = await mountOffering("balanced");
    const button = screen.getByTestId("take-suggestion");
    expect(button).toHaveTextContent("Download and use");

    await act(async () => {
      fireEvent.click(button);
    });

    // `activate: true` is what makes this one press rather than two: the
    // backend switches the moment it lands (`download_activates`, LAC-9296).
    expect(invokeMock).toHaveBeenCalledWith(COMMANDS.STT_MODELS_DOWNLOAD, {
      modelId: "parakeet-ctc",
      activate: true,
    });
    expect(onSettled).toHaveBeenCalled();
  });

  it("offers Use <tier> for a model already on disk and switches to it", async () => {
    const models = arm64Models().map((m) =>
      m.id === "parakeet-ctc" ? { ...m, downloaded: true } : m,
    );
    mockBackend(() => status(models));
    const onSettled = await mountOffering("balanced");
    const button = screen.getByTestId("take-suggestion");
    // Named for the outcome, like every other name on this pane.
    expect(button).toHaveTextContent("Use Balanced");

    await act(async () => {
      fireEvent.click(button);
    });

    expect(invokeMock).toHaveBeenCalledWith(COMMANDS.STT_MODELS_USE, { modelId: "parakeet-ctc" });
    expect(onSettled).toHaveBeenCalled();
  });

  /**
   * A refused press must keep the offer. Neither `stt.use` nor `stt.download`
   * rejects — both turn the refusal into the hook's error state and resolve —
   * so settling the offer on every press (an `onSettled()` in `finally`) took
   * the button away and showed nothing, and the only way back to the
   * suggestion was the original link. Reviewer's call on #1166, by a
   * different mechanism than the one reported: there is no rejection to
   * catch, so the fix is to settle on the returned verdict.
   */
  it("keeps the offer and says why when the switch is refused", async () => {
    const models = arm64Models().map((m) =>
      m.id === "parakeet-ctc" ? { ...m, downloaded: true } : m,
    );
    const current = status(models);
    invokeMock.mockImplementation(async (command: string) => {
      if (command === COMMANDS.STT_MODELS_GET_STATUS) return current;
      if (command === COMMANDS.SETTINGS_GET_ADVANCED_SETTINGS_ENABLED) return false;
      if (command === COMMANDS.STT_MODELS_USE) throw new Error("Model file is unreadable");
      return undefined;
    });
    const onSettled = await mountOffering("balanced");

    await act(async () => {
      fireEvent.click(screen.getByTestId("take-suggestion"));
    });

    // The refusal is named, in the row that offered.
    await waitFor(() =>
      expect(screen.getByTestId("take-suggestion-error")).toHaveTextContent(
        "Model file is unreadable",
      ),
    );
    // And the button survives, so the person can try again without the link.
    expect(screen.getByTestId("take-suggestion")).toBeInTheDocument();
    expect(screen.getByTestId("take-suggestion")).not.toBeDisabled();
    // The offer is not retired: nothing changed, so there is still an offer.
    expect(onSettled).not.toHaveBeenCalled();
    // And dictation is still on the model it was on.
    expect(screen.getByTestId("active-tiny-en")).toBeInTheDocument();
  });

  it("shows nothing extra when the suggestion is already the current model", async () => {
    mockBackend(() => status(arm64Models()));
    await mountOffering("fast");
    // tiny-en is Fast and is active. A button for a thing that is already
    // true is noise.
    expect(screen.queryByTestId("take-suggestion")).toBeNull();
    expect(screen.getByText("Using Fast.")).toBeInTheDocument();
  });

  it("shows nothing for a tier with no row on this Mac, and for an unknown option", async () => {
    // Rust refuses an option outside the allowlist before it ever reaches the
    // window, so `null` is the shape that arrives. Checked anyway, because a
    // pane that trusted its props would be the second place the allowlist
    // lives.
    for (const tier of [null, "speedy", "parakeet-tdt", ""]) {
      invokeMock.mockReset();
      mockBackend(() => status(arm64Models()));
      const { unmount } = render(
        <AdvancedSettingsProvider>
          <ModelsSettings suggestedTier={tier} />
        </AdvancedSettingsProvider>,
      );
      await waitFor(() => expect(screen.getByTestId("model-row-tiny-en")).toBeInTheDocument());
      expect(screen.queryByTestId("take-suggestion")).toBeNull();
      expect(writeCalls()).toEqual([]);
      unmount();
    }
  });

  it("drops the offer when the person picks a different model by hand", async () => {
    const models = arm64Models().map((m) =>
      m.id === "large-v3" ? { ...m, downloaded: true } : m,
    );
    mockBackend(() => status(models));
    const onSettled = await mountOffering("balanced");
    expect(screen.getByTestId("take-suggestion")).toBeInTheDocument();

    // Use on another row: the person has answered, by acting.
    const other = screen.getByTestId("model-row-large-v3");
    await act(async () => {
      fireEvent.click(within(other).getByRole("button", { name: "Use Most accurate" }));
    });

    expect(onSettled).toHaveBeenCalled();
    expect(invokeMock).toHaveBeenCalledWith(COMMANDS.STT_MODELS_USE, { modelId: "large-v3" });
  });

  it("hides the button while the offered model is downloading, since the notice says it", async () => {
    mockBackend(() =>
      status(arm64Models(), {
        download: {
          model_id: "parakeet-ctc",
          bytes_downloaded: 1,
          total_bytes: 2,
          percent: 50,
          activate_when_done: true,
        },
      }),
    );
    await mountOffering("balanced");
    expect(screen.queryByTestId("take-suggestion")).toBeNull();
    // One statement of the fact, not two.
    expect(screen.getByText(/Downloading Balanced/)).toBeInTheDocument();
    expect(screen.getByText(/switches over when this lands/)).toBeInTheDocument();
  });

  it("will not start a download it cannot finish, and says why", async () => {
    setOnline(false);
    mockBackend(() => status(arm64Models()));
    await mountOffering("balanced");
    const button = screen.getByTestId("take-suggestion");
    expect(button).toBeDisabled();
    expect(button).toHaveAttribute("title", "No internet connection");
  });
});
