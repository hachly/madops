// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { SIGNED_OUT } from '@mados/shared';
import { expect, test, type Page } from '@playwright/test';

const STORAGE_KEY = 'madops.preferences';

async function open(page: Page, path: string, prefs: Record<string, string> = {}) {
  await page.addInitScript(
    ([key, value]) => window.localStorage.setItem(key, value),
    [STORAGE_KEY, JSON.stringify({ timeZone: 'Europe/London', ...prefs })] as const,
  );
  await page.goto(path);
  await page.getByTestId('module-home').or(page.getByTestId('module-contacts')).first().waitFor();
  await page.evaluate(() => document.fonts.ready);
}

test.describe('the app shell', () => {
  test.beforeEach(async ({ page, baseURL }) => {
    await page.route(new URL('/api/brands/theme/get', baseURL).href, (route) =>
      route.fulfill({
        status: 401,
        json: { error: { code: 'unauthenticated', message: SIGNED_OUT } },
      }),
    );
  });

  for (const theme of ['light', 'dark'] as const) {
    test(`looks right in the ${theme} theme`, async ({ page }) => {
      await open(page, '/s/preview/contacts', { theme });
      await expect(page.locator('html')).toHaveClass(new RegExp(`\\b${theme}\\b`));
      await expect(page).toHaveScreenshot(`shell-${theme}.png`, { fullPage: true });
    });
  }

  test('signed out, the root goes to sign-in, never to a placeholder shell', async ({ page }) => {
    await page.goto('/');
    await expect(page).toHaveURL(/\/sign-in$/);
    await expect(page.getByRole('heading', { level: 1, name: 'Sign in' })).toBeVisible();
  });

  test('lists modules only: a group of several opens in place, a group of one is its module, and Settings sits at the foot', async ({ page }) => {
    await open(page, '/s/preview/home');
    await expect(page).toHaveURL(/\/s\/preview\/home$/);
    const menu = page.getByRole('navigation', { name: 'Main menu' });
    await expect(menu.getByRole('link', { name: 'Settings' })).toBeVisible();
    await menu.locator('[data-menu-group="crm"] button[aria-expanded]').click();
    await menu.getByRole('link', { name: 'Opportunities' }).click();
    await expect(page.getByRole('heading', { level: 1, name: 'Opportunities' })).toBeVisible();
    await expect(menu.getByRole('link', { name: 'Opportunities' })).toHaveAttribute('aria-current', 'page');
    await expect(page).toHaveTitle('Opportunities · madOps');
    const automation = menu.locator('[data-menu-group="automation"]');
    await expect(automation.locator('button')).toHaveCount(0);
    await expect(automation.locator('a')).toHaveCount(1);
    await automation.locator('a[data-module="automation"]').click();
    await expect(page).toHaveURL(/\/s\/preview\/automation$/);
    await expect(automation.locator('a[data-module="automation"]')).toHaveAttribute('aria-current', 'page');
  });

  test('⌘K finds a module by another name people know it by', async ({ page }) => {
    await open(page, '/s/preview/home');
    await page.keyboard.press('ControlOrMeta+k');
    const search = page.getByRole('combobox', { name: 'Search modules and settings' });
    await search.fill('funnels');
    const options = page.getByRole('option');
    await expect(options.nth(0)).toHaveText(/^Funnels\s*Sites$/);
    await expect(options.nth(1)).toHaveText(/^Sites/);
    await search.press('Enter');
    await expect(page).toHaveURL(/\/s\/preview\/sites\?type=funnel$/);
    await expect(page.getByRole('heading', { level: 1, name: 'Sites' })).toBeVisible();
  });

  test('⌘J opens the assistant beside the screen, aware of what is open', async ({ page }) => {
    await open(page, '/s/preview/contacts');
    await page.keyboard.press('ControlOrMeta+j');
    const panel = page.getByTestId('assistant-panel');
    await expect(panel).toBeVisible();
    await expect(panel).toContainText('Looking at Contacts');
    await page.keyboard.press('ControlOrMeta+j');
    await expect(panel).toBeHidden();
  });

  test('keeps Needs attention and Notifications apart', async ({ page }) => {
    await open(page, '/s/preview/home');
    await expect(page.getByTestId('module-home').getByText(/nothing needs you/i)).toHaveCount(0);
    await page.getByTestId('needs-attention').click();
    await expect(page.getByRole('dialog', { name: 'Needs attention' }).getByText('Nothing needs you')).toBeVisible();
    await page.keyboard.press('Escape');
    await page.getByTestId('notifications').click();
    await expect(page.getByRole('dialog', { name: 'Notifications' })).toContainText("You're all caught up");
  });

  test('Arabic mirrors the whole layout and translates the menu', async ({ page }) => {
    await open(page, '/s/preview/home', { locale: 'ar' });
    await expect(page.locator('html')).toHaveAttribute('dir', 'rtl');
    await expect(page.locator('html')).toHaveAttribute('lang', 'ar');
    await expect(page.getByRole('navigation', { name: 'القائمة الرئيسية' })).toBeVisible();
    const sidebar = await page.locator('aside').first().boundingBox();
    expect(sidebar?.x ?? 0).toBeGreaterThan(600);
  });

  for (const [density, height] of [['compact', 28], ['comfortable', 32]] as const) {
    test(`uses the ${density} menu height on a desktop`, async ({ page }) => {
      await open(page, '/s/preview/home', { density });
      const menu = page.getByRole('navigation', { name: 'Main menu' });
      await expect(menu.getByRole('link', { name: 'Conversations' })).toHaveCSS('height', `${height}px`);
    });
  }

  test('meets the speed budgets: first load under 2 s, module switch under 300 ms', async ({ page }) => {
    const started = Date.now();
    await open(page, '/s/preview/home');
    expect(Date.now() - started).toBeLessThan(2000);
    await page.locator('[data-menu-group="crm"] button[aria-expanded]').click();
    const switchStarted = Date.now();
    await page.getByRole('link', { name: 'Contacts' }).click();
    await page.getByTestId('module-contacts').waitFor();
    expect(Date.now() - switchStarted).toBeLessThan(300);
  });
});
