import { useCallback, useEffect, useLayoutEffect, useRef } from "react";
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

const samePictures = (a: string[], b: string[]) =>
  a.length === b.length && a.every((url, index) => url === b[index]);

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
 * `onRestore` runs when saved text is put into the box, as opposed to typed.
 */
export function useDraft(
  text: string,
  setText: (text: string) => void,
  pictures?: DraftPictures,
  onRestore?: (text: string) => void,
): void {
  const images = pictures?.images ?? NO_PICTURES;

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
    void Promise.resolve(
      invoke(COMMANDS.DRAFTS_SAVE_DRAFT, {
        conversationId: conversation.current,
        text: box.current.text,
        images: changed.images ?? null,
      }),
    ).catch(() => {});
  }, []);

  const show = useCallback((draft: Draft) => {
    conversation.current = draft.conversationId;
    const before = stored.current;
    stored.current = {
      text: draft.text,
      images: draft.images ?? before.images,
    };
    // A second update can land before the first has rendered, so the box is
    // compared with what was last put in it as well as with what it shows.
    if (draft.text !== box.current.text || draft.text !== before.text) {
      handlers.current.setText(draft.text);
      handlers.current.onRestore?.(draft.text);
    }
    if (
      draft.images &&
      (!samePictures(draft.images, box.current.images) ||
        !samePictures(draft.images, before.images))
    ) {
      handlers.current.replace?.(draft.images);
    }
  }, []);

  useEffect(() => {
    let mounted = true;
    void Promise.resolve(invoke<unknown>(COMMANDS.DRAFTS_GET_DRAFT))
      .then((draft) => {
        // An event that arrived first is newer than this answer.
        if (!mounted || !isDraft(draft) || conversation.current !== null) return;
        const typed = touched.current;
        if (!typed.text && !typed.images) {
          show(draft);
          return;
        }
        conversation.current = draft.conversationId;
        save({
          text: box.current.text,
          ...(typed.images ? { images: box.current.images } : {}),
        });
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

  // Sending removes the draft, whoever sends: Cmd+Enter has Rust send its own
  // copy of the box's text, so the box learns it went from the announcement.
  useEventListener<{ content?: unknown }>(
    EVENTS.MESSAGES_USER_MESSAGE_SUBMITTED,
    (message) => {
      const sent = typeof message?.content === "string" ? message.content.trim() : "";
      if (sent !== "" && sent === box.current.text.trim()) handlers.current.setText("");
    },
  );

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
}
