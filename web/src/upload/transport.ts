import { ApiError, UploadStalledError } from '~/api/errors';
import { chunkEndExclusive, completesUpload, type ChunkUploadRequest, type UploadOptions, type UploadResult } from './protocol';

const DEFAULT_UPLOAD_STALL_MS = 30_000;
const DEFAULT_UPLOAD_TIMEOUT_MS = 600_000;
const DEFAULT_UPLOAD_RETRY_DELAYS_MS = [1_000, 4_000];
const DEFAULT_UPLOAD_COMPLETE_TIMEOUT_MS = 900_000;

function tunableMs(key: string, fallback: number): number {
  try {
    const raw = globalThis.localStorage?.getItem(key);
    if (raw === null || raw === undefined) return fallback;
    const value = Number(raw);
    return Number.isFinite(value) && value > 0 ? value : fallback;
  } catch {
    return fallback;
  }
}

function uploadStallMs(): number {
  return tunableMs('ipp:upload-stall-ms', DEFAULT_UPLOAD_STALL_MS);
}

function uploadTimeoutMs(): number {
  return tunableMs('ipp:upload-timeout-ms', DEFAULT_UPLOAD_TIMEOUT_MS);
}

function uploadCompleteTimeoutMs(): number {
  return tunableMs('ipp:upload-complete-timeout-ms', DEFAULT_UPLOAD_COMPLETE_TIMEOUT_MS);
}

export function uploadRetryDelaysMs(): number[] {
  try {
    const raw = globalThis.localStorage?.getItem('ipp:upload-retry-delays-ms');
    if (raw) {
      const delays = raw
        .split(',')
        .map(Number)
        .filter((n) => Number.isFinite(n) && n >= 0);
      if (delays.length > 0) return delays;
    }
  } catch {
  }
  return DEFAULT_UPLOAD_RETRY_DELAYS_MS;
}

export function isRetryableUploadError(error: unknown): boolean {
  if (error instanceof UploadStalledError) return true;
  if (error instanceof ApiError) {
    return error.status === 0 || error.status === 429 || error.status >= 500;
  }
  return false;
}

interface XhrSendOptions {
  url: string;
  body: XMLHttpRequestBodyInit;
  onBodySent?: () => void;
  headers?: Record<string, string>;
  onProgress?: (loaded: number, total: number) => void;
  stallMs: number;
  timeoutMs: number;
  disableStallAfterUpload?: boolean;
}

interface XhrResult {
  status: number;
  responseText: string;
}

function sendWithWatchdog(options: XhrSendOptions): Promise<XhrResult> {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    let stallTimer: ReturnType<typeof setTimeout> | undefined;
    let stalled = false;
    let settled = false;
    let uploadDone = false;

    const settle = (fn: () => void) => {
      if (settled) return;
      settled = true;
      if (stallTimer !== undefined) clearTimeout(stallTimer);
      fn();
    };

    const armWatchdog = () => {
      if (options.stallMs <= 0 || uploadDone) return;
      if (stallTimer !== undefined) clearTimeout(stallTimer);
      stallTimer = setTimeout(() => {
        stalled = true;
        xhr.abort();
      }, options.stallMs);
    };

    xhr.upload?.addEventListener('progress', (e) => {
      armWatchdog();
      if (e.lengthComputable) options.onProgress?.(e.loaded, e.total);
    });

    xhr.upload?.addEventListener('load', () => {
      uploadDone = true;
      options.onBodySent?.();
      if (options.disableStallAfterUpload && stallTimer !== undefined) {
        clearTimeout(stallTimer);
        stallTimer = undefined;
      }
    });

    for (const target of [xhr, xhr.upload]) {
      if (!target) continue;
      target.addEventListener('error', () => {
        settle(() => reject(new ApiError(0, 'Network error')));
      });
      target.addEventListener('timeout', () => {
        settle(() => reject(new UploadStalledError(`request timed out after ${options.timeoutMs}ms`)));
      });
      target.addEventListener('abort', () => {
        settle(() =>
          reject(
            stalled
              ? new UploadStalledError(`no upload progress for ${options.stallMs}ms`)
              : new ApiError(0, 'Upload aborted')
          )
        );
      });
    }

    xhr.addEventListener('load', () => {
      settle(() => resolve({ status: xhr.status, responseText: xhr.responseText }));
    });

    xhr.open('POST', options.url);
    xhr.withCredentials = true;
    for (const [name, value] of Object.entries(options.headers ?? {})) {
      xhr.setRequestHeader(name, value);
    }
    xhr.timeout = options.timeoutMs;
    armWatchdog();
    xhr.send(options.body);
  });
}

function parseUploadResult(result: XhrResult): UploadResult {
  if (result.status < 200 || result.status >= 300) {
    throw new ApiError(result.status, result.responseText);
  }
  try {
    const body: unknown = JSON.parse(result.responseText);
    if (body && typeof body === 'object' && 'status' in body && body.status === 'duplicate') {
      return { status: 'duplicate' };
    }
    if (body && typeof body === 'object' && 'id' in body && typeof body.id === 'string') {
      if (!('status' in body)) return { id: body.id };
      if (typeof body.status === 'string') return { id: body.id, status: body.status };
    }
  } catch {
    throw new ApiError(result.status, result.responseText);
  }
  throw new ApiError(result.status, result.responseText);
}

export async function uploadAsset(
  baseUrl: string,
  file: File,
  { onProgress, onForwarding }: Partial<UploadOptions> = {}
): Promise<UploadResult> {
  const formData = new FormData();

  formData.append('assetData', file);
  formData.append('deviceAssetId', `web-${Date.now()}-${file.name}`);
  formData.append('deviceId', 'web');
  formData.append('fileCreatedAt', new Date(file.lastModified).toISOString());
  formData.append('fileModifiedAt', new Date(file.lastModified).toISOString());

  const result = await sendWithWatchdog({
    url: `${baseUrl}/assets`,
    body: formData,
    onBodySent: onForwarding,
    onProgress: onProgress ? (loaded, total) => onProgress((loaded / total) * 100) : undefined,
    stallMs: uploadStallMs(),
    timeoutMs: uploadTimeoutMs(),
  });
  return parseUploadResult(result);
}

export async function uploadChunk(baseUrl: string, params: ChunkUploadRequest): Promise<UploadResult | undefined> {
  const headers: Record<string, string> = {
    'X-Upload-Id': params.uploadId,
    'Content-Range': `bytes ${params.start}-${chunkEndExclusive(params) - 1}/${params.total}`,
  };
  if (params.meta) {
    const name = params.meta.name;
    if (/^[\x20-\x7e]+$/.test(name)) {
      headers['X-Upload-Filename'] = name;
    } else {
      headers['X-Upload-Filename-UTF8'] = encodeURIComponent(name);
    }
    headers['X-Upload-Content-Type'] = params.meta.contentType;
    headers['X-Upload-Created-At'] = params.meta.fileCreatedAt;
    headers['X-Upload-Modified-At'] = params.meta.fileModifiedAt;
    if (params.meta.checksum) headers['X-Upload-Checksum'] = params.meta.checksum;
  }

  const result = await sendWithWatchdog({
    url: `${baseUrl}/upload`,
    body: params.chunk,
    headers,
    onProgress: params.onProgress,
    onBodySent: params.onBodySent,
    stallMs: uploadStallMs(),
    timeoutMs: completesUpload(params) ? uploadCompleteTimeoutMs() : uploadTimeoutMs(),
    disableStallAfterUpload: completesUpload(params),
  });

  if (result.status === 204) return undefined;
  return parseUploadResult(result);
}
