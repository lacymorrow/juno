import { useEffect, useLayoutEffect, useRef, type RefObject } from "react";

/** A text box the person can see and type into right now. */
export const isOnScreen = (
  box: RefObject<HTMLInputElement | HTMLTextAreaElement | null>,
): boolean => box.current !== null && !box.current.disabled;

/**
 * Cmd+Enter (or Ctrl+Enter) from anywhere in the window sends the message box.
 *
 * `send` is the box's own submit, so what goes out is what the box shows. Never
 * have Rust send its copy of the text instead: that copy follows typing only,
 * and a restored draft leaves it stale. `onScreen` stops a draft that is put
 * away from going out unseen.
 */
export function useSendOnCommandEnter(send: () => void, onScreen: () => boolean): void {
  const latest = useRef({ send, onScreen });
  useLayoutEffect(() => {
    latest.current = { send, onScreen };
  });

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Enter" || !(event.metaKey || event.ctrlKey)) return;
      // Already used by the box itself, or still composing a character.
      if (event.defaultPrevented || event.isComposing || event.repeat) return;
      if (!latest.current.onScreen()) return;
      event.preventDefault();
      latest.current.send();
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, []);
}
