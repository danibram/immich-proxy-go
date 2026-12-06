import { ApiError } from '~/api/client';
import { routeUpload, type UploadLimits } from './limits';
import type { ChunkUploadRequest, UploadOptions, UploadResult } from './protocol';

export const DEFAULT_CHUNK_RETRY_DELAYS_MS = [500, 1_500];

const CHUNK_PROGRESS_CEILING = 99;

export interface ChunkedUploadDeps {
  chunkSize: number;
  uploadChunk(request: ChunkUploadRequest): Promise<UploadResult | undefined>;
  abort(uploadId: string): Promise<void>;
  isRetryable(error: unknown): boolean;
  newUploadId?: () => string;
  retryDelaysMs?: number[];
  sleep?: (ms: number) => Promise<void>;
}

const defaultSleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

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
    options: UploadOptions
  ): Promise<UploadResult> {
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

        for (let attempt = 0; ; attempt++) {
          try {
            const result = await deps.uploadChunk({
              uploadId,
              start,
              total,
              chunk,
              meta: index === 0 ? meta : undefined,
              onBodySent: isFinal ? options.onForwarding : undefined,
              onProgress: report,
            });
            if (isFinal) outcome = result;
            break;
          } catch (error) {
            if (!deps.isRetryable(error) || attempt >= delays.length) throw error;
            await sleep(delays[attempt]);
            report(0);
          }
        }

        if (!isFinal) {
          completedBytes = end;
          report(0);
        }
      }

      if (!outcome) {
        throw new ApiError(0, 'Chunked upload did not return an asset');
      }
      return outcome;
    } catch (error) {
      void deps.abort(uploadId);
      throw error;
    }
  };
}

export type UploadFn = (file: File, options: UploadOptions) => Promise<UploadResult>;

export interface UploadRouterDeps {
  limits: UploadLimits;
  single: UploadFn;
  chunked: UploadFn;
}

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
