import type { ChunkUploadRequest, UploadOptions } from '~/upload/protocol';
import { uploadAsset, uploadChunk } from '~/upload/transport';
import { ApiError, PasswordRequiredError } from './errors';
import type { Asset, SharedLink } from './types';

export { ApiError, PasswordRequiredError, UploadStalledError } from './errors';
export { isRetryableUploadError, uploadRetryDelaysMs } from '~/upload/transport';

export interface UploadCheckEntry {
  name: string;
  checksum: string;
  exists: boolean;
  assetId?: string;
}

interface DownloadJobStatus {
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
  constructor(private readonly baseUrl: string) {}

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

  async getAsset(assetId: string, signal?: AbortSignal): Promise<Asset> {
    return this.request<Asset>(`/assets/${assetId}`, { signal });
  }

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

  private async startDownloadJob(assetIds: string[]): Promise<string> {
    const response = await this.request<{ jobId: string }>('/assets/download', {
      method: 'POST',
      body: JSON.stringify({ assetIds }),
    });
    return response.jobId;
  }

  private async getDownloadJobStatus(jobId: string): Promise<DownloadJobStatus> {
    return this.request<DownloadJobStatus>(`/download/jobs/${jobId}`);
  }

  private getDownloadJobUrl(jobId: string): string {
    return `${this.baseUrl}/download/jobs/${jobId}/file`;
  }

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

  async downloadAsZip(
    assetIds: string[],
    onProgress?: (progress: number, total: number, status: ZipPreparationStatus) => void
  ): Promise<string> {
    onProgress?.(0, assetIds.length, 'starting');
    const jobId = await this.startDownloadJob(assetIds);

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

  async checkUploads(files: Array<{ name: string; checksum: string }>): Promise<UploadCheckEntry[]> {
    const response = await this.request<{ results: UploadCheckEntry[] }>('/upload-check', {
      method: 'POST',
      body: JSON.stringify({ files }),
    });
    return response.results ?? [];
  }

  uploadAsset(file: File, options?: Partial<UploadOptions>) {
    return uploadAsset(this.baseUrl, file, options);
  }

  uploadChunk(params: ChunkUploadRequest) {
    return uploadChunk(this.baseUrl, params);
  }

  async abortUpload(uploadId: string): Promise<void> {
    try {
      await fetch(`${this.baseUrl}/upload/${encodeURIComponent(uploadId)}`, {
        method: 'DELETE',
        credentials: 'include',
      });
    } catch {
    }
  }
}

function filenameFromContentDisposition(header: string | null): string | undefined {
  if (!header) return undefined;
  const star = header.match(/filename\*=(?:UTF-8'')?([^;]+)/i);
  if (star) {
    try {
      return decodeURIComponent(star[1].replace(/^"|"$/g, ''));
    } catch {
    }
  }
  const plain = header.match(/filename="?([^";]+)"?/i);
  return plain ? plain[1] : undefined;
}

export let api = new ApiClient('');

export function openShareApi(key: string, type: 'share' | 's' = 'share') {
  api = new ApiClient(`/${type}/${key}/api`);
  return api;
}
