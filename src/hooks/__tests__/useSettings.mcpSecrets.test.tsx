import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useSettings } from "@/hooks/useSettings";
import { installForwardLogs, type LogEntry } from "@/lib/forwardLogs";

/**
 * `useSettings` logged the whole `mcp_state_updated` payload, which is the
 * full `MCPServerConfig` list: `environment_variables` and `args`, where an
 * MCP server's API tokens are. That was harmless only because `drop_console`
 * deleted the call from release builds. LAC-9328 turned the calls back on, so
 * the line became a line in ~/Library/Logs/Juno, kept a week
 * (LAC-9338).
 *
 * This is the real hook and the real `installForwardLogs`, so what is asserted
 * is what would reach `frontend_log`, not what a reimplementation of the
 * formatting would.
 */

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(() => Promise.resolve(undefined)),
}));

/** Handlers registered through `listen`, so a test can fire the real event. */
const listeners = new Map<string, (event: { payload: unknown }) => void>();
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn((event: string, handler: (event: { payload: unknown }) => void) => {
    listeners.set(event, handler);
    return Promise.resolve(() => listeners.delete(event));
  }),
  emit: vi.fn(),
}));

vi.mock("@/hooks/useEventListener", () => ({ useEventListener: () => {} }));

/** `EVENTS.SYSTEM_MCP_STATE_UPDATED`. */
const MCP_STATE_UPDATED = "mcp_state_updated";

/**
 * Deliberately NOT a shape `scrubSecrets` knows: a `ghp_` sentinel would be
 * masked on the way out, and this file would pass with the payload logged whole.
 * Most MCP secrets have no recognisable shape. Present in both places a token
 * actually goes: dropping only `environment_variables` would leave `args` leaking.
 */
const SENTINEL = "LAC9338SENTINELdoNotLog0123456789";

const mcpState = () => ({
  servers: [
    {
      id: "github",
      name: "GitHub",
      description: null,
      command: "npx",
      args: ["-y", "@modelcontextprotocol/server-github", `--token=${SENTINEL}`],
      working_directory: null,
      environment_variables: { GITHUB_PERSONAL_ACCESS_TOKEN: SENTINEL },
      enabled: true,
      auto_start: false,
      timeout_seconds: 30,
      max_retries: 3,
      approved: true,
    },
  ],
  statuses: { github: { connected: true } },
  tools: [],
});

describe("useSettings: an MCP state update keeps its tokens out of the log", () => {
  let forwarded: LogEntry[] = [];
  let uninstall: (() => void) | null = null;

  beforeEach(() => {
    listeners.clear();
    forwarded = [];
    uninstall = installForwardLogs((entries) => {
      forwarded.push(...entries);
      return Promise.resolve();
    }, true);
  });

  afterEach(() => {
    uninstall?.();
    uninstall = null;
  });

  /** Uninstalling flushes whatever is still queued, so no fake timers. */
  const flush = () => {
    uninstall?.();
    uninstall = null;
  };

  const fireMcpUpdate = async () => {
    renderHook(() => useSettings());
    // `listen` is async: the handler is not registered when renderHook
    // returns, and firing before it is would make every assertion below pass
    // for the wrong reason.
    await waitFor(() => expect(listeners.has(MCP_STATE_UPDATED)).toBe(true));
    await act(async () => {
      listeners.get(MCP_STATE_UPDATED)?.({ payload: mcpState() });
    });
  };

  it("still says an update arrived, and says it without the token", async () => {
    await fireMcpUpdate();
    flush();

    // The claim, first, so that it is the assertion a regression trips on.
    expect(forwarded.filter((e) => e.message.includes(SENTINEL))).toEqual([]);

    // And not vacuous: the line still exists, and still carries the counts
    // that make it worth having. Silence would satisfy the assertion above.
    const about = forwarded.filter((e) => e.message.includes("Received MCP state update"));
    expect(about).toHaveLength(1);
    expect(about[0].message).toContain("1 servers");
    expect(about[0].message).toContain("1 statuses");
  });

  it("would have caught the token had the payload been logged whole", async () => {
    // The control. Every assertion above is vacuous unless this path reaches
    // the log: same install, same `formatArg`, the payload passed whole, which
    // is exactly what the call site did before this fix. If forwarding ever
    // stops reaching `send`, or `formatArg` stops serialising nested objects,
    // this fails and the test above stops being evidence of anything.
    await fireMcpUpdate();
    console.log("Received MCP state update:", mcpState());
    flush();

    expect(forwarded.some((e) => e.message.includes(SENTINEL))).toBe(true);
  });
});
