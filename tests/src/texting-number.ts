// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type pg from 'pg';
import type { Harness } from './boot.ts';
import type { FakeProviders } from './fakes.ts';
import type { ObjectMakerContext } from './modules/define.ts';

const ADDRESS = { lines: ['1 Main Street'], city: 'Washington', region: 'DC', postalCode: '20001', country: 'US' };

const AREAS = ['801', '802', '803', '804', '805', '806', '808', '810'];
let next = 0;
function fresh(): string {
  const n = next++;
  return `+1${AREAS[Math.floor(n / 8500) % AREAS.length] ?? '801'}555${String(1000 + (n % 8500))}`;
}

function idOf(data: Record<string, unknown>): string {
  if (typeof data['id'] !== 'string') throw new Error(`expected an id, got ${JSON.stringify(data)}`);
  return data['id'];
}

const campaigns = new WeakMap<FakeProviders, Map<string, Promise<string>>>();

function campaignOf({ call, fakes, subAccountId }: Pick<ObjectMakerContext, 'call' | 'fakes' | 'subAccountId'>): Promise<string> {
  const known = campaigns.get(fakes) ?? new Map<string, Promise<string>>();
  campaigns.set(fakes, known);
  const place = subAccountId ?? 'account';
  let campaign = known.get(place);
  if (!campaign) {
    campaign = (async () => {
      const legalName = `Texting Maker ${next++} ${Date.now().toString(36)} LLC`;
      const brand = await call('a2p-brands.create', { type: 'standard', entityType: 'llc', legalName, taxId: '12-3456789', address: ADDRESS, contact: { name: 'Pat', email: 'pat@example.com', phone: '+12025550161' } });
      if (brand['status'] !== 'approved') await fakes.carrier.decide('a2p-brand', 'approved', { subject: legalName });
      const made = await call('a2p-campaigns.create', { brandId: idOf(brand), starter: 'appointment-reminders', privacyPolicyUrl: 'https://example.com/privacy', termsUrl: 'https://example.com/terms' });
      if (made['status'] !== 'approved') await fakes.carrier.decide('a2p-campaign', 'approved', { subject: idOf(brand) });
      return idOf(made);
    })();
    known.set(place, campaign);
  }
  return campaign;
}

export async function textingNumber(context: Pick<ObjectMakerContext, 'call' | 'fakes' | 'subAccountId'>, migrator: pg.Pool, name?: string): Promise<{ id: string; number: string }> {
  await migrator.query("UPDATE public.accounts SET created_at = now() - interval '31 days' WHERE created_at > now() - interval '31 days'");
  const number = fresh();
  const id = idOf(await context.call('phone-numbers.buy', { number, name: name ?? `Number ${number}`, emergencyAddress: ADDRESS }));
  await context.call('phone-numbers.link-campaign', { id, campaignId: await campaignOf(context) });
  return { id, number };
}

export async function acmeTexts(h: Harness): Promise<void> {
  const owner = h.as('Owner of Harbor', { subAccount: 'Acme' }).driver('rest');
  const call: ObjectMakerContext['call'] = async (tool, input) => {
    const made = await owner.call(tool, input);
    if (!made.ok) throw new Error(`${tool}: ${JSON.stringify(made.error)}`);
    return made.data as Record<string, unknown>;
  };
  await textingNumber({ call, fakes: h.fakes, subAccountId: null }, h.pools.migrator);
}
