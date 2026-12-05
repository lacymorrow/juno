import { useCallback, useEffect, useState } from "react";
import { AlertCircle, X } from "lucide-react";
import {
  PromptInputHeader,
  usePromptInputAttachments,
} from "@/components/ai-elements/prompt-input";
import { useDraft } from "@/hooks/useDraft";
import { dataUrlToFile } from "@/lib/dataUrlToFile";

interface ComposerDraftProps {
  query: string;
  onQueryChange: (value: string) => void;
}

const readAsDataUrl = async (url: string): Promise<string | null> => {
  const blob = await (await fetch(url)).blob();
  return new Promise((resolve) => {
    const reader = new FileReader();
    reader.onload = () =>
      resolve(typeof reader.result === "string" ? reader.result : null);
    reader.onerror = () => resolve(null);
    reader.readAsDataURL(blob);
  });
};

/**
 * Saves and restores the chat composer's draft, and shows the pictures waiting
 * to be sent: one that comes back after a restart must never go out unseen.
 * It sits inside `PromptInput` because that is the only place the attachments
 * can be reached.
 */
export function ComposerDraft({ query, onQueryChange }: ComposerDraftProps) {
  const { files, add, clear, remove } = usePromptInputAttachments();
  const [images, setImages] = useState<string[]>([]);

  // Attachments are object URLs that die with the page; Rust gets the bytes.
  useEffect(() => {
    let current = true;
    const pictures = files.filter((file) => file.mediaType?.startsWith("image/"));
    void Promise.all(
      pictures.map((file) => readAsDataUrl(file.url).catch(() => null)),
    ).then((urls) => {
      if (!current) return;
      const next = urls.filter((url): url is string => url !== null);
      setImages((previous) =>
        previous.length === next.length &&
        previous.every((url, index) => url === next[index])
          ? previous
          : next,
      );
    });
    return () => {
      current = false;
    };
  }, [files]);

  const replace = useCallback(
    (urls: string[]) => {
      clear();
      const restored = urls
        .map((url, index) => dataUrlToFile(url, index))
        .filter((file): file is File => file !== null);
      if (restored.length > 0) add(restored);
      // Known at once, so removing one before it is read back still counts.
      setImages(urls);
    },
    [add, clear],
  );

  const tooBig = useDraft(query, onQueryChange, { images, replace });

  const shown = files.filter((file) => file.mediaType?.startsWith("image/"));
  if (shown.length === 0) return null;
  const notice =
    tooBig.length === 1
      ? "One picture was too big to keep with your draft"
      : `${tooBig.length} pictures were too big to keep with your draft`;
  return (
    <PromptInputHeader className="flex-wrap gap-2">
      {shown.map((file, index) => (
        <div
          key={file.id}
          data-too-big={tooBig.includes(index) || undefined}
          className={`relative size-14 overflow-hidden rounded-md border ${
            tooBig.includes(index) ? "border-destructive" : "border-border"
          }`}
        >
          <img
            src={file.url}
            alt={`Attachment ${index + 1}`}
            className="size-full object-cover"
          />
          <button
            type="button"
            onClick={() => remove(file.id)}
            aria-label={`Remove picture ${index + 1}`}
            title="Remove picture"
            className="absolute right-0.5 top-0.5 flex size-5 items-center justify-center rounded-full bg-black/70 text-white hover:bg-black/90 focus-visible:outline-2 focus-visible:outline-ring"
          >
            <X className="size-3" />
          </button>
        </div>
      ))}
      {tooBig.length > 0 && (
        <p
          role="status"
          className="flex basis-full items-center gap-1 text-xs text-destructive"
        >
          <AlertCircle className="size-3" aria-hidden />
          {notice}
        </p>
      )}
    </PromptInputHeader>
  );
}
