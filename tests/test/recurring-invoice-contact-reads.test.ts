// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, expect, it } from 'vitest';
import type { Harness } from '../src/index.ts';
import { ok, oneTime, product, rest, usd } from './attack-payments.ts';
import { DAY, bootLifecycle, person, type Person } from './attack-payments-lifecycle.ts';

let h: Harness;
const buyers: Person[] = [];
const date = (offset: number) => new Date(h.clock.now() + offset * DAY).toISOString().slice(0, 10);
beforeAll(async () => {
  h = await bootLifecycle();
  for (const name of ['Nora', 'Idris', 'Cora', 'Lewis']) buyers.push(await person(h, name, 'Shaw'));
  for (const [i, buyer] of [...buyers, buyers[0]!].entries()) {
    ok(await rest(h).call('payments.invoices.schedules.create', { name: 'Studio rental ' + i, contactId: buyer.id, lines: [{ description: 'Studio time', unitAmount: usd(17), quantity: 2 }], interval: 'month', startsOn: date(9), timeZone: 'UTC' }), 'schedule a custom line');
  }
}, 120_000);
afterAll(async () => { await h?.close(); });

async function openSchedules() {
  const browser = await h.browser();
  const page = await browser.page({ as: 'Acme Admin', subAccount: 'Acme', timezoneId: 'UTC' });
  const requests: URL[] = [];
  page.on('request', req => { const url = new URL(req.url()); if (url.pathname.startsWith('/api/')) requests.push(url); });
  await page.goto(browser.path('Acme', 'payments?type=recurring'));
  return { page, sent: (name: string) => requests.filter(url => url.pathname === '/api/' + name.split('.').join('/')) };
}

it('resolves custom-line schedule customers once and loads saved cards only when editing', async () => {
  const { page, sent } = await openSchedules();
  try {
    const rows = page.getByTestId('recurring-row');
    for (const [i, buyer] of [...buyers, buyers[0]!].entries()) {
      const row = rows.filter({ hasText: 'Studio rental ' + i });
      await row.getByText(buyer.firstName + ' Shaw', { exact: true }).waitFor();
      expect(await row.innerText()).toMatch(/34\.00/);
      expect(await row.getByTestId('recurring-last').innerText()).toMatch(/not yet/i);
    }
    expect(sent('contacts.get')).toHaveLength(0);
    const lists = sent('contacts.list').filter(url => url.searchParams.has('ids'));
    expect(lists).toHaveLength(1);
    expect(lists[0]!.searchParams.getAll('ids').sort()).toEqual(buyers.map(b => b.id).sort());
    expect(lists[0]!.searchParams.get('count')).toBe('false');
    expect(sent('payments.invoices.list')).toHaveLength(0);
    expect(sent('payments.products.list')).toHaveLength(0);
    expect(sent('payments.cards.list')).toHaveLength(0);

    await rows.filter({ hasText: 'Studio rental 0' }).getByTestId('recurring-actions').click();
    await page.getByTestId('recurring-edit').click();
    const edit = page.getByTestId('recurring-dialog');
    await edit.locator('#recurring-contact').getByText('Nora Shaw').waitFor();
    expect(await edit.getByTestId('recurring-name-input').inputValue()).toBe('Studio rental 0');
    expect(sent('contacts.get').map(url => url.searchParams.get('id'))).toEqual([buyers[0]!.id]);
    expect(sent('payments.cards.list').map(url => url.searchParams.get('contactId'))).toEqual([buyers[0]!.id]);
  } finally { await page.context().close(); }
}, 120_000);

it('shows the catalogue amount and the actual last-issued invoice date when the schedule needs them', async () => {
  const kit = await product(h, { oneTime: usd(23) });
  const owner = rest(h);
  const schedule = ok<{ id: string }>(await owner.call('payments.invoices.schedules.create', { name: 'Studio equipment', contactId: buyers[2]!.id, lines: [{ priceId: oneTime(kit).id, quantity: 3 }], interval: 'month', startsOn: date(1), timeZone: 'UTC' }), 'schedule a catalogue line');
  await h.clock.advance(2 * DAY);
  const issued = ok<{ issuedInvoiceIds: string[] }>(await owner.call('payments.invoices.schedules.update', { id: schedule.id }), 'read issued invoice IDs').issuedInvoiceIds;
  expect(issued).toHaveLength(1);
  const invoices = ok<{ invoices: { id: string; issuedOn: string }[] }>(await owner.call('payments.invoices.list', { contactId: buyers[2]!.id }), 'read the issued date').invoices;
  const invoice = invoices.find(i => i.id === issued[0]);
  if (!invoice) throw new Error('the issued invoice must be on its customer’s list');
  const { page, sent } = await openSchedules();
  try {
    const row = page.getByTestId('recurring-row').filter({ hasText: 'Studio equipment' });
    await row.getByText('Cora Shaw', { exact: true }).waitFor();
    await row.getByText(/69\.00/).waitFor();
    const instant = new Date(invoice.issuedOn + 'T12:00:00Z');
    const expected = instant.toLocaleDateString('en-GB', { timeZone: 'UTC' });
    await expect.poll(() => row.getByTestId('recurring-last').innerText()).toBe(expected);
    expect(sent('payments.products.list')).toHaveLength(1);
    expect(sent('payments.invoices.list')).toHaveLength(0);
  } finally { await page.context().close(); }
}, 120_000);

it('retains the newest linked issue date when more than one invoice page was created after it', async () => {
  const buyer = await person(h, 'Lila', 'Kern');
  const other = await person(h, 'Max', 'Holt');
  const owner = rest(h);
  const line = { description: 'Studio rehearsal', unitAmount: usd(5), quantity: 1 };
  const schedule = ok<{ id: string }>(await owner.call('payments.invoices.schedules.create', { name: 'Weekly rehearsal', contactId: buyer.id, lines: [line], interval: 'week', startsOn: date(1), timeZone: 'UTC' }), 'make an ongoing weekly rental');
  await h.clock.advance(2 * DAY);
  await h.clock.advance(7 * DAY);
  const issued = ok<{ issuedInvoiceIds: string[] }>(await owner.call('payments.invoices.schedules.update', { id: schedule.id }), 'read the two generated invoice references').issuedInvoiceIds;
  expect(issued).toHaveLength(2);
  const history = ok<{ invoices: { id: string; issuedOn: string }[] }>(await owner.call('payments.invoices.list', { contactId: buyer.id }), 'read this buyer’s actual invoices').invoices;
  const first = history.find(inv => inv.id === issued[0])!;
  const latest = history.find(inv => inv.id === issued[1])!;
  expect(latest.issuedOn > first.issuedOn).toBe(true);
  for (let start = 0; start < 201; start += 10) {
    const drafts = await Promise.all(Array.from({ length: Math.min(10, 201 - start) }, () => owner.call('payments.invoices.create', { contactId: other.id, lines: [line] })));
    for (const draft of drafts) ok(draft, 'create an unrelated draft without sending it');
  }
  const newest = ok<{ invoices: { id: string }[] }>(await owner.call('payments.invoices.list', { limit: 200 }), 'read the latest page for Acme').invoices;
  expect(newest).toHaveLength(200);
  expect(newest.map(inv => inv.id)).not.toContain(latest.id);

  const { page, sent } = await openSchedules();
  try {
    const row = page.getByTestId('recurring-row').filter({ hasText: 'Weekly rehearsal' });
    await row.getByText('Lila Kern', { exact: true }).waitFor();
    const expected = new Date(latest.issuedOn + 'T12:00:00Z').toLocaleDateString('en-GB', { timeZone: 'UTC' });
    await expect.poll(() => row.getByTestId('recurring-last').innerText()).toBe(expected);
    expect(sent('payments.invoices.list')).toHaveLength(0);
    const projected = ok<{ schedules: { id: string; lastIssuedOn: string | null }[] }>(await owner.call('payments.invoices.schedules.list', { contactId: buyer.id }), 'read the schedule projection').schedules;
    expect(projected.find(s => s.id === schedule.id)?.lastIssuedOn).toBe(latest.issuedOn);
  } finally { await page.context().close(); }
}, 150_000);
