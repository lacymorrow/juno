/**
 * Every event the app menu emits must have someone listening, or the menu item
 * does nothing and says nothing. Permissions, Export Chat and Import Chat
 * shipped that way because the menu emitted one constant and the page listened
 * for its twin (LAC-9169, same class as LAC-3044).
 */
import fs from "fs";
import path from "path";
import { describe, expect, it } from "vitest";

const ROOT = path.resolve(__dirname, "../..");
const read = (rel: string) => fs.readFileSync(path.join(ROOT, rel), "utf8");

function sources(dir: string, ext: RegExp): string[] {
  return fs.readdirSync(path.join(ROOT, dir), { withFileTypes: true }).flatMap((entry) => {
    const rel = path.join(dir, entry.name);
    if (entry.isDirectory()) return entry.name === "__tests__" ? [] : sources(rel, ext);
    return ext.test(entry.name) && !/\.(test|spec)\./.test(entry.name) ? [read(rel)] : [];
  });
}

const menu = read("src-tauri/src/menu/app_menu.rs");
const emitted = [
  ...menu.matchAll(/\.emit\(\s*(?:constants::)?events::menu::([A-Z_]+)/g),
].map((match) => match[1]);

const page = sources("src", /\.tsx?$/).join("\n");
const backend = sources("src-tauri/src", /\.rs$/).join("\n");

const heard = (name: string) =>
  new RegExp(
    `\\b(?:addListener|listen|useEventListener)(?:<[^()]*?>)?\\(\\s*EVENTS\\.MENU_${name}\\b`,
  ).test(page) ||
  new RegExp(`\\.listen\\(\\s*(?:constants::)?events::menu::${name}\\b`).test(backend);

describe("app menu events", () => {
  // Without this, an emit written some other way (a string literal, an alias)
  // would drop out of the list and pass unchecked.
  it("reads every emit in the app menu", () => {
    expect(emitted.length).toBeGreaterThan(0);
    expect(emitted).toHaveLength(menu.match(/\.emit\w*\(/g)?.length ?? 0);
  });

  it("has a listener for every event the app menu emits", () => {
    expect(emitted.filter((name) => !heard(name))).toEqual([]);
  });
});
