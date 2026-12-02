import { render, screen, fireEvent, waitFor } from "@testing-library/react";
import { describe, it, expect, vi, beforeEach } from "vitest";
import { ModalSystem } from "@/components/ModalSystem";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invoke(...args),
}));

function renderModal(activeModal: "export" | "import") {
  const props = {
    onClose: vi.fn(),
    onAddSystemMessage: vi.fn(),
  };
  render(
    <ModalSystem
      activeModal={activeModal}
      feedbackData={{ type: "general", title: "", description: "", priority: "medium" }}
      onFeedbackDataChange={vi.fn()}
      conversation={[{ role: "user", content: "hello" }]}
      isExporting={false}
      isImporting={false}
      keyboardShortcuts={null}
      {...props}
    />,
  );
  return props;
}

describe("ModalSystem: chat export and import", () => {
  // Braces matter: a returned mock would be run again as the teardown.
  beforeEach(() => {
    invoke.mockReset();
  });

  // On Cancel the backend answers a save with success false and an import with nothing.
  it.each([
    ["export", "Export"],
    ["import", "Select File"],
  ] as const)("says nothing when the %s panel is cancelled", async (modal, button) => {
    invoke.mockResolvedValue({ success: false });
    const props = renderModal(modal);

    fireEvent.click(screen.getByRole("button", { name: button }));

    await waitFor(() => expect(props.onClose).toHaveBeenCalled());
    expect(props.onAddSystemMessage).not.toHaveBeenCalled();
  });

  it("hands the whole import to the backend", async () => {
    invoke.mockResolvedValue(undefined);
    const props = renderModal("import");

    fireEvent.click(screen.getByRole("button", { name: "Select File" }));

    await waitFor(() => expect(props.onClose).toHaveBeenCalled());
    expect(invoke.mock.calls).toEqual([["import_chat"]]);
    expect(props.onAddSystemMessage).not.toHaveBeenCalled();
  });

  it("reports an import the backend refused", async () => {
    invoke.mockRejectedValue("That file is not a Juno chat export");
    const props = renderModal("import");

    fireEvent.click(screen.getByRole("button", { name: "Select File" }));

    await waitFor(() =>
      expect(props.onAddSystemMessage).toHaveBeenCalledWith(
        expect.stringContaining("not a Juno chat export"),
      ),
    );
  });

  it("reports a write that failed", async () => {
    invoke.mockResolvedValue({ success: false, error: "disk full" });
    const props = renderModal("export");

    fireEvent.click(screen.getByRole("button", { name: "Export" }));

    await waitFor(() =>
      expect(props.onAddSystemMessage).toHaveBeenCalledWith(
        expect.stringContaining("disk full"),
      ),
    );
  });
});
