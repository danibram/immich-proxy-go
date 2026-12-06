import { createContext, useContext } from 'solid-js';
import { captureEvent } from '~/analytics';
import { api } from '~/api/client';
import type { DownloadMedia } from '~/utils/bulkDownload';

export type DemoShare = Pick<
  typeof api,
  'getSharedLink' | 'validatePassword' | 'getAsset' | 'checkUploads' | 'uploadAsset' | 'getVideoUrl'
> & DownloadMedia & {
  albumName: () => string;
  getThumbnailUrl: (id: string) => string;
  loadSample: () => Promise<File>;
};

export const DemoShareContext = createContext<DemoShare>();

export function useDemoShare() {
  return useContext(DemoShareContext);
}

export function useShareCapture() {
  return useDemoShare() ? () => undefined : captureEvent;
}

export function useShareThumbnail() {
  const demo = useDemoShare();
  return (id: string, size: Parameters<typeof api.getThumbnailUrl>[1], retry = false) =>
    demo ? demo.getThumbnailUrl(id) : api.getThumbnailUrl(id, size) + (retry ? '&retry=1' : '');
}
