import { expect, test } from '@playwright/test';
import { isIntegrationE2E, requireEnv, seed } from './helpers/env';

test.describe('OpenGraph & robots', () => {
  test.skip(!isIntegrationE2E(), 'Requires E2E_EXTERNAL_BASE_URL');

  test('public share shell exposes OpenGraph meta and a noindex header', async ({ request }) => {
    const key = requireEnv('DEFAULT_SHARE_KEY');
    const res = await request.get(`/share/${key}`);
    expect(res.status()).toBe(200);
    expect(res.headers()['x-robots-tag']).toContain('noindex');

    const body = await res.text();
    expect(body).toContain('property="og:title"');
    expect(body).toContain('property="og:image"');
    expect(body).toContain(`/share/${key}/raw`);
    expect(body).not.toContain('og-cover');
  });

  test('public share cover image is served from /raw', async ({ request }) => {
    const key = requireEnv('DEFAULT_SHARE_KEY');
    const res = await request.get(`/share/${key}/raw`);
    expect(res.status()).toBe(200);
    expect(res.headers()['content-type']).toContain('image/');
    const ttl = Number(process.env.IPP_OPTIONS_SHARE_MEDIA_CACHE_TTL ?? 0);
    expect(res.headers()['cache-control']).toBe(
      ttl > 0 ? `public, max-age=${ttl}` : 'no-store, no-cache, must-revalidate, private'
    );
  });

  test('removed /og-cover endpoint no longer serves an image', async ({ request }) => {
    const res = await request.get(`/share/${requireEnv('DEFAULT_SHARE_KEY')}/og-cover`);
    expect(res.headers()['content-type']).not.toContain('image/');
  });

  test('password-protected share leaks no OpenGraph data to bots', async ({ request }) => {
    const key = requireEnv('PASSWORD_PROTECTED_SHARE_KEY');

    const shell = await request.get(`/share/${key}`);
    expect(shell.status()).toBe(200);
    const body = await shell.text();
    expect(body).not.toContain('property="og:title"');
    expect(body).not.toContain(`/share/${key}/raw`);

    const cover = await request.get(`/share/${key}/raw`);
    expect(cover.status()).toBe(401);
    expect(cover.headers()['content-type'] ?? '').not.toContain('image/');
  });

  test('slug routes also carry the noindex header', async ({ request }) => {
    const slug = seed.shareSlug();
    test.skip(!slug, 'DEFAULT_SHARE_SLUG required');
    const res = await request.get(`/s/${slug}`);
    expect(res.headers()['x-robots-tag']).toContain('noindex');
  });
});
