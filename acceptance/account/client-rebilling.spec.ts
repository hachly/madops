// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { A, SALE_TOOLS, harborPay, owner, reportAccount, subId } from '../_support/account.ts';
import { OWNER } from '../_support/money.ts';
import { done } from '../_support/steps.ts';
import type { In, Out } from '../contracts/shared.ts';

const WEB = [...SALE_TOOLS, 'rebilling.get'];

export const uses: BindingFile['uses'] = {
  'account.rebilling.set.ac9': WEB,
  'account.rebilling.set.ac10': WEB,
  'account.rebilling.set.ac11': WEB,
  'account.rebilling.set.ac12': WEB,
  'account.rebilling.set.ac13': WEB,
};

const WAIT = 20_000;
const CLIENT = 'Birch';
type Item = In<typeof A.RebillingSet>['item'];
type Line = Out<typeof A.RebillingGet>['lines'][number];
const NAMES: Record<Item, string> = { texts: 'Texts', calls: 'Calls', email: 'Email', ai: 'AI', numbers: 'Phone numbers' };

interface Sent {
  method: string;
  tool: string;
  body: string;
}

interface Opened {
  page: BrowserPage;
  sent: Sent[];
  api: string;
}

async function lines(h: Harness, expect: Expect, what: string): Promise<Line[]> {
  return (await done(expect, owner(h), A.RebillingGet, { subAccountId: subId(h, CLIENT) }, what)).lines;
}
const lineOf = (all: readonly Line[], item: Item) => all.find((l) => l.item === item);

async function given(h: Harness, expect: Expect, item: Item, markupBps: number | null): Promise<void> {
  const target = { subAccountId: subId(h, CLIENT) };
  if (markupBps === null) {
    if (lineOf(await lines(h, expect, `reading ${CLIENT}'s lines`), item)?.from !== 'sub-account') return;
    await done(expect, owner(h), A.RebillingSet, { target, item, rebill: false }, `given ${CLIENT}'s ${item} not rebilled`);
    return;
  }
  await done(expect, owner(h), A.RebillingSet, { target, item, rebill: true, markupBps, currency: 'USD' }, `given ${CLIENT}'s ${item} rebilled at ${markupBps / 10_000} times`);
}

async function opened(h: Harness, expect: Expect): Promise<Opened> {
  const browser = await h.browser();
  const page = await browser.page({ as: OWNER, subAccount: null });
  await page.setViewportSize({ width: 1440, height: 900 });
  const api = `${browser.origin}/api/`;
  const sent: Sent[] = [];
  page.on('request', (r) => {
    if (!r.url().startsWith(api)) return;
    sent.push({ method: r.method(), tool: new URL(r.url()).pathname.replace(/^\/api\//, '').split('/').join('.'), body: r.postData() ?? '' });
  });
  await page.goto(`/agency/clients/${subId(h, CLIENT)}?tab=rebilling`);
  const shown = await page.getByTestId('client-rebilling').locator('[data-rebill-item="email"]').waitFor({ state: 'visible', timeout: 30_000 }).then(() => true, () => false);
  expect.ok(shown, `${CLIENT}'s Rebilling tab shows its lines; the page says: ${await words(page)}`);
  await settled(sent);
  return { page, sent, api };
}

const changes = (sent: readonly Sent[]) => sent.filter((s) => s.method !== 'GET');
const listed = (sent: readonly Sent[]) => JSON.stringify(changes(sent).map((s) => `${s.method} ${s.tool} ${s.body}`));

async function settled(sent: readonly Sent[], quiet = 1_500): Promise<void> {
  let count = -1;
  let since = Date.now();
  const until = Date.now() + WAIT;
  while (Date.now() < until) {
    if (sent.length !== count) {
      count = sent.length;
      since = Date.now();
    } else if (Date.now() - since >= quiet) return;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}

async function words(page: BrowserPage, max = 600): Promise<string> {
  const said = await page.locator('body').innerText({ timeout: 3_000 }).catch(() => '');
  return said.replace(/\s+/g, ' ').trim().slice(0, max);
}

async function oneSet(o: Opened, expect: Expect, act: () => Promise<void>, what: string): Promise<{ body: Record<string, unknown>; status: number }> {
  const before = changes(o.sent).length;
  const answered = o.page.waitForResponse((r) => r.url().startsWith(`${o.api}rebilling/set`) && r.request().method() !== 'GET', { timeout: WAIT });
  await act();
  const response = await answered.catch(() => null);
  expect.ok(response !== null, `${what} sends rebilling.set; the page sent ${listed(o.sent)} and says: ${await words(o.page)}`);
  await settled(o.sent);
  const made = changes(o.sent).slice(before);
  expect.equal(made.map((s) => s.tool), ['rebilling.set'], `${what} sends one rebilling.set and no other change, got ${listed(made)}`);
  return { body: JSON.parse(made[0]?.body || '{}') as Record<string, unknown>, status: response?.status() ?? 0 };
}

function row(o: Opened, item: Item) {
  const tr = o.page.getByTestId('client-rebilling').locator(`[data-rebill-item="${item}"]`);
  const box = tr.getByLabel(`Markup for ${NAMES[item]}`);
  const toggle = tr.getByRole('switch', { name: `Rebill ${NAMES[item]}` });
  return {
    box,
    toggle,
    isOn: async () => (await toggle.getAttribute('aria-checked')) === 'true',
    cells: async () => (await tr.locator('td').allInnerTexts()).map((text) => text.replace(/\s+/g, ' ').trim()),
  };
}

async function until(ok: () => Promise<boolean>): Promise<boolean> {
  const end = Date.now() + WAIT;
  for (;;) {
    if (await ok().catch(() => false)) return true;
    if (Date.now() > end) return false;
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
}

const amountIn = (cell: string | undefined): number => Number((cell ?? '').replace(/[^0-9.]/g, ''));
const showsMicros = (cell: string | undefined, micros: number): boolean => Math.abs(amountIn(cell) - micros / 1_000_000) <= Math.max(micros / 1_000_000 / 100, 0.005);

function showsItsDigits(cell: string | undefined, micros: number): boolean {
  const printed = (cell ?? '').replace(/[^0-9.]/g, '');
  const decimals = printed.includes('.') ? printed.length - printed.indexOf('.') - 1 : 0;
  const amount = Number(printed);
  return cell !== '$0.00' && printed !== '' && amount > 0 && Math.abs(amount - micros / 1_000_000) <= 0.5 / 10 ** decimals + 1e-9;
}

const EXACT: Readonly<Record<number, string>> = { 600: '$0.0006', 900: '$0.0009', 1500: '$0.0015' };
const exactly = (expect: Expect, cell: string | undefined, micros: number, what: string): void => {
  const words = EXACT[micros];
  if (words !== undefined) expect.equal(cell, words, `${what} reads exactly ${words}`);
};

export default {
  'account.rebilling.set.ac9': async ({ h, expect }) => {
    await harborPay(h, expect);
    await given(h, expect, 'email', null);
    const o = await opened(h, expect);
    const email = row(o, 'email');
    expect.equal(await email.isOn(), false, "given Birch's Email line off");
    await email.box.fill('1.5');
    const sent = await oneSet(o, expect, () => email.toggle.click({ timeout: WAIT }), 'switching Email on with 1.5 typed');
    expect.equal(sent.status, 200, 'the change is taken');
    expect.equal([sent.body['item'], sent.body['rebill'], sent.body['markupBps'], sent.body['target']], ['email', true, 15_000, { subAccountId: subId(h, CLIENT) }], "for Birch's email, with rebill true and the typed markup, 15000");
    expect.ok(await until(email.isOn), `the Email line's switch is on; its row says ${JSON.stringify(await email.cells())}`);
    const line = lineOf(await lines(h, expect, "reading Birch's lines"), 'email');
    expect.equal([line?.rebilled, line?.markupBps, line?.from], [true, 15_000, 'sub-account'], 'and the tools read Email rebilled at one and a half times, as its own setting');
  },

  'account.rebilling.set.ac10': async ({ h, expect }) => {
    await harborPay(h, expect);
    await given(h, expect, 'numbers', 15_000);
    try {
      const o = await opened(h, expect);
      const numbers = row(o, 'numbers');
      expect.equal([await numbers.isOn(), await numbers.box.inputValue()], [true, '1.5'], "given Birch's Phone numbers line on at 1.5");
      const before = await numbers.cells();
      await numbers.box.fill('2.5');
      const sent = await oneSet(o, expect, () => numbers.box.press('Tab'), 'leaving the markup box with 2.5 typed');
      expect.equal(sent.status, 200, 'the change is taken');
      expect.equal([sent.body['item'], sent.body['rebill'], sent.body['markupBps']], ['numbers', true, 25_000], "for Birch's numbers, with the new markup, 25000");
      const line = lineOf(await lines(h, expect, "reading Birch's lines"), 'numbers');
      expect.equal([line?.rebilled, line?.markupBps], [true, 25_000], 'the tools read the new markup');
      const price = line?.price?.amountMicros ?? 0;
      const followed = await until(async () => showsMicros((await numbers.cells())[3], price) && (await numbers.cells())[3] !== before[3]);
      expect.ok(followed, `the row's Client pays follows, at ${price} millionths (it said ${before[3]}, and now the row says ${JSON.stringify(await numbers.cells())})`);
      expect.equal(await numbers.box.inputValue(), '2.5', 'the box keeps the markup');
    } finally {
      await given(h, expect, 'numbers', null);
    }
  },

  'account.rebilling.set.ac11': async ({ h, expect }) => {
    await harborPay(h, expect);
    await given(h, expect, 'email', 25_000);
    await given(h, expect, 'calls', 30_000);
    try {
      const others = (await lines(h, expect, "reading Birch's lines")).filter((l) => l.item !== 'email');
      const o = await opened(h, expect);
      const email = row(o, 'email');
      expect.equal(await email.isOn(), true, "given Birch's Email line on");
      const sent = await oneSet(o, expect, () => email.toggle.click({ timeout: WAIT }), 'switching Email off');
      expect.equal(sent.status, 200, 'the change is taken');
      expect.equal(sent.body, { target: { subAccountId: subId(h, CLIENT) }, item: 'email', rebill: false }, "for Birch's email alone, with rebill false and nothing else");
      expect.ok(await until(async () => !(await email.isOn())), `the Email line's switch is off; its row says ${JSON.stringify(await email.cells())}`);
      const after = await lines(h, expect, "reading Birch's lines after");
      expect.equal(lineOf(after, 'email')?.rebilled, false, 'the tools read Email not rebilled');
      expect.equal(after.filter((l) => l.item !== 'email'), others, 'and every other line as it was, Calls still rebilled at three times');
      expect.equal(await row(o, 'calls').isOn(), true, 'the Calls line stays on on the page');
    } finally {
      await given(h, expect, 'calls', null);
    }
  },

  'account.rebilling.set.ac12': async ({ h, expect }) => {
    const account = await harborPay(h, expect);
    await given(h, expect, 'email', null);
    await reportAccount(h, expect, account, { ready: true, lossesCarriedBy: 'platform' });
    try {
      const o = await opened(h, expect);
      const email = row(o, 'email');
      expect.equal(await email.isOn(), false, "given Birch's Email line off");
      await email.box.fill('2');
      const sent = await oneSet(o, expect, () => email.toggle.click({ timeout: WAIT }), 'switching Email on');
      expect.equal([sent.status, sent.body['rebill']], [400, true], 'the switch-on is refused');
      const said = await words(o.page, 4_000);
      expect.ok(/negative balances?/i.test(said), `the page says why in plain words, naming the negative balances the Payment account must carry; it says: ${said.slice(0, 900)}`);
      expect.ok(!/invalid_input|rebilling\.set|\b400\b/.test(said), 'with no code or tool name');
      expect.equal(await email.isOn(), false, 'the line stays off on the page');
      expect.equal(lineOf(await lines(h, expect, "reading Birch's lines"), 'email')?.rebilled ?? false, false, 'and in what the tools read');
    } finally {
      await reportAccount(h, expect, account, { ready: true, lossesCarriedBy: 'provider' });
    }
  },

  'account.rebilling.set.ac13': async ({ h, expect }) => {
    await harborPay(h, expect);
    await given(h, expect, 'email', 15_000);
    try {
      const o = await opened(h, expect);
      const email = row(o, 'email');
      const lineNow = async (what: string) => lineOf(await lines(h, expect, what), 'email');
      const first = await lineNow("reading Birch's lines");
      const ours = first?.ourPrice.amountMicros ?? 0;
      const priceBefore = first?.price?.amountMicros ?? 0;
      expect.ok(ours > 0 && ours < 10_000 && priceBefore > 0 && priceBefore < 10_000, `given Email's prices under a cent (we charge ${ours} millionths, the client pays ${priceBefore})`);
      const before = await email.cells();
      expect.ok(showsItsDigits(before[1], ours), `You pay shows its significant digits, ${ours} millionths, never "$0.00" (the row says ${JSON.stringify(before)})`);
      expect.ok(showsItsDigits(before[3], priceBefore), `Client pays shows its significant digits, ${priceBefore} millionths, never "$0.00" (the row says ${JSON.stringify(before)})`);
      exactly(expect, before[1], ours, 'You pay');
      exactly(expect, before[3], priceBefore, 'Client pays');
      await email.box.fill('2.5');
      await oneSet(o, expect, () => email.box.press('Tab'), 'leaving the markup box with 2.5 typed');
      const priceAfter = (await lineNow("reading Birch's lines after"))?.price?.amountMicros ?? 0;
      expect.ok(priceAfter > priceBefore, `the tools answer a higher client price (${priceBefore} to ${priceAfter} millionths)`);
      const followed = await until(async () => showsItsDigits((await email.cells())[3], priceAfter) && (await email.cells())[3] !== before[3]);
      const after = await email.cells();
      expect.ok(followed, `Client pays changes with the markup, to ${priceAfter} millionths in its significant digits (it said ${before[3]}, and now the row says ${JSON.stringify(after)})`);
      exactly(expect, after[3], priceAfter, 'Client pays after the change');
      expect.equal(after[1], before[1], 'and You pay stays as it was');
    } finally {
      await given(h, expect, 'email', null);
    }
  },
} satisfies Bindings;
