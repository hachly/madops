// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { useApi } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';

export async function checkoutLink(api: ReturnType<typeof useApi>, offerId: string, planId: string): Promise<string | null> {
  const offer = await api.call('memberships.offers.get', { id: offerId });
  const plan = offer.plans.find((p) => p.id === planId);
  if (!plan || plan.priceId === null) return null;
  const account = offer.paymentAccountId ?? (await api.call('payments.accounts.list', {})).accounts.find((a) => a.isDefault)?.id;
  for (let cursor: string | null | undefined; cursor !== null; ) {
    const page: ToolOutput<'payments.links.list'> = await api.call('payments.links.list', { active: true, limit: 200, ...(cursor ? { cursor } : {}) });
    const made = page.links.find(({ items: [item, ...more], paymentAccountId }) => item?.priceId === plan.priceId && item.quantity === 1 && item.adjustable === null && more.length === 0 && (account === undefined || paymentAccountId === account));
    if (made) return made.url;
    cursor = page.cursor;
  }
  const { data } = await api.change('payments.links.create', { name: `${offer.name}: ${plan.name}`, items: [{ priceId: plan.priceId, quantity: 1 }], ...(offer.paymentAccountId ? { paymentAccountId: offer.paymentAccountId } : {}) });
  api.cache.invalidate('payments.links.list', 'sites.link-targets.list');
  return data.url;
}
