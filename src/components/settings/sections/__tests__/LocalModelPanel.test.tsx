import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

import LocalModelPanel from "../LocalModelPanel";
import { COMMANDS } from "@/lib/constants.generated";

const status = (over: Record<string, unknown>) => ({
  endpoint: "http://localhost:1234/v1",
  state: "ready",
  models: ["qwen3.8-27b", "gemma-4"],
  model: "qwen3.8-27b",
  ...over,
});

describe("LocalModelPanel", () => {
  beforeEach(() => invokeMock.mockReset());

  it("shows the endpoint and the model once the server answers", async () => {
    invokeMock.mockResolvedValue(status({}));
    const onModelChange = vi.fn();
    render(<LocalModelPanel onModelChange={onModelChange} />);
    expect(screen.getByText("Looking for your model...")).toBeInTheDocument();
    await waitFor(() =>
      expect(screen.getByLabelText("Model")).toBeInTheDocument()
    );
    expect(screen.getByLabelText("Endpoint")).toHaveValue(
      "http://localhost:1234/v1"
    );
    expect(onModelChange).toHaveBeenCalledWith("qwen3.8-27b");
  });

  it("says so when nothing answers at the address", async () => {
    invokeMock.mockResolvedValue(
      status({ state: "unreachable", models: [], model: "" })
    );
    render(<LocalModelPanel onModelChange={vi.fn()} />);
    expect(
      await screen.findByText("Can't reach a model at this address")
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Try again" })).toBeInTheDocument();
    expect(screen.queryByLabelText("Model")).not.toBeInTheDocument();
  });

  it("says so when the server has no chat model", async () => {
    invokeMock.mockResolvedValue(status({ state: "empty", models: [], model: "" }));
    render(<LocalModelPanel onModelChange={vi.fn()} />);
    expect(await screen.findByText("No model to run")).toBeInTheDocument();
  });

  it("saves an edited endpoint on blur and checks again", async () => {
    invokeMock.mockImplementation(async (cmd: string) =>
      cmd === COMMANDS.PROVIDERS_UPDATE_PROVIDER_ENDPOINT
        ? "http://gpu:1234/v1"
        : status({})
    );
    render(<LocalModelPanel onModelChange={vi.fn()} />);
    const field = await screen.findByLabelText("Endpoint");
    await userEvent.clear(field);
    await userEvent.type(field, "gpu:1234");
    await userEvent.tab();
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith(
        COMMANDS.PROVIDERS_UPDATE_PROVIDER_ENDPOINT,
        { providerId: "local", endpoint: "gpu:1234" }
      )
    );
    await waitFor(() => expect(field).toHaveValue("http://gpu:1234/v1"));
  });
});
