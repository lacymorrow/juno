/**
 * The Automation card's copy, pinned against the Rust that actually sends it.
 *
 * Why this file exists (LAC-7405). `require_automation` returns `Ok(())` the
 * moment macOS already holds the grant, so on any machine where Safari and
 * System Events are allowed — which is every machine Juno is developed on —
 * the Automation card is unreachable. The only evidence it renders at all is a
 * capture staged through `/__bar-preview?permission=automation_safari`, and
 * that capture is only worth anything if the preview is showing the copy the
 * app ships. A drifted transcript turns the evidence into a picture of copy
 * that no longer exists, which is the failure this project has been bitten by
 * before (claiming something is live while it is not).
 *
 * The two non-Automation asks in `PERMISSION_ASKS` are deliberately *not*
 * pinned: their capture claims only that a card reaches the screen, so a
 * recognisable transcript is enough there. These two claim more, so they are
 * held to more.
 *
 * Note the titles are not string literals in Rust. `Capability::title` is a
 * `format!` over `AutomationTarget::what_it_unlocks`, in a different module, so
 * this reconstructs the title the way Rust composes it. That is the point: it
 * pins the composition, not one frozen sentence.
 */
import fs from "fs";
import path from "path";
import { describe, expect, it } from "vitest";

const ROOT = path.resolve(__dirname, "../..");
const read = (rel: string) => fs.readFileSync(path.join(ROOT, rel), "utf8");

/**
 * Resolve Rust's string continuations. A `\` at end of line eats the newline
 * *and* the next line's leading whitespace, so a multi-line literal is one
 * sentence with single spaces. Without this every `detail` below would be
 * searched for in a haystack that still has newlines in the middle of it, and
 * every assertion would fail for the wrong reason.
 */
const joinRustContinuations = (src: string) => src.replace(/\\\n\s*/g, "");

/** The copy the preview stages, read from the preview rather than retyped. */
const previewAsk = (key: string) => {
  const preview = read("src/bar-harness/AppearancePreview.tsx");
  // The entry is a plain object literal keyed by the capability key; take the
  // slice from the key to its closing brace and pull the fields out of it.
  const block = new RegExp(`\\n  ${key}: \\{([\\s\\S]*?)\\n  \\},`).exec(preview);
  if (!block) throw new Error(`no '${key}' entry in PERMISSION_ASKS`);
  const field = (name: string) => {
    const m = new RegExp(`${name}:\\s*\\n?\\s*"((?:[^"\\\\]|\\\\.)*)"`).exec(block[1]);
    if (!m) throw new Error(`'${key}' has no '${name}'`);
    return m[1];
  };
  return {
    permission: field("permission"),
    action: field("action"),
    title: field("title"),
    detail: field("detail"),
    primary_action: field("primary_action"),
    primary_label: field("primary_label"),
  };
};

describe("the Automation card's copy", () => {
  const gate = joinRustContinuations(read("src-tauri/src/permission_gate.rs"));
  const automation = joinRustContinuations(read("src-tauri/src/platform/automation.rs"));
  // The call sites, so each staged `action` can be shown to be a real one.
  const safari = joinRustContinuations(read("src-tauri/src/agent/tools/safari_tools.rs"));

  // Tripwires. Every assertion below is a substring search, and a substring
  // search against an empty or unparsed haystack is the classic gate that
  // passes while proving nothing. These fail loudly instead.
  it("read both Rust modules, and resolved their continuations", () => {
    expect(gate.length).toBeGreaterThan(5000);
    expect(automation.length).toBeGreaterThan(1000);
    expect(safari.length).toBeGreaterThan(5000);
    // If continuations stopped being resolved, a known multi-line literal
    // would still be split and this would fail.
    expect(gate).toContain("It is one switch in System Settings");
  });

  const TITLE_TEMPLATE = "Juno can {} once you allow it";

  it("composes its title the way Capability::title does", () => {
    expect(gate).toContain(TITLE_TEMPLATE);
  });

  /**
   * One function's body, and nothing else in the file.
   *
   * Scoping is load-bearing here, not tidiness. `AutomationTarget` has several
   * `match self` blocks whose arms are shaped identically — one of them maps
   * the same variants to bundle ids — so a file-wide search for
   * `Self::SystemEvents => "..."` silently returns `com.apple.systemevents`
   * and pins the card's title to a bundle id. That is what this test did on
   * its first run, and it is why the assertions below compose an expected
   * value instead of merely checking that some string is present somewhere.
   *
   * `end` assumes rustfmt's 4-space indent: a method's closing brace is the
   * first `\n    }` after it. A nested block or a re-indent would truncate the
   * window rather than widen it, and a truncated window fails the "exactly
   * two arms" and "exactly N variants" assertions loudly. Failing narrow is
   * the safe direction; a window that grows is the one that lies.
   */
  const fnBody = (src: string, signature: string) => {
    const start = src.indexOf(signature);
    if (start === -1) throw new Error(`${signature} is gone`);
    const after = src.slice(start);
    const end = after.indexOf("\n    }");
    if (end === -1) throw new Error(`could not find the end of ${signature}`);
    return after.slice(0, end);
  };

  const unlocksBody = fnBody(automation, "pub fn what_it_unlocks");
  // Same reasoning for `detail`: the sentences below are long, but a bare
  // `gate.toContain(...)` would also pass if one of them only appeared in a
  // comment or a test further down the file.
  const detailBody = fnBody(gate, "pub fn detail");

  const unlocks = (variant: "SystemEvents" | "Safari") => {
    const m = new RegExp(`Self::${variant} => "([^"]+)"`).exec(unlocksBody);
    if (!m) throw new Error(`what_it_unlocks has no ${variant} arm`);
    return m[1];
  };

  it("names what each target unlocks, and only those two", () => {
    // Exactly the two targets the gate models. A third would be a capability
    // the preview cannot stage and this test does not cover, and it should
    // fail here rather than go unnoticed.
    const arms = unlocksBody.match(/Self::(SystemEvents|Safari) => "[^"]+"/g) ?? [];
    expect(arms).toHaveLength(2);
    // The scoping tripwire: the bundle-id arm must be outside this window.
    expect(unlocksBody).not.toContain("com.apple");
    expect(unlocks("Safari")).toBeTruthy();
    expect(unlocks("SystemEvents")).toBeTruthy();
  });

  it.each([
    ["automation_safari", "Safari"],
    ["automation_system_events", "SystemEvents"],
  ] as const)("%s matches the backend", (key, variant) => {
    const ask = previewAsk(key);

    // The key is the contract between the URL, the payload and Rust's
    // `Capability::key`, and the card hands it straight back.
    expect(ask.permission).toBe(key);
    expect(gate).toContain(`"${key}"`);

    // Title, composed as Rust composes it.
    expect(ask.title).toBe(TITLE_TEMPLATE.replace("{}", unlocks(variant)));

    // Detail, verbatim out of `Capability::detail` itself — not merely
    // somewhere in the file.
    expect(ask.detail.length).toBeGreaterThan(80);
    expect(detailBody).toContain(ask.detail);

    // The reason the ask carries. Never rendered by `PermissionNotice`, so it
    // cannot drift visibly — it is pinned because that is the point: it
    // proves the staged payload is one a real call site actually makes,
    // rather than a plausible-looking invention that happens to render well.
    expect(safari).toContain(`"${ask.action}"`);

    // The button. Automation is the one capability with nothing in System
    // Settings to open, so it must be the Allow-Automation branch and not the
    // Open-Settings one the other asks use.
    expect(ask.primary_action).toBe("allow_automation");
    expect(gate).toContain(`Self::AllowAutomation => "${ask.primary_label}"`);
  });
});
