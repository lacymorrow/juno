import { ArrowUp, ChevronUp, Clock, Image as ImageIcon, Pencil, X } from "lucide-react";
import type { ReactNode } from "react";
import {
  QueueItem,
  QueueItemAction,
  QueueItemActions,
  QueueItemContent,
} from "@/components/ai-elements/queue";
import { COMMANDS } from "@/lib/constants.generated";
import { queueAction } from "@/hooks/useMessageQueue";
import {
  QUEUE_CAPTION_PX,
  QUEUE_GAP_PX,
  QUEUE_ROW_PX,
  QUEUE_VISIBLE_ROWS,
  type QueuedCard,
} from "@/lib/queuedMessages";
import { cn } from "@/lib/utils";

interface QueuedMessagesProps {
  items: QueuedCard[];
  className?: string;
}

function CardButton({
  label,
  command,
  id,
  children,
}: {
  label: string;
  command: string;
  id: string;
  children: ReactNode;
}) {
  return (
    <QueueItemAction
      aria-label={label}
      title={label}
      className="opacity-60 focus-visible:opacity-100 group-hover:opacity-100"
      onClick={(event) => {
        event.stopPropagation();
        queueAction(command, id);
      }}
    >
      {children}
    </QueueItemAction>
  );
}

/**
 * Messages waiting for Juno to finish, in the order they will be sent.
 * Draws nothing when nothing waits.
 */
export function QueuedMessages({ items, className }: QueuedMessagesProps) {
  if (items.length === 0) return null;
  return (
    <div
      data-testid="queued-messages"
      className={cn("flex w-full flex-col", className)}
      style={{ paddingBottom: QUEUE_GAP_PX }}
    >
      <p
        role="status"
        className="flex items-center gap-1.5 truncate text-[11px] text-muted-foreground"
        style={{ height: QUEUE_CAPTION_PX }}
      >
        <Clock className="size-3 shrink-0" aria-hidden="true" />
        {items.length === 1
          ? "Sends when Juno is done"
          : `${items.length} queued, sent in order when Juno is done`}
      </p>
      <ul
        aria-label="Queued messages"
        className="overflow-y-auto"
        style={{ maxHeight: QUEUE_VISIBLE_ROWS * QUEUE_ROW_PX }}
      >
        {items.map((item, index) => {
          const name = item.text || "Image";
          return (
            <QueueItem
              key={item.id}
              className="shrink-0 flex-row items-center gap-2 px-1.5 py-0"
              style={{ height: QUEUE_ROW_PX }}
            >
              <QueueItemContent className="min-w-0 truncate text-[12.5px] text-foreground/85" title={name}>
                {name}
              </QueueItemContent>
              {item.imageCount > 0 && (
                <span className="flex shrink-0 items-center gap-0.5 text-[11px] text-muted-foreground">
                  <ImageIcon className="size-3" aria-hidden="true" />
                  <span aria-label={`${item.imageCount} attached`}>{item.imageCount}</span>
                </span>
              )}
              <QueueItemActions className="shrink-0 gap-0.5">
                <CardButton label="Stop and send now" command={COMMANDS.MESSAGE_QUEUE_SEND_NOW} id={item.id}>
                  <ArrowUp className="size-3" />
                </CardButton>
                {index > 0 && (
                  <CardButton label="Move up" command={COMMANDS.MESSAGE_QUEUE_MOVE_UP} id={item.id}>
                    <ChevronUp className="size-3" />
                  </CardButton>
                )}
                <CardButton label="Edit" command={COMMANDS.MESSAGE_QUEUE_EDIT} id={item.id}>
                  <Pencil className="size-3" />
                </CardButton>
                <CardButton label="Delete" command={COMMANDS.MESSAGE_QUEUE_REMOVE} id={item.id}>
                  <X className="size-3" />
                </CardButton>
              </QueueItemActions>
            </QueueItem>
          );
        })}
      </ul>
    </div>
  );
}
