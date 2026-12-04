import { beforeEach, describe, expect, it, vi } from "vitest";

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn(() => Promise.resolve()) }));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

import { defaultRehypePlugins } from "streamdown";

import {
  checkLink,
  isJunoLink,
  junoRehypePlugins,
  junoUrlTransform,
} from "../junoLinks";

describe("juno:// links in replies", () => {
  beforeEach(() => invoke.mockClear());

  it("recognises the scheme in any case", () => {
    expect(isJunoLink("juno://settings/voice")).toBe(true);
    expect(isJunoLink("JUNO://settings")).toBe(true);
    expect(isJunoLink("https://junebug.ai")).toBe(false);
  });

  it("keeps a juno link through the markdown url check", () => {
    expect(junoUrlTransform("juno://settings/voice", "href", {} as never)).toBe(
      "juno://settings/voice",
    );
  });

  it("hands a juno link to Rust and never lets the library open it", () => {
    const result = checkLink("juno://settings/voice");
    expect(invoke).toHaveBeenCalledWith("open_juno_link", {
      url: "juno://settings/voice",
    });
    expect(result).toBeInstanceOf(Promise);
  });

  it("leaves other links to the library's own confirmation", () => {
    expect(checkLink("https://junebug.ai")).toBe(false);
    expect(invoke).not.toHaveBeenCalled();
  });

  // A tripwire, not a restatement of the implementation: if a streamdown
  // upgrade moves or renames the sanitize entry, the patch silently applies to
  // nothing and every juno link goes back to "[blocked]" (LAC-9802).
  it("adds juno to exactly one sanitize schema in streamdown's pipeline", () => {
    const patched = junoRehypePlugins.filter((entry) => {
      if (!Array.isArray(entry)) return false;
      const href = (entry[1] as { protocols?: { href?: unknown } } | undefined)
        ?.protocols?.href;
      return Array.isArray(href) && href.includes("juno");
    });
    expect(patched).toHaveLength(1);
    // ...and nothing was dropped on the way through: the pipeline is still
    // rehype-raw, rehype-sanitize and rehype-harden, in Streamdown's own order.
    expect(junoRehypePlugins).toHaveLength(
      Object.keys(defaultRehypePlugins).length
    );
  });
});
