import { captureEvent } from '~/analytics';
import { api } from '~/api/client';
import type { Asset } from '~/api/types';

export type DownloadSource = 'header' | 'selection';

export type DownloadStatus = 'starting' | 'processing' | 'packaging' | 'transferring' | 'ready' | 'failed';

export interface DownloadMedia {
  getOriginalUrl: typeof api.getOriginalUrl;
  downloadAsZip: (...args: Parameters<typeof api.downloadAsZip>) => Promise<string | Blob>;
}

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

/**
 * Save a proxied URL to disk. We fetch it as a blob (Sec-Fetch-Dest: empty)
 * and click a synthetic <a download>, instead of window.open()-ing the URL.
 * A direct navigation sends Sec-Fetch-Dest: document, which hotlink
 * protection rejects with "Direct access not allowed" — so window.open
 * breaks every download on shares that enable it.
 */
export async function saveUrl(
  url: string,
  fallbackName: string,
  onProgress?: Parameters<typeof api.fetchDownload>[1]
): Promise<void> {
  const { blob, filename } = await api.fetchDownload(url, onProgress);
  saveBlob(blob, filename || fallbackName);
}

function saveBlob(blob: Blob, filename: string): void {
  const objectUrl = URL.createObjectURL(blob);
  try {
    const a = document.createElement('a');
    a.href = objectUrl;
    a.download = filename;
    a.rel = 'noopener';
    document.body.appendChild(a);
    a.click();
    a.remove();
  } finally {
    // Revoke on the next tick so the browser has started the download.
    setTimeout(() => URL.revokeObjectURL(objectUrl), 10_000);
  }
}

export async function downloadAssets(
  assetList: Asset[],
  source: DownloadSource,
  onProgress: (state: DownloadState) => void,
  { media = api, track = captureEvent }: { media?: DownloadMedia; track?: typeof captureEvent } = {}
): Promise<void> {
  if (assetList.length === 0) return;

  track('download_started', {
    source,
    asset_count: assetList.length,
    zip: assetList.length > 1,
  });

  if (assetList.length === 1) {
    const asset = assetList[0];
    try {
      await saveUrl(media.getOriginalUrl(asset.id), asset.originalFileName || asset.id);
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
      }
    );
    const filename = 'immich-download.zip';
    if (typeof archive === 'string') {
      const reportTransfer = (progress: number, total: number) => {
        onProgress({ isOpen: true, progress, total, status: 'transferring', downloadUrl: archive });
      };
      reportTransfer(0, 0);
      await saveUrl(archive, filename, reportTransfer);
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
    console.error('Failed to download ZIP:', error);
    track('download_failed', { source, asset_count: assetList.length, zip: true });
    onProgress({ ...emptyDownloadState(), isOpen: true, status: 'failed' });
  }
}
