import { ApiError, type UploadResult } from '~/api/client';
import { routeUpload, type UploadLimits } from './limits';
import type { UploadOutcome } from './queue';

// Chunked upload path: the file is sliced client-side into bodies that fit
// under the CDN's request-size cap (Cloudflare free rejects >100 MB at the
// edge). Each piece is POSTed to one endpoint, tagged with a Content-Range and
// an X-Upload-Id; the proxy spools the pieces and, on the piece that completes
// the file, forwards the whole file to Immich as one ordinary upload.
//
// This slots into the queue as `deps.uploadFile`: same signature, same
// UploadOutcome, so the queue's own retry/pause/classify logic is untouched.

// Per-chunk retries: a chunk is small enough that re-sending one is cheap, and
// re-sending overwrites it server-side. The queue's outer retry restarts the
// whole file, so keep this short.
export const DEFAULT_CHUNK_RETRY_DELAYS_MS = [500, 1_500];

// Reported once the final chunk's bytes have all been sent and the proxy is
// streaming the file to Immich. Chunk progress is capped below this, so the UI
// can tell "still sending bytes" from "waiting on the server".
export const UPLOAD_PROCESSING_PROGRESS = 99.9;

// Progress ceiling while chunks are in flight: the upload is not done until the
// final response resolves, so it must never read 100%.
const CHUNK_PROGRESS_CEILING = 99;

export interface ChunkedUploadOptions {
  checksum?: string;
  onProgress: (percent: number) => void;
}

// One chunk POST. Mirrors api.uploadChunk so the modal can wire it directly.
export interface ChunkUploadRequest {
  uploadId: string;
  start: number;
  end: number;
  total: number;
  chunk: Blob;
  meta?: {
    name: string;
    contentType: string;
    fileCreatedAt: string;
    fileModifiedAt: string;
    checksum?: string;
  };
  isFinal: boolean;
  onProgress?: (loaded: number) => void;
}

export interface ChunkedUploadDeps {
  /** Bytes per chunk, from the proxy-advertised limits. */
  chunkSize: number;
  uploadChunk(request: ChunkUploadRequest): Promise<UploadResult | undefined>;
  abort(uploadId: string): Promise<void>;
  isRetryable(error: unknown): boolean;
  newUploadId?: () => string;
  retryDelaysMs?: number[];
  sleep?: (ms: number) => Promise<void>;
}

const defaultSleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

// crypto.randomUUID gives an opaque id in the charset the proxy accepts for
// X-Upload-Id ([A-Za-z0-9_-], 8-64 chars).
const defaultUploadId = () =>
  typeof crypto !== 'undefined' && crypto.randomUUID
    ? crypto.randomUUID()
    : `up-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;

export function createChunkedUploader(deps: ChunkedUploadDeps) {
  const delays = deps.retryDelaysMs ?? DEFAULT_CHUNK_RETRY_DELAYS_MS;
  const sleep = deps.sleep ?? defaultSleep;
  const newUploadId = deps.newUploadId ?? defaultUploadId;

  return async function uploadAssetChunked(
    file: File,
    options: ChunkedUploadOptions
  ): Promise<UploadOutcome> {
    const chunkSize = deps.chunkSize;
    const total = file.size;
    const totalChunks = Math.max(1, Math.ceil(total / chunkSize));
    const uploadId = newUploadId();
    const timestamp = new Date(file.lastModified).toISOString();
    const meta = {
      name: file.name,
      contentType: file.type,
      fileCreatedAt: timestamp,
      fileModifiedAt: timestamp,
      checksum: options.checksum,
    };

    let completedBytes = 0;
    const report = (inFlight: number) => {
      const percent = total > 0 ? ((completedBytes + inFlight) / total) * 100 : 0;
      options.onProgress(Math.min(CHUNK_PROGRESS_CEILING, percent));
    };
    report(0);

    try {
      let outcome: UploadResult | undefined;
      for (let index = 0; index < totalChunks; index++) {
        const start = index * chunkSize;
        const end = Math.min(start + chunkSize, total);
        const chunk = file.slice(start, end);
        const isFinal = index === totalChunks - 1;
        const chunkLength = end - start;

        for (let attempt = 0; ; attempt++) {
          try {
            const result = await deps.uploadChunk({
              uploadId,
              start,
              end: end - 1,
              total,
              chunk,
              meta: index === 0 ? meta : undefined,
              isFinal,
              onProgress: (loaded) => {
                // The final chunk's last progress event means its bytes are all
                // sent and the proxy is now forwarding to Immich.
                if (isFinal && loaded >= chunkLength) {
                  options.onProgress(UPLOAD_PROCESSING_PROGRESS);
                } else {
                  report(loaded);
                }
              },
            });
            if (isFinal) outcome = result;
            break;
          } catch (error) {
            // A permanent status (413, 415, 404 on a reaped session) will not
            // improve on a retry; let the queue classify it.
            if (!deps.isRetryable(error) || attempt >= delays.length) throw error;
            await sleep(delays[attempt]);
            report(0); // bytes from the failed attempt don't count
          }
        }

        if (!isFinal) {
          completedBytes = end;
          report(0);
        }
      }

      if (!outcome) {
        // The proxy always answers the completing chunk with Immich's verdict.
        throw new ApiError(0, 'Chunked upload did not return an asset');
      }
      return outcome;
    } catch (error) {
      // Free the spool now instead of waiting for the session TTL. Idempotent
      // and best-effort: the proxy also reaps an idle spool on its own.
      void deps.abort(uploadId);
      throw error;
    }
  };
}

export type UploadFn = (file: File, options: ChunkedUploadOptions) => Promise<UploadOutcome>;

export interface UploadRouterDeps {
  limits: UploadLimits;
  single: UploadFn;
  chunked: UploadFn;
}

/**
 * Picks the path per file. A file the server cannot accept fails here, before
 * a single byte travels — the queue sees the same 413 it would have got from
 * the server and shows "too large".
 */
export function createUploadRouter(deps: UploadRouterDeps): UploadFn {
  return (file, options) => {
    switch (routeUpload(file.size, deps.limits)) {
      case 'too-large':
        return Promise.reject(new ApiError(413, 'File exceeds the upload size limit'));
      case 'chunked':
        return deps.chunked(file, options);
      default:
        return deps.single(file, options);
    }
  };
}
