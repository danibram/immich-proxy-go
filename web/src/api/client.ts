import type { Asset, SharedLink } from './types';

// Upload robustness tuning. A stalled TCP connection (bad hotel wifi) never
// fires load/error on its own, so the client needs two guards:
//   - Stall watchdog: abort when no upload.progress event arrives for this
//     long. This is the real protection — a healthy upload emits progress
//     continuously, however slowly.
//   - Absolute timeout: a generous cap so even a pathological connection
//     that dribbles one byte per watchdog window eventually gives up. Big
//     videos on slow links are legitimate, hence 10 minutes.
// Retries use a short backoff; Immich dedupes uploads by checksum server-side,
// so re-sending after an ambiguous failure is safe.
const DEFAULT_UPLOAD_STALL_MS = 30_000;
const DEFAULT_UPLOAD_TIMEOUT_MS = 600_000;
const DEFAULT_UPLOAD_RETRY_DELAYS_MS = [1_000, 4_000];
// Completing a chunked upload sends no bytes, so there is no progress to
// watch: the proxy is streaming a spooled file (up to 2 GB) into Immich
// while the request hangs. Only an absolute cap applies.
const DEFAULT_UPLOAD_COMPLETE_TIMEOUT_MS = 900_000;

// Test hooks: e2e fault-injection specs shrink these via localStorage so a
// stalled-upload scenario doesn't cost 30s+ of wall clock per retry. Real
// users never set these keys.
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

// Backoff schedule for the upload queue's retry loop (attempts = length + 1).
// Exported so the modal can compose it into the queue; reads the e2e
// localStorage hook on every call so fault-injection specs stay cheap.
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
    // fall through to defaults
  }
  return DEFAULT_UPLOAD_RETRY_DELAYS_MS;
}

// What POST /assets actually returns. status is "created" (201) or
// "duplicate"/"replaced" (200) on current Immich servers.
export interface UploadResult {
  id: string;
  status?: string;
}

export interface UploadCheckEntry {
  name: string;
  checksum: string;
  exists: boolean;
  assetId?: string;
}

// Failures worth retrying: the request never reached a verdict (network
// error, stall, timeout) or the server said "try again" (5xx, 429). 4xx like
// 413/415 are permanent — retrying can only waste the user's bandwidth.
export function isRetryableUploadError(error: unknown): boolean {
  if (error instanceof UploadStalledError) return true;
  if (error instanceof ApiError) {
    return error.status === 0 || error.status === 429 || error.status >= 500;
  }
  return false;
}

// First chunk of a chunked upload declares the file. Later chunks omit it.
export interface ChunkedUploadMeta {
  name: string;
  contentType: string;
  fileCreatedAt: string;
  fileModifiedAt: string;
  checksum?: string;
}

export interface UploadChunkParams {
  uploadId: string;
  /** First byte offset of this chunk. */
  start: number;
  /** Last byte offset of this chunk (inclusive), for the Content-Range. */
  end: number;
  /** Full file size. */
  total: number;
  chunk: Blob;
  /** Present only on the chunk at offset 0. */
  meta?: ChunkedUploadMeta;
  /** True for the chunk that completes the file; it carries the long forward. */
  isFinal: boolean;
  onProgress?: (loaded: number) => void;
}

interface XhrSendOptions {
  method: string;
  url: string;
  body?: XMLHttpRequestBodyInit | null;
  headers?: Record<string, string>;
  onProgress?: (loaded: number, total: number) => void;
  /** Abort when no upload progress arrives for this long. 0 disables it. */
  stallMs: number;
  timeoutMs: number;
  /**
   * Stop the stall watchdog once the request body finishes uploading. The
   * final chunk then streams to Immich with no progress events, so only the
   * absolute timeout guards that phase. Off for every other request.
   */
  disableStallAfterUpload?: boolean;
}

interface XhrResult {
  status: number;
  responseText: string;
}

// One guarded request attempt. Retries belong to the caller (the upload queue
// owns attempt state); this only makes sure an attempt always reaches a
// verdict. A stalled TCP connection never fires load or error on its own, so
// the watchdog aborts when upload progress stops arriving, and the absolute
// timeout catches a connection that dribbles one byte per watchdog window.
function sendWithWatchdog(options: XhrSendOptions): Promise<XhrResult> {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    let stallTimer: ReturnType<typeof setTimeout> | undefined;
    let stalled = false;
    let settled = false;
    let uploadDone = false;

    // Every terminal path funnels through here so the watchdog timer can
    // never leak and double events (abort fires after error, etc.) can never
    // double-settle the promise.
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

    // Once the body is fully uploaded there is no more progress to watch. The
    // final chunk then streams to Immich; disarm the stall watchdog so that
    // long forward is governed only by the absolute timeout.
    xhr.upload?.addEventListener('load', () => {
      uploadDone = true;
      if (options.disableStallAfterUpload && stallTimer !== undefined) {
        clearTimeout(stallTimer);
        stallTimer = undefined;
      }
    });

    // error/timeout/abort can fire on the request, the upload stream, or
    // both; the settle guard makes double delivery harmless, so register the
    // same handlers on both targets.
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

    xhr.open(options.method, options.url);
    xhr.withCredentials = true;
    for (const [name, value] of Object.entries(options.headers ?? {})) {
      xhr.setRequestHeader(name, value);
    }
    xhr.timeout = options.timeoutMs;
    armWatchdog();
    xhr.send(options.body ?? null);
  });
}

function parseUploadResult(result: XhrResult): UploadResult {
  if (result.status < 200 || result.status >= 300) {
    throw new ApiError(result.status, result.responseText);
  }
  try {
    return JSON.parse(result.responseText) as UploadResult;
  } catch {
    throw new ApiError(result.status, result.responseText);
  }
}

export interface DownloadJobStatus {
  id: string;
  status: 'processing' | 'ready' | 'failed';
  progress: number;
  total: number;
  filename?: string;
  error?: string;
}

type ZipPreparationStatus = 'starting' | 'processing' | 'ready';

type ShareAccess = Pick<SharedLink, 'id' | 'expiresAt'>;

function isShareAccess(value: unknown): value is ShareAccess {
  if (typeof value !== 'object' || value === null) return false;
  if (!('id' in value) || typeof value.id !== 'string' || value.id.length === 0) return false;
  if (!('expiresAt' in value)) return false;
  const { expiresAt } = value;
  return expiresAt === null || (typeof expiresAt === 'string' && Number.isFinite(Date.parse(expiresAt)));
}

function requiresPassword(body: string): boolean {
  try {
    const data: unknown = JSON.parse(body);
    return typeof data === 'object' && data !== null &&
      'passwordRequired' in data && data.passwordRequired === true;
  } catch {
    return false;
  }
}

class ApiClient {
  private baseUrl: string = '';
  private shareKey: string = '';

  setShareKey(key: string, type: 'share' | 's' = 'share') {
    this.shareKey = key;
    this.baseUrl = `/${type}/${key}/api`;
  }

  getShareKey(): string {
    return this.shareKey;
  }

  private async request<T>(path: string, options: RequestInit = {}): Promise<T> {
    const url = `${this.baseUrl}${path}`;

    const response = await fetch(url, {
      ...options,
      credentials: 'include',
      headers: {
        'Content-Type': 'application/json',
        ...options.headers,
      },
    });

    if (!response.ok) {
      const body = await response.text();
      if (response.status === 401 && requiresPassword(body)) throw new PasswordRequiredError();
      throw new ApiError(response.status, body);
    }

    return response.json();
  }

  async checkShareAccess(signal: AbortSignal): Promise<ShareAccess> {
    const data = await this.request<unknown>('/shared-links/me?accessOnly=1', { signal, cache: 'no-store' });
    if (!isShareAccess(data)) throw new Error('Invalid share access response');
    return { id: data.id, expiresAt: data.expiresAt };
  }

  async getSharedLink(signal?: AbortSignal): Promise<SharedLink> {
    return this.request<SharedLink>('/shared-links/me', { signal });
  }

  async validatePassword(password: string, signal?: AbortSignal): Promise<boolean> {
    const response = await this.request<{ valid: boolean }>('/shared-links/me/password', {
      signal,
      method: 'POST',
      body: JSON.stringify({ password }),
    });
    return response.valid;
  }

  // Full asset details (EXIF, original filename). Immich v3 album listings
  // no longer include these, so the viewer fetches them lazily per asset.
  async getAsset(assetId: string, signal?: AbortSignal): Promise<Asset> {
    return this.request<Asset>(`/assets/${assetId}`, { signal });
  }

  // The extension makes the URL eligible for Cloudflare's DEFAULT edge cache
  // (extension-based list; extensionless API paths are marked DYNAMIC and the
  // origin Cache-Control is ignored). It mirrors what Immich actually encodes
  // per size (webp thumbnails, jpeg previews) and is advisory only — the
  // response Content-Type wins. Never derive it from the asset's original
  // filename: iPhone HEIC originals would yield .heic URLs, which Cloudflare's
  // default cacheable-extension list excludes.
  getThumbnailUrl(assetId: string, size: 'preview' | 'thumbnail' | 'fullsize' = 'thumbnail'): string {
    const ext = size === 'thumbnail' ? 'webp' : 'jpg';
    return `${this.baseUrl}/assets/${assetId}/thumbnail.${ext}?size=${size}`;
  }

  getOriginalUrl(assetId: string): string {
    return `${this.baseUrl}/assets/${assetId}/original`;
  }

  getVideoUrl(assetId: string): string {
    return `${this.baseUrl}/assets/${assetId}/video/playback`;
  }

  // Start a download job and return the job ID
  async startDownloadJob(assetIds: string[]): Promise<string> {
    const response = await this.request<{ jobId: string }>('/assets/download', {
      method: 'POST',
      body: JSON.stringify({ assetIds }),
    });
    return response.jobId;
  }

  // Get download job status
  async getDownloadJobStatus(jobId: string): Promise<DownloadJobStatus> {
    return this.request<DownloadJobStatus>(`/download/jobs/${jobId}`);
  }

  // Get download URL for completed job
  getDownloadJobUrl(jobId: string): string {
    return `${this.baseUrl}/download/jobs/${jobId}/file`;
  }

  // Fetch a proxied URL as a Blob via fetch() so the request carries
  // Sec-Fetch-Dest: empty. Navigating to these URLs directly (window.open,
  // location) sends Sec-Fetch-Dest: document, which hotlink protection blocks
  // with "Direct access not allowed". Returns the blob plus the server's
  // suggested filename (from Content-Disposition) when present.
  async fetchDownload(
    url: string,
    onProgress?: (receivedBytes: number, totalBytes: number) => void
  ): Promise<{ blob: Blob; filename?: string }> {
    const response = await fetch(url, { credentials: 'include' });
    if (!response.ok) {
      throw new ApiError(response.status, await response.text());
    }
    const filename = filenameFromContentDisposition(response.headers.get('Content-Disposition'));
    if (!onProgress || !response.body || typeof TransformStream === 'undefined') {
      return { blob: await response.blob(), filename };
    }

    const contentLength = Number(response.headers.get('Content-Length'));
    const total = Number.isSafeInteger(contentLength) && contentLength > 0 && !response.headers.get('Content-Encoding')
      ? contentLength
      : 0;
    let received = 0;
    const body = response.body.pipeThrough(new TransformStream<Uint8Array, Uint8Array>({
      transform(chunk, controller) {
        received += chunk.byteLength;
        onProgress(received, total);
        controller.enqueue(chunk);
      },
    }));
    return { blob: await new Response(body, { headers: response.headers }).blob(), filename };
  }

  // Download with progress tracking - returns the download URL when ready
  async downloadAsZip(
    assetIds: string[],
    onProgress?: (progress: number, total: number, status: ZipPreparationStatus) => void
  ): Promise<string> {
    // Start the job
    onProgress?.(0, assetIds.length, 'starting');
    const jobId = await this.startDownloadJob(assetIds);

    // Poll for progress
    while (true) {
      const status = await this.getDownloadJobStatus(jobId);

      if (status.status === 'processing') {
        onProgress?.(status.progress, status.total, 'processing');
        await new Promise(resolve => setTimeout(resolve, 500));
        continue;
      }

      if (status.status === 'failed') {
        throw new ApiError(500, status.error || 'Download failed');
      }

      if (status.status === 'ready') {
        onProgress?.(status.total, status.total, 'ready');
        return this.getDownloadJobUrl(jobId);
      }
    }
  }

  // Ask the proxy which of these checksums already exist in the album
  // owner's library — WITHOUT uploading any bytes. The client calls this
  // once per selection after hashing; files that already exist are marked
  // "already in album" and never re-uploaded.
  async checkUploads(files: Array<{ name: string; checksum: string }>): Promise<UploadCheckEntry[]> {
    const response = await this.request<{ results: UploadCheckEntry[] }>('/upload-check', {
      method: 'POST',
      body: JSON.stringify({ files }),
    });
    return response.results ?? [];
  }

  // Single upload attempt with stall detection. Retries are the upload
  // queue's job (web/src/upload/queue.ts) — it owns attempt state and
  // backoff; this client only guards one attempt with the watchdog.
  async uploadAsset(
    file: File,
    onProgress?: (progress: number) => void,
    checksum?: string
  ): Promise<UploadResult> {
    const formData = new FormData();

    formData.append('assetData', file);
    formData.append('deviceAssetId', `web-${Date.now()}-${file.name}`);
    formData.append('deviceId', 'web');
    formData.append('fileCreatedAt', new Date(file.lastModified).toISOString());
    formData.append('fileModifiedAt', new Date(file.lastModified).toISOString());

    // Immich answers 200 {status:"duplicate"} from x-immich-checksum before
    // consuming the body when the asset already exists. Note: because the
    // server may close early, the browser can surface that as a network error
    // instead of a response — harmless, since the retry dedupes instantly
    // through this same header.
    const result = await sendWithWatchdog({
      method: 'POST',
      url: `${this.baseUrl}/assets`,
      body: formData,
      headers: checksum ? { 'x-immich-checksum': checksum } : undefined,
      onProgress: onProgress ? (loaded, total) => onProgress((loaded / total) * 100) : undefined,
      stallMs: uploadStallMs(),
      timeoutMs: uploadTimeoutMs(),
    });
    return parseUploadResult(result);
  }

  // ---- chunked upload (files above the CDN body cap) ----

  // One chunk of a chunked upload. Every chunk goes to the same endpoint,
  // tagged with X-Upload-Id and a Content-Range; the chunk at offset 0 also
  // carries the file metadata headers. The proxy answers 204 for a chunk that
  // does not yet complete the file, and Immich's upload response (the parsed
  // UploadResult) for the chunk that does. Re-sending a chunk overwrites it
  // server-side, so a retry after an ambiguous failure is safe.
  async uploadChunk(params: UploadChunkParams): Promise<UploadResult | undefined> {
    const headers: Record<string, string> = {
      'X-Upload-Id': params.uploadId,
      'Content-Range': `bytes ${params.start}-${params.end}/${params.total}`,
    };
    if (params.meta) {
      headers['X-Upload-Filename'] = params.meta.name;
      headers['X-Upload-Content-Type'] = params.meta.contentType;
      headers['X-Upload-Created-At'] = params.meta.fileCreatedAt;
      headers['X-Upload-Modified-At'] = params.meta.fileModifiedAt;
      if (params.meta.checksum) headers['X-Upload-Checksum'] = params.meta.checksum;
    }

    const result = await sendWithWatchdog({
      method: 'POST',
      url: `${this.baseUrl}/upload`,
      body: params.chunk,
      headers,
      onProgress: params.onProgress ? (loaded) => params.onProgress!(loaded) : undefined,
      stallMs: uploadStallMs(),
      // The final chunk carries the forward to Immich, which can run for
      // minutes with no progress, so it uses the generous absolute cap.
      timeoutMs: params.isFinal ? uploadCompleteTimeoutMs() : uploadTimeoutMs(),
      disableStallAfterUpload: params.isFinal,
    });

    if (result.status === 204) return undefined;
    if (result.status < 200 || result.status >= 300) {
      throw new ApiError(result.status, result.responseText);
    }
    return parseUploadResult(result);
  }

  // Best-effort abort after a terminal failure: the proxy also reclaims an idle
  // spool on its own, so a lost DELETE is fine.
  async abortUpload(uploadId: string): Promise<void> {
    try {
      await fetch(`${this.baseUrl}/upload/${encodeURIComponent(uploadId)}`, {
        method: 'DELETE',
        credentials: 'include',
      });
    } catch {
      // Nothing to do: the session TTL is the backstop.
    }
  }
}

// Parse the filename from a Content-Disposition header. Handles both
// `filename="x"` and RFC 5987 `filename*=UTF-8''x`.
function filenameFromContentDisposition(header: string | null): string | undefined {
  if (!header) return undefined;
  const star = header.match(/filename\*=(?:UTF-8'')?([^;]+)/i);
  if (star) {
    try {
      return decodeURIComponent(star[1].replace(/^"|"$/g, ''));
    } catch {
      // fall through to the plain form
    }
  }
  const plain = header.match(/filename="?([^";]+)"?/i);
  return plain ? plain[1] : undefined;
}

export class ApiError extends Error {
  constructor(
    public status: number,
    public body: string
  ) {
    super(`API Error ${status}: ${body}`);
    this.name = 'ApiError';
  }
}

// The connection stopped making progress (watchdog) or exceeded the absolute
// timeout. Always retryable: the server may never have seen the request, and
// if it did, Immich's checksum dedupe makes the re-send idempotent.
export class UploadStalledError extends Error {
  constructor(detail: string) {
    super(`Upload stalled: ${detail}`);
    this.name = 'UploadStalledError';
  }
}

export class PasswordRequiredError extends Error {
  constructor() {
    super('Password required');
    this.name = 'PasswordRequiredError';
  }
}

export const api = new ApiClient();
