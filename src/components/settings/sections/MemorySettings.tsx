import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Trash2 } from "lucide-react";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "@/components/ui/alert-dialog";
import { Button, buttonVariants } from "@/components/ui/button";
import { useEventListener } from "@/hooks/useEventListener";
import { COMMANDS, EVENTS } from "@/lib/constants.generated";
import { SETTINGS_ROW_ID_PREFIX, SettingsGroup, SettingsRow } from "../ui";

/** The part of Rust's `MemoryEntryDto` the list draws. */
interface RememberedLine {
  id: string;
  content: string;
}

/**
 * "What Juno remembers": every saved line, delete per line, and a clear-all
 * that asks once. Rust owns the list and keeps deleted lines deleted
 * (`persistent_memory.rs`); this draws it and reads it again when it changes.
 */
export default function MemorySettings() {
  const [lines, setLines] = useState<RememberedLine[] | null>(null);
  const [failed, setFailed] = useState(false);
  const [deleteFailed, setDeleteFailed] = useState(false);
  // Rust decides whether this provider needs an extra line; this only draws it.
  const [providerNote, setProviderNote] = useState<string | null>(null);
  // Only the newest read may land: an older one can still list a deleted line.
  const latestRead = useRef(0);

  const load = useCallback(async () => {
    const read = ++latestRead.current;
    try {
      const next = await invoke<RememberedLine[]>(
        COMMANDS.PERSISTENT_MEMORY_GET_PERSISTENT_MEMORY,
      );
      if (read !== latestRead.current) return;
      setLines(next);
      setFailed(false);
    } catch {
      // The error can quote a stored line, so it stays out of the log.
      console.error("Memory settings: could not read memory");
      if (read === latestRead.current) setFailed(true);
    }
  }, []);

  useEffect(() => {
    void load();
    invoke<string | null>(COMMANDS.PERSISTENT_MEMORY_GET_MEMORY_PANE_NOTE)
      .then(setProviderNote)
      .catch(() => setProviderNote(null));
  }, [load]);

  useEventListener(EVENTS.MEMORY_CHANGED, () => {
    void load();
  });

  // Rust leaves the list unchanged when a save fails, so say so and read again.
  const remove = async (id: string) => {
    try {
      await invoke(COMMANDS.PERSISTENT_MEMORY_DELETE_PERSISTENT_MEMORY, { id });
      setDeleteFailed(false);
    } catch {
      console.error("Memory settings: could not delete a line");
      setDeleteFailed(true);
    }
    await load();
  };

  const clearAll = async () => {
    try {
      await invoke(COMMANDS.PERSISTENT_MEMORY_CLEAR_PERSISTENT_MEMORY);
      setDeleteFailed(false);
    } catch {
      console.error("Memory settings: could not clear memory");
      setDeleteFailed(true);
    }
    await load();
  };

  if (lines === null && !failed) return null;

  const hasLines = !failed && lines !== null && lines.length > 0;

  return (
    <div
      id={`${SETTINGS_ROW_ID_PREFIX}memory-list`}
      className="scroll-mt-16 space-y-3"
    >
      <SettingsGroup
        title="What Juno remembers"
        footer={[
          "Juno only adds to this list when you ask it to. These lines are sent to your AI model with your requests.",
          hasLines ? "A deleted line is left out of new conversations." : null,
          providerNote,
        ]
          .filter(Boolean)
          .join(" ")}
      >
        {failed ? (
          <SettingsRow label="Juno couldn't read its memory.">
            <Button size="sm" variant="outline" onClick={() => void load()}>
              Try again
            </Button>
          </SettingsRow>
        ) : hasLines ? (
          <ul className="divide-y divide-border">
            {lines.map((line) => (
              <li key={line.id} className="flex items-start gap-3 px-4 py-2">
                <p className="min-w-0 flex-1 select-text whitespace-pre-wrap break-words py-1 text-[13px] leading-snug">
                  {line.content}
                </p>
                <Button
                  size="icon-sm"
                  variant="ghost"
                  aria-label={`Delete "${line.content}"`}
                  title="Delete"
                  className="shrink-0 text-muted-foreground hover:text-destructive"
                  onClick={() => void remove(line.id)}
                >
                  <Trash2 className="size-4" aria-hidden="true" />
                </Button>
              </li>
            ))}
          </ul>
        ) : (
          <div className="space-y-1 px-4 py-6 text-center">
            <p className="text-[13px] font-medium">Nothing remembered yet</p>
            <p className="mx-auto max-w-[380px] text-[12px] leading-snug text-muted-foreground">
              Say &quot;Remember that I use bun, not npm&quot; and it shows up here.
            </p>
          </div>
        )}
      </SettingsGroup>

      {deleteFailed && (
        <p role="alert" className="px-4 text-[12px] text-destructive">
          Juno couldn't delete that. Try again.
        </p>
      )}

      {hasLines && (
        <div className="flex justify-end">
          <AlertDialog>
            <AlertDialogTrigger asChild>
              <Button size="sm" variant="outline">
                Clear all…
              </Button>
            </AlertDialogTrigger>
            <AlertDialogContent>
              <AlertDialogHeader>
                <AlertDialogTitle>
                  Clear everything Juno remembers?
                </AlertDialogTitle>
                <AlertDialogDescription>
                  Every line in this list is deleted. You can't undo this.
                </AlertDialogDescription>
              </AlertDialogHeader>
              <AlertDialogFooter>
                <AlertDialogCancel>Cancel</AlertDialogCancel>
                <AlertDialogAction
                  className={buttonVariants({ variant: "destructive" })}
                  onClick={() => void clearAll()}
                >
                  Clear all
                </AlertDialogAction>
              </AlertDialogFooter>
            </AlertDialogContent>
          </AlertDialog>
        </div>
      )}
    </div>
  );
}
