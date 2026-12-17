import { render } from '@solidjs/testing-library';
import { afterEach, expect, it, vi } from 'vitest';
import { api } from '~/api/client';
import type { Asset } from '~/api/types';
import { assets, selectAsset, setLoadedSharedLink } from '~/store/share';
import { fixtureAsset, fixtureLink } from '~/test/shareFixtures';
import AssetViewer from './AssetViewer';

afterEach(() => {
  setLoadedSharedLink(null);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('shows a poster without requesting playback when the link blocks videos', () => {
  vi.stubGlobal('ResizeObserver', class {
    observe() {}
    disconnect() {}
  });
  const video = fixtureAsset({ id: 'clip', type: 'VIDEO', fileCreatedAt: '2025-01-01' });
  const url = vi.spyOn(api, 'getVideoUrl');
  setLoadedSharedLink(fixtureLink({
    id: 'gallery', key: 'gallery', type: 'INDIVIDUAL', assets: [video], allowPlayback: false,
  }));
  selectAsset(video, 0);
  const viewer = render(() => <AssetViewer />);
  expect(viewer.getByText('Video playback is disabled for this link.')).toBeInTheDocument();
  expect(viewer.container.querySelector('.vid-ctl img')).toHaveAttribute('src', api.getThumbnailUrl('clip', 'preview'));
  expect(viewer.queryByTestId('viewer-video')).toBeNull();
  expect(url).not.toHaveBeenCalled();
  viewer.unmount();
});

it('discards late photo details when another share contains the same photo', async () => {
  vi.stubGlobal('ResizeObserver', class implements ResizeObserver {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
  const photo = fixtureAsset({ id: 'one-photo', fileCreatedAt: '2025-01-01' });
  const link = fixtureLink({ id: 'first', key: 'first', type: 'INDIVIDUAL', assets: [photo], showMetadata: true });
  const pending = Promise.withResolvers<Asset>();
  const fetchDetails = vi.spyOn(api, 'getAsset').mockReturnValueOnce(pending.promise);
  setLoadedSharedLink(link);
  selectAsset(photo, 0);
  const viewer = render(() => <AssetViewer />);
  const signal = fetchDetails.mock.lastCall?.[1];
  expect(signal?.aborted).toBe(false);

  viewer.unmount();
  setLoadedSharedLink({ ...link, id: 'second', key: 'second', showMetadata: false });
  expect(signal?.aborted).toBe(true);
  pending.resolve({ ...photo, exifInfo: { model: 'first share only' } });
  await pending.promise;
  expect(assets()[0].exifInfo).toBeUndefined();
});
