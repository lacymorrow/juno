/**
 * A `juno://` link in a reply has to be a control the person can press, and
 * pressing it has to hand the URL to Rust.
 *
 * This is a render test on purpose (LAC-9802): `isJunoLink`, `junoUrlTransform`
 * and `checkLink` all passed their unit tests while every juno link in a reply
 * rendered as `Open Models [blocked]`. rehype-sanitize ran before rehype-harden
 * and dropped the href it did not recognise, so harden saw a bare anchor and
 * replaced it with its blocked indicator. Only a render covers that seam.
 */
import { fireEvent, render } from "@testing-library/react";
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

    expect(invoke).toHaveBeenCalledWith(COMMANDS.SETTINGS_OPEN_JUNO_LINK, {
      url,
    });
  });

  it("leaves an https link to the library's own confirmation", async () => {
    const { container } = render(
      <MessageResponse>{"[junebug](https://junebug.ai)"}</MessageResponse>
    );

    const link = linkIn(container);
    expect(link).not.toBeNull();
    if (!link) throw new Error("no link rendered");

    fireEvent.click(link);

    expect(invoke).not.toHaveBeenCalled();
  });
});
