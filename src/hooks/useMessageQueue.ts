import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { COMMANDS, EVENTS } from "@/lib/constants.generated";
import { useEventListener } from "@/hooks/useEventListener";
import type { QueuedCard, ReturnedDraft } from "@/lib/queuedMessages";

export type QueueComposer = "main" | "bar";

interface QueueSnapshot {
  revision: number;
  items: QueuedCard[];
  returnedTo: QueueComposer | null;
}

const EMPTY: QueueSnapshot = { revision: 0, items: [], returnedTo: null };

/**
 * Rust's message queue, as one text box sees it.
 *
 * Rust owns the queue (`message_queue.rs`). This mirrors it, and when Rust
 * hands text back to this text box, takes it and passes it to `onReturned`.
 */
export function useMessageQueue(
  composer: QueueComposer,
  onReturned: (draft: ReturnedDraft) => void,
): QueuedCard[] {
  const [snapshot, setSnapshot] = useState<QueueSnapshot>(EMPTY);
  const onReturnedRef = useRef(onReturned);
  useLayoutEffect(() => {
    onReturnedRef.current = onReturned;
  });

  const apply = useCallback((next: QueueSnapshot | null | undefined) => {
    if (!next || !Array.isArray(next.items)) return;
    // A late answer never overwrites a newer one.
    setSnapshot((prev) => (next.revision >= prev.revision ? next : prev));
  }, []);

  useEventListener<QueueSnapshot>(EVENTS.MESSAGES_QUEUE_CHANGED, apply);

  // A text box that opens late still sees what is waiting.
  useEffect(() => {
    void (async () => {
      try {
        apply(await invoke<QueueSnapshot>(COMMANDS.MESSAGE_QUEUE_GET));
      } catch (error) {
        console.debug("Could not read the message queue:", error);
      }
    })();
  }, [apply]);

  useEffect(() => {
    if (snapshot.returnedTo !== composer) return;
    void (async () => {
      try {
        // Rust gives it out once, so asking twice is harmless.
        const draft = await invoke<ReturnedDraft | null>(COMMANDS.MESSAGE_QUEUE_TAKE_RETURNED);
        if (draft) onReturnedRef.current(draft);
      } catch (error) {
        console.error("Could not take back the queued text:", error);
      }
    })();
  }, [snapshot.returnedTo, snapshot.revision, composer]);

  return snapshot.items;
}

/** A card's buttons. A failure leaves the card where it is. */
export function queueAction(command: string, id: string): void {
  void (async () => {
    try {
      await invoke(command, { id });
    } catch (error) {
      console.error(`Queued message: ${command} failed:`, error);
    }
  })();
}
