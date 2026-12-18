import { render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import AIProviderSettings from "../AIProviderSettings";

Element.prototype.scrollIntoView = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(() => Promise.resolve({ is_demo: false, cohort: null })),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
  emit: vi.fn(),
}));
vi.mock("../../AdvancedSettingsContext", () => ({
  // The footer lives in the Advanced-only Provider Configuration group.
  useAdvancedSettings: () => ({ advanced: true }),
  AdvancedOnly: ({ children }: { children: React.ReactNode }) => children,
}));

const copilot = vi.hoisted(() => ({ status: null as unknown }));
vi.mock("@/hooks/useCopilotStatus", () => ({
  useCopilotStatus: () => ({
    status: copilot.status,
    setStatus: vi.fn(),
    refresh: vi.fn(),
  }),
}));

const FOOTER = "Nothing to enter. Juno uses the GitHub sign-in already on this Mac.";

const settings = {
  activeProvider: "copilot",
  providers: [
    {
      id: "copilot",
      name: "GitHub Copilot",
      description: "",
      models: ["m"],
      default_model: "m",
      model_info: [],
      is_available: true,
      is_default: true,
      computer_use_supported: true,
      needs_sign_in: false,
      has_saved_key: false,
    },
  ],
  formData: { model: "m", apiKey: "", systemPrompt: "", maxTokens: 1024, temperature: 1 },
  providerSettings: { model: "m", load_account_mcp: true },
  isLoading: false,
  setFormData: vi.fn(),
  handleActiveProviderChange: vi.fn(),
  handleSaveProviderSettings: vi.fn(),
  handleClearProviderApiKey: vi.fn(),
  handleLoadAccountMcpChange: vi.fn(),
} as never;

// LAC-9759: the footer promises there is nothing to enter, which is only true
// once a sign-in was found. Under an error it contradicted the line above it.
describe("AIProviderSettings Copilot footer", () => {
  beforeEach(() => {
    copilot.status = null;
  });

  it("shows the footer when signed in", () => {
    copilot.status = { signed_in: true, models: ["claude-opus-5.5"] };
    render(<AIProviderSettings settings={settings} />);
    expect(screen.getByText(FOOTER)).toBeInTheDocument();
  });

  it.each([
    ["signed out", { signed_in: false }],
    [
      "rejected",
      { signed_in: false, problem: "GitHub rejected the saved sign-in. Run gh auth login in Terminal and try again." },
    ],
  ])("hides the footer when %s", (_name, status) => {
    copilot.status = status;
    render(<AIProviderSettings settings={settings} />);
    // Non-vacuous: the group rendered, only its footer is absent.
    expect(screen.getByText("Provider Configuration")).toBeInTheDocument();
    expect(screen.queryByText(FOOTER)).not.toBeInTheDocument();
  });
});
