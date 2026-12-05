/**
 * A `juno://` link in a reply has to be a control the person can press, and
 * pressing it has to hand the URL to Rust.
 *
 * This is a render test on purpose (LAC-9802): `isJunoLink` and `checkLink`
 * both passed their unit tests while every juno link in a reply rendered as
 * `Open Models [blocked]`. rehype-sanitize ran before rehype-harden
 * and dropped the href it did not recognise, so harden saw a bare anchor and
 * replaced it with its blocked indicator. Only a render covers that seam.
 */
import { fireEvent, render, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const { invoke } = vi.hoisted(() => ({
  invoke: vi.fn(() => Promise.resolve()),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

import { MessageResponse } from "@/components/ai-elements/message";
import { COMMANDS } from "@/lib/constants.generated";

/** Streamdown renders every link as a button when `linkSafety` is on. */
const linkIn = (container: HTMLElement) =>
  container.querySelector<HTMLElement>('[data-streamdown="link"]');

/** Streamdown's own "open this external link?" confirmation. */
const safetyModal = () =>
  document.querySelector('[data-streamdown="link-safety-modal"]');

describe("juno:// links in a reply", () => {
  beforeEach(() => invoke.mockClear());

  it.each([
    ["no query", "juno://settings/models"],
    ["a suggestion", "juno://settings/models?suggest=balanced"],
  ])("is pressable and reaches Rust with %s", async (_name, url) => {
    const { container } = render(
      <MessageResponse>{`[Open Models](${url})`}</MessageResponse>
    );

    expect(container.textContent).not.toContain("[blocked]");
    const link = linkIn(container);
    expect(link).not.toBeNull();
    expect(link?.textContent).toBe("Open Models");
    if (!link) throw new Error("no link rendered");

    fireEvent.click(link);

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith(COMMANDS.SETTINGS_OPEN_JUNO_LINK, {
        url,
      })
    );
    // `checkLink` answers with a promise that never resolves, so the library
    // asks nobody anything: Rust has already been handed the link. Asserted
    // after the invoke, so the queue the modal would arrive on has drained.
    expect(safetyModal()).toBeNull();
  });

  // The point of these: `juno` is now an allowed href scheme, and nothing else
  // moved. Without them, a later widening of the patch (say to `"*"`, or to a
  // regex) would look like it only affected juno links.
  it.each([
    ["javascript:", "javascript:alert(1)"],
    ["data:", "data:text/html,<p>x</p>"],
    // Uppercase is blocked too, and that is accepted rather than fixed.
    // rehype-sanitize compares the scheme without lowercasing it, so only
    // `juno` passes. Every juno link Juno itself writes is lowercase
    // (`deep_link.rs::settings_link`), and `isJunoLink` stays case-insensitive
    // because it guards the Rust side, where `url::Url` has already normalised
    // the scheme. Chasing mixed case here would mean a scheme-lowercasing
    // rehype plugin ahead of sanitize, which is more machinery than a model
    // typing `JUNO://` is worth. If that ever shows up in the wild, this test
    // is where to start.
    ["uppercase JUNO:", "JUNO://settings/models"],
  ])("still blocks %s", (_name, url) => {
    const { container } = render(
      <MessageResponse>{`[x](${url})`}</MessageResponse>
    );

    expect(container.textContent).toContain("[blocked]");
    expect(linkIn(container)).toBeNull();
    expect(invoke).not.toHaveBeenCalled();
  });

  it("leaves an https link to the library's own confirmation", async () => {
    const { container } = render(
      <MessageResponse>{"[junebug](https://junebug.ai)"}</MessageResponse>
    );

    const link = linkIn(container);
    expect(link).not.toBeNull();
    if (!link) throw new Error("no link rendered");

    fireEvent.click(link);

    // The click did something: without this the case would also pass if the
    // button were inert.
    await waitFor(() => expect(safetyModal()).not.toBeNull());
    expect(invoke).not.toHaveBeenCalled();
  });
});
