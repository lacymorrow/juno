import { useCallback, useLayoutEffect, useState, type RefObject } from "react";

/** How far a cut-off edge fades. Most of one line of the composer. */
const FADE_PX = 14;

/**
 * A mask that fades whichever edge of a scrolling box has text beyond it.
 * macOS hides scrollbars at rest, so a box cut cleanly between two lines
 * looks complete when it is not.
 */
export function scrollFadeMask({
  scrollTop,
  scrollHeight,
  clientHeight,
}: {
  scrollTop: number;
  scrollHeight: number;
  clientHeight: number;
}): string | undefined {
  // A pixel of slack: zoomed layouts report fractional positions.
  const above = scrollTop > 1;
  const below = scrollTop + clientHeight < scrollHeight - 1;
  if (!above && !below) return undefined;
  const top = above ? `transparent, black ${FADE_PX}px` : "black";
  const bottom = below ? `black calc(100% - ${FADE_PX}px), transparent` : "black";
  return `linear-gradient(to bottom, ${top}, ${bottom})`;
}

/**
 * The fade for a scrolling box, kept current as it scrolls and as its text or
 * height changes. Call it after whatever sizes the box.
 *
 * `canScroll` is false while the box is still growing with its text. A box
 * measured before it is laid out can read as overflowing, and nothing would
 * measure it again to take that fade off.
 */
export function useScrollFade(
  ref: RefObject<HTMLElement | null>,
  { value, canScroll }: { value: string; canScroll: boolean },
) {
  const [mask, setMask] = useState<string>();
  const update = useCallback(() => {
    const el = ref.current;
    if (el) setMask(scrollFadeMask(el));
  }, [ref]);
  useLayoutEffect(update, [update, value, canScroll]);
  return {
    onScroll: update,
    style: canScroll && mask ? { maskImage: mask, WebkitMaskImage: mask } : undefined,
  };
}
