// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId, type TenantContext } from '@mados/shared';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { attackCheck } from '../src/acceptance/attacks.ts';
import { boot, type Driver, type Harness, type Outcome } from '../src/index.ts';
import { acceptanceExpect } from './attack-acceptance.ts';
import { ADMIN, BRAND, OWNER, allDay, code, freshDay, instant, must, ok, rest, said, userId } from './attack-calendars.ts';
import { fund } from './attack-email.ts';
import { STAFF_ACTIONS, asRole } from './attack-records.ts';

const LONG = 5 * 60_000;
const TAG = newId().slice(-5).toLowerCase();
const LONDON = 'Europe/London';
const CLOSE = 'payments.checkouts.close';
const BOOKING = 'calendars.booking';

let h: Harness;
let payTool = 'payments.checkouts.complete';
let card = 'tok_fake_visa';
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  await fund(h);
  ok(await rest(h, ADMIN).call('calendars.schedules.set', { userId: userId(h, 'Kim'), hours: allDay('UTC') }), "setting Kim's hours");
  const how = await check<{ tool: string; card: string }>('checkout-call');
  payTool = how.tool;
  card = how.card;
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const check = <T = void>(name: string, given: Record<string, string> = {}) => attackCheck<T>('calendars-top-tier.ts', name, { h, expect: acceptanceExpect, given });
const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));
const admin = (): Driver => rest(h, ADMIN);
const visitorOn = (): Driver => h.anonymous(BRAND, 'Acme').driver('rest');
const cancel = (id: string) => admin().call('calendars.bookings.cancel', { id });
const pay = (checkoutId: string) => visitorOn().call(payTool, { id: checkoutId, card });

const PATIENTS: readonly [string, string][] = [
  ['Rosa', 'Delgado'],
  ['Marcus', 'Bell'],
  ['Elena', 'Sokolova'],
  ['Priya', 'Natarajan'],
  ['Tom', 'Fischer'],
  ['Hannah', 'Okafor'],
];
let met = 0;
function person(): { firstName: string; lastName: string; email: string } {
  const n = met++;
  const [firstName, lastName] = PATIENTS[n % PATIENTS.length] ?? ['Rosa', 'Delgado'];
  return { firstName, lastName, email: `${firstName}.${lastName}.${TAG}${n}@baysidedental.example`.toLowerCase() };
}

let day = '';
let hour = 24;
function nextStart(): string {
  if (hour > 17) {
    day = freshDay();
    hour = 8;
  }
  const at = instant(day, `${String(hour).padStart(2, '0')}:00`, LONDON);
  hour += 2;
  return at;
}

const gbp = (units: number) => ({ amountMicros: units * 1_000_000, currency: 'GBP' });

interface Paid {
  calendarId: string;
  paymentAccountId: string;
}
let single: Paid | null = null;
async function checkUp(): Promise<Paid> {
  single ??= await check<Paid>('paid-calendar', { name: `Bayside Dental check-up ${TAG}`, holdSeconds: '3600', refundFullHoursBefore: '48' });
  return single;
}

let menu: { clean: string; polish: string } | null = null;
async function paidMenu(): Promise<{ clean: string; polish: string }> {
  if (menu) return menu;
  const clean = await check<Paid>('paid-calendar', { name: `Bayside Dental deep clean ${TAG}`, holdSeconds: '3600', refundFullHoursBefore: '48' });
  const polish = await check<Paid>('paid-calendar', { name: `Bayside Dental polish ${TAG}`, holdSeconds: '3600', refundFullHoursBefore: '48' });
  ok(
    await admin().call('calendars.menus.update', { categories: [{ name: 'Dental care', services: [{ calendarId: clean.calendarId, price: gbp(60), addOns: [] }, { calendarId: polish.calendarId, price: gbp(40), addOns: [] }] }] }),
    'setting the paid menu',
  );
  menu = { clean: clean.calendarId, polish: polish.calendarId };
  return menu;
}

interface Held {
  id: string;
  checkoutId: string;
}

async function held(): Promise<Held> {
  const cal = await checkUp();
  const p = person();
  const out = ok<{ id: string; status: string; checkout: { id: string } | null }>(
    await visitorOn().call('calendars.bookings.create', { calendarId: cal.calendarId, start: nextStart(), person: p }),
    `${p.firstName} holds a check-up`,
  );
  must(out.status === 'held' && out.checkout !== null, `the booking is held with a checkout: ${out.status}`);
  return { id: out.id, checkoutId: out.checkout.id };
}

async function heldVisit(): Promise<{ ids: string[]; checkoutId: string }> {
  const m = await paidMenu();
  const p = person();
  const out = ok<{ id: string; visit: { id: string }[]; checkout: { id: string } | null }>(
    await visitorOn().call('calendars.bookings.create', {
      calendarId: m.clean,
      start: nextStart(),
      person: p,
      services: [
        { calendarId: m.clean, addOnIds: [] },
        { calendarId: m.polish, addOnIds: [] },
      ],
    }),
    `${p.firstName} holds the visit`,
  );
  must(out.visit.length === 1 && out.checkout !== null, 'the visit has two bookings and a checkout');
  return { ids: [out.id, ...out.visit.map((b) => b.id)], checkoutId: out.checkout.id };
}

async function settle(): Promise<void> {
  for (let i = 0; i < 2; i++) {
    await h.engine?.settle();
    await h.dispatch?.settle();
    await pause(300);
  }
}

async function statuses(ids: readonly string[]): Promise<string[]> {
  const { rows } = await h.pools.admin.query<{ status: string }>('SELECT status FROM bookings WHERE id = ANY ($1::uuid[]) ORDER BY start_at', [ids]);
  return rows.map((r) => r.status);
}

async function statusUntil(id: string, want: string): Promise<string> {
  let now = (await statuses([id]))[0] ?? 'missing';
  for (let i = 0; i < 40 && now !== want; i++) {
    await admin().call('calendars.bookings.get', { id });
    await settle();
    now = (await statuses([id]))[0] ?? 'missing';
  }
  return now;
}

async function checkoutRow(id: string): Promise<{ status: string; version: number }> {
  const row = (await h.pools.admin.query<{ status: string; version: string }>('SELECT status, version::text FROM payments.checkouts WHERE id = $1', [id])).rows[0];
  return { status: row?.status ?? 'missing', version: Number(row?.version ?? 0) };
}

async function checkoutsNaming(ids: readonly string[]): Promise<string[]> {
  const acme = h.world.subAccount('Acme');
  const { rows } = await h.pools.admin.query<{ status: string }>(
    `SELECT c.status FROM payments.checkouts c
      WHERE c.sub_account_id = $1 AND EXISTS (SELECT 1 FROM unnest($2::text[]) AS b(id) WHERE c.items::text LIKE '%' || b.id || '%' OR coalesce(c.reference::text, '') LIKE '%' || b.id || '%')
      ORDER BY c.id`,
    [acme.id, ids],
  );
  return rows.map((r) => r.status);
}

interface PaymentRow {
  id: string;
  status: string;
  amount: number;
  refunded: number;
  providerPaymentId: string;
  providerKey: string;
  currency: string;
}
async function paymentsOf(checkoutId: string): Promise<PaymentRow[]> {
  const { rows } = await h.pools.admin.query<{ id: string; status: string; amount: string; refunded: string; provider_payment_id: string | null; provider_key: string | null; currency: string }>(
    'SELECT id::text, status, amount_micros::text AS amount, refunded_micros::text AS refunded, provider_payment_id, provider_key, currency FROM payments.payments WHERE checkout_id = $1 ORDER BY id',
    [checkoutId],
  );
  return rows.map((r) => ({ id: r.id, status: r.status, amount: Number(r.amount), refunded: Number(r.refunded), providerPaymentId: r.provider_payment_id ?? '', providerKey: r.provider_key ?? '', currency: r.currency }));
}

async function refundRows(checkoutId: string): Promise<number> {
  const { rows } = await h.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM payments.refunds r JOIN payments.payments p ON p.id = r.payment_id WHERE p.checkout_id = $1', [checkoutId]);
  return rows[0]?.n ?? 0;
}

const provider = () => ({ charges: h.fakes.payments.sent.length, refunds: h.fakes.payments.refunds.length });
const since = (mark: { charges: number; refunds: number }) => {
  const now = provider();
  return { charges: now.charges - mark.charges, refunds: now.refunds - mark.refunds };
};

async function seq(): Promise<string> {
  const { rows } = await h.pools.admin.query<{ seq: string }>('SELECT coalesce(max(seq), 0)::text AS seq FROM outbox_events');
  return rows[0]?.seq ?? '0';
}

async function refundDueEvents(mark: string, id: string): Promise<number> {
  const { rows } = await h.pools.admin.query<{ n: number }>("SELECT count(*)::int AS n FROM outbox_events WHERE seq > $1::bigint AND record_id::text = $2 AND event_type = 'calendars.booking.refund-due'", [mark, id]);
  return rows[0]?.n ?? 0;
}

interface Item {
  kind: string;
  title: string;
  detail: string;
  about: { kind: string; id: string } | null;
  fix: { label: string; tool: string | null; input: unknown; url: string | null };
}
async function refundDueItems(id: string): Promise<Item[]> {
  const out = ok<{ items: Item[] }>(await admin().call('needs-attention.list', {}), "reading Acme's Needs attention");
  return out.items.filter((i) => i.kind === 'refund-due' && i.about?.id === id);
}
async function refundDueItemsUntil(id: string, want: number): Promise<Item[]> {
  let items = await refundDueItems(id);
  for (let i = 0; i < 40 && items.length !== want; i++) {
    await settle();
    items = await refundDueItems(id);
  }
  return items;
}

async function providerSays(p: PaymentRow): Promise<void> {
  const cal = await checkUp();
  await check('deliver', { paymentAccountId: cal.paymentAccountId, event: JSON.stringify({ type: 'payment.succeeded', data: { paymentId: p.providerPaymentId, idempotencyKey: p.providerKey, amountMicros: p.amount, currency: p.currency } }) });
}

async function paidThrough(b: Held): Promise<void> {
  ok(await pay(b.checkoutId), 'paying the checkout');
  const [p] = await paymentsOf(b.checkoutId);
  must(p !== undefined, 'no payment stored for the checkout');
  await providerSays(p);
  must((await statusUntil(b.id, 'booked')) === 'booked', `booking ${b.id} never read booked after its payment`);
}

async function closedPage(): Promise<{ shown: boolean; title: string; description: string; words: string; payButtons: number }> {
  const b = await held();
  ok(await cancel(b.id), 'cancelling the held booking');
  const browser = await h.browser();
  const page = await browser.page({});
  await page.goto(`${browser.origin}/checkouts/${b.checkoutId}`);
  const closed = page.getByTestId('checkout-closed');
  const shown = await closed.waitFor({ state: 'visible', timeout: 20_000 }).then(
    () => true,
    () => false,
  );
  const lines = shown ? await closed.locator('p').allInnerTexts() : [];
  const words = (await page.locator('body').innerText().catch(() => '')).replace(/\s+/g, ' ').slice(0, 400);
  const payButtons = await page.getByRole('button', { name: /^pay\b/i }).count();
  await page.close();
  return { shown, title: lines[0]?.trim() ?? '', description: lines[1]?.trim() ?? '', words, payButtons };
}

const REFUSED = ['not_found', 'unknown_tool', 'forbidden', 'unauthenticated'];
const refused = (o: Outcome) => (REFUSED.includes(code(o)) ? 'refused' : said(o));

describe('a booking cancelled while it was held for payment: its checkout is closed', () => {
  it('staff cancelling a held booking closes its checkout: its pay page reads it closed with no card fields, payments.checkouts.complete refuses it, nothing is charged, and the booking stays cancelled', async () => {
    const b = await held();
    const before = await checkoutRow(b.checkoutId);
    const cancelled = await cancel(b.id);
    const after = await checkoutRow(b.checkoutId);
    const page = ok<{ fieldsUrl: string | null; checkout: { status: string } }>(await visitorOn().call('payments.checkout-pages.get', { checkoutId: b.checkoutId }), 'opening the pay page');
    const mark = provider();
    const paid = await pay(b.checkoutId);
    await settle();
    expect(
      {
        before: before.status,
        cancelled: code(cancelled),
        after: after.status,
        page: { status: page.checkout.status, fields: page.fieldsUrl },
        paid: code(paid),
        saysClosed: !paid.ok && /closed/i.test(paid.error.message),
        provider: since(mark),
        payments: (await paymentsOf(b.checkoutId)).length,
        booking: await statuses([b.id]),
      },
      `${said(cancelled)} / ${said(paid)}`,
    ).toEqual({ before: 'open', cancelled: 'ok', after: 'closed', page: { status: 'closed', fields: null }, paid: 'invalid_input', saysClosed: true, provider: { charges: 0, refunds: 0 }, payments: 0, booking: ['cancelled'] });
  }, LONG);

  it('the pay page of a held booking staff cancelled, opened in the browser by the patient, shows the closed notice telling them to contact the business, and offers no Pay button', async () => {
    const page = await closedPage();
    expect({ shown: page.shown, says: /^Contact .+ if you still want it$/.test(page.description), payButtons: page.payButtons }, page.words).toEqual({ shown: true, says: true, payButtons: 0 });
  }, LONG);

  it('regression: the closed notice on the pay page of a held booking staff cancelled is titled "This checkout is closed", not the card refusal’s words', async () => {
    const page = await closedPage();
    expect({ shown: page.shown, title: page.title }, page.words).toEqual({ shown: true, title: 'This checkout is closed' });
  }, LONG);

  it('staff cancelling a held service menu visit through its later booking closes the visit’s one checkout (it names the first booking): both bookings cancelled, paying it refused, nothing charged', async () => {
    const v = await heldVisit();
    const before = await checkoutsNaming(v.ids);
    const cancelled = await cancel(v.ids[1] ?? '');
    const mark = provider();
    const paid = await pay(v.checkoutId);
    await settle();
    expect(
      {
        before,
        cancelled: code(cancelled),
        after: await checkoutsNaming(v.ids),
        answered: (await checkoutRow(v.checkoutId)).status,
        paid: code(paid),
        provider: since(mark),
        payments: (await paymentsOf(v.checkoutId)).length,
        bookings: await statuses(v.ids),
      },
      `${said(cancelled)} / ${said(paid)}`,
    ).toEqual({ before: ['open'], cancelled: 'ok', after: ['closed'], answered: 'closed', paid: 'invalid_input', provider: { charges: 0, refunds: 0 }, payments: 0, bookings: ['cancelled', 'cancelled'] });
  }, LONG);

  it('undoing the cancel of a held booking puts it back held and reopens its checkout, which then pays once and books it', async () => {
    const b = await held();
    const cancelled = await cancel(b.id);
    const entryId = cancelled.ok ? (cancelled.operation?.entryId ?? '') : '';
    const closed = await checkoutRow(b.checkoutId);
    const undone = await admin().call('activity-log.undo', { entryId });
    await settle();
    const reopened = await checkoutRow(b.checkoutId);
    const back = await statuses([b.id]);
    const mark = provider();
    const paid = await pay(b.checkoutId);
    const [p] = await paymentsOf(b.checkoutId);
    if (paid.ok && p) await providerSays(p);
    expect(
      {
        cancelled: code(cancelled),
        entry: entryId !== '',
        closed: closed.status,
        undone: code(undone),
        reopened: reopened.status,
        back,
        paid: code(paid),
        provider: since(mark),
        payments: (await paymentsOf(b.checkoutId)).map((x) => x.status),
        booked: await statusUntil(b.id, 'booked'),
        checkout: (await checkoutRow(b.checkoutId)).status,
      },
      `${said(cancelled)} / ${said(undone)} / ${said(paid)}`,
    ).toEqual({ cancelled: 'ok', entry: true, closed: 'closed', undone: 'ok', reopened: 'open', back: ['held'], paid: 'ok', provider: { charges: 1, refunds: 0 }, payments: ['succeeded'], booked: 'booked', checkout: 'paid' });
  }, LONG);
});

describe('what the close leaves as it is', () => {
  it('a paid booking staff cancel keeps its checkout as it was (paid, same version): the Calendar’s refund rule refunds the payment once, and no refund-due item is raised', async () => {
    const b = await held();
    await paidThrough(b);
    const before = await checkoutRow(b.checkoutId);
    const mark = provider();
    const events = await seq();
    const cancelled = await cancel(b.id);
    await settle();
    const [p] = await paymentsOf(b.checkoutId);
    expect(
      {
        before: before.status,
        cancelled: code(cancelled),
        after: await checkoutRow(b.checkoutId),
        provider: since(mark),
        payment: p ? { status: p.status, refunded: p.refunded === p.amount } : null,
        refunds: await refundRows(b.checkoutId),
        refundDue: await refundDueEvents(events, b.id),
        booking: await statuses([b.id]),
      },
      said(cancelled),
    ).toEqual({ before: 'paid', cancelled: 'ok', after: before, provider: { charges: 0, refunds: 1 }, payment: { status: 'succeeded', refunded: true }, refunds: 1, refundDue: 0, booking: ['cancelled'] });
  }, LONG);

  it('another Sub-account’s checkout whose reference names the same booking id stays open, at its version, while the cancel closes Acme’s own', async () => {
    const b = await held();
    const cedar = h.world.subAccount('Cedar');
    const copy = newId();
    await h.pools.admin.query(
      `INSERT INTO payments.checkouts
       SELECT (jsonb_populate_record(NULL::payments.checkouts, to_jsonb(c) || jsonb_build_object('id', $2::text, 'sub_account_id', $3::text, 'account_id', $4::text, 'contact_id', NULL, 'payment_account_id', NULL, 'reference', jsonb_build_object('kind', $5::text, 'id', $6::text)))).*
         FROM payments.checkouts c WHERE c.id = $1`,
      [b.checkoutId, copy, cedar.id, cedar.accountId, BOOKING, b.id],
    );
    const theirs = await checkoutRow(copy);
    const cancelled = await cancel(b.id);
    expect({ theirs: theirs.status, cancelled: code(cancelled), ours: (await checkoutRow(b.checkoutId)).status, theirsAfter: await checkoutRow(copy) }, said(cancelled)).toEqual({
      theirs: 'open',
      cancelled: 'ok',
      ours: 'closed',
      theirsAfter: theirs,
    });
  }, LONG);

  it('payments.checkouts.close called outside the cancel (staff over REST and MCP, the visitor) is refused, and the checkout it names stays open, at its version, and still pays', async () => {
    const b = await held();
    const tool = h.registry.get(CLOSE);
    const before = await checkoutRow(b.checkoutId);
    const input = { reference: { kind: BOOKING, id: b.id } };
    const calls = {
      adminRest: await admin().call(CLOSE, input),
      ownerRest: await rest(h, OWNER).call(CLOSE, input),
      adminMcp: await h.assistant(ADMIN, { subAccount: 'Acme' }).driver('mcp').call(CLOSE, input),
      visitor: await visitorOn().call(CLOSE, input),
    };
    const after = await checkoutRow(b.checkoutId);
    await paidThrough(b);
    expect(
      {
        nestedIn: tool?.nestedIn,
        adminRest: refused(calls.adminRest),
        ownerRest: refused(calls.ownerRest),
        adminMcp: refused(calls.adminMcp),
        visitor: refused(calls.visitor),
        before: before.status,
        after,
        paid: (await checkoutRow(b.checkoutId)).status,
      },
      JSON.stringify(Object.fromEntries(Object.entries(calls).map(([k, o]) => [k, said(o)]))),
    ).toEqual({ nestedIn: ['calendars.bookings.cancel'], adminRest: 'refused', ownerRest: 'refused', adminMcp: 'refused', visitor: 'refused', before: 'open', after: before, paid: 'paid' });
  }, LONG);
});

describe('a payment already at the provider when the cancel lands', () => {
  it('a payment the provider holds as processing when staff cancel the held booking: the checkout stays as it is; the payment settles, books nothing and raises exactly one refund-due item ("paid after it was cancelled") offering to refund that payment; no refund is made; the provider’s word sent again raises no second', async () => {
    const b = await held();
    const mark = provider();
    h.fakes.payments.unknownNext();
    const paid = await pay(b.checkoutId);
    const processing = paid.ok ? ((paid.data as { payment?: { status?: string } | null }).payment?.status ?? 'none') : said(paid);
    const before = await checkoutRow(b.checkoutId);
    const events = await seq();
    const cancelled = await cancel(b.id);
    const kept = await checkoutRow(b.checkoutId);
    h.fakes.payments.settleUnknown();
    let [p] = await paymentsOf(b.checkoutId);
    for (let i = 0; i < 40 && p?.status !== 'succeeded'; i++) {
      await admin().call('calendars.bookings.get', { id: b.id });
      await settle();
      [p] = await paymentsOf(b.checkoutId);
    }
    const items = await refundDueItemsUntil(b.id, 1);
    if (p) await providerSays(p);
    await settle();
    const again = await refundDueItems(b.id);
    const item = items[0];
    const after = (await paymentsOf(b.checkoutId))[0];
    expect(
      {
        processing,
        cancelled: code(cancelled),
        kept,
        payment: after ? { status: after.status, refunded: after.refunded } : null,
        booking: await statuses([b.id]),
        items: items.length,
        title: /paid after it was cancelled/i.test(item?.title ?? ''),
        fix: item ? { tool: item.fix.tool, paymentId: (item.fix.input as { paymentId?: string } | null)?.paymentId } : null,
        refundDue: await refundDueEvents(events, b.id),
        again: again.length,
        provider: since(mark),
        refunds: await refundRows(b.checkoutId),
      },
      `${said(paid)} / ${said(cancelled)} / ${JSON.stringify(items)}`,
    ).toEqual({
      processing: 'processing',
      cancelled: 'ok',
      kept: before,
      payment: { status: 'succeeded', refunded: 0 },
      booking: ['cancelled'],
      items: 1,
      title: true,
      fix: { tool: 'payments.refunds.create', paymentId: after?.id },
      refundDue: 1,
      again: 1,
      provider: { charges: 1, refunds: 0 },
      refunds: 0,
    });
  }, LONG);
});

const REPORT = 'calendars.bookings.payment.report';
const TAKES = 'calendars.bookings.payment.takes';
const PAYING_TOOLS = ['payments.checkout-pages.checked', 'payments.checkouts.complete', 'payments.events.receive', 'payments.orders.mark-paid', 'payments.orders.mark-unpaid'];

let cash = false;
async function cashOn(): Promise<void> {
  if (cash) return;
  ok(await rest(h, OWNER).call('payments.manual-methods.update', { methods: [{ method: 'cash', on: true, instructions: 'Pay at the front desk on the day.' }] }), 'switching cash on');
  cash = true;
}

async function cashVisit(): Promise<{ ids: string[]; checkoutId: string; orderId: string }> {
  await cashOn();
  const v = await heldVisit();
  const placed = ok<{ order: { id: string } }>(await visitorOn().call(payTool, { id: v.checkoutId, method: 'cash' }), 'choosing to pay in cash');
  return { ...v, orderId: placed.order.id };
}

async function bookingsPaid(ids: readonly string[]): Promise<string[][]> {
  const out: string[][] = [];
  for (const id of ids) {
    const b = ok<{ status: string; payment: { status: string } }>(await admin().call('calendars.bookings.get', { id }), `reading booking ${id}`);
    out.push([b.status, b.payment.status]);
  }
  return out;
}

const lastUnexpected = (): string => {
  const last = h.unexpectedErrors.at(-1);
  return last ? `${last.tool}: ${last.error instanceof Error ? (last.error.stack ?? last.error.message) : String(last.error)}`.slice(0, 1500) : '';
};

async function ownerTenant(): Promise<TenantContext> {
  const acme = h.world.subAccount('Acme');
  const owner = h.world.user(OWNER);
  const version = (await h.pools.admin.query<{ v: string }>('SELECT permission_version::text AS v FROM users WHERE id = $1', [owner.id])).rows[0]?.v ?? '1';
  return { accountId: acme.accountId, subAccountId: acme.id, principal: { kind: 'user', id: owner.id }, permissionVersion: Number(version) };
}

async function runInside(tool: string, input: Record<string, unknown>, startedBy: string): Promise<Outcome> {
  const r = await h.runtime.run(tool, input, { tenant: await ownerTenant(), surface: 'workflow', job: { entryId: newId(), startedBy } });
  return r.ok ? { ok: true, data: r.data, operation: null } : { ok: false, status: 400, error: r.error };
}

describe('a visit paid by hand, and only Payments’ paying calls report a payment', () => {
  it('regression: a held visit the patient chose to pay in cash (its order placed, waiting), marked paid by staff: payments.orders.mark-paid takes the whole visit and the report books both bookings, each paid; no card charged', async () => {
    const v = await cashVisit();
    const mark = provider();
    const waiting = await statuses(v.ids);
    const marked = await admin().call('payments.orders.mark-paid', { id: v.orderId });
    await settle();
    expect({ waiting, marked: code(marked), bookings: await bookingsPaid(v.ids), checkout: (await checkoutRow(v.checkoutId)).status, provider: since(mark) }, `${said(marked)} ${lastUnexpected()}`).toEqual({
      waiting: ['held', 'held'],
      marked: 'ok',
      bookings: [
        ['booked', 'paid'],
        ['booked', 'paid'],
      ],
      checkout: 'paid',
      provider: { charges: 0, refunds: 0 },
    });
  }, LONG);

  it('regression: the same, marked paid by a front desk whose Role has Payments rights and no Calendars right: the report is checked as part of mark-paid, so it books both bookings, each paid', async () => {
    const v = await cashVisit();
    const marked = await asRole(h, 'Sam', { rights: { contacts: STAFF_ACTIONS, payments: STAFF_ACTIONS } }, async () => {
      const out = await rest(h, 'Sam').call('payments.orders.mark-paid', { id: v.orderId });
      await settle();
      return out;
    });
    expect({ marked: code(marked), bookings: await bookingsPaid(v.ids), checkout: (await checkoutRow(v.checkoutId)).status }, `${said(marked)} ${lastUnexpected()}`).toEqual({
      marked: 'ok',
      bookings: [
        ['booked', 'paid'],
        ['booked', 'paid'],
      ],
      checkout: 'paid',
    });
  }, LONG);

  it('calendars.bookings.payment.report and .takes called from outside Payments’ paying calls (staff over REST and MCP, and run as part of calendars.bookings.update) are not found, so no tool fakes a payment: the held booking stays held and unpaid; .takes run as part of mark-paid answers the booking', async () => {
    const b = await held();
    const report = { bookingId: b.id, checkoutId: b.checkoutId, paymentId: newId(), status: 'paid', amount: gbp(60) };
    const takes = { bookingId: b.id };
    const calls = {
      reportRest: await admin().call(REPORT, report),
      reportMcp: await h.assistant(ADMIN, { subAccount: 'Acme' }).driver('mcp').call(REPORT, report),
      reportInside: await runInside(REPORT, report, 'calendars.bookings.update'),
      takesRest: await admin().call(TAKES, takes),
      takesMcp: await h.assistant(ADMIN, { subAccount: 'Acme' }).driver('mcp').call(TAKES, takes),
      takesInside: await runInside(TAKES, takes, 'calendars.bookings.update'),
    };
    const inPaying = await runInside(TAKES, takes, 'payments.orders.mark-paid');
    const after = ok<{ status: string; payment: { status: string; paymentIds: string[] } }>(await admin().call('calendars.bookings.get', { id: b.id }), 'reading the booking');
    expect(
      {
        nestedIn: [...(h.registry.get(REPORT)?.nestedIn ?? [])].sort(),
        ...Object.fromEntries(Object.entries(calls).map(([k, o]) => [k, code(o)])),
        inPaying: inPaying.ok ? (inPaying.data as { bookingIds: string[] }).bookingIds : said(inPaying),
        booking: after.status,
        paid: after.payment.paymentIds.length,
      },
      JSON.stringify(Object.fromEntries(Object.entries(calls).map(([k, o]) => [k, said(o)]))),
    ).toEqual({
      nestedIn: PAYING_TOOLS,
      reportRest: 'not_found',
      reportMcp: 'not_found',
      reportInside: 'not_found',
      takesRest: 'not_found',
      takesMcp: 'not_found',
      takesInside: 'not_found',
      inPaying: [b.id],
      booking: 'held',
      paid: 0,
    });
  }, LONG);
});
