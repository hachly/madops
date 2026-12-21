// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import type { TenantContext } from '@mados/shared';
import { afterAll, afterEach, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Harness, type Outcome } from '../src/index.ts';
import { AGENCY, onPlan, passPeriod, touch } from './attack-billing.ts';
import { allDay, calendar, resource, userId } from './attack-calendars.ts';
import { connectNumber, phone, postEvent, postTwilio, stored, twilioInbound } from './attack-conversations.ts';
import { fund, notify, readySender, report } from './attack-email.ts';
import { CARD, connect, deliver, deliverRaw, payOnPage, readInvoice, sentInvoice, signed, visitor, type FakeEvent, type Invoice, type Payment } from './attack-payments.ts';
import { tagNamesOf } from './attack-records.ts';
import { enrollmentRows, key, live, tag } from './attack-workflows.ts';
import { CEDAR, CEDAR_ADMIN, DAY, HOUR, MINUTE, OWNER, account, bringBack, cedarId, inTrash, ok, rest, sleep, subWallet, until, usd, whileInTrash } from './attack-deleted-sub-account.ts';

const LOOK = 'payments.charges.look';
const ABANDON = 'payments.checkouts.abandon';

let h: Harness;
let number: { id: string; number: string };
let from = '';
let cedarPay = '';

beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  await fund(h, CEDAR);
  number = await connectNumber(h, CEDAR);
  const sender = await readySender(h, CEDAR);
  ok(await rest(h, CEDAR_ADMIN, CEDAR).call('email-senders.update', { id: sender.id, default: 'sub-account' }), "making it Cedar's default sender");
  from = sender.address;
  cedarPay = (await connect(h, { subAccount: CEDAR })).id;
}, 10 * MINUTE);
afterAll(async () => {
  await h?.close();
});
afterEach(async () => {
  if (await inTrash(h)) await bringBack(h);
});

const d = () => rest(h, OWNER, CEDAR);
const word = (what: string) => `${what}${randomUUID().slice(0, 6)}`;
const said = (outcome: Outcome): string => (outcome.ok ? 'ok' : outcome.error.code);
const person = async (firstName: string) => {
  const to = phone();
  const email = `${word('p')}@example.com`;
  const id = ok<{ id: string }>(await d().call('contacts.create', { firstName, phone: to, email }), `adding ${firstName} in Cedar`).id;
  return { id, phone: to, email };
};
const textIn = async (sender: string, body: string) => (await h.fakes.sms.receive({ from: sender, to: number.number, body })).status;
const twoHundreds = (status: number) => status >= 200 && status < 300;

async function eventsLost<T>(work: () => Promise<T>): Promise<T> {
  const fakes = h.fakes;
  const real = fakes.webhook.bind(fakes);
  fakes.webhook = (provider, build) => (provider === 'fake' || provider === 'fake-b' ? Promise.resolve({ status: 200 }) : real(provider, build));
  try {
    return await work();
  } finally {
    fakes.webhook = real;
  }
}

async function ledgerOf(paymentId: string): Promise<{ payment: string; refunded: number; refunds: string[]; disputes: string[] }> {
  const { rows } = await h.pools.admin.query<{ status: string; refunded: string }>('SELECT status, refunded_micros::text AS refunded FROM payments.payments WHERE id = $1', [paymentId]);
  const refunds = await h.pools.admin.query<{ status: string; amount: string }>('SELECT status, amount_micros::text AS amount FROM payments.refunds WHERE payment_id = $1 AND deleted_at IS NULL ORDER BY created_at, id', [paymentId]);
  const disputes = await h.pools.admin.query<{ stage: string; amount: string }>('SELECT stage, amount_micros::text AS amount FROM payments.payment_disputes WHERE payment_id = $1', [paymentId]);
  return {
    payment: rows[0]?.status ?? 'missing',
    refunded: Number(rows[0]?.refunded ?? 0),
    refunds: refunds.rows.map((r) => `${r.status} ${Number(r.amount) / 1_000_000}`),
    disputes: disputes.rows.map((r) => `${r.stage} ${Number(r.amount) / 1_000_000}`),
  };
}

interface Pending {
  invoice: Invoice;
  paymentId: string;
  charge: string;
  accountId: string;
}

async function pendingInvoice(subAccount = CEDAR): Promise<Pending> {
  const { invoice } = await sentInvoice(h, { subAccount });
  const before = h.fakes.payments.sent.length;
  h.fakes.payments.unknownNext();
  const paid = ok<{ payment: Payment }>(await payOnPage(h, invoice, {}, subAccount), `paying an invoice of ${subAccount} with a card the provider cannot answer for yet`);
  const charge = h.fakes.payments.sent[before]?.id ?? '';
  if (paid.payment.status !== 'processing' || charge === '') throw new Error(`the payment is not kept pending: ${JSON.stringify(paid.payment)}`);
  return { invoice, paymentId: paid.payment.id, charge, accountId: invoice.paymentAccountId ?? '' };
}

async function payingPending(checkoutId: string): Promise<string> {
  h.fakes.payments.unknownNext();
  ok(await visitor(h, CEDAR).call('payments.checkouts.complete', { id: checkoutId, card: CARD }, { operationId: randomUUID() }), 'paying the checkout');
  const { rows } = await h.pools.admin.query<{ id: string; status: string }>(`SELECT id::text, status FROM payments.payments WHERE checkout_id = $1 AND method = 'card'`, [checkoutId]);
  const payment = rows[0];
  if (rows.length !== 1 || payment?.status !== 'processing') throw new Error(`the checkout's payment is not kept pending: ${JSON.stringify(rows)}`);
  return payment.id;
}

const taken = (outcome: Outcome): string => (outcome.ok ? ((outcome.data as { applied: boolean }).applied ? 'applied' : 'taken, nothing applied') : outcome.error.code);

async function leftToTheLook(paymentId: string): Promise<string> {
  return eventsLost(async () => {
    h.fakes.payments.settleUnknown();
    for (let i = 0; i < 8 && (await ledgerOf(paymentId)).payment === 'processing'; i++) await h.clock.advance(3 * MINUTE);
    return (await ledgerOf(paymentId)).payment;
  });
}

const due = (type: string) => ({ eventId: randomUUID(), type, recordKind: null, recordId: null, data: {}, activityId: null, occurredAt: new Date(h.clock.now()).toISOString() });
async function asJob(tool: string, type: string, subAccountId = cedarId(h)): Promise<string> {
  const tenant: TenantContext = { accountId: h.world.account('Harbor').id, subAccountId, principal: { kind: 'system', id: 'triggers' }, permissionVersion: 1 };
  const out = await h.runtime.run(tool, due(type), { tenant, surface: 'rest' });
  return out.ok ? 'ok' : out.error.code;
}

describe("the payment provider's word for a Sub-account in the trash", () => {
  const ONCE = ['applied', 'taken, nothing applied'];
  const AFTER = { payment: 'succeeded', refunded: 30_000_000, refunds: ['succeeded 30'], disputes: ['created 70'] };

  async function threeEvents(p: Pending) {
    const events: Record<'paid' | 'refund' | 'dispute', FakeEvent> = {
      paid: { type: 'payment.succeeded', data: { paymentId: p.charge, amountMicros: 100_000_000, currency: 'USD' } },
      refund: { type: 'refund.succeeded', data: { paymentId: p.charge, refundId: `re_dashboard_${randomUUID()}`, amountMicros: 30_000_000, currency: 'USD' } },
      dispute: { type: 'dispute.created', data: { paymentId: p.charge, amountMicros: 70_000_000, feeMicros: 15_000_000, currency: 'USD' } },
    };
    const sent = { paid: signed(events.paid), refund: signed(events.refund), dispute: signed(events.dispute) };
    const before = await ledgerOf(p.paymentId);
    const first = { paid: '', refund: '', dispute: '' };
    const again = { paid: '', refund: '', dispute: '' };
    for (const which of ['paid', 'refund', 'dispute'] as const) first[which] = taken(await deliverRaw(h, p.accountId, sent[which].payload, sent[which].signature));
    const afterOnce = await ledgerOf(p.paymentId);
    for (const which of ['paid', 'refund', 'dispute'] as const) again[which] = taken(await deliverRaw(h, p.accountId, sent[which].payload, sent[which].signature));
    return { before, deliveries: { paid: [first.paid, again.paid], refund: [first.refund, again.refund], dispute: [first.dispute, again.dispute] }, afterOnce, afterTwice: await ledgerOf(p.paymentId) };
  }
  const expected = { before: { payment: 'processing', refunded: 0, refunds: [], disputes: [] }, deliveries: { paid: ONCE, refund: ONCE, dispute: ONCE }, afterOnce: AFTER, afterTwice: AFTER };
  async function asStaffRead(p: Pending) {
    const invoice = await readInvoice(h, p.invoice.id, CEDAR);
    const payment = ok<{ status: string; refunded: { amountMicros: number }; dispute: { stage: string; lost: boolean } | null }>(await d().call('payments.payments.get', { id: p.paymentId }), 'reading the payment');
    return { paidInFull: invoice.amountPaid.amountMicros === invoice.total.amountMicros, refunded: invoice.amountRefunded.amountMicros, payment: payment.status, paymentRefunded: payment.refunded.amountMicros, dispute: payment.dispute };
  }
  const READ = { paidInFull: true, refunded: 30_000_000, payment: 'succeeded', paymentRefunded: 30_000_000, dispute: { stage: 'created', lost: false } };

  it('payment.succeeded, refund.succeeded and dispute.created are each applied in the trash, once: the invoice is paid, the refund is on it and the dispute is recorded, and the same event sent again changes nothing', async () => {
    try {
      const standing = await pendingInvoice();
      expect(await threeEvents(standing), 'guard: while Cedar stands, each event applies once').toEqual(expected);
      expect(await asStaffRead(standing), 'guard: while Cedar stands, its staff read the invoice paid, 30 USD refunded and the dispute').toEqual(READ);

      const frozen = await pendingInvoice();
      await whileInTrash(h, async () => {
        expect(await threeEvents(frozen), 'in the trash, each event applies once').toEqual(expected);
      });
      expect(await asStaffRead(frozen), 'restored, its staff read the invoice paid, 30 USD refunded and the dispute').toEqual(READ);
    } finally {
      h.fakes.payments.settleUnknown();
    }
  }, 6 * MINUTE);

  it("a pending charge the provider never sent word of is settled by the platform's look while the Sub-account is in the trash, and its invoice is paid once restored", async () => {
    const standing = await pendingInvoice();
    expect(await leftToTheLook(standing.paymentId), 'guard: while Cedar stands, the look settles a charge whose event was lost').toBe('succeeded');

    const frozen = await pendingInvoice();
    await whileInTrash(h, async () => {
      expect(await leftToTheLook(frozen.paymentId), 'in the trash, the look settles it on what the provider answers').toBe('succeeded');
    });
    const invoice = await readInvoice(h, frozen.invoice.id, CEDAR);
    expect({ status: invoice.status, due: invoice.amountDue.amountMicros }, 'restored, its invoice is paid').toEqual({ status: 'paid', due: 0 });
  }, 8 * MINUTE);

  it("a pending charge the provider never sent word of is settled by the platform's look while its Sub-account is paused", async () => {
    const paused = await pendingInvoice();
    ok(await account(h).call('clients.pause', { id: cedarId(h) }), 'pausing Cedar');
    try {
      expect(await leftToTheLook(paused.paymentId), 'paused, the look settles it').toBe('succeeded');
    } finally {
      ok(await account(h).call('clients.resume', { id: cedarId(h) }), 'resuming Cedar');
    }
    expect((await readInvoice(h, paused.invoice.id, CEDAR)).status, 'resumed, its invoice is paid').toBe('paid');
  }, 6 * MINUTE);

  it("a booking's checkout payment the provider never sent word of is found by the look in the trash, and the booking is booked", async () => {
    const room = await resource(h, 'UTC', allDay('UTC'), d());
    const cal = await calendar(
      h,
      { timeZone: 'UTC', durationMinutes: 60, slotIntervalMinutes: 60, resources: { pick: 'all', resourceIds: [room] }, payment: { price: usd(60), deposit: null, paymentAccountId: cedarPay, holdSeconds: 6 * 3_600, refundFullHoursBefore: null, chargeRestHoursBefore: null } },
      d(),
    );
    let day = 3;
    const heldAndPaying = async () => {
      const who = await person('Vis');
      const linkToken = ok<{ token: string }>(await d().call('calendars.links.create', { calendarId: cal.id, contactId: who.id }), 'a one-time link').token;
      const start = new Date(Math.ceil((h.clock.now() + day++ * DAY) / HOUR) * HOUR).toISOString();
      const held = ok<{ id: string; status: string; checkout: { id: string } | null }>(await visitor(h, CEDAR).call('calendars.bookings.create', { calendarId: cal.id, linkToken, person: { firstName: 'Vee' }, start }), 'holding the hour');
      const checkoutId = held.checkout?.id ?? '';
      if (held.status !== 'held' || checkoutId === '') throw new Error(`the booking is not held for its payment: ${JSON.stringify(held)}`);
      return { bookingId: held.id, paymentId: await payingPending(checkoutId) };
    };
    const bookingStatus = async (id: string) => (await h.pools.admin.query<{ status: string }>('SELECT status FROM bookings WHERE id = $1', [id])).rows[0]?.status ?? 'missing';

    const standing = await heldAndPaying();
    expect({ payment: await leftToTheLook(standing.paymentId), booking: await bookingStatus(standing.bookingId) }, 'guard: while Cedar stands, the look finds the payment and the booking is booked').toEqual({ payment: 'succeeded', booking: 'booked' });

    const frozen = await heldAndPaying();
    await whileInTrash(h, async () => {
      expect({ payment: await leftToTheLook(frozen.paymentId), booking: await bookingStatus(frozen.bookingId) }, 'in the trash, the look finds the payment and tells the Calendar').toEqual({ payment: 'succeeded', booking: 'booked' });
    });
    expect(ok<{ status: string }>(await d().call('calendars.bookings.get', { id: frozen.bookingId }), 'reading the booking').status, 'restored, the booking is booked').toBe('booked');
  }, 8 * MINUTE);

  it("a form's checkout payment the provider never sent word of is found by the look in the trash, and the submission is saved", async () => {
    const kit = ok<{ prices: { id: string }[] }>(await d().call('payments.products.create', { name: word('Starter kit '), prices: [{ amount: usd(20) }] }), 'a product in Cedar');
    const fields = [
      { key: 'email', label: 'Email', type: 'email', mapTo: 'contact.email', required: true },
      { key: 'kit', label: 'Starter kit', type: 'payment', payment: { priceIds: [kit.prices[0]?.id ?? ''] } },
    ];
    const form = ok<{ id: string }>(await d().call('sites.forms.create', { name: word('Checkout '), fields, paymentAccountId: cedarPay }), 'a form with a payment field');
    ok(await d().call('sites.forms.update', { id: form.id, publish: true }), 'publishing the form');
    const submittedAndPaying = async () => {
      const sent = ok<{ status: string; checkoutId: string | null }>(await visitor(h, CEDAR).call('sites.forms.submit', { formId: form.id, answers: { email: `${word('buyer-')}@example.com`, kit: true } }), 'submitting the form');
      const checkoutId = sent.checkoutId ?? '';
      if (sent.status !== 'awaiting-payment' || checkoutId === '') throw new Error(`the answers do not wait for a payment: ${JSON.stringify(sent)}`);
      return { checkoutId, paymentId: await payingPending(checkoutId) };
    };
    const savedAsPaid = async (checkoutId: string) => (await h.pools.admin.query<{ paid: boolean }>('SELECT paid_at IS NOT NULL AS paid FROM sites_form_checkouts WHERE checkout_id = $1', [checkoutId])).rows[0]?.paid ?? null;
    const finished = async () => ok<{ counts: { finished: number } }>(await d().call('sites.submissions.list', { formId: form.id }), "listing the form's submissions").counts.finished;

    const standing = await submittedAndPaying();
    expect({ payment: await leftToTheLook(standing.paymentId), saved: await savedAsPaid(standing.checkoutId), finished: await finished() }, 'guard: while Cedar stands, the look finds the payment and the submission is saved').toEqual({ payment: 'succeeded', saved: true, finished: 1 });

    const frozen = await submittedAndPaying();
    await whileInTrash(h, async () => {
      expect({ payment: await leftToTheLook(frozen.paymentId), saved: await savedAsPaid(frozen.checkoutId) }, 'in the trash, the look finds the payment and tells the form').toEqual({ payment: 'succeeded', saved: true });
    });
    expect(await finished(), 'restored, both submissions are saved').toBe(2);
  }, 8 * MINUTE);
});

describe('forged, misdirected and unsigned events for a Sub-account in the trash', () => {
  it("an event for a Sub-account in the trash that another Sub-account's or Account's provider account signs, a wrongly signed one and an unsigned one are refused and write nothing; the rightly signed ones land, and nothing of them shows to another Sub-account's or Account's User", async () => {
    const birchPay = (await connect(h, { subAccount: 'Birch' })).id;
    const juniperPay = (await connect(h, { subAccount: 'Juniper', who: 'Owner of Juniper' })).id;
    const birchNumber = await connectNumber(h, 'Birch');
    const cedarAtProvider = (await h.pools.admin.query<{ id: string }>('SELECT provider_account_id AS id FROM payments.accounts WHERE id = $1', [cedarPay])).rows[0]?.id ?? '';
    expect(cedarAtProvider, "guard: Cedar's Payment account has an account at the provider").not.toBe('');
    const pending = await pendingInvoice();
    const bea = await person('Bea');
    const to = `${word('forged-')}@example.com`;
    const email = ok<{ id: string }>(await d().call('email.send', { to, from, subject: 'Hello', text: 'Hello there.', purpose: 'informational:notice' }), `emailing ${to} from Cedar`);
    const providerId = await until(async () => (await h.pools.admin.query<{ id: string | null }>('SELECT provider_id AS id FROM email_messages WHERE id = $1', [email.id])).rows[0]?.id ?? null, `the provider taking the email to ${to}`);
    const suppressions = async () => Number((await h.pools.admin.query<{ n: string }>('SELECT count(*) AS n FROM email_suppressions WHERE email_id = $1', [email.id])).rows[0]?.n);
    const cedarToken = h.fakes.sms.account(number.number).authToken;
    const birchToken = h.fakes.sms.account(birchNumber.number).authToken;
    expect(birchToken, "guard: Birch's number is on a carrier account of its own").not.toBe(cedarToken);
    const forgedText = word('forged text ');
    const realText = word('real text ');
    const paid = { paymentId: pending.charge, amountMicros: 100_000_000, currency: 'USD' };
    const untouched = { payment: 'processing', refunded: 0, refunds: [], disputes: [] };

    try {
      await whileInTrash(h, async () => {
        const named = { ...paid, account: cedarAtProvider };
        const misdirected = {
          "naming Cedar's provider account, for Birch's Payment account": said(await deliver(h, birchPay, { type: 'payment.succeeded', data: named })),
          "naming Cedar's provider account, for Juniper's Payment account": said(await deliver(h, juniperPay, { type: 'payment.succeeded', data: named })),
        };
        expect(misdirected, "an event of Cedar's own provider account is not taken for another's Payment account").toEqual({
          "naming Cedar's provider account, for Birch's Payment account": 'unauthenticated',
          "naming Cedar's provider account, for Juniper's Payment account": 'unauthenticated',
        });
        for (const other of [birchPay, juniperPay]) {
          for (const type of ['payment.succeeded', 'refund.succeeded', 'dispute.created']) await deliver(h, other, { type, data: { ...paid, refundId: `re_${randomUUID()}` } });
        }
        const wrong = signed({ type: 'payment.succeeded', data: paid }, 'not-the-secret');
        const unsigned = signed({ type: 'payment.succeeded', data: paid });
        const refusedPayments = { wronglySigned: said(await deliverRaw(h, cedarPay, wrong.payload, wrong.signature)), unsigned: said(await deliverRaw(h, cedarPay, unsigned.payload, '')) };
        expect(refusedPayments.wronglySigned, 'a wrongly signed payment event').toBe('unauthenticated');
        expect(refusedPayments.unsigned, 'an unsigned payment event').not.toBe('ok');
        expect(await ledgerOf(pending.paymentId), "none of them touched Cedar's payment").toEqual(untouched);

        const params = twilioInbound(h, bea.phone, number.number, forgedText);
        const texts = {
          "signed by Birch's carrier account": (await postTwilio(h, params, birchToken)).status,
          'wrongly signed': (await postTwilio(h, params, 'not-the-token')).status,
          unsigned: (await postEvent(h, JSON.stringify(params), {})).status,
        };
        expect(Object.values(texts).some(twoHundreds), `the forged texts were answered ${JSON.stringify(texts)}`).toBe(false);
        expect(await stored(h, forgedText), 'no forged text is stored').toEqual([]);

        const forgedComplaint = await notify(h, report(providerId, 'complained'), CEDAR, 'Acme');
        expect({ taken: forgedComplaint.status === 200, suppressions: await suppressions() }, `a complaint signed with another Sub-account's secret (${forgedComplaint.status})`).toEqual({ taken: false, suppressions: 0 });

        const landed = {
          payment: taken(await deliver(h, cedarPay, { type: 'payment.succeeded', data: paid })),
          text: twoHundreds((await postTwilio(h, twilioInbound(h, bea.phone, number.number, realText), cedarToken)).status),
          complaint: (await notify(h, report(providerId, 'complained'), CEDAR)).status,
        };
        expect({ ...landed, ledger: (await ledgerOf(pending.paymentId)).payment, stored: (await stored(h, realText)).length, suppressions: await suppressions() }, 'rightly signed, each lands in the trash').toEqual({
          payment: 'applied',
          text: true,
          complaint: 200,
          ledger: 'succeeded',
          stored: 1,
          suppressions: 1,
        });

        const message = (await stored(h, realText))[0];
        const contactOfText = message?.contact_id ?? '';
        const strangers = { "Birch's Admin": rest(h, 'Birch Admin', 'Birch'), "Juniper's Owner": rest(h, 'Owner of Juniper', 'Juniper') };
        for (const [who, driver] of Object.entries(strangers)) {
          expect(
            {
              payment: said(await driver.call('payments.payments.get', { id: pending.paymentId })),
              message: said(await driver.call('conversations.messages.get', { id: message?.id ?? '' })),
              contact: said(await driver.call('contacts.get', { id: contactOfText })),
            },
            `${who} reading what landed in Cedar`,
          ).toEqual({ payment: 'not_found', message: 'not_found', contact: 'not_found' });
        }
      });
    } finally {
      h.fakes.payments.settleUnknown();
    }
  }, 8 * MINUTE);
});

describe('what a person sends a Sub-account in the trash', () => {
  it("a text to its number is answered 2xx and kept in its Conversation; in the trash it starts no Enrollment, no Live AI agent turn, no send and no Notification, in the Sub-account or the Account's own list", async () => {
    const admin = rest(h, CEDAR_ADMIN, CEDAR);
    const owner = userId(h, OWNER);
    const notified = async (mark: string) => {
      const listed = ok<{ notifications: { body: string }[] }>(await account(h).call('notifications.list', { limit: 200 }), "the Owner's Notifications at Account scope");
      const { rows } = await h.pools.admin.query<{ n: string; of: string }>('SELECT count(*) AS n, count(*) FILTER (WHERE body LIKE $2) AS of FROM platform_inbox WHERE user_id = $1', [owner, `%${mark}%`]);
      return { kept: Number(rows[0]?.n), keptOfIt: Number(rows[0]?.of), listedOfIt: listed.notifications.filter((n) => n.body.includes(mark)).length };
    };

    const bea = await person('Bea');
    const hello = word('hello ');
    expect(twoHundreds(await textIn(bea.phone, hello)), "guard: Bea's first text is taken").toBe(true);
    const conversationId = (await stored(h, hello))[0]?.conversation_id ?? '';
    ok(await admin.call('conversations.assign', { id: conversationId, assigneeId: owner }), 'assigning it to the Owner');
    const told = word('told ');
    await textIn(bea.phone, told);
    await until(async () => ((await notified(told)).listedOfIt === 1 ? true : null), "guard: while Cedar stands, the Owner's Notification of her next text");
    expect(await notified(told), 'guard: it is kept once and listed once').toMatchObject({ keptOfIt: 1, listedOfIt: 1 });

    const mark = word('texted');
    const step = tag(mark);
    const wf = await live(h, { format: 1, triggers: [{ id: key('t'), kind: 'message.received', options: {}, filter: null, start: step.id }], steps: [step], settings: {} }, d());
    const agent = ok<{ id: string }>(await admin.call('live-ai-agents.create', { name: word('Front desk '), instructions: { prompt: 'Answer questions about Cedar politely.' } }), 'a Live AI agent in Cedar');
    ok(await admin.call('live-ai-agents.channels.set', { id: agent.id, channelAccountIds: [number.id] }), "putting it on Cedar's number");
    ok(await admin.call('live-ai-agents.publish', { id: agent.id }), 'publishing it');
    try {
      const ada = await person('Ada');
      const calls = h.fakes.ai.calls.length;
      h.fakes.ai.script([{ text: 'Yes, from 9 to 1.' }]);
      await textIn(ada.phone, 'Are you open on Saturday?');
      await h.engine?.settle();
      await until(() => (h.fakes.sms.sent.some((m) => m.to === ada.phone) ? true : null), "guard: while Cedar stands, the agent's answer reaching Ada");
      await until(async () => ((await tagNamesOf(h, ada.id)).includes(mark) ? true : null), 'guard: while Cedar stands, the workflow tagging Ada');
      expect(h.fakes.ai.calls.length, 'guard: the model was asked').toBeGreaterThan(calls);

      const frozen = word('frozen ');
      await whileInTrash(h, async () => {
        await h.engine?.settle();
        await sleep(1_000);
        const before = { model: h.fakes.ai.calls.length, texts: h.fakes.sms.sent.length, emails: h.fakes.email.sent.length, notified: await notified(frozen) };
        h.fakes.ai.script([{ text: 'We are open.' }]);
        const answered = await textIn(bea.phone, frozen);
        await h.engine?.settle();
        await h.clock.advance(5 * MINUTE);
        await sleep(1_500);
        const after = await notified(frozen);
        expect(
          {
            carrierAnswered2xx: twoHundreds(answered),
            keptIn: (await stored(h, frozen)).map((m) => m.conversation_id),
            enrollments: (await enrollmentRows(h, wf.id, bea.id)).length,
            tagged: (await tagNamesOf(h, bea.id)).includes(mark),
            modelAsked: h.fakes.ai.calls.length - before.model,
            textsSent: h.fakes.sms.sent.length - before.texts,
            emailsSent: h.fakes.email.sent.length - before.emails,
            notificationsOfIt: after.keptOfIt,
            notificationsOfAnything: after.kept - before.notified.kept,
          },
          `in the trash (the carrier was answered ${answered})`,
        ).toEqual({ carrierAnswered2xx: true, keptIn: [conversationId], enrollments: 0, tagged: false, modelAsked: 0, textsSent: 0, emailsSent: 0, notificationsOfIt: 0, notificationsOfAnything: 0 });
      });
      expect(await notified(frozen), "restored, the Owner's list at Account scope holds no Notification of it either").toMatchObject({ keptOfIt: 0, listedOfIt: 0 });
      const read = ok<{ messages: { body: string; direction: string }[] }>(await d().call('conversations.messages.list', { conversationId, limit: 100 }), "reading Bea's Conversation");
      expect(read.messages.filter((m) => m.body === frozen).map((m) => m.direction), 'restored, the text she sent in the trash is in her Conversation').toEqual(['inbound']);
    } finally {
      h.fakes.ai.script([]);
      ok(await admin.call('live-ai-agents.channels.set', { id: agent.id, channelAccountIds: [] }), "taking the agent off Cedar's number");
    }
  }, 8 * MINUTE);

  it("a STOP texted in the trash records the withdrawal and the carrier's block, and a text to that Contact once restored is refused for it", async () => {
    const kinds = async (contactId: string) => ok<{ entries: { kind: string }[] }>(await d().call('consent.list', { contactId }), 'reading the consent ledger').entries.map((e) => e.kind);
    const both = async (contactId: string) => {
      const found = await kinds(contactId);
      return { withdrawal: found.includes('withdrawal'), carrierBlock: found.includes('carrier-block') };
    };
    const texted = async (who: { id: string }) => ok<{ status: string }>(await d().call('conversations.send', { contactId: who.id, channel: 'sms', channelAccountId: number.id, body: 'Your order is ready.', purpose: 'informational:notice' }), 'texting the Contact').status;

    const ada = await person('Ada');
    expect(twoHundreds(await textIn(ada.phone, 'STOP')), "guard: while Cedar stands, Ada's STOP is taken").toBe(true);
    expect(await both(ada.id), "guard: while Cedar stands, a STOP is a withdrawal and the carrier's block").toEqual({ withdrawal: true, carrierBlock: true });
    const cy = await person('Cy');
    expect(await texted(cy), 'guard: a text to a Contact who sent no STOP is not blocked').not.toBe('blocked');

    const bea = await person('Bea');
    const answered = await whileInTrash(h, () => textIn(bea.phone, 'STOP'));
    expect({ carrierAnswered2xx: twoHundreds(answered), ...(await both(bea.id)), textAfter: await texted(bea) }, `restored, the STOP that arrived in the trash (answered ${answered})`).toEqual({
      carrierAnswered2xx: true,
      withdrawal: true,
      carrierBlock: true,
      textAfter: 'blocked',
    });
  }, 6 * MINUTE);

  it('a hard bounce and a complaint reported in the trash each suppress their address, and an email to either once restored is refused', async () => {
    const send = async (to: string) => ok<{ id: string; status: string }>(await d().call('email.send', { to, from, subject: 'Hello', text: 'Hello there.', purpose: 'informational:notice' }), `emailing ${to} from Cedar`);
    const handed = async (to: string) => {
      await send(to);
      return (await until(() => h.fakes.email.sent.find((m) => m.to.includes(to)) ?? null, `the provider taking the email to ${to}`)).id;
    };
    const reasons = async (to: string) => ok<{ suppressions: { reason: string }[] }>(await d().call('email-suppressions.list', { address: to }), `listing ${to}'s suppressions`).suppressions.map((x) => x.reason);
    const fresh = () => `${word('mail-')}@example.com`;

    const standing = fresh();
    await h.fakes.email.report(await handed(standing), 'bounced', { bounce: 'permanent-other' });
    expect(await reasons(standing), 'guard: while Cedar stands, a hard bounce suppresses the address').toEqual(['bounce']);
    expect((await send(standing)).status, 'guard: while Cedar stands, the next email to it is blocked').toBe('blocked');

    const bounced = fresh();
    const complained = fresh();
    const [bounceOf, complaintOf] = [await handed(bounced), await handed(complained)];
    await whileInTrash(h, async () => {
      await h.fakes.email.report(bounceOf, 'bounced', { bounce: 'permanent-other' });
      await h.fakes.email.report(complaintOf, 'complained');
    });
    expect({ bounce: await reasons(bounced), complaint: await reasons(complained), toBounced: (await send(bounced)).status, toComplained: (await send(complained)).status }, 'restored').toEqual({
      bounce: ['bounce'],
      complaint: ['complaint'],
      toBounced: 'blocked',
      toComplained: 'blocked',
    });
  }, 6 * MINUTE);
});

describe('who is let into a Sub-account in the trash', () => {
  it("a User, a Connected assistant, a key, an App and a platform job's tool that is not marked settles are answered not found there; the look, marked settles, is let in", async () => {
    const madeKey = ok<{ key: { id: string }; secret: string }>(await account(h).call('keys.create', { name: word('trash '), kind: 'scoped', rights: { contacts: ['view'] } }), 'an Account-level key');
    const developerApp = ok<{ id: string }>(await account(h).call('developer-apps.create', { name: word('Reach '), redirectUris: ['https://apps.example/callback'], scopes: ['contacts.view'] }), 'registering a developer app').id;
    const installed = ok<{ app: { id: string } | null; credential: { token: string } | null }>(await rest(h, CEDAR_ADMIN, CEDAR).call('apps.install', { developerAppId: developerApp }), 'an App on Cedar');
    const app = { id: installed.app?.id ?? '', secret: installed.credential?.token ?? '' };
    const callers = async () => ({
      "Cedar's Admin": said(await rest(h, CEDAR_ADMIN, CEDAR).call('contacts.list', {})),
      "Harbor's Owner": said(await d().call('contacts.list', {})),
      "the Owner's Connected assistant": said(await h.assistant(OWNER, { subAccount: CEDAR }).driver('mcp').call('contacts.list', {})),
      'a key': said(await h.app({ id: madeKey.key.id, secret: madeKey.secret }, { subAccount: CEDAR }).driver('rest').call('contacts.list', {})),
      'an App': said(await h.app(app, { subAccount: CEDAR }).driver('rest').call('contacts.list', {})),
      [`the platform's job, ${ABANDON}`]: await asJob(ABANDON, 'payments.checkouts-abandon'),
      [`the platform's job, ${LOOK}`]: await asJob(LOOK, 'payments.charges-look'),
    });
    const each = (answer: string, look: string, ownStaff = answer) => ({
      "Cedar's Admin": ownStaff,
      "Harbor's Owner": answer,
      "the Owner's Connected assistant": answer,
      'a key': answer,
      'an App': answer,
      [`the platform's job, ${ABANDON}`]: answer,
      [`the platform's job, ${LOOK}`]: look,
    });
    expect(await callers(), 'guard: while Cedar stands, each of them is answered').toEqual(each('ok', 'ok'));
    await whileInTrash(h, async () => {
      expect(await callers(), 'in the trash').toEqual(each('not_found', 'ok', 'unauthenticated'));
    });
    expect(await callers(), 'restored, each of them is answered again').toEqual(each('ok', 'ok'));
  }, 6 * MINUTE);

});

describe("a Sub-account's Wallet while it is in the trash", () => {
  it("a dispute of a top-up its client paid takes exactly that top-up back from its Sub-account Wallet while it is in the trash, once", async () => {
    const owner = account(h);
    const made = ok<{ account: { id: string } }>(await owner.call('payments.accounts.connect', { provider: 'fake' }), "connecting Harbor's Payment account");
    ok(await deliver(h, made.account.id, { type: 'account.updated', data: { requirements: [], ready: true, lossesCarriedBy: 'provider' } }), 'the Payment account ready');
    ok(await owner.call('brands.payment-account.set', { brandId: h.world.brand('Harbor Digital').id, paymentAccountId: made.account.id }), 'Harbor Digital sells through it');
    ok(await owner.call('rebilling.set', { target: { subAccountId: cedarId(h) }, item: 'texts', rebill: true, markupBps: 20_000, currency: 'USD' }), 'Harbor rebills Cedar, which opens its Sub-account Wallet');
    ok(await owner.call('wallet.billing-card.set', { subAccountId: cedarId(h), token: CARD }), "saving Cedar's card");
    const topUp = async (units: number) => ok<{ topUp: { paymentId: string } }>(await owner.call('wallet.client-topups.create', { subAccountId: cedarId(h), amount: usd(units) }, { operationId: randomUUID() }), `a client top-up of ${units} USD`).topUp.paymentId;
    const disputed = async (paymentId: string) => {
      const before = await subWallet(h);
      const event = signed({ type: 'dispute.created', data: { paymentId, amountMicros: 20_000_000, feeMicros: 15_000_000, currency: 'USD' } });
      const first = taken(await deliverRaw(h, made.account.id, event.payload, event.signature));
      const afterOnce = before - (await subWallet(h));
      const again = taken(await deliverRaw(h, made.account.id, event.payload, event.signature));
      return { deliveries: [first, again], afterOnce, afterTwice: before - (await subWallet(h)) };
    };
    const once = { deliveries: ['applied', 'taken, nothing applied'], afterOnce: 20_000_000, afterTwice: 20_000_000 };

    await topUp(100);
    expect(await disputed(await topUp(20)), 'guard: while Cedar stands, the dispute takes the 20 USD back, once').toEqual(once);
    const frozen = await topUp(20);
    await whileInTrash(h, async () => {
      expect(await disputed(frozen), 'in the trash, the dispute takes the 20 USD back, once').toEqual(once);
    });
  }, 6 * MINUTE);
});

describe('what lands in a Sub-account that is paused or in the trash, and billing', () => {
  type Listed = { subAccountId: string; name: string; firstActiveAt: string; firstActivity: string };
  const listed = async () => ok<{ subAccounts: Listed[] }>(await account(h).call('billing.active.list', {}), "Harbor's active Sub-accounts").subAccounts;
  const byFee = async (s: Listed) =>
    s.firstActivity === 'usage' &&
    (
      await h.pools.migrator.query(
        `SELECT 1 FROM wallet.usage_event WHERE sub_account_id = $1 AND abs(extract(epoch FROM happened_at) * 1000 - $2) < 1
            AND (op_id LIKE 'phone:number-month:%' OR op_id LIKE 'phone:a2p-campaign-month:%')`,
        [s.subAccountId, Date.parse(s.firstActiveAt)],
      )
    ).rows.length > 0;
  const active = async () => {
    const out: string[] = [];
    for (const s of await listed()) if (!(await byFee(s))) out.push(s.name);
    return out;
  };
  const providerWrites = async () => {
    expect(twoHundreds(await textIn(phone(), word('billing '))), 'the text is taken').toBe(true);
    expect(taken(await deliver(h, paid.accountId, { type: 'refund.succeeded', data: { paymentId: paid.charge, refundId: `re_dashboard_${randomUUID()}`, amountMicros: 1_000_000, currency: 'USD' } })), 'the refund is applied').toBe('applied');
  };
  let paid: Pending;
  async function billingJobNotYet<T>(work: () => Promise<T>): Promise<T> {
    const client = await h.pools.admin.connect();
    try {
      await client.query("SELECT pg_advisory_lock(hashtextextended('billing.track', 0))");
      try {
        return await work();
      } finally {
        await client.query("SELECT pg_advisory_unlock(hashtextextended('billing.track', 0))");
      }
    } finally {
      client.release();
    }
  }

  beforeAll(async () => {
    paid = await pendingInvoice();
    expect(taken(await deliver(h, paid.accountId, { type: 'payment.succeeded', data: { paymentId: paid.charge, amountMicros: 100_000_000, currency: 'USD' } })), 'its payment settles').toBe('applied');
    h.fakes.payments.settleUnknown();
    await onPlan(h, AGENCY);
    await passPeriod(h);
    await h.clock.advance(MINUTE);
  }, 6 * MINUTE);

  it('a Sub-account with only provider events in a billing period, paused or in the trash, is not active; one a User wrote in is', async () => {
    expect(await active(), 'guard: nobody is active as the period starts, but by a monthly carrier fee').toEqual([]);

    ok(await account(h).call('clients.pause', { id: cedarId(h) }), 'pausing Cedar');
    try {
      await providerWrites();
      await h.clock.advance(MINUTE);
      expect(await active(), 'paused, with provider events alone').toEqual([]);
    } finally {
      ok(await account(h).call('clients.resume', { id: cedarId(h) }), 'resuming Cedar');
    }
    await whileInTrash(h, async () => {
      await providerWrites();
      await h.clock.advance(MINUTE);
      expect(await active(), 'in the trash, with provider events alone').toEqual([]);
    });
    await h.clock.advance(MINUTE);
    expect(await active(), 'restored and resumed, what landed then still made it active for nothing').toEqual([]);

    await touch(h, 'Acme');
    await h.clock.advance(MINUTE);
    expect(await active(), "a User's write makes Acme active").toEqual(['Acme']);
  }, 9 * MINUTE);

  it('regression: a provider event written while a Sub-account was paused makes it active in no period, though it is resumed before the billing job reads the entry', async () => {
    expect(await active(), 'guard: Cedar is not active before').not.toContain(CEDAR);
    await billingJobNotYet(async () => {
      ok(await account(h).call('clients.pause', { id: cedarId(h) }), 'pausing Cedar');
      try {
        await providerWrites();
      } finally {
        ok(await account(h).call('clients.resume', { id: cedarId(h) }), 'resuming Cedar');
      }
    });
    await h.clock.advance(MINUTE);
    const cedar = (await listed()).find((s) => s.name === CEDAR);
    expect(cedar === undefined || (await byFee(cedar)) ? null : cedar.firstActivity, 'resumed, what landed while it was paused does not make it active').toBeNull();
  }, 6 * MINUTE);
});

describe('a purged Sub-account', () => {
  it('gets no look, and an event signed for it is refused as one for a Payment account or number that never was', async () => {
    const birch = h.world.subAccount('Birch').id;
    const birchNumber = await connectNumber(h, 'Birch');
    const pending = await pendingInvoice('Birch');
    const token = h.fakes.sms.account(birchNumber.number).authToken;
    const from_ = phone();
    expect(twoHundreds((await h.fakes.sms.receive({ from: phone(), to: birchNumber.number, body: 'STOP' })).status), "guard: a STOP to Birch's number is taken").toBe(true);
    ok(await account(h).call('clients.delete', { id: birch, confirmName: 'Birch' }), "moving Birch to the Account's trash");
    await h.pools.admin.query(`UPDATE sub_accounts SET deleted_at = now() - interval '40 days' WHERE id = $1`, [birch]);
    const purged = async () => (await h.pools.admin.query<{ purged: boolean }>('SELECT purged_at IS NOT NULL AS purged FROM sub_accounts WHERE id = $1', [birch])).rows[0]?.purged === true;
    const errors = h.unexpectedErrors.length;
    for (let i = 0; i < 30 && !(await purged()); i++) {
      await h.pools.admin.query('SELECT engine.raise_platform_due(100)');
      await h.clock.advance(5_000);
    }
    const row = (await h.pools.admin.query<{ row: string }>('SELECT to_jsonb(s)::text AS row FROM sub_accounts s WHERE id = $1', [birch])).rows[0]?.row ?? 'gone';
    const purgeDue = (await h.pools.admin.query<{ row: string }>(`SELECT to_jsonb(s)::text AS row FROM engine.scheduled_event s WHERE key = 'clients.trash-purge'`)).rows.map((r) => r.row);
    expect(await purged(), `guard: Birch is purged (its row: ${row}; the purge's due event: ${JSON.stringify(purgeDue)}; errors: ${h.unexpectedErrors.slice(errors).map((e) => `${e.tool}: ${String(e.error)}`).join(' | ')})`).toBe(true);

    const fake = h.fakes.payments;
    const real = fake.taken.bind(fake);
    const itsKey = (await h.pools.admin.query<{ key: string | null }>('SELECT provider_key AS key FROM payments.payments WHERE id = $1', [pending.paymentId])).rows[0]?.key ?? '';
    expect(itsKey, 'guard: the purge keeps the pending payment, with the key it was asked under').not.toBe('');
    let asked = 0;
    fake.taken = (idempotencyKey) => {
      if (idempotencyKey.includes(itsKey)) asked++;
      return real(idempotencyKey);
    };
    const handed = async () => Number((await h.pools.admin.query<{ n: string }>('SELECT count(*) AS n FROM tool_operations WHERE sub_account_id = $1 AND tool = $2', [birch, LOOK])).rows[0]?.n);
    const handedBefore = await handed();
    try {
      const status = await leftToTheLook(pending.paymentId);
      const { rows } = await h.pools.admin.query<{ n: string }>(`SELECT count(*) AS n FROM engine.scheduled_event WHERE sub_account_id = $1 AND tool = $2`, [birch, LOOK]);
      expect({ status: status === 'succeeded' ? 'settled by a look' : 'no look settled it', providerAsked: asked, looksWaiting: Number(rows[0]?.n), looksHanded: (await handed()) - handedBefore }, 'after the purge, over 24 minutes').toEqual({
        status: 'no look settled it',
        providerAsked: 0,
        looksWaiting: 0,
        looksHanded: 0,
      });
    } finally {
      fake.taken = real;
    }

    const event = signed({ type: 'payment.succeeded', data: { paymentId: pending.charge, amountMicros: 100_000_000, currency: 'USD' } });
    const answer = (o: Outcome) => (o.ok ? 'ok' : `${o.error.code}: ${o.error.message}`);
    const forIt = answer(await deliverRaw(h, pending.accountId, event.payload, event.signature));
    const forNothing = answer(await deliverRaw(h, randomUUID(), event.payload, event.signature));
    const body = word('to the purged ');
    const text = await postTwilio(h, twilioInbound(h, from_, birchNumber.number, body), token);
    expect({ payment: forIt, names: /birch/i.test(forIt), text: twoHundreds(text.status), textNames: /birch/i.test(text.body), stored: (await stored(h, body)).length }, `a payment event (${forIt}) and a text (${text.status} ${text.body.slice(0, 200)}) for purged Birch`).toEqual({
      payment: forNothing,
      names: false,
      text: false,
      textNames: false,
      stored: 0,
    });
  }, 9 * MINUTE);
});
