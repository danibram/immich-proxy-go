import { ApiError, PasswordRequiredError } from '~/api/client';
import type { Asset, SharedLink } from '~/api/types';
import { t } from '~/i18n';
import type { DemoShare } from './context';
import alfama from './photos/alfama.webp';
import bougainvillea from './photos/bougainvillea.webp';
import cascais from './photos/cascais.webp';
import pastel from './photos/pastel-de-nata.webp';
import tagus from './photos/tagus.webp';
import tram from './photos/tram.webp';

export const demoModes = ['browse', 'download', 'upload', 'locked', 'empty'] as const;
export type DemoMode = (typeof demoModes)[number];
export const demoPassword = 'lisboa';

const albumDate = '2026-05-17T15:00:00.000Z';
const maxFileSize = 50 * 1024 * 1024;
const emptyPoster = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7';
const photos = [
  { id: 'tram', src: tram, width: 508, height: 488 },
  { id: 'alfama', src: alfama, width: 400, height: 508 },
  { id: 'cascais', src: cascais, width: 508, height: 360 },
  { id: 'pastel-de-nata', src: pastel, width: 508, height: 430 },
  { id: 'tagus', src: tagus, width: 508, height: 310 },
];

function makeAsset({ id, name, mimeType, date, ratio = 1.5, checksum = '' }: {
  id: string;
  name: string;
  mimeType: string;
  date: string;
  ratio?: number;
  checksum?: string;
}): Asset {
  return {
    id,
    deviceAssetId: id,
    deviceId: 'demo',
    ownerId: 'demo',
    type: mimeType.startsWith('video/') ? 'VIDEO' : 'IMAGE',
    originalPath: '',
    originalFileName: name,
    originalMimeType: mimeType,
    ratio,
    thumbhash: '',
    fileCreatedAt: date,
    fileModifiedAt: date,
    localDateTime: date,
    updatedAt: date,
    isFavorite: false,
    isArchived: false,
    isTrashed: false,
    isOffline: false,
    duration: '',
    checksum,
    hasMetadata: false,
  };
}

export function createDemoShare(mode: DemoMode, signal: AbortSignal): DemoShare {
  const albumName = () => t().home.demo.albumName;
  const media = new Map<string, { src: string; asset: Asset }>();
  const uploads = new Map<string, string>();
  const objectUrls = new Set<string>();
  let nextId = 0;
  let unlocked = mode !== 'locked';

  function getMedia(id: string) {
    const item = media.get(id);
    if (!item) throw new ApiError(404, 'Asset not found');
    return item;
  }

  if (mode !== 'empty') {
    for (const [index, photo] of photos.entries()) {
      const date = `2026-05-${index < 4 ? '17' : '16'}T${15 - index}:00:00.000Z`;
      const asset = makeAsset({
        id: photo.id,
        name: `${photo.id}.webp`,
        mimeType: 'image/webp',
        date,
        ratio: photo.width / photo.height,
      });
      media.set(asset.id, {
        src: photo.src,
        asset: {
          ...asset,
          hasMetadata: true,
          exifInfo: { exifImageWidth: photo.width, exifImageHeight: photo.height },
        },
      });
    }
  }

  signal.addEventListener('abort', () => {
    for (const url of objectUrls) URL.revokeObjectURL(url);
    objectUrls.clear();
    media.clear();
    uploads.clear();
  }, { once: true });

  return {
    albumName,
    async getSharedLink(): Promise<SharedLink> {
      if (!unlocked) throw new PasswordRequiredError();
      const assets = Array.from(media.values(), ({ asset }) => asset);
      return {
        id: 'demo',
        key: 'demo',
        type: 'ALBUM',
        userId: 'demo',
        createdAt: albumDate,
        expiresAt: null,
        allowUpload: mode === 'upload' || mode === 'empty',
        allowDownload: mode === 'download',
        showMetadata: true,
        description: '',
        assets: [],
        album: {
          id: 'demo',
          albumName: albumName(),
          description: '',
          createdAt: albumDate,
          updatedAt: albumDate,
          albumThumbnailAssetId: assets[0]?.id ?? '',
          shared: true,
          hasSharedLink: true,
          startDate: null,
          endDate: null,
          assets,
          assetCount: assets.length,
          owner: null,
          ownerId: 'demo',
          albumUsers: [],
          isActivityEnabled: false,
          order: 'desc',
          lastModifiedAssetTimestamp: null,
        },
      };
    },
    async validatePassword(password) {
      if (password !== demoPassword) throw new ApiError(401, 'Invalid password');
      unlocked = true;
      return true;
    },
    async getAsset(id) {
      return getMedia(id).asset;
    },
    getThumbnailUrl(id) {
      const item = media.get(id);
      return item?.asset.type === 'IMAGE' ? item.src : emptyPoster;
    },
    getVideoUrl: (id) => media.get(id)?.src ?? '',
    getOriginalUrl: (id) => getMedia(id).src,
    async downloadAsZip(ids, onProgress) {
      onProgress?.(0, ids.length, 'starting');
      const { zipSync } = await import('fflate');
      const entries: Record<string, Uint8Array> = {};
      for (const [index, id] of ids.entries()) {
        const { asset, src } = getMedia(id);
        const response = await fetch(src, { signal });
        if (!response.ok) throw new ApiError(response.status, 'Sample photo unavailable');
        entries[asset.originalFileName] = new Uint8Array(await response.arrayBuffer());
        onProgress?.(index + 1, ids.length, 'processing');
      }
      signal.throwIfAborted();
      return new Blob([zipSync(entries, { level: 0 })], { type: 'application/zip' });
    },
    async checkUploads(files) {
      return files.map((file) => ({
        ...file,
        exists: uploads.has(file.checksum),
        assetId: uploads.get(file.checksum),
      }));
    },
    async uploadAsset(file, { onProgress, checksum } = {}) {
      if (file.size === 0) throw new ApiError(400, 'Empty file');
      if (file.size > maxFileSize) throw new ApiError(413, 'File exceeds the demo limit');

      for (const percent of [12, 28, 46, 62, 81, 96]) {
        await new Promise<void>((resolve) => setTimeout(resolve, 220));
        signal.throwIfAborted();
        onProgress?.(percent);
      }

      const bitmap = file.type.startsWith('image/') && typeof createImageBitmap === 'function'
        ? await createImageBitmap(file).catch(() => undefined)
        : undefined;
      const ratio = bitmap ? bitmap.width / bitmap.height : undefined;
      bitmap?.close();
      signal.throwIfAborted();

      const existing = checksum && uploads.get(checksum);
      if (existing) return { id: existing, status: 'duplicate' };

      const src = URL.createObjectURL(file);
      objectUrls.add(src);
      const id = `demo-upload-${++nextId}`;
      const asset = makeAsset({
        id,
        name: file.name,
        mimeType: file.type,
        date: new Date().toISOString(),
        ratio,
        checksum,
      });
      media.set(id, { asset, src });
      if (checksum) uploads.set(checksum, id);
      return { id, status: 'created' };
    },
    async loadSample() {
      const response = await fetch(bougainvillea, { signal });
      if (!response.ok) throw new Error('Sample photo unavailable');
      return new File([await response.blob()], 'bougainvillea.webp', { type: 'image/webp' });
    },
  };
}
