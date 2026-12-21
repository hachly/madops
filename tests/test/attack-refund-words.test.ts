// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { Harness } from '../src/index.ts';
import { OWNER, type Invoice, type Payment, bootPayments, contact, ok, paidInvoice, payAccount, payOnPage, readInvoice, usd } from './attack-payments.ts';
import { rest } from './attack-records.ts';

let h: Harness;
beforeAll(async () => {
  h = await bootPayments({ engine: true, template: await acceptanceTemplate() });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

async function paidByCardOnly(): Promise<{ invoice: Invoice; payment: Payment }> {
  await payAccount(h);
  const c = await contact(h);
  const d = rest(h, OWNER, 'Acme');
  const draft = ok<Invoice>(await d.call('payments.invoices.create', { contactId: c.id, lines: [{ description: 'Work', unitAmount: usd(80), quantity: 1 }] }), 'drafting an invoice');
  const sent = ok<{ invoices: { invoice: Invoice }[] }>(await d.call('payments.invoices.send', { ids: [draft.id], channels: ['email'] }), 'sending it').invoices[0]?.invoice;
  if (!sent) throw new Error('the invoice was not sent');
  return ok<{ invoice: Invoice; payment: Payment }>(await payOnPage(h, sent), 'paying it');
}

const refund = (paymentId: string, amount: { amountMicros: number; currency: string }) => rest(h, OWNER, 'Acme').call('payments.refunds.create', { paymentId, amount });
const half = (m: { amountMicros: number; currency: string }) => ({ amountMicros: Math.floor(m.amountMicros / 2 / 10_000) * 10_000, currency: m.currency });

type Sent = (typeof h.fakes.email.sent)[number];
const wordsOf = (m: Sent) => m.text ?? (m.html ?? '').replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ');

async function refundEmail(paid: { payment: Payment; contactId: string }): Promise<{ to: string; subject: string; body: string; sent: string }> {
  const contact = ok<{ email: string | null }>(await rest(h, OWNER, 'Acme').call('contacts.get', { id: paid.contactId }), 'reading the payer');
  const to = (contact.email ?? '').toLowerCase();
  const mark = h.fakes.email.sent.length;
  ok(await refund(paid.payment.id, paid.payment.amount), 'refunding it');
  let found: Sent | undefined;
  for (let i = 0; i < 80 && found === undefined; i++) {
    await h.engine?.settle();
    await h.dispatch?.settle();
    found = h.fakes.email.sent.slice(mark).find((m) => m.to.some((t) => t.toLowerCase() === to) && /refund/i.test(m.subject));
    if (found === undefined) await new Promise((resolve) => setTimeout(resolve, 250));
  }
  const sent = JSON.stringify(h.fakes.email.sent.slice(mark).map((m) => ({ to: m.to, subject: m.subject, text: m.text, html: m.html })));
  return { to, subject: found?.subject ?? '', body: found === undefined ? '' : wordsOf(found), sent };
}

it("regression: a fully refunded invoice reads 'refunded', a partly refunded one 'partly-refunded', and invoices.list filters by both", async () => {
  const whole = await paidByCardOnly();
  ok(await refund(whole.payment.id, whole.payment.amount), 'refunding it all');
  const part = await paidByCardOnly();
  ok(await refund(part.payment.id, half(part.payment.amount)), 'refunding half');
  const w = await readInvoice(h, whole.invoice.id);
  const statuses = { whole: w.status, part: (await readInvoice(h, part.invoice.id)).status };
  const amounts = JSON.stringify({ payment: whole.payment.amount, w });
  const listed = async (status: string) =>
    ok<{ invoices: Invoice[] }>(await rest(h, OWNER, 'Acme').call('payments.invoices.list', { status, limit: 200 }), `listing ${status}`).invoices.map((i) => i.id);
  const refunded = await listed('refunded');
  const partly = await listed('partly-refunded');
  const seen = { statuses, wholeListed: refunded.includes(whole.invoice.id), partListed: partly.includes(part.invoice.id), crossed: refunded.includes(part.invoice.id) || partly.includes(whole.invoice.id) };
  expect(seen, `${JSON.stringify(seen)} ${amounts.slice(0, 900)}`).toEqual({
    statuses: { whole: 'refunded', part: 'partly-refunded' },
    wholeListed: true,
    partListed: true,
    crossed: false,
  });
}, 5 * 60_000);

it('regression: the refund email names the amount and the invoice: "Refund of $1.00 for invoice INV-…"', async () => {
  const paid = await paidInvoice(h);
  const { to, subject, sent } = await refundEmail(paid);
  expect(subject, `to ${to}; sent since: ${sent}`).toMatch(new RegExp(`^Refund of \\$\\d[\\d,]*\\.\\d\\d for invoice ${paid.invoice.number}$`));
}, 5 * 60_000);

it('regression: the refund email says its amount one way, the subject as the body, as the app writes it: in USD and in GBP, over a thousand', async () => {
  const seen: Record<string, unknown>[] = [];
  const said: string[] = [];
  for (const [amount, sign] of [[usd(1234.5), '$'], [{ amountMicros: 1_234_500_000, currency: 'GBP' }, '£']] as const) {
    const paid = await paidInvoice(h, { amount });
    const number = paid.invoice.number;
    const mail = await refundEmail(paid);
    const figure = new RegExp(`^Refund of \\${sign}(\\d[\\d,]*\\.\\d\\d) for invoice ${number}$`).exec(mail.subject)?.[1];
    const shown = figure === undefined ? null : `${sign}${figure}`;
    seen.push({
      currency: amount.currency,
      subject: shown !== null,
      refunded: figure !== undefined && Math.round(Number(figure.replaceAll(',', '')) * 1_000_000) === paid.payment.amount.amountMicros,
      body: shown !== null && mail.body.includes(`${shown} for invoice ${number}`),
      codes: /\b(USD|GBP)\b/.test(`${mail.subject} ${mail.body}`),
    });
    said.push(`${amount.currency}: to ${mail.to}; subject ${JSON.stringify(mail.subject)}; body ${JSON.stringify(mail.body)}; sent since: ${mail.sent.slice(0, 1500)}`);
  }
  expect(seen, said.join('\n')).toEqual([
    { currency: 'USD', subject: true, refunded: true, body: true, codes: false },
    { currency: 'GBP', subject: true, refunded: true, body: true, codes: false },
  ]);
}, 5 * 60_000);

it("regression: the refund dialog says who gets the money back and how, that the provider keeps its fee, and that a refund can't be undone", async () => {
  const paid = await paidInvoice(h);
  const browser = await h.browser();
  const page = await browser.page({ as: 'Acme Admin', subAccount: 'Acme' });
  await page.goto(browser.path('Acme', 'payments?type=transactions'));
  await page.getByTestId(`refund-${paid.payment.id}`).click({ timeout: 20_000 });
  const terms = ((await page.getByTestId('refund-terms').textContent({ timeout: 10_000 })) ?? '').replace(/\s+/g, ' ');
  expect({
    who: /Goes back to .+ on the .+ (they|it was) paid with/.test(terms),
    fee: terms.includes('The payment provider keeps its fee'),
    final: terms.includes("Can't be undone"),
  }, terms).toEqual({ who: true, fee: true, final: true });
}, 5 * 60_000);
