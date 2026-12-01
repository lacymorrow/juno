import { useCallback, useEffect, useState } from "react";
import { usePromptInputAttachments } from "@/components/ai-elements/prompt-input";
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
 * Saves and restores the chat composer's draft. Draws nothing; it sits inside
 * `PromptInput` because that is the only place the attachments can be reached.
 */
export function ComposerDraft({ query, onQueryChange }: ComposerDraftProps) {
  const { files, add, clear } = usePromptInputAttachments();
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
    },
    [add, clear],
  );

  useDraft(query, onQueryChange, { images, replace });
  return null;
}
