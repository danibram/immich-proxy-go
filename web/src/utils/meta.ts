export function metaContent(name: string): string | undefined {
  const content = document.querySelector(`meta[name="${name}"]`)?.getAttribute('content');
  return content === null || content === undefined ? undefined : content;
}

export function metaNumber(name: string): number | undefined {
  const raw = metaContent(name);
  if (raw === undefined) return undefined;
  const value = Number(raw.trim());
  return Number.isFinite(value) && value >= 0 ? value : undefined;
}
