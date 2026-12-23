/**
 * SwatchPicker: colors that fit a photo, each one a single press away from
 * seeing it (LAC-4184).
 *
 * The agent reads the real colors with `dominant_colors`, picks a few that
 * fit, and draws them here. Pressing a swatch asks the agent to repaint the
 * photo in it (`edit_image`, rendered as an ImageCard), so the person sees the
 * room in Sage instead of reading the word. Copy hex is the quiet second
 * action on each row.
 *
 * Cut on purpose: no selected state (the press is one-shot, the next reply is
 * the feedback), no CSS tint over the photo (it never looks honest next to a
 * real repaint), no color math in the browser. A swatch whose hex is not a
 * plain #RRGGBB is dropped rather than drawn wrong.
 */

import { useEffect, useState } from "react";
import { CopyButton, dispatchQuery } from "@/components/ui/agent-actions";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { cn } from "@/lib/utils";

export interface Swatch {
  hex: string;
  name: string;
  /** What the color is for in the photo ("walls", "trim", "logo"). Left out,
   * the press asks for the whole photo instead of naming a part of it. */
  role?: string;
}

export interface SwatchPickerProps {
  title?: string;
  swatches?: Swatch[];
  className?: string;
}

const HEX = /^#[0-9a-f]{6}$/i;

/** Model-written text going into a query: one line, control characters out, capped.
 *
 * Char codes rather than a control-character regex, so this needs no
 * `no-control-regex` suppression. The cap counts code points, not UTF-16 units:
 * `slice` can cut a surrogate pair in half, and a name that ends in an emoji
 * must not reach the agent ending in half of one. */
function clean(text: string | undefined, max: number): string {
  const printable = Array.from(text ?? "")
    .map((c) => {
      const code = c.codePointAt(0) ?? 0;
      return code <= 0x1f || code === 0x7f ? " " : c;
    })
    .join("")
    .replace(/\s+/g, " ")
    .trim();
  return Array.from(printable).slice(0, max).join("");
}

/** The one query a swatch sends. Fixed, so a press always means the same thing. */
export function repaintQuery({ hex, name, role }: Swatch): string {
  const target = clean(role, 24);
  const color = `${clean(name, 40)} ${hex.toUpperCase()}`;
  // Without a role the photo may be a logo or an outfit, not a room, so the
  // press must not say "walls".
  return target ? `Repaint the ${target} in ${color}` : `Recolor the photo in ${color}`;
}

function SwatchRow({ swatch }: { swatch: Swatch }) {
  const [status, setStatus] = useState<"idle" | "sending" | "sent" | "error">("idle");

  // A press is one-shot: stay disabled briefly after sending so a double
  // press does not ask for two repaints. Same 1.5 s as QueryButton.
  useEffect(() => {
    if (status !== "sent") return;
    const t = setTimeout(() => setStatus("idle"), 1500);
    return () => clearTimeout(t);
  }, [status]);
  const hex = swatch.hex.toUpperCase();

  // Not memoized: `swatch` is a fresh object on every parent render, so a
  // useCallback here would allocate and compare for nothing.
  const repaint = async () => {
    setStatus("sending");
    try {
      await dispatchQuery(repaintQuery(swatch));
      setStatus("sent");
    } catch (err) {
      console.error("SwatchPicker: failed to send repaint:", err);
      setStatus("error");
    }
  };

  return (
    <li className="flex items-center gap-3 py-1.5">
      <button
        type="button"
        onClick={repaint}
        disabled={status === "sending" || status === "sent"}
        aria-label={`See it in ${swatch.name}`}
        className="flex min-w-0 flex-1 items-center gap-3 rounded-md text-left outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-60"
      >
        <span
          aria-hidden
          className="size-8 shrink-0 rounded-full ring-1 ring-inset ring-border"
          style={{ backgroundColor: hex }}
        />
        <span className="min-w-0">
          <span className="block truncate text-[13px] font-semibold">{swatch.name}</span>
          <span className="block text-[11px] tabular-nums text-muted-foreground">
            {status === "sending" || status === "sent" ? "Repainting…" : status === "error" ? "Could not send that. Try again." : hex}
          </span>
        </span>
      </button>
      <CopyButton text={hex} label="Copy hex" />
    </li>
  );
}

export function SwatchPicker({ title, swatches = [], className }: SwatchPickerProps) {
  const valid = Array.isArray(swatches)
    ? swatches.filter((s) => s && typeof s.name === "string" && s.name.trim() && HEX.test(s.hex))
    : [];
  if (valid.length === 0) return null;

  return (
    <Card className={cn(className)} data-testid="swatch-picker">
      {title && (
        <CardHeader>
          <CardTitle>{title}</CardTitle>
        </CardHeader>
      )}
      <CardContent>
        <ul className="divide-y divide-border">
          {valid.map((s, i) => (
            // The model can repeat a swatch; the index keeps each row's own state.
            <SwatchRow key={`${i}-${s.hex}`} swatch={s} />
          ))}
        </ul>
      </CardContent>
    </Card>
  );
}
