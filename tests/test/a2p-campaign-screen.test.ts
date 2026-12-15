// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { Page } from '@playwright/test';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Harness } from '../src/index.ts';
import { ADDRESS, OWNER, bootPhone, buy, ok, rest } from './attack-phone.ts';

const WAIT = 30_000;
const SCREEN = 'settings/phone-registration';
const PHONE = { width: 390, height: 844 };

let h: Harness;
beforeAll(async () => {
  h = await bootPhone();
  ok(
    await h.staffOperator().driver('internal').call('wallet.promotional.grant', { accountId: h.world.account('Harbor').id, amount: { amountMicros: 1_000_000_000, currency: 'USD' }, reason: 'A2P campaign screen checks' }),
    "giving Harbor's Wallet credit",
  );
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

function shotDir(): string {
  const logs = fileURLToPath(new URL('../../.check/logs/', import.meta.url));
  let newest = '';
  let at = 0;
  try {
    for (const name of readdirSync(logs)) {
      const s = statSync(join(logs, name));
      if (s.isDirectory() && s.mtimeMs > at) {
        at = s.mtimeMs;
        newest = name;
      }
    }
  } catch {
  }
  const dir = join(logs, newest, 'a2p-campaign-screen');
  mkdirSync(dir, { recursive: true });
  return dir;
}

const shot = (page: Page, name: string) => page.screenshot({ path: join(shotDir(), `${name}.png`), fullPage: true }).catch(() => undefined);

async function registration(options: { phone?: boolean; theme?: 'light' | 'dark' } = {}): Promise<Page> {
  const browser = await h.browser();
  const page = await browser.page({ as: OWNER, subAccount: 'Acme', ...(options.phone ? { phone: PHONE } : {}) });
  if (!options.phone) await page.setViewportSize({ width: 1440, height: 900 });
  const theme = options.theme ?? 'light';
  await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)} }))` });
  await page.goto(browser.path('Acme', SCREEN));
  await page.waitForFunction(`document.documentElement.classList.contains(${JSON.stringify(theme)})`, undefined, { timeout: WAIT });
  await page.getByTestId('a2p').waitFor({ state: 'visible', timeout: WAIT });
  return page;
}

let brands = 0;
async function approvedBrand(): Promise<{ id: string; legalName: string }> {
  const legalName = `Bayside Dental Screen ${++brands} LLC`;
  const made = ok<{ id: string }>(
    await rest(h, OWNER, 'Acme').call('a2p-brands.create', { type: 'standard', entityType: 'llc', legalName, taxId: '12-3456789', address: ADDRESS, website: 'https://baysidedental.example', contact: { name: 'Pat Doe', email: 'pat@baysidedental.example', phone: '+12025550161' } }),
    `registering ${legalName}`,
  );
  await h.fakes.carrier.decide('a2p-brand', 'approved', { subject: legalName });
  return { id: made.id, legalName };
}

const brandBox = (page: Page, legalName: string) => page.getByTestId('a2p-brand').filter({ hasText: legalName });

const filed = () => h.fakes.carrier.submissions.filter((s) => s.kind === 'a2p-campaign');

describe("Texting registration's campaigns", () => {
  it('registers a campaign of a use case the brand may register once its policy links are given, corrects and resubmits it when the carriers fail it, shows its limits and takes a number once approved, and deletes it once confirmed', async () => {
    const brand = await approvedBrand();
    h.fakes.carrier.useCasesFor(brand.legalName, ['appointment-reminders', 'notifications', 'customer-care', 'marketing', 'mixed', 'emergency'].map((useCase) => ({ useCase, postApproval: useCase === 'emergency' })));
    const number = await buy(h);
    const page = await registration();
    try {
      const box = brandBox(page, brand.legalName);
      await box.getByTestId('campaign-add').click();
      const dialog = page.getByTestId('campaign-dialog');
      await dialog.waitFor({ state: 'visible', timeout: WAIT });
      await page.locator('#campaign-use').click();
      await page.getByRole('option', { name: /Emergency services/ }).click();
      await dialog.getByText('review this use case again after vetting', { exact: false }).waitFor({ timeout: WAIT });
      expect(await dialog.getByTestId('campaign-use-case').textContent()).toMatch(/about \$15\.00, their current fee.*about \$5\.00 a month, their current fee/);
      await dialog.getByTestId('campaign-not-offered').locator('summary').click();
      expect(await dialog.getByTestId('campaign-not-offered').textContent()).toContain('Low-volume mixed: The carriers do not let this brand register it.');
      await page.locator('#campaign-use').click();
      await page.getByRole('option', { name: 'Appointment reminders' }).click();
      expect(await dialog.getByTestId('campaign-use-case').textContent()).toMatch(/about \$15\.00.*about \$10\.00 a month/);
      expect(await page.getByTestId('campaign-save').isDisabled(), 'nothing is filed without the policy links').toBe(true);
      await page.locator('#campaign-privacy').fill('https://baysidedental.example/privacy');
      await page.locator('#campaign-terms').fill('https://baysidedental.example/terms');
      await shot(page, 'dialog-desktop-light');
      const before = filed().length;
      await page.getByTestId('campaign-save').click();
      await box.getByTestId('a2p-campaign').first().waitFor({ timeout: WAIT });
      expect(filed().length).toBe(before + 1);
      expect(filed().at(-1)?.details).toMatchObject({ useCase: 'appointment-reminders', privacyPolicyUrl: 'https://baysidedental.example/privacy', termsUrl: 'https://baysidedental.example/terms' });
      expect(await box.getByTestId('campaign-fees').textContent()).toContain("about $10.00 a month once approved (the carriers' current fees)");

      await h.fakes.carrier.decide('a2p-campaign', 'rejected', {
        subject: brand.id,
        reason: 'How people opt in does not say they agree to texts.',
        problems: [
          { errorCode: '30897', description: 'How people opt in does not say they agree to texts.', fields: ['optIn'] },
          { errorCode: '30898', description: 'It has no opt-out language.', fields: ['samples.1'] },
        ],
      });
      await page.reload();
      const failed = box.getByTestId('a2p-campaign').first();
      await failed.getByTestId('campaign-problems').waitFor({ timeout: WAIT });
      expect(await failed.getByTestId('campaign-problems').textContent()).toContain('How people opt in: How people opt in does not say they agree to texts.');
      expect(await failed.getByTestId('campaign-problems').textContent()).toContain('Sample message 2: It has no opt-out language.');
      await shot(page, 'failed-desktop-light');
      const rejectedRef = filed().at(-1)?.ref;
      await failed.getByTestId('campaign-correct').click();
      await dialog.waitFor({ state: 'visible', timeout: WAIT });
      await page.locator('#campaign-optin').fill('Customers tick an unticked box when they book, agreeing to receive appointment texts from us.');
      await page.getByTestId('campaign-save').click();
      await dialog.waitFor({ state: 'hidden', timeout: WAIT });
      expect(filed().at(-1)?.details['replaces']).toBe(rejectedRef);
      await box.locator('[data-testid="a2p-campaign"][data-status="pending"]').waitFor({ timeout: WAIT });

      await h.fakes.carrier.decide('a2p-campaign', 'approved', {
        subject: brand.id,
        limits: [
          { carrier: 'AT&T', perSecond: 4, perMinute: null, perDay: null, tier: 'T', shared: false },
          { carrier: 'T-Mobile', perSecond: null, perMinute: null, perDay: 2000, tier: 'LOW', shared: true },
        ],
      });
      await page.reload();
      const approved = box.getByTestId('a2p-campaign').first();
      await approved.getByTestId('campaign-limits').waitFor({ timeout: WAIT });
      const limits = await approved.getByTestId('campaign-limits').textContent();
      expect(limits).toContain('AT&T: up to 4 texts a second');
      expect(limits).toContain('T-Mobile: up to 2,000 texts a day across all your campaigns');
      await approved.getByRole('button', { name: `Add ${number.number} to this campaign` }).click();
      await approved.getByText('1 number', { exact: true }).waitFor({ timeout: WAIT });
      for (const theme of ['light', 'dark'] as const) {
        for (const phone of [false, true]) {
          const view = await registration({ phone, theme });
          try {
            await brandBox(view, brand.legalName).getByTestId('campaign-limits').waitFor({ timeout: WAIT });
            await shot(view, `approved-${phone ? 'phone' : 'desktop'}-${theme}`);
          } finally {
            await view.close();
          }
        }
      }

      const ref = filed().at(-1)?.ref ?? '';
      await approved.getByTestId('campaign-delete').click();
      const confirm = page.getByTestId('campaign-delete-dialog');
      await confirm.waitFor({ state: 'visible', timeout: WAIT });
      const said = await confirm.textContent();
      expect(said).toContain("its monthly fee (about $10.00, the carriers' current fee) stops");
      expect(said).toContain('its number leaves it');
      expect(said).toContain("can't be undone");
      await shot(page, 'delete-desktop-light');
      expect(h.fakes.carrier.withdrawn, 'nothing withdrawn before it is confirmed').not.toContain(ref);
      await page.getByTestId('campaign-delete-confirm').click();
      await confirm.waitFor({ state: 'hidden', timeout: WAIT });
      await expect.poll(async () => box.getByTestId('a2p-campaign').count(), { timeout: WAIT }).toBe(0);
      expect(h.fakes.carrier.withdrawn).toContain(ref);
    } finally {
      await page.close();
    }
  }, 600_000);

  it('the campaign dialog and the deletion’s confirmation read at a phone’s width and in the dark theme, and Escape leaves both as they were', async () => {
    const brand = await approvedBrand();
    ok(
      await rest(h, OWNER, 'Acme').call('a2p-campaigns.create', { brandId: brand.id, starter: 'appointment-reminders', privacyPolicyUrl: 'https://baysidedental.example/privacy', termsUrl: 'https://baysidedental.example/terms' }),
      'a campaign',
    );
    await h.fakes.carrier.decide('a2p-campaign', 'approved', { subject: brand.id });
    for (const theme of ['light', 'dark'] as const) {
      for (const phone of [false, true]) {
        const page = await registration({ phone, theme });
        try {
          const box = brandBox(page, brand.legalName);
          await box.getByTestId('campaign-add').click();
          await page.getByTestId('campaign-dialog').waitFor({ state: 'visible', timeout: WAIT });
          expect(await page.locator('#campaign-privacy').inputValue()).toBe('https://baysidedental.example/privacy');
          await page.locator('#campaign-use').click();
          await page.getByRole('option', { name: 'Customer care' }).click();
          await shot(page, `dialog-${phone ? 'phone' : 'desktop'}-${theme}`);
          await page.keyboard.press('Escape');
          await page.getByTestId('campaign-dialog').waitFor({ state: 'hidden', timeout: WAIT });
          await box.getByTestId('campaign-delete').click();
          await page.getByTestId('campaign-delete-dialog').waitFor({ state: 'visible', timeout: WAIT });
          await shot(page, `delete-${phone ? 'phone' : 'desktop'}-${theme}`);
          await page.keyboard.press('Escape');
          await page.getByTestId('campaign-delete-dialog').waitFor({ state: 'hidden', timeout: WAIT });
          expect(await box.getByTestId('a2p-campaign').count(), 'kept').toBe(1);
        } finally {
          await page.close();
        }
      }
    }
  }, 600_000);

  it('a suspended campaign says so, with the carriers’ reason, and offers no deletion', async () => {
    const brand = await approvedBrand();
    ok(
      await rest(h, OWNER, 'Acme').call('a2p-campaigns.create', { brandId: brand.id, starter: 'customer-care', privacyPolicyUrl: 'https://baysidedental.example/privacy', termsUrl: 'https://baysidedental.example/terms' }),
      'a campaign',
    );
    await h.fakes.carrier.decide('a2p-campaign', 'approved', { subject: brand.id });
    await h.fakes.carrier.decide('a2p-campaign', 'suspended', { subject: brand.id, reason: 'Texts were sent to people who had not agreed to them.' });
    for (const theme of ['light', 'dark'] as const) {
      for (const phone of [false, true]) {
        const page = await registration({ phone, theme });
        try {
          const row = brandBox(page, brand.legalName).locator('[data-testid="a2p-campaign"][data-status="suspended"]');
          await row.waitFor({ timeout: WAIT });
          expect(await row.textContent()).toContain('Texts were sent to people who had not agreed to them.');
          expect(await row.getByTestId('campaign-delete').count()).toBe(0);
          await shot(page, `suspended-${phone ? 'phone' : 'desktop'}-${theme}`);
        } finally {
          await page.close();
        }
      }
    }
  }, 600_000);
});
