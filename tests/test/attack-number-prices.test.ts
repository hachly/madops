// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { readPriceBook } from '../src/modules/wallet.ts';
import { existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { join } from 'node:path';
import * as phone from '@mados/phone';
import { Wallet, defaultConfig, type PriceLine } from '@mados/wallet';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Harness, Outcome } from '../src/index.ts';
import { ADDRESS, OWNER, bootPhone, ok, rest } from './attack-phone.ts';
import { poll } from './attack-mail-sync.ts';

const ROOT = fileURLToPath(new URL('../../', import.meta.url));

const TYPES = ['local', 'mobile', 'toll-free'] as const;

const GB_MOBILE_CARRIER_COST_MICROS = 2_400_000n;

const books: [string, Record<string, PriceLine>][] = [['PROVIDER_COSTS', readPriceBook()]];
const prices = join(ROOT, 'infra/pricing/price-list.json');
if (existsSync(prices)) books.push(["our cloud's price list", readPriceBook(prices)]);

describe('number prices', () => {
  it("holds: neither price book writes a country's number line by hand, and every type's own line is at or above its own cost", async () => {
    const { HARNESS_PRICES } = await import('../src/modules/wallet.ts');
    for (const [name, items] of [...books, ['HARNESS_PRICES', HARNESS_PRICES] as const]) {
      expect(Object.keys(items).filter((item) => /^number\.(local|mobile|toll-free)\.month\.[a-z]{2}$/.test(item)), `${name} has no country line`).toEqual([]);
      for (const type of TYPES) {
        const line = items[`number.${type}.month`];
        expect(line, `${name} has number.${type}.month`).toBeDefined();
        expect((line?.price ?? 0n) >= (line?.cost ?? 1n), `${name} number.${type}.month: price ${line?.price} is below its cost ${line?.cost}`).toBe(true);
      }
    }
  });

  it("regression: a GB mobile number's month is its own line (number.mobile.month.gb) once the Wallet prices it, its type's line only before", () => {
    expect([phone.monthItem('mobile', 'GB', (item) => item === 'number.mobile.month.gb'), phone.monthItem('mobile', 'GB', () => false), phone.monthItem('local', 'US', () => true)]).toEqual([
      'number.mobile.month.gb',
      'number.mobile.month',
      'number.local.month',
    ]);
  });
});

describe('number prices through the tools', () => {
  let h: Harness;
  const PDF = Buffer.from('%PDF-1.4\n1 0 obj<<>>endobj\ntrailer<<>>\n%%EOF\n').toString('base64');
  const UK_ADDRESS = { lines: ['10 Fleet Street'], city: 'London', region: null, postalCode: 'EC4Y 1AA', country: 'GB' };

  beforeAll(async () => {
    h = await bootPhone();
  }, 10 * 60_000);
  afterAll(async () => {
    await h?.close();
  });

  const owner = () => rest(h, OWNER, 'Acme');
  const fieldsOf = (outcome: Outcome) => (outcome.ok ? 'ok' : `${outcome.error.code} ${(outcome.error.fields ?? []).map((f) => f.path).join(',')}`);
  interface Offer {
    number: string;
    country: string;
    type: string;
    monthlyPrice: { amountMicros: number; currency: string };
  }
  const search = (input: Record<string, unknown>) => owner().call('phone-numbers.search', input);

  async function holds(): Promise<{ item: string; state: string }[]> {
    const { rows } = await h.pools.migrator.query<{ item: string; state: string }>('SELECT item, state FROM wallet.reservation WHERE sub_account_id = $1 ORDER BY created_at, id', [h.world.subAccount('Acme').id]);
    return rows;
  }
  const held = async () => (await holds()).map((r) => r.item);
  async function charged(): Promise<{ id: string; item: string; amount: number | null }[]> {
    const { usage } = ok<{ usage: { id: string; item: string; charge: { amountMicros: number } | null }[] }>(
      await rest(h, OWNER, null).call('wallet.usage.list', { subAccountId: h.world.subAccount('Acme').id, limit: 200 }),
      "reading Acme's usage",
    );
    return usage.filter((u) => u.item.startsWith('number.')).map((u) => ({ id: u.id, item: u.item, amount: u.charge?.amountMicros ?? null }));
  }
  async function bought(input: Record<string, unknown>): Promise<{ held: string[]; charged: { item: string; amount: number | null }[] }> {
    const [heldBefore, chargedBefore] = [(await held()).length, new Set((await charged()).map((c) => c.id))];
    ok(await owner().call('phone-numbers.buy', input), `buying ${String(input['number'])}`);
    const added = await poll(async () => {
      const now = (await charged()).filter((c) => !chargedBefore.has(c.id));
      return now.length > 0 ? now : null;
    }, `the charge for ${String(input['number'])}`);
    return { held: (await held()).slice(heldBefore), charged: added.map(({ item, amount }) => ({ item, amount })) };
  }

  it('holds: a GB mobile is offered at 2,500,000 a month, and bought it is held and charged as number.mobile.month.gb at that', async () => {
    const number = '+447700900123';
    await new Wallet(h.pools.migrator, defaultConfig(() => h.clock.now())).publishPrices(2, new Date('2000-01-02T00:00:00Z'), { 'number.mobile.month.gb': { price: 2_500_000n, cost: GB_MOBILE_CARRIER_COST_MICROS, provider: 'carrier' } });
    await new Promise((resolve) => setTimeout(resolve, 2_000));
    h.fakes.carrier.offer([{ number, country: 'GB', type: 'mobile', abilities: ['sms', 'voice'] }]);
    const found = ok<{ numbers: Offer[] }>(await search({ country: 'GB', type: 'mobile' }), 'searching GB mobiles').numbers.find((n) => n.number === number);
    expect(found?.monthlyPrice, 'the search offers it at').toEqual({ amountMicros: 2_500_000, currency: 'USD' });
    const bundle = ok<{ id: string }>(
      await owner().call('regulatory-bundles.create', { country: 'GB', numberType: 'mobile', businessName: 'Acme Ltd', address: UK_ADDRESS, documents: [{ kind: 'proof-of-address', fileName: 'utility-bill.pdf', contentType: 'application/pdf', contentBase64: PDF }] }),
      "submitting Acme's UK mobile bundle",
    );
    await h.fakes.carrier.decide('regulatory-bundle', 'approved', { subject: 'Acme Ltd' });
    expect(await bought({ number, bundleId: bundle.id })).toEqual({ held: ['number.mobile.month.gb'], charged: [{ item: 'number.mobile.month.gb', amount: 2_500_000 }] });
  });

  it('holds: a US local number is still offered at 1,250,000 a month, held and charged as number.local.month', async () => {
    const offers = ok<{ numbers: Offer[] }>(await search({ country: 'US', type: 'local', areaCode: '213' }), 'searching US local numbers').numbers;
    const first = offers[0];
    expect(first?.monthlyPrice, 'the search offers it at').toEqual({ amountMicros: 1_250_000, currency: 'USD' });
    expect(await bought({ number: first?.number ?? '', emergencyAddress: ADDRESS })).toEqual({ held: ['number.local.month'], charged: [{ item: 'number.local.month', amount: 1_250_000 }] });
  });

  it('holds: search refuses a country the carrier lists no price for (SE) on country', async () => {
    h.fakes.carrier.offer([{ number: '+46812345670', country: 'SE', type: 'local', abilities: ['sms', 'voice'] }]);
    expect(fieldsOf(await search({ country: 'SE' }))).toBe('invalid_input country');
    expect(fieldsOf(await search({ country: 'SE', type: 'local' }))).toBe('invalid_input country');
  });

  it('holds: search refuses a type the carrier lists no price for in its country (a FR mobile) on type', async () => {
    h.fakes.carrier.offer([{ number: '+33612345670', country: 'FR', type: 'mobile', abilities: ['sms', 'voice'] }]);
    expect(fieldsOf(await search({ country: 'FR', type: 'mobile' }))).toBe('invalid_input type');
    expect(fieldsOf(await search({ country: 'FR', type: 'local' })), 'a FR local is offered').toBe('ok');
  });

  it('holds: buy refuses a number the carrier offers in a country and type not offered, and holds and charges nothing for it', async () => {
    const number = '+46812345671';
    h.fakes.carrier.offer([{ number, country: 'SE', type: 'local', abilities: ['sms', 'voice'] }]);
    const [chargedBefore, holdsBefore] = [new Set((await charged()).map((c) => c.id)), (await holds()).length];
    expect(fieldsOf(await owner().call('phone-numbers.buy', { number }))).toBe('invalid_input number');
    await poll(async () => ((await holds()).slice(holdsBefore).every((r) => r.state !== 'held') ? true : null), 'the refused buy ending at the Wallet');
    const added = (await charged()).filter((c) => !chargedBefore.has(c.id) && c.amount !== null && c.amount !== 0);
    expect(added, 'nothing charged').toEqual([]);
    const numbers = ok<{ numbers: { number: string }[] }>(await owner().call('phone-numbers.list', {}), "listing Acme's numbers").numbers;
    expect(numbers.map((n) => n.number)).not.toContain(number);
  });
});
