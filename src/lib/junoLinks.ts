import { invoke } from "@tauri-apps/api/core";
import type { Streamdown } from "streamdown";
import { defaultRehypePlugins } from "streamdown";
import type { ComponentProps } from "react";

import { COMMANDS } from "@/lib/constants.generated";

/**
 * `juno://` links in a reply go to Rust, which parses them and navigates
 * (src-tauri/src/deep_link.rs). The page decides nothing: it recognises the
 * scheme so the link is neither stripped nor sent to the browser.
 */
export function isJunoLink(url: string): boolean {
  return /^juno:\/\//i.test(url.trim());
}

/** The scheme as rehype-sanitize lists it in `protocols`: no trailing colon. */
const JUNO_PROTOCOL = "juno";

type RehypePlugins = NonNullable<
  ComponentProps<typeof Streamdown>["rehypePlugins"]
>;

/**
 * rehype-sanitize's options are the only entry in Streamdown's pipeline that
 * carries a `protocols.href` list, so the schema is found by shape rather than
 * by the key it happens to sit under.
 */
type SanitizeSchema = Record<string, unknown> & {
  protocols: Record<string, unknown> & { href: string[] };
};

function asSanitizeSchema(options: unknown): SanitizeSchema | undefined {
  const schema = options as SanitizeSchema | undefined;
  return Array.isArray(schema?.protocols?.href) ? schema : undefined;
}

/**
 * Streamdown's own rehype pipeline with `juno` added to the href schemes
 * rehype-sanitize keeps.
 *
 * Streamdown runs rehype-raw, then rehype-sanitize, then rehype-harden. Harden
 * is already told `allowedProtocols: ["*"]`, but sanitize runs first and drops
 * an href whose scheme it does not know, so harden then saw a bare anchor and
 * swapped it for its "[blocked]" indicator — every juno link in a reply was
 * dead text (LAC-9802). Sanitize exposes no prop of its own on Streamdown, so
 * the schema is patched in place here and the rest of the pipeline, including
 * the hardening, is left exactly as the library ships it.
 *
 * Two things follow from passing `rehypePlugins` at all. It takes Streamdown's
 * `allowedTags` prop out of play, because Streamdown only rebuilds its schema
 * for `allowedTags` while `rehypePlugins` is still its own default array. And a
 * caller that passes its own `rehypePlugins` to `MessageResponse` replaces this
 * list, which silently takes juno links back to "[blocked]". Nothing in Juno
 * does either today; anything that needs to has to extend this list.
 *
 * There is deliberately no matching `urlTransform`. #767 shipped one and it was
 * measured to do nothing: streamdown 2.5.0's `defaultUrlTransform` passes every
 * scheme through, `javascript:` included, because the hardening is this
 * pipeline. Keeping it only pointed the next reader at the wrong layer — the
 * LAC-9802 report did exactly that. If a future streamdown starts filtering
 * there, the render test in `ai-elements/__tests__/junoLinkRendering.test.tsx`
 * goes red and says so, which is a better guard than a line of code that might
 * be helping.
 */
export const junoRehypePlugins: RehypePlugins = Object.values(
  defaultRehypePlugins
).map((entry) => {
  if (!Array.isArray(entry)) return entry;
  const [plugin, options] = entry as [unknown, unknown];
  const schema = asSanitizeSchema(options);
  if (!schema || schema.protocols.href.includes(JUNO_PROTOCOL)) return entry;
  return [
    plugin,
    {
      ...schema,
      protocols: {
        ...schema.protocols,
        href: [...schema.protocols.href, JUNO_PROTOCOL],
      },
    },
  ] as RehypePlugins[number];
});

/**
 * Streamdown's link check. A Juno link is handed to Rust and answers "never
 * resolve": the library neither opens it nor asks "open this external link?".
 * Anything else gets the library's own confirmation as before.
 */
export function checkLink(url: string): Promise<boolean> | boolean {
  if (!isJunoLink(url)) return false;
  invoke(COMMANDS.SETTINGS_OPEN_JUNO_LINK, { url }).catch(() => {
    // A link that cannot be followed does nothing.
  });
  return new Promise<boolean>(() => {});
}

export const junoLinkSafety = { enabled: true, onLinkCheck: checkLink };
