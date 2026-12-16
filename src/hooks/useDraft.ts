import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { COMMANDS, EVENTS } from "@/lib/constants.generated";
import { useEventListener } from "@/hooks/useEventListener";

/** What Rust says a message box should show (`drafts::Draft`). */
interface Draft {
  conversationId: string;
  text: string;
  /** `null` leaves the pictures in the box as they are. */
  images: string[] | null;
  /** The window that typed it, or `null` when the conversation changed. */
  source: string | null;
}

export interface DraftPictures {
  /** The pictures in the box, as data URLs. */
  images: string[];
  replace: (images: string[]) => void;
}

const NO_PICTURES: string[] = [];
const NO_POSITIONS: number[] = [];

const samePictures = (a: string[], b: string[]) =>
  a.length === b.length && a.every((url, index) => url === b[index]);

const samePositions = (a: number[], b: number[]) =>
  a.length === b.length && a.every((n, index) => n === b[index]);

/** The line shown under the pictures a draft could not keep (`useDraft`'s answer). */
export function leftOutNotice(count: number): string {
  return count === 1
    ? "One picture was too big to keep with your draft"
    : `${count} pictures were too big to keep with your draft`;
}

/** Anything else is no answer at all: the box is left as it is. */
function isDraft(value: unknown): value is Draft {
  const draft = value as Partial<Draft> | null | undefined;
  return typeof draft?.conversationId === "string" && typeof draft.text === "string";
}

function windowLabel(): string | null {
  try {
    return getCurrentWindow().label;
  } catch {
    return null;
  }
}

/**
 * Keeps a message box's unsent content in Rust, per conversation.
 *
 * Every change to the box is saved, however it happened (typing, a send that
 * empties it, text handed back to it). So never empty a box just because it is
 * closing: that is saved too, and the message is gone. Failures are silent,
 * and the box works as it did without them.
 *
 * `onRestore` runs when saved text or pictures are put into the box, as
 * opposed to typed or pasted.
 */
export function useDraft(
  text: string,
  setText: (text: string) => void,
  pictures?: DraftPictures,
  onRestore?: () => void,
): number[] {
  const images = pictures?.images ?? NO_PICTURES;
  /** Positions of pictures the last save could not keep (`save_draft`). */
  const [leftOut, setLeftOut] = useState<number[]>(NO_POSITIONS);

  // The box as last rendered, and what to call, read by callbacks.
  const box = useRef({ text, images });
  const handlers = useRef({ setText, replace: pictures?.replace, onRestore });
  useLayoutEffect(() => {
    box.current = { text, images };
    handlers.current = { setText, replace: pictures?.replace, onRestore };
  });

  /** The conversation the box belongs to; `null` until Rust has said. */
  const conversation = useRef<string | null>(null);
  /** What Rust already has, so showing it is not mistaken for typing it. */
  const stored = useRef({ text, images });
  /** The last values seen, so only a real change is saved. */
  const seen = useRef({ text, images });
  /** The person changed the box before Rust answered: theirs wins. */
  const touched = useRef({ text: false, images: false });

  const save = useCallback((changed: { text?: string; images?: string[] }) => {
    stored.current = { ...stored.current, ...changed };
    const conversationId = conversation.current;
    void Promise.resolve(
      invoke<unknown>(COMMANDS.DRAFTS_SAVE_DRAFT, {
        conversationId,
        text: changed.text ?? box.current.text,
        images: changed.images ?? null,
      }),
    )
      .then((answer) => {
        // Only a save that carried pictures can say anything about them, and
        // only while the box still shows the conversation it saved.
        if (!changed.images || conversationId !== conversation.current) return;
        const positions = Array.isArray(answer)
          ? answer.filter((n): n is number => Number.isInteger(n))
          : NO_POSITIONS;
        setLeftOut((previous) =>
          samePositions(previous, positions) ? previous : positions,
        );
      })
      .catch(() => {});
  }, []);

  const show = useCallback((draft: Draft) => {
    // Positions describe one conversation's pictures, not the next one's.
    if (draft.conversationId !== conversation.current) setLeftOut(NO_POSITIONS);
    conversation.current = draft.conversationId;
    const before = stored.current;
    stored.current = {
      text: draft.text,
      images: draft.images ?? before.images,
    };
    const newText = draft.text !== box.current.text;
    const newPictures =
      draft.images !== null && !samePictures(draft.images, box.current.images);
    // A second update can land before the first has rendered, so the box is
    // compared with what was last put in it as well as with what it shows.
    if (newText || draft.text !== before.text) {
      handlers.current.setText(draft.text);
    }
    if (draft.images && (newPictures || !samePictures(draft.images, before.images))) {
      handlers.current.replace?.(draft.images);
    }
    if ((newText && draft.text !== "") || (newPictures && draft.images?.length)) {
      handlers.current.onRestore?.();
    }
  }, []);

  useEffect(() => {
    let mounted = true;
    void Promise.resolve(invoke<unknown>(COMMANDS.DRAFTS_GET_DRAFT))
      .then((draft) => {
        // An event that arrived first is newer than this answer.
        if (!mounted || !isDraft(draft) || conversation.current !== null) return;
        // What the person already changed wins. The rest of the saved draft
        // still comes back around it.
        const typed = touched.current;
        const text = typed.text ? box.current.text : draft.text;
        show({ ...draft, text, images: typed.images ? null : draft.images });
        if (typed.text || typed.images) {
          save({ text, ...(typed.images ? { images: box.current.images } : {}) });
        }
      })
      .catch(() => {});
    return () => {
      mounted = false;
    };
  }, [show, save]);

  useEventListener<Draft>(EVENTS.MESSAGES_DRAFT_CHANGED, (draft) => {
    if (!isDraft(draft)) return;
    if (draft.source !== null) {
      // Another window typing: only the same conversation's box follows it.
      if (draft.source === windowLabel()) return;
      if (draft.conversationId !== conversation.current) return;
    }
    show(draft);
  });

  useEffect(() => {
    if (text === seen.current.text) return;
    seen.current.text = text;
    if (conversation.current === null) touched.current.text = true;
    else if (text !== stored.current.text) save({ text });
  }, [text, save]);

  useEffect(() => {
    if (samePictures(images, seen.current.images)) return;
    seen.current.images = images;
    if (conversation.current === null) touched.current.images = true;
    else if (!samePictures(images, stored.current.images)) save({ images });
  }, [images, save]);

  return leftOut;
}
