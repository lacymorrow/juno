/** The queue of messages sent while Juno works: shapes and drawing sizes. */

export interface QueuedCard {
  id: string;
  text: string;
  imageCount: number;
}

/** Text Rust handed back to a text box (a stop, or Edit on a card). */
export interface ReturnedDraft {
  text: string;
  /** Data URLs. */
  images: string[];
}

/** One card's height, and how many show before the list scrolls. */
export const QUEUE_ROW_PX = 28;
export const QUEUE_VISIBLE_ROWS = 3;
/** The line above the cards, and the gap under them. */
export const QUEUE_CAPTION_PX = 18;
export const QUEUE_GAP_PX = 6;

/** The height the queue takes for `count` cards. Nothing when empty. */
export function queuedHeight(count: number): number {
  if (count <= 0) return 0;
  return QUEUE_CAPTION_PX + Math.min(count, QUEUE_VISIBLE_ROWS) * QUEUE_ROW_PX + QUEUE_GAP_PX;
}

/**
 * Returned text goes ahead of what is in the box: it was written first. One
 * line each, as `message_queue.rs` joins them: a blank line between would push
 * the third message out of the Island's four line box.
 */
export function joinDrafts(returned: string, current: string): string {
  return [returned, current].filter((part) => part !== "").join("\n");
}
