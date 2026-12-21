// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Harness } from '../src/index.ts';
import { OWNER, bootPhone } from './attack-phone.ts';

let h: Harness;
beforeAll(async () => {
  h = await bootPhone();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const SCREEN = () => `/s/${h.world.subAccount('Acme').id}/settings/phone-registration`;

describe('Texting registration', () => {
  it('regression: a campaign added on the screen by choosing its use case is filed with the starter wording, rather than refused for the replies the dialog had no field for', async () => {
    const page = await (await h.browser()).page({ as: OWNER, subAccount: 'Acme' });
    try {
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.goto(SCREEN());
      await page.getByTestId('brand-add').click();
      await page.locator('#brand-legal').fill('Bayside Dental UK Ltd');
      expect(await page.getByText('Business registration or tax number (EIN in the US)').count(), 'the tax id is asked for any country').toBe(1);
      await page.locator('#brand-tax').fill('15234648');
      await page.getByTestId('brand-entity').click();
      await page.getByTestId('brand-entity-corporation').click();
      await page.getByTestId('brand-industry').click();
      await page.getByTestId('brand-industry-healthcare').click();
      await page.locator('#brand-address-lines').fill('124 City Road');
      await page.locator('#brand-address-city').fill('London');
      await page.locator('#brand-address-postal').fill('EC1V 2NX');
      await page.locator('#brand-address-country').click();
      await page.keyboard.type('United Kingdom');
      await page.getByRole('option', { name: /United Kingdom/ }).first().click();
      expect(await page.locator('#brand-address-country').textContent(), 'the picker shows the name').toContain('United Kingdom');
      await page.locator('#brand-site').fill('https://baysidedental.example');
      await page.locator('#brand-contact').fill('Pat Doe');
      await page.locator('#brand-email').fill('pat@baysidedental.example');
      await page.locator('#brand-phone').fill('+447700900123');
      const brands = h.fakes.carrier.submissions.filter((s) => s.kind === 'a2p-brand').length;
      await page.getByTestId('brand-save').click();
      await page.getByTestId('a2p-brand').first().waitFor();
      expect(h.fakes.carrier.submissions.filter((s) => s.kind === 'a2p-brand').length).toBe(brands + 1);
      expect(h.fakes.carrier.submissions.filter((s) => s.kind === 'a2p-brand').at(-1)?.details['address'], 'filed with the address in GB').toMatchObject({ city: 'London', postalCode: 'EC1V 2NX', country: 'GB' });
      await h.fakes.carrier.decide('a2p-brand', 'approved', { subject: 'Bayside Dental UK Ltd' });
      await page.reload();
      await page.getByTestId('campaign-add').first().click();
      expect(await page.getByTestId('campaign-save').isDisabled(), 'Submit waits for a use case').toBe(true);
      await page.locator('#campaign-use').click();
      await page.getByRole('option', { name: 'Appointment reminders' }).click();
      await page.getByText('Wording for this use case is filled in below').waitFor();
      expect(await page.getByTestId('campaign-save').isDisabled(), 'Submit waits for the policy links').toBe(true);
      await page.locator('#campaign-privacy').fill('https://baysidedental.example/privacy');
      await page.locator('#campaign-terms').fill('https://baysidedental.example/terms');
      const campaigns = h.fakes.carrier.submissions.filter((s) => s.kind === 'a2p-campaign').length;
      await page.getByTestId('campaign-save').click();
      await page.getByTestId('a2p-campaign').first().waitFor();
      const filed = h.fakes.carrier.submissions.filter((s) => s.kind === 'a2p-campaign');
      expect(filed.length).toBe(campaigns + 1);
      const details = filed.at(-1)?.details ?? {};
      expect((details['samples'] as string[]).length).toBeGreaterThanOrEqual(2);
      expect(details['useCase']).toBe('appointment-reminders');
      expect(String(details['optOutReply']).length).toBeGreaterThanOrEqual(20);
      expect(String(details['helpReply']).length).toBeGreaterThanOrEqual(20);
      expect(await page.getByTestId('a2p-campaign').first().getByText('Appointment reminders').count()).toBe(1);
    } finally {
      await page.close();
    }
  }, 300_000);

  it('regression: a US brand without its state is refused in the dialog naming the state, and nothing is filed', async () => {
    const page = await (await h.browser()).page({ as: OWNER, subAccount: 'Acme' });
    try {
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.goto(SCREEN());
      await page.getByTestId('brand-add').click();
      await page.locator('#brand-legal').fill('Bayside Dental Stateless LLC');
      await page.locator('#brand-tax').fill('12-3456789');
      await page.getByTestId('brand-entity').click();
      await page.getByTestId('brand-entity-llc').click();
      await page.getByTestId('brand-industry').click();
      await page.getByTestId('brand-industry-healthcare').click();
      await page.locator('#brand-address-lines').fill('1 Main Street');
      await page.locator('#brand-address-city').fill('Washington');
      await page.locator('#brand-address-postal').fill('20001');
      await page.locator('#brand-contact').fill('Pat Doe');
      await page.locator('#brand-email').fill('pat@baysidedental.example');
      await page.locator('#brand-phone').fill('+12025550161');
      const brands = h.fakes.carrier.submissions.filter((s) => s.kind === 'a2p-brand').length;
      await page.getByTestId('brand-save').click();
      await page.getByText('A US address needs its state').waitFor();
      expect(h.fakes.carrier.submissions.filter((s) => s.kind === 'a2p-brand').length).toBe(brands);
    } finally {
      await page.close();
    }
  }, 300_000);
});
