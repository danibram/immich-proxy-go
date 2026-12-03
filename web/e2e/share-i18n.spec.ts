import { expect, test } from '@playwright/test';
import { isIntegrationE2E, requireEnv } from './helpers/env';
import { openShareByKey } from './helpers/share';

/**
 * i18n: the app auto-detects the browser locale (falling back to English),
 * and the homepage offers a manual language selector that persists.
 */
test.describe('Localization', () => {
  test.skip(!isIntegrationE2E(), 'Requires E2E_EXTERNAL_BASE_URL');

  test.describe('Spanish browser', () => {
    test.use({ locale: 'es-ES' });

    test('share UI is rendered in Spanish', async ({ page }) => {
      await openShareByKey(page, requireEnv('DEFAULT_SHARE_KEY'));
      await expect(page.locator('html')).toHaveAttribute('lang', 'es');
      // The item count in the top bar is always visible: "N elementos".
      await expect(page.getByTestId('album-meta')).toContainText('elemento');
    });
  });

  test.describe('English browser', () => {
    test.use({ locale: 'en-US' });

    test('share UI is rendered in English', async ({ page }) => {
      await openShareByKey(page, requireEnv('DEFAULT_SHARE_KEY'));
      await expect(page.locator('html')).toHaveAttribute('lang', 'en');
      await expect(page.getByTestId('album-meta')).toContainText('item');
    });
  });
});
