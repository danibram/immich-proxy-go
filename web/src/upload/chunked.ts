import { ApiError, type UploadSession, type UploadSessionRequest } from '~/api/client';
import { routeUpload, type UploadLimits } from './limits';
import type { UploadOutcome } from './queue';

// Chunked upload path: the file is sliced client-side into bodies that fit
// under the CDN's request-size cap (Cloudflare free rejects >100 MB at the
// edge), PUT one at a time, then reassembled by the proxy and forwarded to
// Immich as one ordinary upload.
//
// This slots into the queue as `deps.uploadFile`: same signature, same
// UploadOutcome, so the queue's own retry/pause/classify logic is untouched.

// Per-chunk retries: a chunk is small enough that re-sending one is cheap,
// and a re-PUT of the same index overwrites it server-side. The queue's outer
// retry restarts the whole file, so keep this short.
export const DEFAULT_CHUNK_RETRY_DELAYS_MS = [500, 1_500];

// Reported once every chunk has landed and the proxy is streaming the file to
// Immich. Chunk progress is capped below this, so the UI can tell "still
// sending bytes" from "waiting on the server".
export const UPLOAD_PROCESSING_PROGRESS = 99.9;

// Progress ceiling while chunks are in flight: the upload is not done until
// completion resolves, so it must never read 100%.
const CHUNK_PROGRESS_CEILING = 99;

export interface ChunkedUploadOptions {
  checksum?: string;
  onProgress: (percent: number) => void;
}

export interface ChunkedUploadDeps {
  createSession(meta: UploadSessionRequest): Promise<UploadSession>;
  uploadChunk(
    sessionId: string,
    index: number,
    chunk: Blob,
    onProgress?: (loaded: number) => void
  ): Promise<void>;
  complete(sessionId: string): Promise<UploadOutcome>;
  abort(sessionId: string): Promise<void>;
  isRetryable(error: unknown): boolean;
  retryDelaysMs?: number[];
  sleep?: (ms: number) => Promise<void>;
}

const defaultSleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

export function createChunkedUploader(deps: ChunkedUploadDeps) {
  const delays = deps.retryDelaysMs ?? DEFAULT_CHUNK_RETRY_DELAYS_MS;
  const sleep = deps.sleep ?? defaultSleep;

  return async function uploadAssetChunked(
    file: File,
    options: ChunkedUploadOptions
  ): Promise<UploadOutcome> {
    const timestamp = new Date(file.lastModified).toISOString();
    const session = await deps.createSession({
      name: file.name,
      size: file.size,
      contentType: file.type,
      fileCreatedAt: timestamp,
      fileModifiedAt: timestamp,
      checksum: options.checksum,
    });

    let completedBytes = 0;
    const report = (inFlight: number) => {
      const percent = file.size > 0 ? ((completedBytes + inFlight) / file.size) * 100 : 0;
      options.onProgress(Math.min(CHUNK_PROGRESS_CEILING, percent));
    };
    report(0);

    try {
      for (let index = 0; index < session.totalChunks; index++) {
        const start = index * session.chunkSize;
        const end = Math.min(start + session.chunkSize, file.size);
        const chunk = file.slice(start, end);

        for (let attempt = 0; ; attempt++) {
          try {
            await deps.uploadChunk(session.sessionId, index, chunk, (loaded) => report(loaded));
            break;
          } catch (error) {
            // A permanent status (413, 415, 404 on a reaped session) will not
            // improve on a retry; let the queue classify it.
            if (!deps.isRetryable(error) || attempt >= delays.length) throw error;
            await sleep(delays[attempt]);
            // Bytes from the failed attempt don't count towards progress.
            report(0);
          }
        }

        completedBytes = end;
        report(0);
      }

      options.onProgress(UPLOAD_PROCESSING_PROGRESS);
      return await deps.complete(session.sessionId);
    } catch (error) {
      // Free the spool now instead of waiting for the session TTL.
      void deps.abort(session.sessionId);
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
