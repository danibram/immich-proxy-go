import { isFeatureEnabled } from '~/analytics';
import { shareCapabilities } from '~/store/share';

export function canAddPhotos(demo = false) {
  return shareCapabilities().canUpload && (demo || isFeatureEnabled('upload-ui', true));
}

export function isUploadableMediaType(type: string) {
  return type.startsWith('image/') || type.startsWith('video/');
}
