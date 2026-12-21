// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import type { Driver } from '../../tests/src/drivers.ts';
import type { Out } from '../contracts/shared.ts';
import * as M from '../contracts/reporting.ts';
import * as P from '../contracts/payments.ts';
import { paymentAccount, product, visitor as payer } from '../_support/payments.ts';
import { ACTIONS, lacking, only } from '../_support/platform.ts';
import {
  ASSIGNED_SITES, BIRCH_ADMIN, DAY, NEW_YORK, S, USER, addressOf, asKim, call, contactOf, data, done, forbidden, form, funnelWith, getProject, heading, mentions, pageOf, placeForm, poll, publish, publishForm, refused, rest, savePage,
  section, siteWith, submit, userId, view, visitorFrom, web, type Form, type Live, type Project,
} from './helpers.ts';

const STATS = 'sites.funnels.stats';
const SITE = ['sites.projects.create', 'sites.projects.get', 'sites.pages.create', 'sites.pages.update', 'sites.projects.publish', 'sites.visits.record'];
const FORMS = ['sites.forms.create', 'sites.forms.update', 'sites.forms.submit'];
const SELL = [...FORMS, 'payments.accounts.connect', 'payments.accounts.list', 'payments.events.receive', 'payments.products.create', 'payments.checkouts.complete'];

export const uses: BindingFile['uses'] = {
  'sites.funnel.stats.ac1': [STATS, ...SITE, ...SELL, 'metrics.query'],
  'sites.funnel.stats.ac2': [STATS, 'sites.projects.create', 'sites.pages.create', 'sites.pages.update'],
  'sites.funnel.stats.ac3': [STATS, 'sites.projects.create'],
  'sites.funnel.stats.ac4': [STATS, ...SITE, 'metrics.query'],
  'sites.funnel.stats.ac5': [STATS, 'sites.projects.create'],
  'sites.funnel.stats.ac6': [STATS, 'sites.projects.create'],
  'sites.funnel.stats.ac7': [STATS, ...SITE, ...SELL],
  'sites.funnel.stats.ac8': [STATS, ...SITE, ...SELL],
  'sites.funnel.stats.ac9': [STATS, ...SITE, ...SELL, 'payments.refunds.create'],
  'sites.funnel.stats.ac10': [STATS, ...SITE, ...SELL, 'metrics.query'],
  'sites.funnel.stats.ac11': [STATS, ...SITE, ...SELL],
  'sites.funnel.stats.ac12': [STATS, ...SITE, 'sites.pages.delete'],
  'sites.funnel.stats.ac13': [STATS, ...SITE],
  'sites.funnel.stats.ac14': [STATS, ...SITE, 'sites.split-tests.start'],
  'sites.funnel.stats.ac15': [STATS, ...SITE],
  'sites.funnel.stats.ac16': [STATS, ...SITE, ...SELL],
  'sites.funnel.stats.ac17': [STATS, ...SITE, ...SELL, 'sites.pages.delete'],
  'sites.funnel.stats.ac18': [STATS, ...SITE, ...SELL, 'sites.split-tests.start', 'sites.split-tests.end'],
  'sites.funnel.stats.ac19': [STATS, ...SITE, ...SELL, 'payments.taxes.create'],
  'sites.funnel.stats.ac21': [STATS, ...SITE, ...SELL, 'payments.coupons.create'],
  'sites.funnel.stats.ac22': [STATS, ...SITE, ...SELL, 'sites.projects.unpublish'],
  'sites.funnel.stats.ac20': [STATS, ...SITE, ...FORMS, 'sites.submissions.get', 'records.owner.set'],
};

type Stats = Out<typeof S.FunnelStats>;
type Row = Stats['steps'][number];
type Figures = Omit<Row, 'pageId' | 'name' | 'path' | 'removed' | 'versions'>;
type Money = { amountMicros: number; currency: string };
type Period = { from: string; to: string };
type Funnel = Project & { live: Live };
type Seen = { counted: boolean; visitorToken: string | null; version: string | null };
type Sent = { status: string; submissionId: string | null; checkoutId: string | null; total: Money | null };

const usd = (units: number): Money => ({ amountMicros: Math.round(units * 1_000_000), currency: 'USD' });
const eur = (units: number): Money => ({ amountMicros: Math.round(units * 1_000_000), currency: 'EUR' });

const NOTHING: Figures = { views: 0, uniqueViews: 0, optIns: 0, optInRate: null, orders: 0, salesRate: null, quantity: 0, sales: [], averageCart: [], earningsPerView: [], earningsPerUniqueView: [] };

function figures(row: Figures | undefined): Figures | null {
  if (row === undefined) return null;
  const { views, uniqueViews, optIns, optInRate, orders, salesRate, quantity, sales, averageCart, earningsPerView, earningsPerUniqueView } = row;
  return { views, uniqueViews, optIns, optInRate, orders, salesRate, quantity, sales, averageCart, earningsPerView, earningsPerUniqueView };
}

function since(h: Harness, from: number): Period {
  return { from: new Date(from - 1_000).toISOString(), to: new Date(h.clock.now() + 60_000).toISOString() };
}

async function stats(h: Harness, expect: Expect, funnel: Project, period: Period, until: (steps: Row[]) => boolean = () => true, who = USER): Promise<Row[]> {
  await h.engine?.settle();
  let last: Row[] = [];
  return poll(async () => {
    last = (await done(expect, rest(h, who), S.FunnelStats, { projectId: funnel.id, ...period }, "reading the funnel's figures")).steps;
    return until(last) ? last : null;
  }, "the funnel's figures to settle", 30_000).catch(() => last);
}

const rowOf = (steps: Row[], pageId: string): Row | undefined => steps.find((s) => s.pageId === pageId);

let people = 0;
const RUN = Date.now().toString(36);

function newVisitor(h: Harness): Driver {
  people += 1;
  return visitorFrom(h, { ...NEW_YORK, address: `72.229.${40 + Math.floor(people / 200)}.${10 + (people % 200)}` }).driver;
}

const emailOf = (name: string): string => `${name}.${RUN}${++people}@example.com`;

async function sees(expect: Expect, d: Driver, url: string, token?: string | null): Promise<Seen> {
  const seen = expect.done<Seen>(await view(d, url, token ? { visitorToken: token } : {}), `a view of ${url}`);
  expect.ok(seen.counted, `the view of ${url} counts`);
  return seen;
}

async function arrives(h: Harness, expect: Expect, url: string): Promise<{ d: Driver; token: string; version: string | null }> {
  const d = newVisitor(h);
  const seen = await sees(expect, d, url);
  if (seen.visitorToken === null) throw new Error('a visitor from New York was given no device token');
  return { d, token: seen.visitorToken, version: seen.version };
}

const springSale = (h: Harness, expect: Expect, steps: readonly string[]) => funnelWith(h, expect, 'Spring sale', steps);

const stepUrl = (funnel: Funnel, step: string): string => addressOf(funnel, pageOf(funnel, step).path);

const EMAIL = { key: 'email', label: 'Email', type: 'email', mapTo: 'contact.email', required: true } as const;

async function sellingForm(h: Harness, expect: Expect, options: { contact?: boolean; currency?: 'USD' | 'EUR'; taxed?: boolean } = {}): Promise<{ form: Form; priceId: string; productId: string }> {
  const account = await paymentAccount(h, expect);
  const kit = await product(h, expect, { name: 'Starter kit', oneTime: usd(49), monthly: null });
  const priceId = kit.prices[0]?.id ?? '';
  const minimum = options.currency === 'EUR' ? eur(5) : usd(5);
  const made = await form(
    h,
    expect,
    'Order form',
    [
      ...(options.contact === false ? [] : [EMAIL]),
      ...(options.taxed === true ? [{ key: 'address', label: 'Address', type: 'address' } as const] : []),
      { key: 'kit', label: 'Starter kit', type: 'payment', payment: { priceIds: [priceId], ...(options.taxed === true ? { tax: true } : {}) } },
      { key: 'gift', label: 'Your gift', type: 'payment', payment: { donation: { minimum } } },
    ],
    { paymentAccountId: account.id },
  );
  return { form: await publishForm(h, expect, made), priceId, productId: kit.id };
}

async function sellingFunnel(h: Harness, expect: Expect, selling: Form, steps: readonly string[] = ['order', 'thank you']): Promise<Funnel> {
  const built = await springSale(h, expect, steps);
  return publish(h, expect, await placeForm(h, expect, built, selling.id, pageOf(built, 'order').id));
}

async function orders(expect: Expect, d: Driver, selling: Form, answers: Record<string, unknown>, pageUrl: string | null, token: string | null, what: string, extra: Parameters<typeof submit>[3] = {}): Promise<string> {
  const out = data<Sent>(await submit(d, selling.id, answers, { ...(pageUrl === null ? {} : { pageUrl }), ...(token === null ? {} : { deviceToken: token }), ...extra }), what);
  expect.equal(out.status, 'awaiting-payment', `${what}: the form waits for the payment`);
  if (out.checkoutId === null) throw new Error(`${what}: no checkout to pay`);
  return out.checkoutId;
}

async function pays(h: Harness, expect: Expect, checkoutId: string, what: string): Promise<Out<typeof P.CheckoutComplete>> {
  const paid = await done(expect, payer(h), P.CheckoutComplete, { id: checkoutId, card: P.FAKE_CARD }, what);
  expect.equal([paid.checkout.status, paid.order?.status], ['paid', 'paid'], `${what}: the order is paid`);
  await h.engine?.settle();
  return paid;
}

async function metricByPage(h: Harness, expect: Expect, metric: string, funnel: Project, period: Period): Promise<Map<string, { value: number | null; byCurrency: Money[] }>> {
  const read = await done(
    expect,
    rest(h, USER),
    M.MetricQuery,
    { metric, period, timeZone: 'UTC', breakdowns: ['pageId'], filter: { all: [{ field: 'funnelId', op: 'is', value: funnel.id }] } },
    `reading ${metric} by page`,
  );
  return new Map(read.rows.map((r) => [r.key['pageId'] ?? '', { value: r.value, byCurrency: [...r.byCurrency].sort((a, b) => a.currency.localeCompare(b.currency)) }]));
}

export default {
  'sites.funnel.stats.ac1': async ({ h, expect }) => {
    const signUp = await publishForm(h, expect, await form(h, expect, 'Newsletter sign-up', [EMAIL]));
    const { form: selling } = await sellingForm(h, expect);
    let built = await springSale(h, expect, ['opt-in', 'order', 'thank you']);
    built = await placeForm(h, expect, built, signUp.id, pageOf(built, 'opt-in').id);
    const funnel = await publish(h, expect, await placeForm(h, expect, built, selling.id, pageOf(built, 'order').id));
    const [optIn, order] = [stepUrl(funnel, 'opt-in'), stepUrl(funnel, 'order')];
    const from = h.clock.now();
    const [first, second, third, fourth] = [await arrives(h, expect, optIn), await arrives(h, expect, optIn), await arrives(h, expect, optIn), await arrives(h, expect, optIn)];
    await sees(expect, first.d, optIn, first.token);
    expect.done(await submit(second.d, signUp.id, { email: emailOf('marta.keller') }, { pageUrl: optIn, deviceToken: second.token }), 'the second visitor signing up on the first step');
    await sees(expect, first.d, order, first.token);
    await sees(expect, third.d, order, third.token);
    await sees(expect, third.d, order, third.token);
    await pays(h, expect, await orders(expect, third.d, selling, { email: emailOf('jonas.weber'), kit: true }, order, third.token, 'the third visitor buying a kit on the second step'), 'the third visitor paying');
    void fourth;
    const period = since(h, from);
    const ids = ['opt-in', 'order', 'thank you'].map((name) => pageOf(funnel, name).id);
    const steps = await stats(h, expect, funnel, period, (s) => rowOf(s, ids[0] ?? '')?.optIns === 1 && rowOf(s, ids[1] ?? '')?.orders === 1 && rowOf(s, ids[1] ?? '')?.views === 3);
    expect.equal(
      steps.map((s) => ({ pageId: s.pageId, name: s.name, path: s.path, removed: s.removed, versions: s.versions })),
      ['opt-in', 'order', 'thank you'].map((name) => ({ pageId: pageOf(funnel, name).id, name, path: pageOf(funnel, name).path, removed: false, versions: [] })),
      'one row per step, in the funnel\'s order, with its name and path and no split test versions',
    );
    expect.equal(figures(steps[0]), { ...NOTHING, views: 5, uniqueViews: 4, optIns: 1, optInRate: 0.25, salesRate: 0 }, "'opt-in': 5 views by 4 visitors, 1 opt-in, a rate of 1 in 4");
    expect.equal(
      figures(steps[1]),
      { views: 3, uniqueViews: 2, optIns: 1, optInRate: 0.5, orders: 1, salesRate: 0.5, quantity: 1, sales: [usd(49)], averageCart: [usd(49)], earningsPerView: [{ amountMicros: 16_333_333, currency: 'USD' }], earningsPerUniqueView: [usd(24.5)] },
      "'order': 3 views by 2 visitors, 1 order of 1 item at 49 USD, half the visitors buying, 16.333333 USD a view and 24.50 USD a unique view",
    );
    expect.equal(figures(steps[2]), NOTHING, "'thank you': nothing counted");
    const counts = [['sites.page-views', 'views'], ['sites.unique-visitors', 'uniqueViews'], ['sites.opt-ins', 'optIns'], ['sites.orders', 'orders'], ['sites.items-sold', 'quantity']] as const;
    for (const [metric, field] of counts) {
      const byPage = await metricByPage(h, expect, metric, funnel, period);
      expect.equal(ids.map((id) => byPage.get(id)?.value ?? 0), steps.map((s) => s[field]), `${metric} by page equals the rows' ${field}`);
    }
    const sales = await metricByPage(h, expect, 'sites.sales', funnel, period);
    expect.equal(ids.map((id) => sales.get(id)?.byCurrency ?? []), steps.map((s) => s.sales), "sites.sales by page equals the rows' sales");
  },
  'sites.funnel.stats.ac2': async ({ h, expect }) => {
    const from = h.clock.now();
    const funnel = await springSale(h, expect, ['opt-in', 'thank you']);
    const steps = await stats(h, expect, funnel, since(h, from));
    expect.equal(
      steps,
      ['opt-in', 'thank you'].map((name) => ({ pageId: pageOf(funnel, name).id, name, path: pageOf(funnel, name).path, removed: false, ...NOTHING, versions: [] })),
      'one row per step in order: zero counts, no rates, no money, no versions, none removed',
    );
  },
  'sites.funnel.stats.ac3': async ({ h, expect }) => {
    const from = h.clock.now();
    const funnel = await springSale(h, expect, ['opt-in', 'thank you']);
    await asKim(h, lacking('sites', ACTIONS), async (kim) => forbidden(expect, await call(kim, S.FunnelStats, { projectId: funnel.id, ...since(h, from) }), "reading a funnel's figures without view in Sites"));
  },
  'sites.funnel.stats.ac4': async ({ h, expect }) => {
    const funnel = await publish(h, expect, await springSale(h, expect, ['opt-in', 'thank you']));
    const from = h.clock.now();
    await arrives(h, expect, stepUrl(funnel, 'opt-in'));
    const period = since(h, from);
    const first = pageOf(funnel, 'opt-in').id;
    await stats(h, expect, funnel, period, (s) => rowOf(s, first)?.views === 1);
    await asKim(h, only({ sites: ['view'] }), async (kim) => {
      forbidden(expect, await call(kim, M.MetricQuery, { metric: 'sites.page-views', period, filter: { all: [{ field: 'funnelId', op: 'is', value: funnel.id }] } }), 'reading the shared Metric with no right in Reporting');
      const read = await done(expect, kim, S.FunnelStats, { projectId: funnel.id, ...period }, "reading the funnel's figures with view in Sites and no right in Reporting");
      expect.equal(read.steps.map((s) => [s.name, s.views, s.uniqueViews]), [['opt-in', 1, 1], ['thank you', 0, 0]], 'the rows come, the first step with its view');
    });
  },
  'sites.funnel.stats.ac5': async ({ h, expect }) => {
    const from = h.clock.now();
    const home = await siteWith(h, expect, 'Acme home', ['/']);
    const funnel = await springSale(h, expect, ['opt-in', 'thank you']);
    const period = since(h, from);
    const notFunnel = refused(expect, await call(rest(h, USER), S.FunnelStats, { projectId: home.id, ...period }), 'invalid_input', "reading a website's figures as a funnel's", 'projectId');
    mentions(expect, notFunnel, ['funnel'], 'the error says the project is not a funnel');
    refused(expect, await call(rest(h, USER), S.FunnelStats, { projectId: funnel.id, from: period.to, to: period.from }), 'invalid_input', 'a period that ends before it starts', 'to');
  },
  'sites.funnel.stats.ac6': async ({ h, expect }) => {
    const from = h.clock.now();
    const funnel = await springSale(h, expect, ['opt-in', 'thank you']);
    refused(expect, await rest(h, BIRCH_ADMIN, 'Birch').call(STATS, { projectId: funnel.id, ...since(h, from) }), 'not_found', "the Admin of Birch reading the figures of Acme's funnel by id");
  },
  'sites.funnel.stats.ac7': async ({ h, expect }) => {
    const { form: selling, priceId } = await sellingForm(h, expect);
    const funnel = await sellingFunnel(h, expect, selling);
    const order = stepUrl(funnel, 'order');
    const from = h.clock.now();
    const [first, second] = [await arrives(h, expect, order), await arrives(h, expect, order)];
    const three = await pays(h, expect, await orders(expect, first.d, selling, { email: emailOf('ines.moreau'), kit: { priceId, quantity: 3 } }, order, first.token, 'a visitor buying 3 kits'), 'paying for 3 kits');
    expect.equal(three.order?.total, usd(147), '3 kits at 49 USD are 147 USD');
    await pays(h, expect, await orders(expect, second.d, selling, { email: emailOf('piotr.nowak'), gift: usd(20) }, order, second.token, 'a visitor giving 20 USD'), 'paying the donation');
    const id = pageOf(funnel, 'order').id;
    const steps = await stats(h, expect, funnel, since(h, from), (s) => rowOf(s, id)?.orders === 2);
    const row = rowOf(steps, id);
    expect.equal(
      [row?.orders, row?.quantity, row?.sales, row?.averageCart, row?.salesRate],
      [2, 4, [usd(167)], [usd(83.5)], 1],
      'the step shows 2 orders, 4 items (3 kits and 1 for the donation), sales of 167 USD, an average cart of 83.50 USD, and both visitors buying',
    );
  },
  'sites.funnel.stats.ac8': async ({ h, expect }) => {
    const { form: selling } = await sellingForm(h, expect);
    const funnel = await sellingFunnel(h, expect, selling);
    const order = stepUrl(funnel, 'order');
    const id = pageOf(funnel, 'order').id;
    const from = h.clock.now();
    const buyer = await arrives(h, expect, order);
    const checkoutId = await orders(expect, buyer.d, selling, { email: emailOf('laura.fischer'), kit: true }, order, buyer.token, 'a visitor ordering a kit');
    expect.ok(!(await call(payer(h), P.CheckoutComplete, { id: checkoutId, card: P.FAKE_CARD_DECLINED })).ok, 'the first card is declined');
    const declined = rowOf(await stats(h, expect, funnel, since(h, from), (s) => rowOf(s, id)?.views === 1), id);
    expect.equal([declined?.views, declined?.orders, declined?.quantity, declined?.sales], [1, 0, 0, []], 'the declined card counts no order, no item and no sales');
    await pays(h, expect, checkoutId, 'paying with another card');
    const paid = rowOf(await stats(h, expect, funnel, since(h, from), (s) => (rowOf(s, id)?.orders ?? 0) >= 1), id);
    expect.equal([paid?.orders, paid?.quantity, paid?.sales], [1, 1, [usd(49)]], 'the payment counts 1 order of 49 USD');
    await call(payer(h), P.CheckoutComplete, { id: checkoutId, card: P.FAKE_CARD });
    await h.engine?.settle();
    const again = rowOf(await stats(h, expect, funnel, since(h, from)), id);
    expect.equal([again?.orders, again?.quantity, again?.sales], [1, 1, [usd(49)]], 'and counts once');
  },
  'sites.funnel.stats.ac9': async ({ h, expect }) => {
    const { form: selling } = await sellingForm(h, expect);
    const funnel = await sellingFunnel(h, expect, selling);
    const order = stepUrl(funnel, 'order');
    const id = pageOf(funnel, 'order').id;
    const from = h.clock.now();
    const buyer = await arrives(h, expect, order);
    const paid = await pays(h, expect, await orders(expect, buyer.d, selling, { email: emailOf('sofia.lindqvist'), kit: true }, order, buyer.token, 'a visitor buying a kit'), 'paying for the kit');
    await stats(h, expect, funnel, since(h, from), (s) => rowOf(s, id)?.orders === 1);
    const refund = await done(expect, rest(h, 'Owner of Harbor'), P.RefundCreate, { paymentId: paid.payment?.id ?? '' }, 'refunding the payment in full');
    expect.equal(refund.payment.refunded, usd(49), 'the 49 USD are refunded');
    await h.engine?.settle();
    const row = rowOf(await stats(h, expect, funnel, since(h, from)), id);
    expect.equal([row?.orders, row?.quantity, row?.sales, row?.averageCart], [1, 1, [usd(49)], [usd(49)]], 'the step still shows 1 order, 1 item and sales of 49 USD');
  },
  'sites.funnel.stats.ac10': async ({ h, expect }) => {
    const { form: selling } = await sellingForm(h, expect);
    const funnel = await sellingFunnel(h, expect, selling);
    const built = await siteWith(h, expect, 'Acme home', ['/']);
    const home = await publish(h, expect, await placeForm(h, expect, built, selling.id));
    const id = pageOf(funnel, 'order').id;
    await h.clock.advance(2_000);
    const from = h.clock.now();
    const ordersMetric = async () => (await done(expect, rest(h, USER), M.MetricQuery, { metric: 'sites.orders', period: since(h, from), timeZone: 'UTC' }, 'reading sites.orders for Acme')).total.value ?? 0;
    const onSite = await arrives(h, expect, addressOf(home));
    await pays(h, expect, await orders(expect, onSite.d, selling, { email: emailOf('emil.hansen'), kit: true }, addressOf(home), onSite.token, "a visitor buying on the website's page"), "paying on the website's page");
    await pays(h, expect, await orders(expect, newVisitor(h), selling, { email: emailOf('clara.dubois'), kit: true }, selling.url, null, "a visitor buying on the form's own page"), "paying on the form's own page");
    const before = await stats(h, expect, funnel, since(h, from));
    expect.equal([before.map((s) => s.orders), await ordersMetric()], [[0, 0], 0], "the two payments count no order on the funnel's steps, nor in the shared Metric");
    const order = stepUrl(funnel, 'order');
    const onStep = await arrives(h, expect, order);
    await pays(h, expect, await orders(expect, onStep.d, selling, { email: emailOf('hugo.martin'), kit: true }, order, onStep.token, "a visitor buying on the funnel's step"), "paying on the funnel's step");
    const after = await stats(h, expect, funnel, since(h, from), (s) => (rowOf(s, id)?.orders ?? 0) >= 1);
    expect.equal([rowOf(after, id)?.orders, await ordersMetric()], [1, 1], "the payment on the funnel's step counts 1 order, and the earlier two still none");
  },
  'sites.funnel.stats.ac11': async ({ h, expect }) => {
    const { form: selling } = await sellingForm(h, expect, { contact: false });
    const funnel = await sellingFunnel(h, expect, selling);
    const order = stepUrl(funnel, 'order');
    const id = pageOf(funnel, 'order').id;
    const from = h.clock.now();
    const giver = await arrives(h, expect, order);
    const paid = await pays(h, expect, await orders(expect, giver.d, selling, { gift: usd(20) }, order, giver.token, 'a visitor giving 20 USD with no contact details'), 'paying the donation');
    expect.equal(paid.order?.contactId ?? null, null, 'the order names no Contact');
    const row = rowOf(await stats(h, expect, funnel, since(h, from), (s) => rowOf(s, id)?.orders === 1), id);
    expect.equal([row?.orders, row?.quantity, row?.sales, row?.optIns, row?.optInRate], [1, 1, [usd(20)], 0, 0], 'the step shows 1 order and sales of 20 USD, and no opt-in');
  },
  'sites.funnel.stats.ac12': async ({ h, expect }) => {
    const funnel = await publish(h, expect, await springSale(h, expect, ['opt-in', 'offer', 'thank you']));
    const from = h.clock.now();
    await arrives(h, expect, stepUrl(funnel, 'opt-in'));
    await arrives(h, expect, stepUrl(funnel, 'offer'));
    await arrives(h, expect, stepUrl(funnel, 'offer'));
    await arrives(h, expect, stepUrl(funnel, 'thank you'));
    const [first, second, third] = ['opt-in', 'offer', 'thank you'].map((name) => pageOf(funnel, name));
    await stats(h, expect, funnel, since(h, from), (s) => rowOf(s, second?.id ?? '')?.views === 2 && rowOf(s, third?.id ?? '')?.views === 1);
    await done(expect, rest(h, USER), S.PageDelete, { projectId: funnel.id, pageId: second?.id ?? '' }, "deleting the step 'offer'");
    const left = await getProject(h, expect, funnel.id);
    expect.equal(left.pages.map((p) => p.name), ['opt-in', 'thank you'], "the funnel's draft holds the two steps left");
    const shape = (steps: Row[]) => steps.map((s) => [s.pageId, s.name, s.path, s.removed, s.views, s.uniqueViews]);
    expect.equal(
      shape(await stats(h, expect, funnel, since(h, from), (s) => s.length === 3)),
      [
        [first?.id, 'opt-in', first?.path, false, 1, 1],
        [third?.id, 'thank you', third?.path, false, 1, 1],
        [second?.id, 'offer', second?.path, false, 2, 2],
      ],
      "before the next publish the two steps left come first, and the deleted step, still served, follows with its name and its 2 views",
    );
    await publish(h, expect, left);
    expect.equal(
      shape(await stats(h, expect, funnel, since(h, from), (s) => s.some((row) => row.removed))),
      [
        [first?.id, 'opt-in', first?.path, false, 1, 1],
        [third?.id, 'thank you', third?.path, false, 1, 1],
        [second?.id, null, null, true, 2, 2],
      ],
      'once published without it, the deleted step follows the two left, marked removed, with no name or path and its 2 views',
    );
  },
  'sites.funnel.stats.ac13': async ({ h, expect }) => {
    const funnel = await publish(h, expect, await springSale(h, expect, ['opt-in', 'offer', 'thank you']));
    const from = h.clock.now();
    const visits = [['opt-in', 1], ['offer', 2], ['thank you', 3]] as const;
    for (const [name, times] of visits) for (let i = 0; i < times; i++) await arrives(h, expect, stepUrl(funnel, name));
    const [first, second, third] = ['opt-in', 'offer', 'thank you'].map((name) => pageOf(funnel, name));
    await stats(h, expect, funnel, since(h, from), (s) => rowOf(s, third?.id ?? '')?.views === 3 && rowOf(s, second?.id ?? '')?.views === 2);
    await savePage(h, expect, funnel, third?.id ?? '', { after: first?.id ?? '' });
    const steps = await stats(h, expect, funnel, since(h, from));
    expect.equal(
      steps.map((s) => [s.pageId, s.name, s.removed, s.views]),
      [
        [first?.id, 'opt-in', false, 1],
        [third?.id, 'thank you', false, 3],
        [second?.id, 'offer', false, 2],
      ],
      "the rows follow the new order, each page with its own views: 1, 3 and 2",
    );
  },
  'sites.funnel.stats.ac14': async ({ h, expect }) => {
    const funnel = await publish(h, expect, await springSale(h, expect, ['opt-in', 'thank you']));
    const optIn = stepUrl(funnel, 'opt-in');
    const id = pageOf(funnel, 'opt-in').id;
    const from = h.clock.now();
    const early = [await arrives(h, expect, optIn), await arrives(h, expect, optIn), await arrives(h, expect, optIn)];
    expect.equal(early.map((v) => v.version), [null, null, null], 'before the test no view names a version');
    await stats(h, expect, funnel, since(h, from), (s) => rowOf(s, id)?.views === 3);
    await done(expect, rest(h, USER), S.SplitTestStart, { projectId: funnel.id, pageId: id, variant: web([section(heading('Second version of the opt-in'))]), shares: [50, 50] }, 'starting a 50/50 split test');
    const served = { a: 0, b: 0 };
    const count = (version: string | null) => {
      if (version !== 'a' && version !== 'b') throw new Error(`a view during the test named the version ${String(version)}`);
      served[version] += 1;
    };
    for (const v of early) count((await sees(expect, v.d, optIn, v.token)).version);
    let fresh = 0;
    while ((served.a === 0 || served.b === 0) && fresh < 60) {
      count((await arrives(h, expect, optIn)).version);
      fresh += 1;
    }
    expect.ok(served.a > 0 && served.b > 0, `each version was served (${JSON.stringify(served)})`);
    const during = served.a + served.b;
    const steps = await stats(h, expect, funnel, since(h, from), (s) => rowOf(s, id)?.views === 3 + during);
    const row = rowOf(steps, id);
    expect.equal(row?.views, 3 + during, 'the step counts every view: the 3 before the test and those during it');
    expect.equal(row?.versions.map((v) => [v.version, v.views, v.uniqueViews]), [['a', served.a, served.a], ['b', served.b, served.b]], 'versions a and b hold only what was served while the test ran');
    expect.equal(row?.uniqueViews, 3 + fresh, 'the step counts each visitor once');
    expect.ok((row?.uniqueViews ?? 0) < 3 + during, `fewer than the earlier views' visitors and the versions' added up (${3 + during})`);
  },
  'sites.funnel.stats.ac15': async ({ h, expect }) => {
    const funnel = await publish(h, expect, await springSale(h, expect, ['opt-in', 'thank you']));
    const optIn = stepUrl(funnel, 'opt-in');
    const id = pageOf(funnel, 'opt-in').id;
    const from = h.clock.now();
    const visitor = await arrives(h, expect, optIn);
    await h.clock.advance(DAY);
    await sees(expect, visitor.d, optIn, visitor.token);
    const row = rowOf(await stats(h, expect, funnel, since(h, from), (s) => rowOf(s, id)?.views === 2), id);
    expect.equal([row?.views, row?.uniqueViews], [2, 1], 'two views, one each day, by one visitor counted once');
  },
  'sites.funnel.stats.ac16': async ({ h, expect }) => {
    const { form: selling } = await sellingForm(h, expect, { currency: 'EUR' });
    const funnel = await sellingFunnel(h, expect, selling);
    const order = stepUrl(funnel, 'order');
    const id = pageOf(funnel, 'order').id;
    const from = h.clock.now();
    const [first, second] = [await arrives(h, expect, order), await arrives(h, expect, order)];
    await pays(h, expect, await orders(expect, first.d, selling, { email: emailOf('anna.berg'), kit: true }, order, first.token, 'a visitor buying a kit at 49 USD'), 'paying in USD');
    await pays(h, expect, await orders(expect, second.d, selling, { email: emailOf('luc.bernard'), gift: eur(30) }, order, second.token, 'a visitor giving 30 EUR'), 'paying in EUR');
    const row = rowOf(await stats(h, expect, funnel, since(h, from), (s) => rowOf(s, id)?.orders === 2), id);
    expect.equal(
      [row?.orders, row?.quantity, row?.sales, row?.averageCart, row?.earningsPerView, row?.earningsPerUniqueView],
      [2, 2, [eur(30), usd(49)], [eur(15), usd(24.5)], [eur(15), usd(24.5)], [eur(15), usd(24.5)]],
      'the step shows 2 orders and sales as two entries, 30 EUR and 49 USD, never added together, with the average cart and earnings per view per currency',
    );
  },
  'sites.funnel.stats.ac17': async ({ h, expect }) => {
    const { form: selling } = await sellingForm(h, expect);
    const funnel = await sellingFunnel(h, expect, selling, ['opt-in', 'order', 'thank you']);
    const order = stepUrl(funnel, 'order');
    const [first, second, third] = ['opt-in', 'order', 'thank you'].map((name) => pageOf(funnel, name));
    const from = h.clock.now();
    const buyer = await arrives(h, expect, order);
    const checkoutId = await orders(expect, buyer.d, selling, { email: emailOf('nora.jensen'), kit: true }, order, buyer.token, "a visitor ordering a kit on the step 'order'");
    await done(expect, rest(h, USER), S.PageDelete, { projectId: funnel.id, pageId: second?.id ?? '' }, "deleting the step 'order'");
    await publish(h, expect, await getProject(h, expect, funnel.id));
    await pays(h, expect, checkoutId, 'paying once the step is gone');
    const steps = await stats(h, expect, funnel, since(h, from), (s) => rowOf(s, second?.id ?? '')?.orders === 1);
    expect.equal(
      steps.map((s) => [s.pageId, s.name, s.removed, s.views, s.orders, s.quantity, s.sales]),
      [
        [first?.id, 'opt-in', false, 0, 0, 0, []],
        [third?.id, 'thank you', false, 0, 0, 0, []],
        [second?.id, null, true, 1, 1, 1, [usd(49)]],
      ],
      'the sale counts on the removed step the visitor ordered from: 1 order of 49 USD beside its 1 view, and none on the steps left',
    );
  },
  'sites.funnel.stats.ac18': async ({ h, expect }) => {
    const { form: selling } = await sellingForm(h, expect);
    const funnel = await sellingFunnel(h, expect, selling);
    const order = stepUrl(funnel, 'order');
    const id = pageOf(funnel, 'order').id;
    const from = h.clock.now();
    const test = await done(expect, rest(h, USER), S.SplitTestStart, { projectId: funnel.id, pageId: id, variant: web([section(heading('Second version of the order step'))]), shares: [50, 50] }, 'starting a 50/50 split test');
    const served = { a: 0, b: 0 };
    let buyer: Awaited<ReturnType<typeof arrives>> | null = null;
    for (let i = 0; i < 80 && buyer === null; i++) {
      const v = await arrives(h, expect, order);
      if (v.version !== 'a' && v.version !== 'b') throw new Error(`a view during the test named the version ${String(v.version)}`);
      served[v.version] += 1;
      if (v.version === 'b') buyer = v;
    }
    if (buyer === null) throw new Error('no visitor was served the second version in 80 arrivals');
    const address = new URL(order);
    address.searchParams.set('ps-split', 'b');
    const checkoutId = await orders(expect, buyer.d, selling, { email: emailOf('oskar.lund'), kit: true }, address.href, buyer.token, 'the visitor served the second version ordering a kit');
    const ended = await done(expect, rest(h, USER), S.SplitTestEnd, { id: test.id, keep: 'a' }, 'ending the test, keeping the first version');
    expect.equal(ended.status, 'ended', 'the test ended before the payment');
    await pays(h, expect, checkoutId, 'paying once the test has ended');
    const row = rowOf(await stats(h, expect, funnel, since(h, from), (s) => rowOf(s, id)?.orders === 1), id);
    expect.equal([row?.views, row?.orders, row?.sales], [served.a + served.b, 1, [usd(49)]], 'the step counts the order');
    expect.equal(
      row?.versions.map((v) => [v.version, v.views, v.orders, v.quantity, v.sales]),
      [...(served.a > 0 ? [['a', served.a, 0, 0, []]] : []), ['b', served.b, 1, 1, [usd(49)]]],
      'under the second version, the one the visitor was served when they ordered, and none under the first',
    );
  },
  'sites.funnel.stats.ac19': async ({ h, expect }) => {
    const { form: selling, productId } = await sellingForm(h, expect, { taxed: true });
    await done(expect, rest(h, 'Owner of Harbor'), P.TaxCreate, { label: 'TVA Lyon', rateBps: 2000, region: { country: 'FR', city: 'Lyon' }, productIds: [productId] }, 'a tax of 20% for Lyon');
    const funnel = await sellingFunnel(h, expect, selling);
    const order = stepUrl(funnel, 'order');
    const id = pageOf(funnel, 'order').id;
    const from = h.clock.now();
    const buyer = await arrives(h, expect, order);
    const lyon = { lines: ['1 Rue de la République'], city: 'Lyon', region: null, postalCode: '69001', country: 'FR' };
    const checkoutId = await orders(expect, buyer.d, selling, { email: emailOf('camille.roux'), kit: true }, order, buyer.token, 'a visitor in Lyon buying a kit', { address: lyon });
    const paid = await pays(h, expect, checkoutId, 'paying the kit with its tax');
    expect.equal(paid.order?.tax, usd(9.8), 'the tax is 20% of 49 USD: 9.80 USD');
    const row = rowOf(await stats(h, expect, funnel, since(h, from), (s) => rowOf(s, id)?.orders === 1), id);
    expect.equal(
      [row?.orders, row?.quantity, row?.sales, row?.averageCart, row?.earningsPerView, row?.earningsPerUniqueView],
      [1, 1, [usd(58.8)], [usd(58.8)], [usd(58.8)], [usd(58.8)]],
      "the step's sales are the checkout's total with its tax: 58.80 USD",
    );
  },
  'sites.funnel.stats.ac21': async ({ h, expect }) => {
    const { form: selling, priceId, productId } = await sellingForm(h, expect);
    const code = (await done(expect, rest(h, 'Owner of Harbor'), P.CouponCreate, { code: `SPRING${Date.now()}`.slice(0, 20), percentOffBps: 10_000, productIds: [productId] }, "a coupon taking the whole price of 'Starter kit' off")).code;
    const funnel = await sellingFunnel(h, expect, selling);
    const order = stepUrl(funnel, 'order');
    const id = pageOf(funnel, 'order').id;
    const from = h.clock.now();
    const buyer = await arrives(h, expect, order);
    const out = data<Sent>(await submit(buyer.d, selling.id, { email: emailOf('greta.holm'), kit: { priceId, quantity: 2 } }, { pageUrl: order, deviceToken: buyer.token, couponCode: code }), 'a visitor ordering 2 kits with the coupon');
    expect.equal([out.status, out.checkoutId, out.total], ['saved', null, usd(0)], 'nothing is left to pay, and the submission is saved at once');
    const row = rowOf(await stats(h, expect, funnel, since(h, from), (s) => rowOf(s, id)?.orders === 1), id);
    expect.equal(
      [row?.orders, row?.quantity, row?.salesRate, row?.sales, row?.averageCart, row?.earningsPerView, row?.earningsPerUniqueView],
      [1, 2, 1, [usd(0)], [usd(0)], [usd(0)], [usd(0)]],
      'the step shows 1 order of 2 items, and each money list holds one entry of 0 USD',
    );
  },
  'sites.funnel.stats.ac22': async ({ h, expect }) => {
    const { form: selling } = await sellingForm(h, expect);
    const funnel = await sellingFunnel(h, expect, selling);
    const order = stepUrl(funnel, 'order');
    const id = pageOf(funnel, 'order').id;
    const from = h.clock.now();
    const buyer = await arrives(h, expect, order);
    const checkoutId = await orders(expect, buyer.d, selling, { email: emailOf('ivan.petrov'), kit: true }, order, buyer.token, 'a visitor ordering a kit on the step');
    const down = await done(expect, rest(h, USER), S.ProjectUnpublish, { id: funnel.id }, 'unpublishing the funnel');
    expect.equal(down.live, null, 'the funnel is no longer live');
    await pays(h, expect, checkoutId, 'paying once the funnel is unpublished');
    const row = rowOf(await stats(h, expect, funnel, since(h, from), (s) => rowOf(s, id)?.orders === 1), id);
    expect.equal([row?.name, row?.removed, row?.views, row?.orders, row?.quantity, row?.sales], ['order', false, 1, 1, 1, [usd(49)]], 'the sale counts on the step the visitor ordered from: 1 order of 49 USD beside its 1 view');
  },

  'sites.funnel.stats.ac20': async ({ h, expect }) => {
    const signUp = await publishForm(h, expect, await form(h, expect, 'Newsletter sign-up', [EMAIL]));
    const built = await springSale(h, expect, ['opt-in', 'thank you']);
    const funnel = await publish(h, expect, await placeForm(h, expect, built, signUp.id, pageOf(built, 'opt-in').id));
    const optIn = stepUrl(funnel, 'opt-in');
    const id = pageOf(funnel, 'opt-in').id;
    const from = h.clock.now();
    const hers = await arrives(h, expect, optIn);
    await arrives(h, expect, optIn);
    const sent = expect.done<{ submissionId: string | null }>(await submit(hers.d, signUp.id, { email: emailOf('elena.costa') }, { pageUrl: optIn, deviceToken: hers.token }), 'a visitor signing up on the first step');
    const contactId = await contactOf(h, expect, sent.submissionId);
    expect.done(await rest(h, 'Owner of Harbor').call('records.owner.set', { recordId: contactId ?? '', ownerId: userId(h, 'Kim') }), 'assigning the new Contact to Kim');
    const period = since(h, from);
    const all = rowOf(await stats(h, expect, funnel, period, (s) => rowOf(s, id)?.optIns === 1 && rowOf(s, id)?.views === 2), id);
    expect.equal([all?.views, all?.uniqueViews, all?.optIns, all?.optInRate], [2, 2, 1, 0.5], 'a User who sees every Contact reads 2 views by 2 visitors and 1 opt-in, a rate of 0.5');
    await asKim(h, ASSIGNED_SITES, async (kim) => {
      const read = await done(expect, kim, S.FunnelStats, { projectId: funnel.id, ...period }, "Kim reading the funnel's figures");
      const row = rowOf(read.steps, id);
      expect.equal([row?.views, row?.uniqueViews, row?.optIns, row?.optInRate], [2, 2, 1, 0.5], 'Kim, who sees only her own Contacts, reads the whole figures, as Sam does: 2 views by 2 visitors, 1 opt-in, a rate of 0.5');
      const told = JSON.stringify([row?.views, row?.uniqueViews, row?.optIns, row?.optInRate]);
      expect.ok(row !== undefined && row.optIns <= row.uniqueViews && row.uniqueViews <= row.views, `Kim, who sees only her own Contacts, never reads more opt-ins than unique views, nor more unique views than views: [views, uniqueViews, optIns, optInRate] = ${told}`);
      expect.ok(row !== undefined && (row.optIns === 0 || (row.optInRate !== null && row.optInRate <= 1)), `and an opt-in she reads comes with a rate of at most 1: ${told}`);
    });
  },
} satisfies Bindings;
