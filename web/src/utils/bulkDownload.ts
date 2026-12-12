import { captureEvent } from '~/analytics';
import { api, MAX_ZIP_ASSETS } from '~/api/client';
import type { Asset } from '~/api/types';

export type DownloadSource = 'header' | 'selection';

export type DownloadStatus = 'starting' | 'processing' | 'packaging' | 'too-many' | 'ready' | 'failed';

export interface DownloadMedia {
  getOriginalUrl: typeof api.getOriginalUrl;
  downloadAsZip: (...args: Parameters<typeof api.downloadAsZip>) => Promise<string | Blob>;
}

export interface DownloadState {
  isOpen: boolean;
  progress: number;
  total: number;
  status: DownloadStatus;
  downloadUrl: string;
}

export const emptyDownloadState = (): DownloadState => ({
  isOpen: false,
  progress: 0,
  total: 0,
  status: 'starting',
  downloadUrl: '',
});

export function saveUrl(url: string, fallbackName: string): void {
  const link = document.createElement('a');
  link.href = url;
  link.download = fallbackName;
  link.rel = 'noopener';
  document.body.appendChild(link);
  try {
    link.click();
  } finally {
    link.remove();
  }
}

function saveBlob(blob: Blob, filename: string): void {
  const objectUrl = URL.createObjectURL(blob);
  try {
    saveUrl(objectUrl, filename);
  } finally {
    setTimeout(() => URL.revokeObjectURL(objectUrl), 10_000);
  }
}

export async function downloadAssets(
  assetList: Asset[],
  source: DownloadSource,
  onProgress: (state: DownloadState) => void,
  { media = api, track = captureEvent, signal }: {
    media?: DownloadMedia;
    track?: typeof captureEvent;
    signal?: AbortSignal;
  } = {}
): Promise<void> {
  if (assetList.length === 0 || signal?.aborted) return;
  if (assetList.length > MAX_ZIP_ASSETS) {
    onProgress({ ...emptyDownloadState(), isOpen: true, status: 'too-many' });
    return;
  }

  track('download_started', {
    source,
    asset_count: assetList.length,
    zip: assetList.length > 1,
  });

  if (assetList.length === 1) {
    const asset = assetList[0];
    try {
      saveUrl(media.getOriginalUrl(asset.id), asset.originalFileName || asset.id);
      track('download_ready', { source, asset_count: 1, zip: false });
    } catch (error) {
      console.error('Failed to download asset:', error);
      track('download_failed', { source, asset_count: 1, zip: false });
    }
    return;
  }

  onProgress({ isOpen: true, progress: 0, total: assetList.length, status: 'starting', downloadUrl: '' });

  try {
    const archive = await media.downloadAsZip(
      assetList.map((a) => a.id),
      (progress, total, status) => {
        if (status === 'ready') return;
        onProgress({
          isOpen: true,
          progress,
          total,
          status: status === 'processing' && progress === total ? 'packaging' : status,
          downloadUrl: '',
        });
      },
      signal
    );
    if (signal?.aborted) return;
    const filename = 'immich-download.zip';
    if (typeof archive === 'string') {
      saveUrl(archive, filename);
    } else {
      saveBlob(archive, filename);
    }
    onProgress({
      isOpen: true,
      progress: assetList.length,
      total: assetList.length,
      status: 'ready',
      downloadUrl: typeof archive === 'string' ? archive : '',
    });
    track('download_ready', { source, asset_count: assetList.length, zip: true });
  } catch (error) {
    if (signal?.aborted) return;
    console.error('Failed to download ZIP:', error);
    track('download_failed', { source, asset_count: assetList.length, zip: true });
    onProgress({ ...emptyDownloadState(), isOpen: true, status: 'failed' });
  }
}
