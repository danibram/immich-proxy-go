import type { Album, Asset, SharedLink } from '~/api/types';

export function fixtureAsset(fields: Pick<Asset, 'id' | 'fileCreatedAt'> & Partial<Asset>): Asset {
  return {
    type: 'IMAGE',
    deviceAssetId: '',
    deviceId: '',
    ownerId: '',
    originalFileName: '',
    originalPath: '',
    thumbhash: '',
    localDateTime: '',
    fileModifiedAt: fields.fileCreatedAt,
    updatedAt: fields.fileCreatedAt,
    isFavorite: false,
    isArchived: false,
    isTrashed: false,
    isOffline: false,
    duration: '',
    checksum: '',
    hasMetadata: false,
    ...fields,
  };
}

export function fixtureAlbum(fields: Pick<Album, 'id' | 'albumName' | 'assets'> & Partial<Album>): Album {
  return {
    description: '',
    createdAt: '',
    updatedAt: '',
    albumThumbnailAssetId: '',
    shared: true,
    hasSharedLink: true,
    startDate: null,
    endDate: null,
    assetCount: fields.assets.length,
    owner: null,
    ownerId: '',
    albumUsers: [],
    isActivityEnabled: false,
    order: '',
    lastModifiedAssetTimestamp: null,
    ...fields,
  };
}

export function fixtureLink(fields: Pick<SharedLink, 'id' | 'key' | 'type'> & Partial<SharedLink>): SharedLink {
  return {
    userId: '',
    createdAt: '',
    expiresAt: null,
    allowUpload: false,
    allowDownload: false,
    showMetadata: false,
    description: '',
    album: null,
    assets: [],
    ...fields,
  };
}
