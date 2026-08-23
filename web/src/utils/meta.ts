/**
 * Read a `<meta name="…" content="…">` value injected by the proxy into
 * index.html. Returns undefined when the tag is absent, which is how the
 * client tells "the server said false" from "the server said nothing".
 */
export function metaContent(name: string): string | undefined {
  const content = document.querySelector(`meta[name="${name}"]`)?.getAttribute('content');
  return content === null || content === undefined ? undefined : content;
}

/** Read a meta tag as a non-negative integer; undefined when absent or unparseable. */
export function metaNumber(name: string): number | undefined {
  const raw = metaContent(name);
  if (raw === undefined) return undefined;
  const value = Number(raw.trim());
  return Number.isFinite(value) && value >= 0 ? value : undefined;
}
