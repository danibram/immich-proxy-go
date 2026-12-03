import { thumbHashToDataURL } from 'thumbhash';

const cache = new Map<string, string>();

export function thumbhashToDataURL(hash: string | undefined | null): string | undefined {
  if (!hash) return undefined;
  const hit = cache.get(hash);
  if (hit !== undefined) return hit || undefined;

  let url = '';
  try {
    url = thumbHashToDataURL(base64ToBytes(hash));
  } catch {
  }
  cache.set(hash, url);
  return url || undefined;
}

export function thumbhashBackground(hash: string | undefined | null): string | undefined {
  const url = thumbhashToDataURL(hash);
  return url ? `url("${url}")` : undefined;
}

function base64ToBytes(value: string): Uint8Array {
  const normalized = value.replace(/-/g, '+').replace(/_/g, '/');
  const binary = atob(normalized);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return bytes;
}
