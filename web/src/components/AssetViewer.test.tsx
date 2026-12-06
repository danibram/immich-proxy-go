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
