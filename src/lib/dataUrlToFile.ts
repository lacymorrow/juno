/** A pasted picture's data URL back as the file the composer attaches. */
export function dataUrlToFile(url: string, index = 0): File | null {
  const match = /^data:([^;,]+);base64,(.*)$/s.exec(url);
  if (!match) return null;
  const [, type, data] = match;
  try {
    const bytes = Uint8Array.from(atob(data), (char) => char.charCodeAt(0));
    const extension = type.split("/")[1] ?? "bin";
    return new File([bytes], `image-${index + 1}.${extension}`, { type });
  } catch {
    return null;
  }
}
