import { batch, createMemo, createSignal } from 'solid-js';
import type { Asset, SharedLink } from '~/api/types';
import { getAssetDateKey } from '~/utils/dateUtils';

export const [sharedLink, setSharedLink] = createSignal<SharedLink | null>(null);

export const [isLoading, setIsLoading] = createSignal(true);

export const [error, setError] = createSignal<string | null>(null);

export const [passwordRequired, setPasswordRequired] = createSignal(false);

export const [selectedAsset, setSelectedAsset] = createSignal<Asset | null>(null);
export const [selectedAssetIndex, setSelectedAssetIndex] = createSignal<number>(-1);

export const [isUploading, setIsUploading] = createSignal(false);

export const [isSelectionMode, setIsSelectionMode] = createSignal(false);
export const [selectedAssets, setSelectedAssets] = createSignal<Set<string>>(new Set());

export function assets(): Asset[] {
  const link = sharedLink();
  if (!link) return [];

  if (link.type === 'ALBUM' && link.album) {
    return link.album.assets || [];
  }

  return link.assets || [];
}

export function appendGalleryMonth(link: SharedLink, page: Asset[], known: Set<string>): SharedLink {
  if (!link.album || !link.remainingMonths?.length) return link;
  const list = link.album.assets;
  if (!known.size) {
    for (const asset of list) known.add(asset.id);
  }
  for (const asset of page) {
    if (known.has(asset.id)) continue;
    known.add(asset.id);
    list.push(asset);
  }
  if (link.remainingMonths.length === 1) known.clear();
  return { ...link, remainingMonths: link.remainingMonths.slice(1) };
}

export const albumName = createMemo(() => {
  const link = sharedLink();
  if (!link) return '';

  if (link.type === 'ALBUM' && link.album) {
    return link.album.albumName;
  }

  return 'Shared Album';
});

export const allowUpload = createMemo(() => {
  return sharedLink()?.allowUpload ?? false;
});

export const allowDownload = createMemo(() => {
  return sharedLink()?.allowDownload ?? false;
});

export const showMetadata = createMemo(() => {
  return sharedLink()?.showMetadata ?? false;
});

export const zoomQuality = createMemo<'preview' | 'fullsize'>(() => {
  return sharedLink()?.zoomQuality === 'fullsize' ? 'fullsize' : 'preview';
});

export const shareCapabilities = createMemo(() => {
  const count = assets().length;
  const link = sharedLink();
  const total = link?.remainingMonths?.length ? Math.max(count, link.album?.assetCount ?? count) : count;
  return {
    canDownload: allowDownload() && count > 0,
    canUpload: allowUpload(),
    canShowMetadata: showMetadata(),
    hasAssets: count > 0,
    assetCount: total,
  };
});

export const selectedCount = createMemo(() => {
  return selectedAssets().size;
});

export function selectAsset(asset: Asset, index: number) {
  batch(() => {
    setSelectedAsset(asset);
    setSelectedAssetIndex(index);
  });
}

export function closeViewer() {
  batch(() => {
    setSelectedAsset(null);
    setSelectedAssetIndex(-1);
  });
}

export function setLoadedSharedLink(link: SharedLink | null) {
  batch(() => {
    setSharedLink(link);
    closeViewer();
    setSelectedAssets(new Set<string>());
    setIsSelectionMode(false);
  });
}

export function mergeAssetDetails(detail: Asset) {
  const link = sharedLink();
  if (!link) return;

  const merge = (list: Asset[] | undefined): Asset[] =>
    (list ?? []).map((asset) =>
      asset.id === detail.id
        ? {
            ...asset,
            ...detail,
            localDateTime: asset.localDateTime,
            fileCreatedAt: asset.fileCreatedAt,
          }
        : asset
    );

  if (link.type === 'ALBUM' && link.album) {
    setSharedLink({ ...link, album: { ...link.album, assets: merge(link.album.assets) } });
  } else {
    setSharedLink({ ...link, assets: merge(link.assets) });
  }
}

export function toggleAssetSelection(assetId: string) {
  const current = selectedAssets();
  const newSet = new Set(current);

  if (newSet.has(assetId)) {
    newSet.delete(assetId);
  } else {
    newSet.add(assetId);
  }

  setSelectedAssets(newSet);

  if (newSet.size > 0 && !isSelectionMode()) {
    setIsSelectionMode(true);
  }
}

export function selectAllFromDate(date: string) {
  const assetList = assets();
  const current = selectedAssets();
  const newSet = new Set(current);

  const dateAssets = assetList.filter((asset) => getAssetDateKey(asset) === date);

  const allSelected = dateAssets.every(a => newSet.has(a.id));

  if (allSelected) {
    dateAssets.forEach(a => newSet.delete(a.id));
  } else {
    dateAssets.forEach(a => newSet.add(a.id));
  }

  setSelectedAssets(newSet);

  if (newSet.size > 0 && !isSelectionMode()) {
    setIsSelectionMode(true);
  }
}

export function selectAll() {
  const assetList = assets();
  const newSet = new Set(assetList.map(a => a.id));
  setSelectedAssets(newSet);
  setIsSelectionMode(true);
}

export function clearSelection() {
  setSelectedAssets(new Set<string>());
}

export function getSelectedAssets(): Asset[] {
  const selected = selectedAssets();
  return assets().filter(a => selected.has(a.id));
}

export function isAssetSelected(assetId: string): boolean {
  return selectedAssets().has(assetId);
}

export function isDateFullySelected(date: string): boolean {
  const assetList = assets();
  const selected = selectedAssets();

  const dateAssets = assetList.filter((asset) => getAssetDateKey(asset) === date);

  return dateAssets.length > 0 && dateAssets.every(a => selected.has(a.id));
}
