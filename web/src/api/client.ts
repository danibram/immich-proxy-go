import type { ChunkUploadRequest, UploadOptions } from '~/upload/protocol';
import { uploadAsset, uploadChunk } from '~/upload/transport';
import { ApiError, PasswordRequiredError } from './errors';
import type { Asset, SharedLink } from './types';

export { ApiError, PasswordRequiredError, UploadStalledError } from './errors';
export { isRetryableUploadError, uploadRetryDelaysMs } from '~/upload/transport';

export const MAX_ZIP_ASSETS = 10_000;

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

  async getSharedLink(signal?: AbortSignal, monthly = false): Promise<SharedLink> {
    return this.request<SharedLink>('/shared-links/me', {
      signal,
      ...(monthly ? { headers: { 'X-IPP-Timeline': 'monthly' } } : {}),
    });
  }

  async getGalleryMonth(month: string, signal: AbortSignal): Promise<{ linkId: string; albumId: string; assets: Asset[] }> {
    return this.request(`/shared-links/me?month=${encodeURIComponent(month)}`, { signal });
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

  private async startDownloadJob(assetIds: string[], signal?: AbortSignal): Promise<string> {
    const response = await this.request<{ jobId: string }>('/assets/download', {
      method: 'POST',
      body: JSON.stringify({ assetIds }),
      signal,
    });
    return response.jobId;
  }

  private async getDownloadJobStatus(jobId: string, signal?: AbortSignal): Promise<DownloadJobStatus> {
    return this.request<DownloadJobStatus>(`/download/jobs/${jobId}`, { signal });
  }

  private getDownloadJobUrl(jobId: string): string {
    return `${this.baseUrl}/download/jobs/${jobId}/file`;
  }

  async downloadAsZip(
    assetIds: string[],
    onProgress?: (progress: number, total: number, status: ZipPreparationStatus) => void,
    signal?: AbortSignal,
  ): Promise<string> {
    if (assetIds.length > MAX_ZIP_ASSETS) throw new ApiError(400, 'Too many items for one ZIP');
    onProgress?.(0, assetIds.length, 'starting');
    const jobId = await this.startDownloadJob(assetIds, signal);

    while (true) {
      const status = await this.getDownloadJobStatus(jobId, signal);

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

export let api = new ApiClient('');

export function openShareApi(key: string, type: 'share' | 's' = 'share') {
  api = new ApiClient(`/${type}/${key}/api`);
  return api;
}
