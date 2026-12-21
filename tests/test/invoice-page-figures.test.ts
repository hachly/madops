// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { CARD, OWNER, ok, rest, tokenOf, usd, visitor } from './attack-payments.ts';
import { DAY, bootLifecycle, person } from './attack-payments-lifecycle.ts';

interface Page {
  invoices: { id: string; payUrl: string }[];
  figures: unknown;
  cursor: string | null;
}

it('counts every matching invoice on each page and moves the balance to the next unpaid date', async () => {
  const h = await bootLifecycle({ engine: false, dispatch: false });
  try {
    const api = rest(h, OWNER);
    const { id: contactId } = await person(h, 'May', 'Carver');
    const day = (n: number) => new Date(h.clock.now() + n * DAY).toISOString().slice(0, 10);
    const create = async (amount: number, parts = false) => {
      const dates = parts ? { paymentSchedule: [{ dueOn: day(-2), amount: usd(30) }, { dueOn: day(4), amount: usd(70) }] } : { dueOn: day(4) };
      const data = await api.call('payments.invoices.create', {
        contactId,
        issuedOn: day(-7),
        lines: [{ description: 'Repairs', quantity: 1, unitAmount: usd(amount) }],
        ...dates,
      });
      return ok<{ id: string }>(data, 'drafting').id;
    };
    const first = await create(100, true);
    const ids = [first, await create(100, true), await create(100)];
    const sent = ok<{ invoices: { invoice: { id: string; payUrl: string } }[] }>(await api.call('payments.invoices.send', { ids }), 'issuing');
    const url = sent.invoices.find(({ invoice }) => invoice.id === first)?.invoice.payUrl;
    if (!url) throw new Error('The first invoice is missing its payment link');
    const paid = ok<{ payment: { id: string } }>(await visitor(h).call('payments.invoices.pay', { token: tokenOf(url), card: CARD }), 'paying the first part');
    ok(await api.call('payments.refunds.create', { paymentId: paid.payment.id, amount: usd(10) }), 'returning part of the payment');
    ids.push(await create(22), await create(12));

    const figures = {
      draft: { count: 2, totals: [usd(34)] },
      due: { count: 2, totals: [usd(170)] },
      overdue: { count: 1, totals: [usd(100)] },
      received: { count: 1, totals: [usd(20)] },
    };
    const walk = async (extra: { from?: string }) => {
      const rows: Page['invoices'] = [];
      let cursor: string | null = null;
      for (let page = 0; page < 3; page++) {
        const out: Page = ok<Page>(await api.call('payments.invoices.list', { ...extra, contactId, limit: 2, ...(cursor ? { cursor } : {}) }), 'reading a page');
        expect(out.figures).toEqual(figures);
        expect(out.invoices).toHaveLength(page === 2 ? 1 : 2);
        expect(out.cursor === null).toBe(page === 2);
        rows.push(...out.invoices);
        cursor = out.cursor;
      }
      expect(rows.map((r) => r.id).sort()).toEqual([...ids].sort());
      return rows;
    };
    expect(await walk({})).toEqual(await walk({ from: day(-7) }));
  } finally {
    await h.close();
  }
}, 120_000);

it('refuses the first overflowing currency in the same order on every invoice page', async () => {
  const h = await bootLifecycle({ engine: false, dispatch: false });
  try {
    const { id: contactId } = await person(h, 'Sima', 'Mori');
    const importer = h.importer('Acme').driver('internal');
    const api = rest(h, OWNER);
    for (const [index, currency] of ['IDR', 'VND', 'VND', 'IDR'].entries()) {
      const payment = { contactId, currency, amountMicros: 5_000_000_000_000_000, paidAt: new Date(h.clock.now() - DAY).toISOString(), externalId: `prior-${index}` };
      ok(await importer.call('payments.history.add', payment), 'importing a past payment');
      await h.clock.advance(1000);
    }
    for (const input of [{ limit: 1 }, { limit: 4 }, { status: 'paid' }]) {
      const result = await api.call('payments.invoices.list', { contactId, ...input });
      expect(result.ok).toBe(false);
      if (!result.ok) {
        expect(result.error.code).toBe('invalid_input');
        expect(result.error.message).toContain('IDR');
      }
    }
  } finally {
    await h.close();
  }
}, 120_000);
