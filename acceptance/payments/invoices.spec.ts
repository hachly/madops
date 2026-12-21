// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { ACME_ADMIN, ACME_USER, BIRCH_ADMIN, HARBOR_DIGITAL, OWNER, declineNext, signed, usd, withoutRight } from '../_support/money.ts';
import {
  INVOICE_TOOLS, P, PAY_TOOLS, SEND_TOOLS, attentionAbout, clockDay, draft, entriesBy, issuedInvoices, oneTime, paidInvoice, passDays, payAsVisitor, paymentAccount, product, readInvoice,
  savedCard, send, sentInvoice, tokenOf, visitor, weeklySchedule, withPayLink, withPaymentsRights, figureTotal, invoiceFigures, type Invoice,
} from '../_support/payments.ts';
import {
  ident,
  C, MISSING, R, ada, approvalOf, bob, call, cast, done, forbidden, lastEntry, loggedBy, many, mentions, poll, refused, rest, undoLast,
} from '../_support/steps.ts';
import { companyLabel, northwind, opportunity, pipeline } from '../_support/crm.ts';
import { stopped } from '../consent/support.ts';
import { ACCOUNT_TOOLS as CHANNEL_TOOLS, channelAccount } from '../_support/messaging.ts';
import { loggedAs, scopedKey } from '../_support/platform.ts';

const seq = (invoice: Invoice): number => Number(/(\d+)\D*$/.exec(invoice.number)?.[1] ?? Number.NaN);

function day(offset: number): string {
  return new Date(Date.now() + offset * 86_400_000).toISOString().slice(0, 10);
}

async function setupLines(h: Harness, expect: Expect) {
  const p = await product(h, expect);
  return [
    { priceId: oneTime(p).id, quantity: 2 },
    { description: 'Setup', unitAmount: usd(100), quantity: 1 },
  ];
}

function emailsTo(h: Harness, to: string) {
  return h.fakes.email.sent.filter((m) => m.to.includes(to));
}

const ERASE = [...PAY_TOOLS, 'contacts.erase', 'payments.transactions.list'];

const SCHEDULED = [...SEND_TOOLS, 'payments.invoices.schedules.create', 'payments.invoices.schedules.update'];
const REMINDED = [...PAY_TOOLS, 'payments.settings.update'];

export const uses: BindingFile['uses'] = {
  'payments.invoice.create.ac1': INVOICE_TOOLS,
  'payments.invoice.create.ac2': INVOICE_TOOLS,
  'payments.invoice.create.ac3': INVOICE_TOOLS,
  'payments.invoice.create.ac4': INVOICE_TOOLS,
  'payments.invoice.create.ac5': INVOICE_TOOLS,
  'payments.invoice.create.ac7': [...INVOICE_TOOLS, 'activity-log.undo'],
  'payments.invoice.create.ac8': INVOICE_TOOLS,
  'payments.invoice.create.ac9': [...INVOICE_TOOLS, 'keys.create'],
  'payments.invoice.create.ac10': INVOICE_TOOLS,
  'payments.invoice.send.ac1': SEND_TOOLS,
  'payments.invoice.send.ac2': [...SEND_TOOLS, ...CHANNEL_TOOLS],
  'payments.invoice.send.ac3': SEND_TOOLS,
  'payments.invoice.send.ac4': SEND_TOOLS,
  'payments.invoice.send.ac6': [...SEND_TOOLS, 'approvals.get'],
  'payments.invoice.send.ac7': SEND_TOOLS,
  'payments.invoice.pay.ac1': PAY_TOOLS,
  'payments.invoice.pay.ac2': PAY_TOOLS,
  'payments.invoice.pay.ac3': [...PAY_TOOLS, 'payments.transactions.list'],
  'payments.invoice.pay.ac4': PAY_TOOLS,
  'payments.invoice.pay.ac5': PAY_TOOLS,
  'payments.invoice.pay.ac6': [...PAY_TOOLS, 'payments.transactions.list'],
  'payments.invoice.pay.ac7': PAY_TOOLS,
  'payments.invoice.pay.ac8': ERASE,
  'payments.invoice.void.ac1': SEND_TOOLS,
  'payments.invoice.void.ac2': SEND_TOOLS,
  'payments.invoice.void.ac3': PAY_TOOLS,
  'payments.invoice.void.ac4': [...SEND_TOOLS, 'activity-log.undo'],
  'payments.invoice.void.ac5': PAY_TOOLS,
  'payments.invoice.recurring.ac1': ['contacts.create', 'payments.products.create'],
  'payments.invoice.recurring.ac4': ['contacts.create', 'payments.products.create'],
  'payments.invoice.recurring.ac6': ['contacts.create', 'payments.products.create'],
  'payments.invoice.create.ac6': [...INVOICE_TOOLS, 'companies.create', 'pipelines.create', 'opportunities.create', 'records.link-labels.list', 'records.link-labels.create', 'records.links.add', 'records.timeline.list'],
  'payments.invoice.send.ac5': [...SEND_TOOLS, 'consent.withdraw', ...CHANNEL_TOOLS],
  'payments.invoice.recurring.ac2': [...SCHEDULED, 'payments.cards.save'],
  'payments.invoice.recurring.ac3': [...SCHEDULED, 'payments.cards.save', 'needs-attention.list'],
  'payments.invoice.recurring.ac5': SCHEDULED,
  'payments.invoice.reminder.ac1': REMINDED,
  'payments.invoice.reminder.ac2': REMINDED,
  'payments.invoice.reminder.ac5': REMINDED,
  'payments.invoice.pay.ac9': [...PAY_TOOLS, 'payments.invoices.list'],
};

async function dueTomorrow(h: Harness, expect: Expect) {
  return sentInvoice(h, expect, { extra: { issuedOn: clockDay(h, 0), dueOn: clockDay(h, 1) } });
}


export default {
  'payments.invoice.create.ac1': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const lines = await setupLines(h, expect);
    const before = await draft(h, expect, a.id);
    const inv = await draft(h, expect, a.id, { lines });
    expect.equal(seq(inv), seq(before) + 1, "the draft has the next number in Acme's sequence");
    expect.equal([inv.status, inv.subtotal.amountMicros, inv.total.amountMicros], ['draft', 198_000_000, 198_000_000], 'two Starter kits at 49 USD and Setup at 100 USD total 198 USD');
    await loggedBy(h, expect, inv.id, ACME_USER, 'the draft');
  },
  'payments.invoice.create.ac9': async ({ h, expect }) => {
    const a = await ada(h, expect);
    await paymentAccount(h, expect);
    const lines = [{ priceId: oneTime(await product(h, expect)).id, quantity: 1 }];
    const app = await scopedKey(h, expect, { payments: ['view', 'create'], contacts: ['view'] });
    const inv = await done(expect, app.driver, P.InvoiceCreate, { contactId: a.id, lines }, 'the App drafting an invoice for Ada through REST');
    expect.equal((await readInvoice(h, expect, inv.id)).status, 'draft', 'the draft exists');
    await loggedAs(h, expect, inv.id, 'app', app.key.id, 'the Activity log names the App');
  },
  'payments.invoice.create.ac2': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const before = await draft(h, expect, a.id);
    const lines = [{ priceId: oneTime(await product(h, expect)).id, quantity: 1 }];
    await withPaymentsRights(h, ['view'], async () => {
      for (const d of h.as('Sam', { subAccount: 'Acme' }).drivers) forbidden(expect, await call(d, P.InvoiceCreate, { contactId: a.id, lines }), `drafting over ${d.surface}`);
    });
    const after = await draft(h, expect, a.id);
    expect.equal(seq(after), seq(before) + 1, 'no number is used by the refused drafts');
  },
  'payments.invoice.create.ac3': async ({ h, expect }) => {
    const a = await ada(h, expect);
    await paymentAccount(h, expect);
    const message = refused(expect, await call(rest(h, ACME_USER), P.InvoiceCreate, { contactId: a.id, lines: [] }), 'invalid_input', 'an invoice with no lines', 'lines');
    mentions(expect, message, ['line'], 'the error says an invoice needs at least one line');
  },
  'payments.invoice.create.ac4': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const lines = [{ priceId: oneTime(await product(h, expect)).id, quantity: 1 }];
    refused(expect, await call(rest(h, ACME_USER), P.InvoiceCreate, { contactId: a.id, lines, issuedOn: '2026-12-10', dueOn: '2026-12-01' }), 'invalid_input', 'a due date before the issue date', 'dueOn');
  },
  'payments.invoice.create.ac5': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const lines = [{ priceId: oneTime(await product(h, expect)).id, quantity: 1 }];
    await paymentAccount(h, expect);
    const [s, k] = await Promise.all(['Sam', 'Kim'].map((who) => done(expect, rest(h, who), P.InvoiceCreate, { contactId: a.id, lines }, `${who} drafts an invoice`)));
    if (!s || !k) throw new Error('two drafts expected');
    expect.ok(s.number !== k.number, 'they get two different numbers');
    expect.equal(Math.abs(seq(s) - seq(k)), 1, 'in sequence');
  },
  'payments.invoice.create.ac6': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const n = await northwind(h, expect);
    const employee = await companyLabel(h, expect, 'employee');
    await done(expect, rest(h, ACME_USER), R.LinkAdd, { fromId: a.id, toId: n.id, labelId: employee.id }, 'Northwind is her Company');
    const deal = await opportunity(h, expect, await pipeline(h, expect), 'Proposal', { name: 'Ada website', contactId: a.id, companyId: n.id });
    const inv = await draft(h, expect, a.id, { extra: { opportunityId: deal.id, companyId: n.id } });
    expect.equal([inv.opportunityId, inv.companyId], [deal.id, n.id], 'the draft is linked to the Opportunity and to Northwind');
    for (const [id, what] of [[deal.id, 'the Opportunity'], [n.id, 'Northwind']] as const) {
      const timeline = await done(expect, rest(h, ACME_USER), R.TimelineList, { recordId: id }, `reading ${what}'s timeline`);
      const shown = timeline.entries.find((e) => e.refId === inv.id);
      expect.ok(shown !== undefined, `the invoice shows on ${what}: ${JSON.stringify(timeline.entries.map((e) => [e.type, e.refId]))}`);
      expect.ok(shown !== undefined && shown.summary.toLowerCase().includes(inv.status) && shown.summary.includes((inv.total.amountMicros / 1_000_000).toFixed(2)), `with its status and total: ${shown?.summary ?? ''}`);
    }
  },
  'payments.invoice.create.ac7': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const p = await product(h, expect);
    const inv = await draft(h, expect, a.id, { lines: [{ priceId: oneTime(p).id, quantity: 2 }] });
    const user = rest(h, ACME_USER);
    const line = inv.lines[0];
    if (!line) throw new Error('no line');
    await done(expect, user, P.InvoiceUpdate, { id: inv.id, lines: [{ id: line.id, priceId: oneTime(p).id, quantity: 3 }] }, 'changing the quantity to 3');
    await undoLast(h, expect, user, inv.id, 'undoing it');
    const back = await readInvoice(h, expect, inv.id);
    expect.equal([back.lines[0]?.quantity, back.total.amountMicros], [2, inv.total.amountMicros], 'the quantity and totals are back as they were');
  },
  'payments.invoice.create.ac8': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const inv = await draft(h, expect, a.id);
    const birch = rest(h, BIRCH_ADMIN, 'Birch');
    refused(expect, await call(birch, P.InvoicePdf, { id: inv.id }), 'not_found', "the Admin of Birch fetches Acme's draft");
    refused(expect, await call(birch, P.InvoicePdf, { id: MISSING }), 'not_found', 'exactly as for an id that never existed');
  },
  'payments.invoice.create.ac10': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const p = await product(h, expect);
    const lines = Array.from({ length: 40 }, (_, i) => (i === 0 ? { priceId: oneTime(p).id, quantity: 1 } : { description: `Line ${i + 1}`, unitAmount: usd(1), quantity: 1 }));
    const inv = await draft(h, expect, a.id, { lines });
    const pdf = await done(expect, rest(h, ACME_USER), P.InvoicePdf, { id: inv.id }, 'downloading its PDF');
    expect.ok(Buffer.from(pdf.pdfBase64, 'base64').subarray(0, 5).toString() === '%PDF-', 'it is a PDF');
    expect.ok(pdf.pages > 1, 'forty lines run onto more than one page, each with the header and footer');
    expect.equal(pdf.invoice.total.amountMicros, 88_000_000, 'its total matches the invoice: 49 USD and 39 lines of 1 USD');
  },
  'payments.invoice.send.ac1': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const inv = await draft(h, expect, a.id);
    const before = emailsTo(h, ident(h, 'ada@example.com')).length;
    const sent = await send(h, expect, inv.id, ['email']);
    expect.equal(sent.invoice.status, 'sent', 'the invoice is sent');
    const mail = emailsTo(h, ident(h, 'ada@example.com')).slice(before).at(-1);
    expect.ok(mail && `${mail.text ?? ''}${mail.html ?? ''}`.includes(tokenOf(inv.payUrl)), 'the captured email to ada@example.com has the payment link');
    const pdf = (mail?.attachments ?? []).find((a) => a.contentType === 'application/pdf');
    expect.ok(pdf !== undefined && Buffer.from(pdf.contentBase64, 'base64').subarray(0, 5).toString('latin1') === '%PDF-', `and the PDF: ${JSON.stringify((mail?.attachments ?? []).map((a) => a.fileName))}`);
    await loggedBy(h, expect, inv.id, ACME_USER, 'the send');
  },
  'payments.invoice.send.ac2': async ({ h, expect }) => {
    const b = await bob(h, expect);
    await channelAccount(h, expect, 'Acme main number');
    const inv = await draft(h, expect, b.id);
    const before = h.fakes.sms.sent.length;
    await send(h, expect, inv.id, ['sms']);
    const sms = h.fakes.sms.sent.slice(before).find((m) => m.to === ident(h, '+12025550199'));
    expect.ok(sms?.body.includes(tokenOf(inv.payUrl)), 'the captured SMS to +12025550199 has the payment link');
  },
  'payments.invoice.send.ac3': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const inv = await draft(h, expect, a.id);
    const before = emailsTo(h, ident(h, 'ada@example.com')).length + h.fakes.sms.sent.length;
    await withoutRight(h, 'payments', 'send', async () => {
      for (const d of h.as('Sam', { subAccount: 'Acme' }).drivers) forbidden(expect, await call(d, P.InvoiceSend, { ids: [inv.id], channels: ['email'] }), `over ${d.surface}`);
    });
    expect.equal((await readInvoice(h, expect, inv.id)).status, 'draft', 'the invoice stays a draft');
    expect.equal(emailsTo(h, ident(h, 'ada@example.com')).length + h.fakes.sms.sent.length, before, 'nothing is sent');
  },
  'payments.invoice.send.ac4': async ({ h, expect }) => {
    const cy = await cast(h, expect, 'Cy');
    const inv = await draft(h, expect, cy.id);
    const before = h.fakes.sms.sent.length;
    const message = refused(expect, await call(rest(h, ACME_USER), P.InvoiceSend, { ids: [inv.id], channels: ['sms'] }), 'invalid_input', 'sending it by SMS', 'channels');
    mentions(expect, message, ['phone'], 'the error says Cy has no phone');
    expect.equal(h.fakes.sms.sent.length, before, 'nothing is sent');
    expect.equal((await readInvoice(h, expect, inv.id)).status, 'draft', 'the invoice stays a draft');
  },
  'payments.invoice.send.ac5': async ({ h, expect }) => {
    const a = await ada(h, expect);
    await channelAccount(h, expect, 'Acme main number');
    await stopped(h, expect, a.id);
    const inv = await draft(h, expect, a.id);
    const smsBefore = h.fakes.sms.sent.filter((m) => m.to === a.phone).length;
    const emailBefore = emailsTo(h, ident(h, 'ada@example.com')).length;
    const out = await done(expect, rest(h, ACME_USER), P.InvoiceSend, { ids: [inv.id], channels: ['sms', 'email'] }, 'sending it by SMS and email');
    const results = out.invoices[0]?.results ?? [];
    const sms = results.find((r) => r.channel === 'sms');
    expect.ok(sms !== undefined && !sms.sent && /opt|stop|unsubscrib/i.test(sms.reason ?? ''), `the SMS is blocked with the opt-out reason: ${JSON.stringify(sms)}`);
    expect.equal(h.fakes.sms.sent.filter((m) => m.to === a.phone).length - smsBefore, 0, 'no SMS reaches Ada');
    expect.ok(results.find((r) => r.channel === 'email')?.sent === true, 'the email goes');
    expect.ok(emailsTo(h, ident(h, 'ada@example.com')).length > emailBefore, 'Ada gets the email');
  },
  'payments.invoice.send.ac6': async ({ h, expect }) => {
    const ids = await many(h, expect, 50);
    const drafts: string[] = [];
    for (const id of ids) drafts.push((await draft(h, expect, id)).id);
    const before = h.fakes.email.sent.length;
    const assistant = h.assistant('Sam', { subAccount: 'Acme' }).driver('mcp');
    const approvalId = approvalOf(expect, await call(assistant, P.InvoiceSend, { ids: drafts, channels: ['email'] }), 'the assistant sends all 50');
    const approval = await done(expect, assistant, R.ApprovalGet, { id: approvalId }, 'polling');
    expect.equal([approval.status, approval.count], ['waiting', 50], 'it waits in the Approvals list, naming the 50');
    expect.equal(h.fakes.email.sent.length, before, 'nothing goes until someone approves');
  },
  'payments.invoice.send.ac7': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const inv = await draft(h, expect, a.id);
    const before = emailsTo(h, ident(h, 'ada@example.com')).length;
    const first = await send(h, expect, inv.id);
    const again = await send(h, expect, inv.id);
    expect.equal([again.invoice.number, again.invoice.payUrl], [first.invoice.number, first.invoice.payUrl], 'the same link and number go again');
    expect.ok(emailsTo(h, ident(h, 'ada@example.com')).slice(before).filter((m) => `${m.text ?? ''}${m.html ?? ''}`.includes(tokenOf(inv.payUrl))).length >= 2, 'both emails carry the link');
    expect.ok((await entriesBy(h, inv.id, 'user')).filter((e) => e.action === P.InvoiceSend.name).length >= 2, 'both sends are in the Activity log');
  },
  'payments.invoice.pay.ac1': async ({ h, expect }) => {
    const { invoice } = await sentInvoice(h, expect);
    const before = emailsTo(h, ident(h, 'ada@example.com')).length;
    const paid = await payAsVisitor(h, expect, invoice);
    expect.equal(paid.invoice.status, 'paid', 'the invoice is paid');
    expect.equal([paid.payment.invoiceId, paid.payment.paymentAccountId], [invoice.id, invoice.paymentAccountId], 'the payment is linked to it on the Payment account that issued it');
    await poll(async () => (emailsTo(h, ident(h, 'ada@example.com')).length > before ? true : null), 'a receipt email to Ada', 15_000);
  },
  'payments.invoice.pay.ac2': async ({ h, expect }) => {
    const { invoice } = await sentInvoice(h, expect, { extra: { allowPartial: true } });
    const half = { amountMicros: invoice.total.amountMicros / 2, currency: invoice.currency };
    const first = await payAsVisitor(h, expect, invoice, { amount: half });
    expect.equal([first.invoice.status, first.invoice.amountDue.amountMicros], ['partly-paid', invoice.total.amountMicros / 2], 'partly paid with the rest due');
    const second = await payAsVisitor(h, expect, invoice);
    expect.equal(second.invoice.status, 'paid', 'paid after the second');
  },
  'payments.invoice.pay.ac3': async ({ h, expect }) => {
    const { invoice } = await sentInvoice(h, expect);
    const message = refused(expect, await call(visitor(h), P.InvoicePay, { token: tokenOf(invoice.payUrl), card: P.FAKE_CARD_DECLINED }), 'invalid_input', 'paying with the declined card', 'card');
    mentions(expect, message, ['declined'], 'she sees the decline reason');
    expect.equal((await readInvoice(h, expect, invoice.id)).status, 'sent', 'the invoice stays sent');
    const payments = (await done(expect, rest(h, OWNER), P.TransactionList, { kind: 'payment', limit: 200 }, 'transactions')).transactions.filter((t) => t.invoiceId === invoice.id && t.status === 'succeeded');
    expect.equal(payments.length, 0, 'no payment is recorded');
  },
  'payments.invoice.pay.ac4': async ({ h, expect }) => {
    const { invoice } = await sentInvoice(h, expect);
    await withPaymentsRights(h, ['view'], async () => {
      for (const d of h.as('Sam', { subAccount: 'Acme' }).drivers) {
        forbidden(expect, await call(d, P.InvoiceRecordPayment, { id: invoice.id, amount: invoice.total, method: 'cash' }), `recording cash over ${d.surface}`);
      }
    });
    expect.equal((await readInvoice(h, expect, invoice.id)).status, 'sent', 'the invoice stays sent');
  },
  'payments.invoice.pay.ac5': async ({ h, expect }) => {
    const { invoice } = await sentInvoice(h, expect, { contact: 'Bob' });
    const out = await done(expect, rest(h, ACME_USER), P.InvoiceRecordPayment, { id: invoice.id, amount: invoice.total, method: 'cash', note: 'paid at the counter' }, 'recording the cash payment');
    expect.equal(out.invoice.status, 'paid', 'the invoice is paid');
    expect.equal([out.payment.method, out.payment.note], ['cash', 'paid at the counter'], 'the payment shows as cash with the note');
    await loggedBy(h, expect, invoice.id, ACME_USER, 'the recorded payment');
  },
  'payments.invoice.pay.ac6': async ({ h, expect }) => {
    const { invoice } = await sentInvoice(h, expect);
    const charges = h.fakes.payments.sent.length;
    const refunds = h.fakes.payments.refunds.length;
    const tabs = await Promise.all([0, 1].map(() => call(visitor(h), P.InvoicePay, { token: tokenOf(invoice.payUrl), card: P.FAKE_CARD })));
    expect.ok(tabs.some((t) => t.ok), 'one payment goes through');
    for (const c of h.fakes.payments.sent.slice(charges)) {
      if (invoice.paymentAccountId) {
        await h.anonymous(HARBOR_DIGITAL).driver('rest').call(P.EventsReceive.name, { provider: P.FAKE_PROVIDER, paymentAccountId: invoice.paymentAccountId, ...signedPayment(c.id, c.amountMicros, c.currency, invoice.id) });
      }
    }
    const taken = h.fakes.payments.sent.length - charges;
    const returned = h.fakes.payments.refunds.length - refunds;
    expect.equal(taken - returned, 1, 'one payment is kept; a second charge, if the provider took one, is refunded at once');
    const kept = (await done(expect, rest(h, OWNER), P.TransactionList, { kind: 'payment', limit: 200 }, 'transactions')).transactions.filter((t) => t.invoiceId === invoice.id && t.status === 'succeeded');
    expect.equal(kept.length, 1, 'one payment is kept on the invoice');
    expect.equal((await readInvoice(h, expect, invoice.id)).amountPaid.amountMicros, invoice.total.amountMicros, 'the invoice is paid once');
  },
  'payments.invoice.pay.ac7': async ({ h, expect }) => {
    const { invoice } = await sentInvoice(h, expect, { extra: { issuedOn: day(-3), dueOn: day(-1) } });
    expect.equal((await readInvoice(h, expect, invoice.id)).status, 'overdue', 'it shows as overdue');
    const paid = await payAsVisitor(h, expect, invoice);
    expect.equal(paid.invoice.status, 'paid', 'and Ada can still pay it');
  },
  'payments.invoice.pay.ac8': async ({ h, expect }) => {
    const { invoice, payment, contactId } = await paidInvoice(h, expect);
    await done(expect, rest(h, ACME_ADMIN), C.ContactErase, { id: contactId }, 'erasing Ada');
    const kept = await readInvoice(h, expect, invoice.id);
    expect.equal([kept.status, kept.amountPaid.amountMicros], ['paid', invoice.total.amountMicros], 'the invoice stays as a financial record');
    const tx = (await done(expect, rest(h, OWNER), P.TransactionList, { kind: 'payment', limit: 200 }, 'transactions')).transactions;
    expect.ok(tx.some((t) => t.invoiceId === invoice.id && t.amount.amountMicros === payment.amount.amountMicros), 'and so does its payment and its ledger posting');
  },
  'payments.invoice.void.ac1': async ({ h, expect }) => {
    const { invoice } = await sentInvoice(h, expect);
    const voided = await done(expect, rest(h, ACME_USER), P.InvoiceVoid, { id: invoice.id }, 'voiding it');
    expect.equal([voided.status, voided.number], ['void', invoice.number], 'it shows as void with its number kept');
    await loggedBy(h, expect, invoice.id, ACME_USER, 'the void');
  },
  'payments.invoice.void.ac2': async ({ h, expect }) => {
    const { invoice } = await sentInvoice(h, expect);
    await withoutRight(h, 'payments', 'delete', async () => {
      for (const d of h.as('Sam', { subAccount: 'Acme' }).drivers) forbidden(expect, await call(d, P.InvoiceVoid, { id: invoice.id }), `over ${d.surface}`);
    });
    expect.equal((await readInvoice(h, expect, invoice.id)).status, 'sent', 'the invoice is unchanged');
  },
  'payments.invoice.void.ac3': async ({ h, expect }) => {
    const { invoice } = await sentInvoice(h, expect, { extra: { allowPartial: true } });
    await payAsVisitor(h, expect, invoice, { amount: { amountMicros: invoice.total.amountMicros / 2, currency: invoice.currency } });
    const message = refused(expect, await call(rest(h, ACME_USER), P.InvoiceVoid, { id: invoice.id }), 'invalid_input', 'voiding a half-paid invoice', 'id');
    mentions(expect, message, ['refund'], 'the error says to refund the payment instead');
  },
  'payments.invoice.void.ac4': async ({ h, expect }) => {
    const { invoice } = await sentInvoice(h, expect);
    const user = rest(h, ACME_USER);
    await done(expect, user, P.InvoiceVoid, { id: invoice.id }, 'voiding it');
    const last = await lastEntry(h, invoice.id);
    const message = refused(expect, await call(user, R.ActivityUndo, { entryId: last.id }), 'invalid_input', 'undoing the void', 'entryId');
    mentions(expect, message, ['undone'], 'the tool says voiding cannot be undone');
    expect.equal((await readInvoice(h, expect, invoice.id)).status, 'void', 'the invoice stays void');
  },
  'payments.invoice.void.ac5': async ({ h, expect }) => {
    const { invoice } = await sentInvoice(h, expect);
    const token = tokenOf(invoice.payUrl);
    await done(expect, rest(h, ACME_USER), P.InvoiceVoid, { id: invoice.id }, 'voided after she opened the page');
    const before = h.fakes.payments.sent.length;
    const message = refused(expect, await call(visitor(h), P.InvoicePay, { token, card: P.FAKE_CARD }), 'invalid_input', 'she pays', 'token');
    mentions(expect, message, ['void'], 'the page says the invoice is void');
    expect.equal(h.fakes.payments.sent.length, before, 'refused before any charge');
  },
  'payments.invoice.recurring.ac1': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const lines = [{ priceId: oneTime(await product(h, expect)).id, quantity: 1 }];
    const schedule = await done(
      expect,
      rest(h, ACME_USER),
      P.ScheduleCreate,
      { contactId: a.id, lines, interval: 'month', startsOn: '2026-12-01', timeZone: 'America/New_York', count: 3 },
      'scheduling a monthly invoice from 1 December 2026, 3 times',
    );
    expect.equal(schedule.upcoming, ['2026-12-01', '2027-01-01', '2027-02-01'], 'invoices go on 1 December, 1 January and 1 February, and none after');
  },
  'payments.invoice.recurring.ac4': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const lines = [{ priceId: oneTime(await product(h, expect)).id, quantity: 1 }];
    await withPaymentsRights(h, ['view'], async () => {
      for (const d of h.as('Sam', { subAccount: 'Acme' }).drivers) {
        forbidden(expect, await call(d, P.ScheduleCreate, { contactId: a.id, lines, interval: 'month', startsOn: '2026-12-01', timeZone: 'America/New_York' }), `over ${d.surface}`);
      }
    });
  },
  'payments.invoice.recurring.ac6': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const lines = [{ priceId: oneTime(await product(h, expect)).id, quantity: 1 }];
    const schedule = await done(
      expect,
      rest(h, ACME_USER),
      P.ScheduleCreate,
      { contactId: a.id, lines, interval: 'month', startsOn: '2027-01-31', timeZone: 'America/New_York', count: 3 },
      'a monthly schedule on the 31st, from 31 January 2027',
    );
    expect.equal(schedule.upcoming, ['2027-01-31', '2027-02-28', '2027-03-31'], "February's invoice is issued on the 28th, and March's on the 31st");
  },
  'payments.invoice.recurring.ac2': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const card = await savedCard(h, expect, a.id);
    const schedule = await weeklySchedule(h, expect, a.id, { paymentMethodId: card.id });
    const charges = h.fakes.payments.sent.length;
    const mails = h.fakes.email.sent.length;
    await passDays(h, 2);
    const [id] = await issuedInvoices(h, expect, schedule.id, 1, 'the next scheduled invoice to be issued');
    const invoice = await poll(async () => {
      const read = await readInvoice(h, expect, id ?? '');
      return read.status === 'paid' ? read : null;
    }, 'the issued invoice to be paid', 15_000).catch(async () => readInvoice(h, expect, id ?? ''));
    expect.equal(invoice.status, 'paid', 'it is charged to her card at once and marked paid');
    expect.equal(h.fakes.payments.sent.slice(charges).length, 1, 'one charge to her card');
    await poll(async () => (h.fakes.email.sent.slice(mails).some((m) => m.to.includes(a.email ?? '') && /receipt/i.test(JSON.stringify(m))) ? true : null), 'a receipt email to Ada', 15_000).catch(() => undefined);
    expect.ok(h.fakes.email.sent.slice(mails).some((m) => m.to.includes(a.email ?? '') && /receipt/i.test(JSON.stringify(m))), 'and she gets a receipt');
  },
  'payments.invoice.recurring.ac3': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const card = await savedCard(h, expect, a.id);
    const schedule = await weeklySchedule(h, expect, a.id, { paymentMethodId: card.id });
    declineNext(h);
    await passDays(h, 2);
    const [id] = await issuedInvoices(h, expect, schedule.id, 1, 'the next invoice to be issued');
    const invoice = await readInvoice(h, expect, id ?? '');
    expect.equal(invoice.status, 'sent', 'it stays sent');
    expect.ok(invoice.payUrl.length > 0, 'with a link for Ada to pay');
    const items = await poll(async () => {
      const found = await attentionAbout(h, expect, [invoice.id, a.id]);
      return found.length > 0 ? found : null;
    }, 'the failed payment in Needs attention', 15_000).catch(() => []);
    expect.ok(items.length > 0, 'Needs attention shows the failed payment');
  },
  'payments.invoice.recurring.ac5': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const schedule = await weeklySchedule(h, expect, a.id);
    await passDays(h, 2);
    const [first] = await issuedInvoices(h, expect, schedule.id, 1, 'the schedule to send its first invoice');
    const sent = await readInvoice(h, expect, first ?? '');
    const extra = { description: `Support ${Date.now()}`, unitAmount: usd(20), quantity: 1 };
    await done(expect, rest(h, ACME_USER), P.ScheduleUpdate, { id: schedule.id, lines: [...schedule.lines, extra] }, 'adding a line to the schedule');
    expect.equal((await readInvoice(h, expect, sent.id)).lines.map((l) => l.description), sent.lines.map((l) => l.description), 'the sent invoice is unchanged');
    await passDays(h, 7);
    const [, next] = await issuedInvoices(h, expect, schedule.id, 2, 'the next invoice to be issued');
    expect.ok((await readInvoice(h, expect, next ?? '')).lines.some((l) => l.description === extra.description), 'the next one has the new line');
  },
  'payments.invoice.reminder.ac1': async ({ h, expect }) => {
    await done(expect, rest(h, ACME_ADMIN), P.SettingsUpdate, { reminderDays: [3] }, 'reminding 3 days after the due date');
    const { invoice } = await dueTomorrow(h, expect);
    const to = ident(h, 'ada@example.com');
    const mark = h.fakes.email.sent.length;
    await passDays(h, 2);
    expect.equal(withPayLink(h, mark, to, invoice).length, 0, 'nothing goes before the 3 days pass');
    await passDays(h, 3);
    await poll(async () => (withPayLink(h, mark, to, invoice).length > 0 ? true : null), 'a reminder to Ada', 15_000).catch(() => undefined);
    expect.equal(withPayLink(h, mark, to, invoice).length, 1, 'one reminder email with the payment link goes to Ada');
  },
  'payments.invoice.reminder.ac2': async ({ h, expect }) => {
    await done(expect, rest(h, ACME_ADMIN), P.SettingsUpdate, { reminderDays: [3] }, 'reminding 3 days after the due date');
    const { invoice } = await dueTomorrow(h, expect);
    const to = ident(h, 'ada@example.com');
    await passDays(h, 3);
    const before = h.fakes.email.sent.length;
    const paid = await payAsVisitor(h, expect, invoice);
    expect.equal(paid.invoice.status, 'paid', 'Ada pays one day before the reminder is due');
    await poll(async () => (h.fakes.email.sent.length > before ? true : null), 'her receipt', 15_000).catch(() => undefined);
    const mark = h.fakes.email.sent.length;
    await passDays(h, 3);
    expect.equal(withPayLink(h, mark, to, invoice).length, 0, 'no reminder goes');
  },
  'payments.invoice.reminder.ac5': async ({ h, expect }) => {
    await done(expect, rest(h, ACME_ADMIN), P.SettingsUpdate, { lateFee: { amount: usd(25), afterDays: 7 } }, 'adding a late fee 7 days after the due date');
    const { invoice } = await dueTomorrow(h, expect);
    const before = await lastEntry(h, invoice.id);
    await passDays(h, 9);
    const fees = async () => (await readInvoice(h, expect, invoice.id)).lines.filter((l) => l.kind === 'late-fee');
    await poll(async () => ((await fees()).length > 0 ? true : null), 'the late fee', 15_000).catch(() => undefined);
    const after = await readInvoice(h, expect, invoice.id);
    expect.equal(after.lines.filter((l) => l.kind === 'late-fee').map((l) => l.unitAmount.amountMicros * l.quantity), [usd(25).amountMicros], 'the fee is added as its own line');
    expect.equal(after.total.amountMicros, invoice.total.amountMicros + usd(25).amountMicros, 'the total rises by the fee');
    expect.ok((await lastEntry(h, invoice.id)).id !== before.id, 'the Activity log records it');
    await passDays(h, 3);
    expect.equal((await fees()).length, 1, 'once');
  },
  'payments.invoice.reminder.ac3': async ({ h, expect }) => {
    await done(expect, rest(h, ACME_ADMIN), P.SettingsUpdate, { reminderDays: [3] }, 'reminding 3 days after the due date');
    await withoutRight(h, 'payments', 'manage-settings', async () => {
      for (const d of h.as('Sam', { subAccount: 'Acme' }).drivers) forbidden(expect, await call(d, P.SettingsUpdate, { reminderDays: [1] }), `over ${d.surface}`);
    });
  },
  'payments.invoice.reminder.ac4': async ({ h, expect }) => {
    const message = refused(expect, await call(rest(h, ACME_ADMIN), P.SettingsUpdate, { lateFee: { amount: usd(-5), afterDays: 7 } }), 'invalid_input', 'a negative late fee', 'lateFee.amount');
    mentions(expect, message, ['fee'], 'the error names the fee');
  },
  'payments.invoice.pay.ac9': async ({ h, expect }) => {
    const before = await invoiceFigures(h, expect, "Acme's User reads the invoice figures before");
    const { invoice } = await sentInvoice(h, expect, { extra: { allowPartial: true, issuedOn: clockDay(h, -10), dueOn: clockDay(h, -3) } });
    const half = { amountMicros: invoice.total.amountMicros / 2, currency: invoice.currency };
    const paid = await payAsVisitor(h, expect, invoice, { amount: half });
    const owed = paid.invoice.amountDue.amountMicros;
    expect.ok(owed > 0, `Ada paid half of an invoice due three days ago, ${owed} still owed`);
    const after = await invoiceFigures(h, expect, "Acme's User reads the invoice figures after");
    expect.equal(
      { due: after.due.count - before.due.count, overdue: after.overdue.count - before.overdue.count },
      { due: 0, overdue: 1 },
      'past its due date and still owing, it counts under Overdue, never Due',
    );
    expect.equal(figureTotal(after.overdue, invoice.currency) - figureTotal(before.overdue, invoice.currency), owed, 'Overdue grows by what is still owed');
  },
} satisfies Bindings;

function signedPayment(paymentId: string, amountMicros: number, currency: string, invoiceId: string): { payload: string; signature: string } {
  const { payload, signature } = signed({ type: 'payment.succeeded', data: { paymentId, amountMicros, currency, invoiceId } });
  return { payload, signature };
}
