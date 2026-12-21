// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import { expect, it } from 'vitest';
import { NEUTRAL_HOST } from '../src/index.ts';
import { ok, OWNER, withHarness } from './attack-billing.ts';

it('offers Cloud pairing from a pairing link as soon as the agency Owner signs, without reloading', async () => {
  await withHarness(async (h) => {
    const operator = h.staffOperator().driver('internal');
    const admin = ok<{ settings: object; plans: { id: string; name: string }[] }>(await operator.call('partners.admin', {}), 'settings');
    const standard = admin.plans.find((p) => p.name === 'Standard Affiliate');
    if (!standard) throw new Error('No standard partner plan');
    ok(await operator.call('partners.manage', {
      action: 'settings',
      data: { ...admin.settings, mode: 'local', siteUrl: 'https://product.example', signupUrl: 'https://' + NEUTRAL_HOST + '/sign-up', linkHost: NEUTRAL_HOST },
    }), 'configure links');
    ok(await operator.call('partners.manage', {
      action: 'invite',
      data: { accountId: h.world.account('Harbor').id, planId: standard.id, code: 'harbor', signature: 'Example Operator', body: 'Sample partner terms' },
    }), 'invite agency');

    const page = await (await h.browser()).page({ as: OWNER, subAccount: null });
    const code = 'https://self-hosted.example#' + newId();
    try {
      const portal = page.getByTestId('partner-program');
      const pairing = page.waitForResponse((r) => new URL(r.url()).pathname.endsWith('/accounts/partner-cloud/get'));
      await page.goto('/agency/partners?pair=' + encodeURIComponent(code));
      await portal.getByText('Example Operator').waitFor();
      expect((await pairing).ok()).toBe(true);
      expect(await portal.getByRole('tab', { name: 'Settings' }).count()).toBe(0);
      await portal.getByLabel('Type your full name to sign').fill('Example Owner');
      await portal.getByLabel('I have read').check();
      await portal.getByRole('button', { name: 'Accept and sign' }).click();
      const field = portal.getByLabel('Pairing code from the self-hosted agency');
      await field.waitFor();
      expect(await field.inputValue()).toBe(code);
      expect(await portal.getByRole('button', { name: 'Approve connection' }).isEnabled()).toBe(true);
    } finally {
      await page.context().close();
    }
  });
}, 180_000);
