import { readFileSync, readdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { describe, expect, it } from "vitest";

/**
 * Every row in the Settings window is either a setting the agent's `settings`
 * tool can reach (a row in `src-tauri/src/settings/registry.rs`), or is named
 * below with the reason it is not one. A new row that is neither fails here,
 * so coverage cannot drift again (LAC-9829).
 *
 * `NOT_A_SETTING` is for rows that hold no value: buttons, status lines, lists
 * of things the person created. `NOT_YET_COVERED` is a ratchet, like the lint
 * gate's deferred rules: it only shrinks. A row that gets a registry key must
 * leave the list, and this test fails if it stays.
 */

const root = resolve(__dirname, "../../../..");
const settingsDir = resolve(__dirname, "..");
const registry = readFileSync(
  join(root, "src-tauri/src/settings/registry.rs"),
  "utf8",
);

/**
 * Every anchor the registry declares: the string right after the `Pane::X`
 * argument of each `row(...)` call. Not every literal in the file, so an
 * unrelated kebab-case string cannot vouch for a row.
 */
const registered = new Set(
  [...registry.matchAll(/Pane::\w+,\s*"([a-z0-9-]+)"/g)].map((m) => m[1]),
);

function tsxFiles(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) {
      return entry.name === "__tests__" ? [] : tsxFiles(path);
    }
    return entry.name.endsWith(".tsx") ? [path] : [];
  });
}

/** The static anchor of each `<SettingsRow>`: `id`, else `htmlFor`. */
function anchors(): Map<string, string> {
  const found = new Map<string, string>();
  for (const file of tsxFiles(settingsDir)) {
    if (file.endsWith("ui.tsx")) continue;
    const source = readFileSync(file, "utf8");
    // The opening tag ends at the first `>` that is not an arrow's.
    for (const tag of source.matchAll(/<SettingsRow\b([\s\S]*?)(?<!=)>\s*\n/g)) {
      const props = tag[1];
      const id = props.match(/\bid="([^"]+)"/)?.[1];
      const htmlFor = props.match(/\bhtmlFor="([^"]+)"/)?.[1];
      const anchor = id ?? htmlFor;
      if (anchor) found.set(anchor, file.slice(settingsDir.length + 1));
    }
  }
  return found;
}

/** Rows that hold no value the agent could set. */
const NOT_A_SETTING: Record<string, string> = {
  "reset-all-settings": "an action, and the agent must not wipe the person's setup",
  "restart-onboarding": "an action",
  "app-updates": "the update status and its button",
  "capture-failure": "a status line, not a control",
  "chatterbox-ref-audio": "points speech at a network URL; not the agent's to set",
  "supertonic-server-url": "points speech at a network host; not the agent's to set",
};

/**
 * Rows that hold a value but sit behind a guardrail prefix (\`updates.\`,
 * \`providers.\`), so the agent may not set them. Whether it may at least read
 * them is the owner's call on the protected list (LAC-9874). Policed like the
 * ratchet: when a row gets a key it must leave this list.
 */
const AWAITING_OWNER_DECISION: Record<string, string> = {
  "auto-update-check": "updates.: what code Juno installs",
  "update-prereleases": "updates.: the release channel",
  "max-tokens": "providers.: spend per request",
  "temperature": "providers.: provider tuning",
};

/**
 * Rows with no registry key yet. Each is a follow-up to LAC-9829; take a row
 * off this list in the PR that gives it a key.
 */
const NOT_YET_COVERED: string[] = [
  "show-juno-in",
  "dictation-dictionary",
  "bar-appearance",
  "voice-engine",
];

describe("every Settings-window row is reachable by the settings tool", () => {
  const rows = anchors();

  it("finds the rows at all", () => {
    // A parse that finds nothing would pass everything below.
    expect(rows.size).toBeGreaterThan(40);
  });

  it("has a registry key, or a reason, for each row", () => {
    const missing = [...rows.entries()]
      .filter(
        ([anchor]) =>
          !registered.has(anchor) &&
          !(anchor in NOT_A_SETTING) &&
          !(anchor in AWAITING_OWNER_DECISION) &&
          !NOT_YET_COVERED.includes(anchor),
      )
      .map(([anchor, file]) => `${anchor} (${file})`);
    expect(
      missing,
      "Add a SettingKey in src-tauri/src/settings/registry.rs and its reader and writer in agent/tools/settings_tool.rs, or name the row in NOT_A_SETTING with the reason.",
    ).toEqual([]);
  });

  it("keeps the ratchet honest", () => {
    const stale = NOT_YET_COVERED.filter(
      (anchor) => registered.has(anchor) || !rows.has(anchor),
    );
    expect(stale, "Remove these from NOT_YET_COVERED").toEqual([]);
    const staleReasons = Object.keys(NOT_A_SETTING).filter(
      (anchor) => registered.has(anchor) || !rows.has(anchor),
    );
    expect(staleReasons, "Remove these from NOT_A_SETTING").toEqual([]);
    const staleAwaiting = Object.keys(AWAITING_OWNER_DECISION).filter(
      (anchor) => registered.has(anchor) || !rows.has(anchor),
    );
    expect(staleAwaiting, "Remove these from AWAITING_OWNER_DECISION").toEqual([]);
  });
});
