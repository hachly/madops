// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Harness } from '../src/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import { ADDRESS, OWNER, bootPhone, ok, rest } from './attack-phone.ts';
import { displayPhone } from '@mados/shared/phone';

let h: Harness;
beforeAll(async () => {
  h = await bootPhone();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const SCREEN = () => `/s/${h.world.subAccount('Acme').id}/settings/phone-registration`;
interface Look {
  name: string;
  width: number;
  height: number;
  theme: 'light' | 'dark';
  phone: boolean;
}
const DESKTOP_LIGHT: Look = { name: '1440-light', width: 1440, height: 960, theme: 'light', phone: false };
const PHONE_DARK: Look = { name: '390-dark', width: 390, height: 844, theme: 'dark', phone: true };
const LOOKS: readonly Look[] = [DESKTOP_LIGHT, { name: '1440-dark', width: 1440, height: 960, theme: 'dark', phone: false }, { name: '390-light', width: 390, height: 844, theme: 'light', phone: true }, PHONE_DARK];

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
  const dir = join(logs, newest, 'a2p-brand');
  mkdirSync(dir, { recursive: true });
  return dir;
}

async function shot(page: BrowserPage, name: string, look: Look): Promise<void> {
  await sleep(300);
  await page.screenshot({ path: join(shotDir(), `${name}-${look.name}.png`), animations: 'disabled', caret: 'hide', fullPage: true }).catch(() => undefined);
}

async function opened(look: Look): Promise<BrowserPage> {
  const page = await (await h.browser()).page({ as: OWNER, subAccount: 'Acme', ...(look.phone ? { phone: { width: look.width, height: look.height } } : {}) });
  if (!look.phone) await page.setViewportSize({ width: look.width, height: look.height });
  await page.emulateMedia({ colorScheme: look.theme });
  await page.context().addInitScript({ content: `try { window.localStorage.setItem('madops.preferences', ${JSON.stringify(JSON.stringify({ theme: look.theme }))}); } catch {}` });
  await page.goto(SCREEN());
  await page.getByTestId('a2p').waitFor();
  return page;
}

const acme = () => rest(h, OWNER, 'Acme');

async function charges(brandId: string, count: number): Promise<string[]> {
  const read = async () =>
    ok<{ usage: { opId: string; item: string; charge: { amountMicros: number } | null }[] }>(await rest(h, OWNER, null).call('wallet.usage.list', { subAccountId: h.world.subAccount('Acme').id, limit: 200 }), 'usage')
      .usage.filter((u) => u.opId.includes(brandId) && (u.charge?.amountMicros ?? 0) > 0)
      .map((u) => u.item)
      .sort();
  for (let i = 0; i < 60 && (await read()).length < count; i++) await sleep(250);
  await sleep(750);
  return read();
}

describe('registering a brand', () => {
  it('offers the three kinds with low-volume standard chosen and suggested, each with its fee and limits, in every look', async () => {
    for (const look of LOOKS) {
      const page = await opened(look);
      try {
        await page.getByTestId('brand-add').click();
        const picked = page.getByTestId('brand-type-picked');
        await picked.waitFor();
        expect(await picked.getAttribute('data-type'), `${look.name}: the questions pick low-volume`).toBe('low-volume');
        expect((await picked.textContent()) ?? '').toContain('$4.50');
        await page.getByTestId('brand-type-choose').click();
        const low = page.getByTestId('brand-type-low-volume');
        await low.waitFor();
        expect(await low.getAttribute('data-state'), `${look.name}: low-volume is chosen`).toBe('checked');
        const lowText = (await low.textContent()) ?? '';
        expect(lowText).toContain('Low-volume standard');
        expect(lowText).toContain('Suggested');
        expect(lowText).toContain('$4.50');
        expect(lowText).toContain('6,000');
        expect((await page.getByTestId('brand-type-standard').textContent()) ?? '').toContain('$46.00');
        const sole = (await page.getByTestId('brand-type-sole-proprietor').textContent()) ?? '';
        expect(sole).toContain('no company or tax number');
        expect(sole, 'an owner with an EIN is told to take a standard kind').toContain('EIN');
        expect(await page.locator('#brand-tax').count(), 'a low-volume brand asks the tax id').toBe(1);
        await page.getByTestId('brand-type-sole-proprietor').click();
        expect(await page.locator('#brand-tax').count(), 'a sole proprietor gives none').toBe(0);
        await page.getByTestId('brand-type-low-volume').click();
        await shot(page, 'register', look);
        const wide = await page.evaluate('document.documentElement.scrollWidth > window.innerWidth + 1');
        expect(wide, `${look.name}: nothing scrolls sideways`).toBe(false);
      } finally {
        await page.close();
      }
    }
  }, 600_000);
});

describe("a low-volume brand's life on its panel", () => {
  it('is registered from the dialog and charged its fee; failed with feedback at its tax id, fixed and resubmitted at no charge; upgraded to standard for the vetting fee', async () => {
    const legalName = 'Bayside Dental Screen LLC';
    let page = await opened(DESKTOP_LIGHT);
    try {
      await page.getByTestId('brand-add').click();
      await page.locator('[data-testid="brand-type-picked"][data-type="low-volume"]').waitFor();
      await page.locator('#brand-legal').fill(legalName);
      await page.locator('#brand-tax').fill('12-3456789');
      expect(await page.getByTestId('brand-save').isDisabled(), 'the legal form and industry are asked').toBe(true);
      await page.getByTestId('brand-entity').click();
      await page.getByTestId('brand-entity-llc').click();
      await page.getByTestId('brand-industry').click();
      await page.getByTestId('brand-industry-healthcare').click();
      await page.locator('#brand-address-lines').fill('1 Main Street');
      await page.locator('#brand-address-city').fill('Washington');
      await page.locator('#brand-address-region').fill('DC');
      await page.locator('#brand-address-postal').fill('20001');
      await page.locator('#brand-site').fill('https://baysidedental.example');
      await page.locator('#brand-contact').fill('Pat Lee');
      await page.locator('#brand-email').fill('pat@baysidedental.example');
      await page.locator('#brand-phone').fill('+12025550161');
      await page.getByTestId('brand-save').click();
      const panel = page.getByTestId('a2p-brand').filter({ hasText: legalName });
      await panel.waitFor();
      expect(await panel.getByTestId('brand-type').textContent()).toBe('Low-volume standard');
      const filed = h.fakes.carrier.submissions.filter((s) => s.kind === 'a2p-brand' && s.subject === legalName);
      expect(filed.at(-1)?.details).toMatchObject({ type: 'low-volume', carrierGroup: 'standard', taxId: '12-3456789', entityType: 'llc', industry: 'healthcare' });
      const brands = ok<{ brands: { id: string; legalName: string }[] }>(await acme().call('a2p-brands.list', { limit: 100 }), 'listing');
      const id = brands.brands.find((b) => b.legalName === legalName)?.id ?? '';

      await h.fakes.carrier.decide('a2p-brand', 'rejected', { subject: legalName, brand: { status: 'failed', identity: 'unverified', registryId: 'BTCRSCREEN', feedback: ['TAX_ID'], errors: [{ errorCode: '30795', description: 'The tax id does not match the legal name.' }] } });
      expect(await charges(id, 1)).toEqual(['a2p.brand.low-volume']);
      for (const look of LOOKS) {
        await page.close();
        page = await opened(look);
        const failed = page.getByTestId('a2p-brand').filter({ hasText: legalName });
        await failed.getByTestId('brand-state-reason').waitFor();
        expect(await failed.getByTestId('brand-state-reason').textContent()).toContain('does not match the legal name');
        expect(await failed.getByTestId('brand-state-feedback').first().textContent()).toContain('Business registration or tax number');
        await shot(page, 'rejected', look);
        await failed.getByTestId('brand-resubmit').click();
        await page.getByTestId('brand-feedback-at').waitFor();
        expect(await page.getByTestId('brand-feedback-at').textContent()).toContain("tax authority's letter");
        expect(await page.locator('#brand-tax').inputValue(), 'the dialog holds the brand as filed').toBe('12-3456789');
        await shot(page, 'fix', look);
        if (look !== PHONE_DARK) await page.keyboard.press('Escape');
      }
      await page.locator('#brand-tax').fill('98-7654321');
      await page.getByTestId('brand-save').click();
      const pending = page.getByTestId('a2p-brand').filter({ hasText: legalName });
      await page.waitForFunction(`document.querySelector('[data-testid="a2p-brand"][data-status="pending"]') !== null`);
      expect(await pending.getAttribute('data-status')).toBe('pending');
      expect(h.fakes.carrier.submissions.filter((s) => s.subject === legalName).at(-1)?.details).toMatchObject({ taxId: '98-7654321', resubmits: filed.at(-1)?.ref });
      expect(await charges(id, 1), 'the resubmission costs nothing').toEqual(['a2p.brand.low-volume']);

      await h.fakes.carrier.decide('a2p-brand', 'approved', { subject: legalName, brand: { status: 'approved', identity: 'verified' } });
      for (const look of LOOKS) {
        await page.close();
        page = await opened(look);
        const approved = page.getByTestId('a2p-brand').filter({ hasText: legalName });
        await approved.getByTestId('brand-upgrade').click();
        const dialog = page.getByTestId('brand-upgrade-dialog');
        await dialog.waitFor();
        const said = (await dialog.textContent()) ?? '';
        expect(said).toContain('200,000');
        expect(said).toContain('use case');
        expect(said).toContain('campaigns stay as they are');
        expect(said).toContain('$41.50');
        await shot(page, 'upgrade', look);
        if (look !== PHONE_DARK) await page.keyboard.press('Escape');
      }
      await page.getByTestId('brand-upgrade-confirm').click();
      const upgrading = page.getByTestId('a2p-brand').filter({ hasText: legalName });
      await upgrading.getByTestId('brand-state-vetting').waitFor();
      expect(await upgrading.getByTestId('brand-state-vetting').textContent()).toContain('vets the brand');
      await shot(page, 'vetting', PHONE_DARK);
      expect(await charges(id, 2)).toEqual(['a2p.brand.low-volume', 'a2p.brand.vetting']);
    } finally {
      await page.close();
    }
  }, 900_000);

  it("a sole proprietor's confirmation is texted again from its panel", async () => {
    const legalName = 'Pat Lee Screen';
    const made = ok<{ id: string }>(await acme().call('a2p-brands.create', { type: 'sole-proprietor', legalName, address: ADDRESS, contact: { name: 'Pat Lee', email: 'pat@baysidedental.example', phone: '+12025550177' } }), 'registering a sole proprietor');
    for (const look of LOOKS) {
      const page = await opened(look);
      try {
        const panel = page.getByTestId('a2p-brand').filter({ hasText: legalName });
        await panel.getByTestId('brand-state-code').waitFor();
        expect(await panel.getByTestId('brand-state-code').textContent()).toContain(displayPhone('+12025550177'));
        expect(await panel.getByTestId('brand-state-sole').textContent()).toContain('cannot become a standard brand');
        await shot(page, 'sole-proprietor', look);
        if (look === DESKTOP_LIGHT) {
          await panel.getByTestId('brand-resend-code').click();
          await page.getByText('Texted again').waitFor();
        }
      } finally {
        await page.close();
      }
    }
    const read = ok<{ code: { resends: number } | null }>(await acme().call('a2p-brands.get', { id: made.id }), 'reading');
    expect(read.code?.resends).toBe(1);
  }, 600_000);
});
