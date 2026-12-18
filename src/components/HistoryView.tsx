import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { MessageSquare, Search, Trash2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import { COMMANDS } from "@/lib/constants.generated";

/** Mirrors the Rust `ConversationMeta` (serde snake_case). */
interface ConversationMeta {
  id: string;
  title: string;
  created_at: number;
  updated_at: number;
  message_count: number;
}

/** Mirrors the Rust `SearchHit`. The match is a char range inside `snippet`. */
interface SearchHit {
  id: string;
  title: string;
  updated_at: number;
  message_count: number;
  snippet: string;
  match_start: number;
  match_len: number;
  message_index: number | null;
}

/** Highlight the matched span. Ranges are in Unicode chars, not UTF-16 units. */
function Snippet({ hit }: { hit: SearchHit }) {
  const chars = Array.from(hit.snippet);
  const before = chars.slice(0, hit.match_start).join("");
  const match = chars
    .slice(hit.match_start, hit.match_start + hit.match_len)
    .join("");
  const after = chars.slice(hit.match_start + hit.match_len).join("");
  return (
    <div className="truncate text-xs text-muted-foreground">
      {before}
      <mark className="rounded-sm bg-accent px-0.5 text-foreground">
        {match}
      </mark>
      {after}
    </div>
  );
}

/** "3m ago" / "2h ago" / "5d ago" / a date for anything older. */
function relativeTime(unixSecs: number): string {
  const diff = Math.max(0, Date.now() / 1000 - unixSecs);
  if (diff < 60) return "just now";
  if (diff < 3600) return `${Math.floor(diff / 60)}m ago`;
  if (diff < 86400) return `${Math.floor(diff / 3600)}h ago`;
  if (diff < 604800) return `${Math.floor(diff / 86400)}d ago`;
  return new Date(unixSecs * 1000).toLocaleDateString();
}

interface HistoryViewProps {
  /** Load a past conversation and return to the chat view. */
  onLoad: (id: string, messageIndex?: number) => void;
}

/**
 * The list of past conversations. One primary action per row: click the row to
 * reopen that conversation; the trash button deletes it. Restart always starts a
 * new chat, so this is the only way back into an earlier one.
 */
export function HistoryView({ onLoad }: HistoryViewProps) {
  const [items, setItems] = useState<ConversationMeta[]>([]);
  const [currentId, setCurrentId] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [query, setQuery] = useState("");
  const [hits, setHits] = useState<SearchHit[]>([]);
  const [selected, setSelected] = useState(0);
  // Only the newest query may write results: answers can arrive out of order.
  const searchSeq = useRef(0);
  // The seq whose answer is on screen; Enter waits until it catches up.
  const answeredSeq = useRef(0);

  const refresh = useCallback(async () => {
    try {
      const [list, active] = await Promise.all([
        invoke<ConversationMeta[]>(COMMANDS.CONVERSATIONS_LIST_CONVERSATIONS),
        invoke<string>(
          COMMANDS.CONVERSATIONS_GET_CURRENT_CONVERSATION_ID,
        ).catch(() => null),
      ]);
      setItems(list);
      setCurrentId(active);
    } catch (err) {
      console.error("Failed to list conversations:", err);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const onQueryChange = useCallback((value: string) => {
    setQuery(value);
    setSelected(0);
    const seq = ++searchSeq.current;
    if (!value.trim()) {
      answeredSeq.current = seq;
      setHits([]);
      return;
    }
    invoke<SearchHit[]>(COMMANDS.CONVERSATIONS_SEARCH_CONVERSATIONS, {
      query: value,
    })
      .then((found) => {
        if (seq === searchSeq.current) {
          answeredSeq.current = seq;
          setHits(found);
        }
      })
      .catch(() => {
        // Fail silently: the list below still works.
        if (seq === searchSeq.current) {
          answeredSeq.current = seq;
          setHits([]);
        }
      });
  }, []);

  const searching = query.trim().length > 0;

  const onSearchKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setSelected((i) => Math.min(i + 1, Math.max(hits.length - 1, 0)));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setSelected((i) => Math.max(i - 1, 0));
    } else if (
      e.key === "Enter" &&
      !e.nativeEvent.isComposing &&
      answeredSeq.current === searchSeq.current &&
      searching &&
      hits[selected]
    ) {
      onLoad(hits[selected].id, hits[selected].message_index ?? undefined);
    }
  };

  const handleDelete = useCallback(
    async (e: React.MouseEvent, id: string) => {
      e.stopPropagation();
      try {
        await invoke(COMMANDS.CONVERSATIONS_DELETE_CONVERSATION, { id });
        await refresh();
      } catch (err) {
        console.error("Failed to delete conversation:", err);
      }
    },
    [refresh],
  );

  if (loading) {
    return (
      <div className="flex h-full items-center justify-center text-sm text-muted-foreground">
        Loading history…
      </div>
    );
  }

  if (items.length === 0) {
    return (
      <div className="flex h-full flex-col items-center justify-center gap-2 text-center text-muted-foreground">
        <MessageSquare size={28} className="opacity-40" />
        <p className="text-sm">No past conversations yet</p>
        <p className="text-xs opacity-70">
          Chats you have are saved here automatically.
        </p>
      </div>
    );
  }

  return (
    <div className="flex h-full flex-col">
      <div className="px-2 pt-2">
        <label className="flex items-center gap-2 rounded-md border border-border/60 px-2.5 py-1.5">
          <Search size={13} className="shrink-0 text-muted-foreground" />
          <input
            type="search"
            value={query}
            onChange={(e) => onQueryChange(e.target.value)}
            onKeyDown={onSearchKeyDown}
            placeholder="Search conversations"
            aria-label="Search conversations"
            className="min-w-0 flex-1 bg-transparent text-sm outline-none placeholder:text-muted-foreground"
          />
        </label>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto px-2 py-2">
        {searching && hits.length === 0 && (
          <p className="px-2.5 py-3 text-sm text-muted-foreground">
            No matches
          </p>
        )}
        {searching && hits.length > 0 && (
          <ul className="flex flex-col gap-0.5">
            {hits.map((hit, i) => (
              <li key={hit.id}>
                <button
                  type="button"
                  onClick={() => onLoad(hit.id, hit.message_index ?? undefined)}
                  className={cn(
                    "flex w-full flex-col rounded-md px-2.5 py-2 text-left transition-colors hover:bg-accent/60",
                    i === selected && "bg-accent",
                  )}
                >
                  <div className="truncate text-sm text-foreground/90">
                    {hit.title}
                  </div>
                  {hit.snippet && <Snippet hit={hit} />}
                  <div className="text-xs text-muted-foreground">
                    {new Date(hit.updated_at * 1000).toLocaleDateString()}
                  </div>
                </button>
              </li>
            ))}
          </ul>
        )}
        {!searching && (
          <ul className="flex flex-col gap-0.5">
            {items.map((item) => {
              const isCurrent = item.id === currentId;
              return (
                <li key={item.id}>
                  <button
                    type="button"
                    onClick={() => onLoad(item.id)}
                    className={cn(
                      "group flex w-full items-center gap-2 rounded-md px-2.5 py-2 text-left transition-colors",
                      "hover:bg-accent/60",
                      isCurrent && "bg-accent",
                    )}
                  >
                    <MessageSquare
                      size={14}
                      className="shrink-0 text-muted-foreground"
                    />
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-sm text-foreground/90">
                        {item.title}
                      </div>
                      <div className="text-xs text-muted-foreground">
                        {relativeTime(item.updated_at)} · {item.message_count}{" "}
                        message
                        {item.message_count === 1 ? "" : "s"}
                      </div>
                    </div>
                    <Button
                      asChild
                      variant="ghost"
                      size="sm"
                      onClick={(e) => handleDelete(e, item.id)}
                      title="Delete conversation"
                      className="h-7 w-7 shrink-0 p-0 opacity-0 group-hover:opacity-100"
                    >
                      <span>
                        <Trash2 size={13} className="text-muted-foreground" />
                      </span>
                    </Button>
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </div>
    </div>
  );
}
