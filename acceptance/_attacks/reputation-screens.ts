// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import { boot } from '../../tests/src/boot.ts';
import type { Outcome } from '../../tests/src/drivers.ts';
import { done } from '../reputation/helpers.ts';
import { LinkSettingsGet, LinkSettingsSet } from '../reputation/support-b.ts';

const checks: AttackChecks = {
  async 'with no review site the tools say none can be connected and a custom link still shows'({ expect }) {
    const h = await boot({ engine: true, reviewSites: 'none' });
    try {
      const said = (o: Outcome) => (o.ok ? 'ok' : `${o.error.code}: ${o.error.message} ${(o.error.fields ?? []).map((f) => `${f.path}: ${f.message}`).join(' ')}`);
      const tools: Record<string, { sites: string; link: string; connect: string }> = {};
      for (const surface of ['rest', 'cli'] as const) {
        const d = h.as('Cedar Admin', { subAccount: 'Cedar' }).driver(surface);
        const sites = await d.call('review-sources.sites', {});
        tools[surface] = {
          sites: sites.ok ? JSON.stringify((sites.data as { sites: unknown[] }).sites) : said(sites),
          link: said(await d.call('review-sources.connect', { site: 'fake-reviews' })),
          connect: said(await d.call('review-sources.connect', { site: 'fake-reviews', code: 'review-code' })),
        };
      }
      const custom = 'https://town-guide.example/cedar-street-dental/review';
      const admin = h.as('Cedar Admin', { subAccount: 'Cedar' }).driver('rest');
      await done(expect, admin, LinkSettingsSet, { customLink: custom }, 'setting a custom link');
      const readBack = (await done(expect, admin, LinkSettingsGet, {}, 'reading the review link choices')).customLink;
      const browser = await h.browser();
      const page = await browser.page({ as: 'Cedar Admin', subAccount: 'Cedar' });
      await page.goto(`${browser.path('Cedar', 'reputation/settings')}?section=integrations`);
      const card = page.getByTestId('integration-custom-link');
      const shown = await card.first().waitFor({ state: 'visible', timeout: 20_000 }).then(() => true, () => false);
      if (shown) await card.first().getByText(custom).waitFor({ timeout: 20_000 }).catch(() => undefined);
      const words = shown ? ((await card.first().innerText().catch(() => '')) ?? '').replace(/\s+/g, ' ').trim() : ((await page.locator('body').innerText().catch(() => '')) ?? '').replace(/\s+/g, ' ').slice(0, 600);
      let landed = '';
      if (shown) {
        await page.getByTestId('integration-custom-link-open').first().click();
        landed = await page.waitForURL((u) => new URL(u.toString()).searchParams.get('section') === 'review-link', { timeout: 10_000 }).then(() => 'review-link', () => page.url());
      }
      return { tools, custom, readBack, card: { shown, words }, landed };
    } finally {
      await h.close();
    }
  },
};

export default checks;
