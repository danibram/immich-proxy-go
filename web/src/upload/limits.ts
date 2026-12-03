import { metaNumber } from '~/utils/meta';

// The proxy advertises its upload rules as meta tags in index.html, so the
// client picks a path without probing. Chunked uploads exist because CDNs cap
// request bodies (Cloudflare free: 100 MB) — a big video only reaches Immich
// if it travels in pieces smaller than that cap.

export interface UploadLimits {
  /** Bytes per chunk on the chunked path. */
  chunkSize: number;
  /** Largest file the chunked path accepts. 0 means chunking is off. */
  chunkedMax: number;
  /** Largest file a single-request upload accepts. 0 means no advertised cap. */
  singleMax: number;
}

export type UploadRoute = 'single' | 'chunked' | 'too-large';

// Matches the proxy defaults so a proxy that predates the meta tags (or a test
// with no DOM) still behaves sensibly: single-shot only, server-enforced cap.
export const FALLBACK_UPLOAD_LIMITS: UploadLimits = {
  chunkSize: 50 * 1024 * 1024,
  chunkedMax: 0,
  singleMax: 0,
};

export function readUploadLimits(): UploadLimits {
  if (typeof document === 'undefined') return FALLBACK_UPLOAD_LIMITS;
  return {
    chunkSize: metaNumber('ipp-upload-chunk-size') ?? FALLBACK_UPLOAD_LIMITS.chunkSize,
    chunkedMax: metaNumber('ipp-upload-chunked-max') ?? FALLBACK_UPLOAD_LIMITS.chunkedMax,
    singleMax: metaNumber('ipp-upload-single-max') ?? FALLBACK_UPLOAD_LIMITS.singleMax,
  };
}

export function isChunkedEnabled(limits: UploadLimits): boolean {
  return limits.chunkedMax > 0 && limits.chunkSize > 0;
}

/**
 * Which path a file takes. 'too-large' is decided here so an impossible file
 * fails instantly instead of after minutes of upload.
 */
export function routeUpload(size: number, limits: UploadLimits): UploadRoute {
  if (isChunkedEnabled(limits)) {
    // The hard ceiling is whichever path reaches furthest. Normally chunkedMax
    // is the larger, but a config with a bigger single cap must not reject a
    // file the single path would accept.
    const hardMax = Math.max(limits.chunkedMax, limits.singleMax);
    if (size > hardMax) return 'too-large';
    // A file over the single-request cap must be chunked even when it fits in
    // one chunk, otherwise the server answers 413.
    if (size > limits.chunkSize) return 'chunked';
    if (limits.singleMax > 0 && size > limits.singleMax) return 'chunked';
    return 'single';
  }
  if (limits.singleMax > 0 && size > limits.singleMax) return 'too-large';
  return 'single';
}
