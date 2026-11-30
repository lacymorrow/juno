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
    onUpdateConversation: vi.fn(),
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
  beforeEach(() => invoke.mockReset());

  // The backend answers Cancel with success false and no error.
  it.each([
    ["export", "Export"],
    ["import", "Select File"],
  ] as const)("says nothing when the %s panel is cancelled", async (modal, button) => {
    invoke.mockResolvedValue({ success: false });
    const props = renderModal(modal);

    fireEvent.click(screen.getByRole("button", { name: button }));

    await waitFor(() => expect(props.onClose).toHaveBeenCalled());
    expect(props.onAddSystemMessage).not.toHaveBeenCalled();
    expect(props.onUpdateConversation).not.toHaveBeenCalled();
  });

  it("replaces the conversation with the chosen file, without window.confirm", async () => {
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
    invoke.mockResolvedValue({
      success: true,
      data: JSON.stringify({ conversation: [{ role: "user", content: "saved", timestamp: 1 }] }),
    });
    const props = renderModal("import");

    fireEvent.click(screen.getByRole("button", { name: "Select File" }));

    await waitFor(() =>
      expect(props.onUpdateConversation).toHaveBeenCalledWith([
        { role: "user", content: "saved", timestamp: 1 },
      ]),
    );
    expect(confirm).not.toHaveBeenCalled();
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
