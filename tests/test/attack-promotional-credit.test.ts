// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { boot, defaultTools, type Driver, type Harness, type Outcome } from '../src/index.ts';
import { ADDRESS, established, rest } from './attack-phone.ts';

let h: Harness;
beforeAll(async () => {
  h = await established(await boot({ tools: defaultTools }));
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const usd = (dollars: number) => ({ amountMicros: Math.round(dollars * 1_000_000), currency: 'USD' });
const said = (o: Outcome): string => (o.ok ? 'ok' : `${o.error.code}${(o.error.fields ?? []).length ? ` on ${(o.error.fields ?? []).map((f) => f.path).join(',')}` : ''}`);
const operator = () => h.staffOperator().driver('internal');
const juniper = () => h.world.account('Juniper').id;

async function juniperWallet(): Promise<{ balance: number; promo: number }> {
  const read = await rest(h, 'Owner of Juniper', null).call('wallet.get', {});
  if (!read.ok) throw new Error(`Juniper's Owner could not read the Wallet: ${JSON.stringify(read.error)}`);
  const data = (read.data as { account: { balance: { amountMicros: number }; promotional: { unspent: { amountMicros: number } } } | null }).account;
  if (!data) throw new Error("Juniper's Owner read no Account Wallet");
  return { balance: data.balance.amountMicros, promo: data.promotional.unspent.amountMicros };
}

async function grants(): Promise<number> {
  const { rows } = await h.pools.migrator.query<{ n: string }>("SELECT count(*)::text AS n FROM wallet.transfer WHERE account_id = $1 AND kind = 'promo-grant'", [juniper()]);
  return Number(rows[0]?.n ?? 0) / 2;
}

describe('promotional credit an Operator gives', () => {
  it("lists every Account with its default Brand's host for an Operator of our staff realm", async () => {
    const listed = await operator().call('accounts.list', {});
    expect(said(listed)).toBe('ok');
    const accounts = (listed.ok ? (listed.data as { accounts: { id: string; name: string; host: string | null; closedAt: string | null }[] }).accounts : []);
    const byName = new Map(accounts.map((a) => [a.name, a]));
    expect(byName.get('Harbor')?.id).toBe(h.world.account('Harbor').id);
    expect(byName.get('Juniper')?.id).toBe(juniper());
    expect(byName.get('Harbor')?.host, "Harbor's default Brand answers on a host").toBeTruthy();
  }, 120_000);

  it("regression: each Operator grants $100 once per operation id, the reason is kept and the Account spends the credit on a Sub-account's A2P brand fee", async () => {
    expect(await juniperWallet()).toEqual({ balance: 0, promo: 0 });
    const brand = { type: 'standard', legalName: 'Juniper Florals LLC', taxId: '12-3456789', entityType: 'llc', address: ADDRESS, contact: { name: 'Jo Park', email: 'jo@juniper.example', phone: '+12025550161' } };
    expect(said(await rest(h, 'Owner of Juniper', 'Juniper').call('a2p-brands.create', brand)), 'refused with an empty Wallet').not.toBe('ok');
    const operationId = randomUUID();
    const input = { accountId: juniper(), amount: usd(100), reason: 'Covers our own A2P registration' };
    const grant = (staff: Driver) => staff.call('wallet.promotional.grant', input, { operationId });
    const first = operator();
    const given = await grant(first);
    expect(said(given)).toBe('ok');
    expect(given.ok ? given.data : null).toEqual({ accountId: juniper(), granted: usd(100), promotional: { unspent: usd(100) } });
    expect(said(await grant(first)), 'the same operation again').toBe('ok');
    expect(await juniperWallet(), 'given once').toEqual({ balance: 100_000_000, promo: 100_000_000 });
    const { rows } = await h.pools.migrator.query<{ after: { accountId: string; amount: { amountMicros: number }; reason: string } }>(
      "SELECT l.after FROM activity_log_lines l WHERE l.record_kind = 'wallet-promo-grant' AND l.after->>'accountId' = $1",
      [juniper()],
    );
    expect(rows.map((r) => [r.after.amount.amountMicros, r.after.reason])).toEqual([[100_000_000, 'Covers our own A2P registration']]);
    const postings = await h.pools.migrator.query<{ reason: string | null }>("SELECT reason FROM wallet.transfer WHERE account_id = $1 AND kind = 'promo-grant'", [juniper()]);
    expect(postings.rows.map((r) => r.reason)).toEqual(['Covers our own A2P registration', 'Covers our own A2P registration']);
    expect(said(await rest(h, 'Owner of Juniper', 'Juniper').call('a2p-brands.create', brand)), 'paid from the promotional credit').toBe('ok');
    await h.fakes.carrier.decide('a2p-brand', 'approved', { subject: brand.legalName });
    await expect.poll(async () => (await juniperWallet()).promo, { timeout: 30_000, interval: 500 }).toBeLessThan(100_000_000);
    expect(await grants()).toBe(1);
    const second = operator();
    expect(said(await grant(second)), 'another Operator using the same operation id').toBe('ok');
    expect(said(await grant(second)), 'the second Operator retries').toBe('ok');
    expect(await grants(), 'one grant per Operator').toBe(2);
  }, 300_000);

  it('regression: nothing, part of a cent, more than $5,000, or no such Account gives nothing', async () => {
    const before = await grants();
    const cases: [Record<string, unknown>, string][] = [
      [{ accountId: juniper(), amount: usd(0), reason: 'Nothing' }, 'invalid_input on amount'],
      [{ accountId: juniper(), amount: { amountMicros: 1_005_000, currency: 'USD' }, reason: 'Part of a cent' }, 'invalid_input on amount'],
      [{ accountId: juniper(), amount: usd(5_000.01), reason: 'Too much' }, 'invalid_input on amount'],
      [{ accountId: randomUUID(), amount: usd(10), reason: 'No such Account' }, 'invalid_input on accountId'],
      [{ accountId: juniper(), amount: usd(10), reason: '   ' }, 'invalid_input on reason'],
    ];
    for (const [input, expected] of cases) expect(said(await operator().call('wallet.promotional.grant', input)), JSON.stringify(input)).toBe(expected);
    expect(await grants()).toBe(before);
  }, 120_000);

  it('neither tool answers a User, an assistant or an Operator outside our staff realm, and nothing is given', async () => {
    const before = await grants();
    const input = { accountId: juniper(), amount: usd(50), reason: 'Should not be given' };
    const refusals = {
      "Juniper's Owner": said(await rest(h, 'Owner of Juniper', null).call('wallet.promotional.grant', input)),
      "Harbor's Owner": said(await rest(h, 'Owner of Harbor', null).call('wallet.promotional.grant', input)),
      "Harbor's Owner, listing": said(await rest(h, 'Owner of Harbor', null).call('accounts.list', {})),
      "an Operator in Harbor, listing": said(await h.operator('Harbor').driver('internal').call('accounts.list', {})),
      "an Operator in Harbor, granting": said(await h.operator('Harbor').driver('internal').call('wallet.promotional.grant', input)),
    };
    expect(Object.values(refusals).every((r) => r !== 'ok'), JSON.stringify(refusals)).toBe(true);
    expect(await grants()).toBe(before);
  }, 120_000);
});
