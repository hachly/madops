// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Harness } from '../src/index.ts';
import { OWNER } from './attack-account.ts';

let h: Harness;
beforeAll(async () => { h = await boot({ template: await acceptanceTemplate() }); }, 120_000);
afterAll(async () => { await h?.close(); });

for (const scope of ['agency', 'business'] as const) {
  it('returns a ' + scope + ' user to the setup step they opened through its Set up link', async () => {
    const agency = scope === 'agency';
    const host = h.world.brand('Harbor Digital').host;
    const business = h.world.subAccount('Birch').id;
    const path = agency ? '/agency' : '/s/' + business;
    const step = agency ? 'Add your logo to your Brand' : 'Set up a calendar';
    const page = await (await h.browser()).page({
      as: OWNER, host, subAccount: agency ? null : 'Birch',
      ...(agency ? {} : { phone: { width: 390, height: 844 } }),
    });
    try {
      await page.goto('https://' + host + path);
      const card = page.getByTestId(agency ? 'agency-setup' : 'home-checklist');
      const row = card.getByRole('listitem').filter({ hasText: step });
      await row.waitFor({ timeout: 12_000 });
      expect(await page.getByRole('button', { name: 'Onboarding help' }).count()).toBe(0);
      const original = page.url();
      await row.getByRole('link', { name: 'Set up', exact: true }).click();
      await page.waitForURL(url => url.pathname === (agency ? '/agency/settings/brands' : path + '/calendars'));
      const target = page.url();
      if (!agency) {
        await page.getByRole('button', { name: 'New calendar', exact: true }).click();
        const create = page.getByTestId('create-calendar-dialog');
        await create.getByTestId('choice-personal').click();
        await create.getByTestId('create-calendar-next').click();
        await create.locator('#calendar-name').fill('Client onboarding consultation');
        await create.getByTestId('create-calendar-submit').click();
        await page.getByTestId('calendar-editor').waitFor();
      }
      const back = page.getByRole('button', { name: 'Back to setup', exact: true });
      await back.click({ timeout: 6000 });
      await page.waitForURL(original);
      await expect.poll(() => row.and(page.locator(':focus')).count()).toBe(1);
      if (!agency) await expect.poll(() => row.getAttribute('data-done')).toBe('true');
      await page.goto(target);
      await page.locator('main').waitFor();
      expect(await back.count()).toBe(0);
    } finally {
      await page.close();
    }
  }, 90_000);
}

it('keeps the agency’s payment setup step through the Brand selection screen', async () => {
  const browser = await h.browser();
  const host = h.world.brand('Harbor Digital').host;
  const page = await browser.page({ as: OWNER, host, subAccount: null });
  try {
    await page.goto('https://' + host + '/agency');
    const card = page.getByTestId('agency-setup');
    const original = page.url();
    const step = 'Connect a Payment account to sell Client plans';
    await card.getByRole('listitem').filter({ hasText: step }).getByRole('link', { name: 'Set up', exact: true }).click();
    await page.waitForURL(url => url.pathname === '/agency/settings/payment-accounts');
    await page.getByTestId('agency-settings-nav-brands').click();
    await page.waitForURL(url => url.pathname === '/agency/settings/brands');
    await page.getByRole('button', { name: 'Back to setup', exact: true }).click({ timeout: 7000 });
    await page.waitForURL(original);
    const row = card.getByRole('listitem').filter({ hasText: step });
    await expect.poll(() => row.and(page.locator(':focus')).count()).toBe(1);
    await page.goto('https://' + host + '/agency/settings/brands');
    await page.getByTestId('brand-create-open').waitFor();
    expect(await page.getByRole('button', { name: 'Back to setup', exact: true }).count()).toBe(0);
  } finally {
    await page.close();
  }
}, 60_000);

it('shows the business setup title beside its actions at phone width, with no done count', async () => {
  const browser = await h.browser();
  const page = await browser.page({ as: OWNER, subAccount: 'Birch', phone: { width: 390, height: 844 } });
  try {
    await page.goto(browser.path('Birch', 'home'));
    const card = page.getByTestId('home-checklist');
    await card.getByRole('button', { name: 'Set up with the assistant' }).waitFor();
    await card.getByRole('button', { name: 'Hide' }).waitFor();
    await card.getByText('Get set up', { exact: true }).waitFor();
    expect(await card.getByText(/^\d+ of \d+ done$/).count(), 'no done count beside the title').toBe(0);
    const ends = await page.evaluate<{ word: string; x: number; y: number; exposed: boolean }[]>(`(() => {
      const card = document.querySelector('[data-testid="home-checklist"]');
      const words = document.createTreeWalker(card, NodeFilter.SHOW_TEXT);
      while (words.nextNode()) {
        const text = words.currentNode;
        if (!/^\\s*Get set up\\s*$/.test(text.textContent)) continue;
        return [0, text.length - 1].map(i => {
          const range = document.createRange();
          range.setStart(text, i);
          range.setEnd(text, i + 1);
          const box = range.getBoundingClientRect();
          const x = box.x + box.width / 2, y = box.y + box.height / 2;
          return { word: text.textContent, x, y, exposed: text.parentElement.contains(document.elementFromPoint(x, y)) };
        });
      }
      return [];
    })()`);
    expect(ends.map(point => point.exposed), JSON.stringify(ends)).toEqual([true, true]);
  } finally {
    await page.context().close();
  }
}, 90_000);
