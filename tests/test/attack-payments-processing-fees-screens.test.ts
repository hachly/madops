// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import type { Locator, Page } from '@playwright/test';
import { ROLE_ACTIONS } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Harness } from '../src/index.ts';
import { BRAND, CARD, checkout, ok, oneTime, product, usd, visitor } from './attack-payments.ts';
import { bootLifecycle } from './attack-payments-lifecycle.ts';
import { asRole } from './attack-records.ts';
import { FEE_GET, type FeeRow, type Paid, type Terms, accountIdOf, chargedSince, feeOff, invoiceOf, owner, payAsShown, setFee } from './attack-payments-processing-fees.ts';

let h: Harness;
let acme = '';
beforeAll(async () => {
  h = await bootLifecycle();
  acme = await accountIdOf(h);
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const LONG = 5 * 60_000;
const WAIT = 30_000;
const UPDATE_PATH = '/api/payments/processing-fees/update';
const RAW_KEY = /\b(money|settings)\.[a-z][\w-]*\.[\w.-]+/;
const words = async (target: Locator): Promise<string> => ((await target.innerText()) ?? '').replace(/\s+/g, ' ').trim();
const termsOf = (row: FeeRow | undefined): Terms | null => (row ? { on: row.on, basisPoints: row.basisPoints, flat: row.flat, methods: row.methods } : null);
async function acmeFee(): Promise<Terms | null> {
  return termsOf(ok<{ fees: FeeRow[] }>(await owner(h).call(FEE_GET, {}), 'reading the fees').fees.find((f) => f.paymentAccountId === acme));
}
async function until<T>(read: () => Promise<T>, done: (value: T) => boolean, page: Page): Promise<T> {
  let value = await read();
  for (let i = 0; i < 40 && !done(value); i++) {
    await page.waitForTimeout(250);
    value = await read();
  }
  return value;
}

interface Styled {
  color: string;
  backgroundColor: string;
  fontSize: string;
}
const styleOf = (target: Locator): Promise<Styled> =>
  target.evaluate((el) => {
    const s = (globalThis as unknown as { getComputedStyle(e: unknown): Styled }).getComputedStyle(el);
    return { color: s.color, backgroundColor: s.backgroundColor, fontSize: s.fontSize };
  });
const groundOf = (target: Locator): Promise<string> =>
  target.evaluate((el) => {
    let node = el as unknown as { parentElement: unknown } | null;
    const style = (n: unknown) => (globalThis as unknown as { getComputedStyle(e: unknown): { backgroundColor: string } }).getComputedStyle(n).backgroundColor;
    while (node) {
      const bg = style(node);
      if (bg && bg !== 'rgba(0, 0, 0, 0)' && bg !== 'transparent') return bg;
      node = node.parentElement as typeof node;
    }
    return 'rgb(255, 255, 255)';
  });
const tokenColour = (page: Page, token: string): Promise<string> =>
  page.evaluate((name) => {
    const g = globalThis as unknown as { document: { createElement(t: string): { style: { color: string }; remove(): void }; body: { appendChild(n: unknown): void } }; getComputedStyle(e: unknown): { color: string } };
    const probe = g.document.createElement('span');
    probe.style.color = `var(${name})`;
    g.document.body.appendChild(probe);
    const colour = g.getComputedStyle(probe).color;
    probe.remove();
    return colour;
  }, token);
function contrast(a: string, b: string): number {
  const lum = (css: string): number => {
    const m = /^rgba?\((\d+),\s*(\d+),\s*(\d+)/.exec(css);
    if (!m) return Number.NaN;
    const [r, g, bl] = [m[1], m[2], m[3]].map((x) => {
      const c = Number(x) / 255;
      return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
    }) as [number, number, number];
    return 0.2126 * r + 0.7152 * g + 0.0722 * bl;
  };
  const [hi, lo] = [lum(a), lum(b)].sort((x, y) => y - x) as [number, number];
  return Math.round(((hi + 0.05) / (lo + 0.05)) * 100) / 100;
}
const overflows = (page: Page): Promise<boolean> =>
  page.evaluate(() => {
    const d = (globalThis as unknown as { document: { documentElement: { scrollWidth: number; clientWidth: number } } }).document.documentElement;
    return d.scrollWidth > d.clientWidth + 1;
  });

async function typeCard(page: Page, frame: string): Promise<void> {
  const fields = page.frameLocator(frame);
  await fields.locator('#n').fill('4242 4242 4242 4242', { timeout: WAIT });
  await fields.locator('#e').fill('12 / 34');
  await fields.locator('#c').fill('123');
}
function bodiesTo(page: Page, part: string): Record<string, unknown>[] {
  const seen: Record<string, unknown>[] = [];
  page.on('request', (r) => {
    if (r.method() === 'POST' && r.url().includes(part)) {
      try {
        seen.push(JSON.parse(r.postData() ?? '{}') as Record<string, unknown>);
      } catch {
        seen.push({});
      }
    }
  });
  return seen;
}
const inputOf = (body: Record<string, unknown> | undefined): Record<string, unknown> => ((body?.['input'] as Record<string, unknown> | undefined) ?? body ?? {});

describe('Settings › Processing fees', () => {
  const seen = {
    first: null as { title: string; on: string | null; percent: string; flat: string; card: string | null; methods: string; note: string; rawKey: string | null } | null,
    example: '',
    saved: null as Terms | null,
    sent: [] as Record<string, unknown>[],
    warned: null as { visible: boolean; words: string } | null,
    undoShown: false,
    undone: null as Terms | null,
    dismissed: null as { gone: boolean; afterReload: boolean } | null,
    again: false,
    refusals: null as { tooMuch: string; tooMuchSave: boolean; empty: string; emptySave: boolean; requests: number } | null,
    cap: null as { example: string; save: boolean; card: string } | null,
    phone: null as boolean | null,
    exampleStyle: null as { muted: boolean; readable: boolean } | null,
    readOnly: null as { notice: boolean; on: boolean; percent: boolean; save: boolean } | null,
  };
  beforeAll(async () => {
    await feeOff(h);
    const browser = await h.browser();
    const open = async (as: string): Promise<Page> => {
      const page = await browser.page({ as, subAccount: 'Acme' });
      await page.setViewportSize({ width: 1440, height: 1000 });
      await page.goto(browser.path('Acme', 'payments/settings/payment-processing-fees'));
      await page.getByTestId(`processing-fee-${acme}`).waitFor({ state: 'visible', timeout: WAIT });
      return page;
    };
    const page = await open('Acme Admin');
    const section = page.getByTestId('payment-processing-fees');
    const card = page.getByTestId(`processing-fee-${acme}`);
    await page.waitForTimeout(500);
    const all = await words(section);
    seen.first = {
      title: all,
      on: await page.getByTestId(`processing-fee-on-${acme}`).getAttribute('aria-checked'),
      percent: await page.getByTestId(`processing-fee-percent-${acme}`).inputValue(),
      flat: await page.locator(`#fee-${acme}-flat`).inputValue(),
      card: await page.getByTestId(`processing-fee-method-${acme}-card`).getAttribute('aria-checked'),
      methods: await words(page.getByTestId(`processing-fee-methods-${acme}`)),
      note: (await page.getByTestId('processing-fees-note').count()) > 0 ? await words(page.getByTestId('processing-fees-note')) : '',
      rawKey: RAW_KEY.exec(all)?.[0] ?? null,
    };
    const sent = bodiesTo(page, UPDATE_PATH);
    await page.getByTestId(`processing-fee-on-${acme}`).click({ timeout: WAIT });
    await page.getByTestId(`processing-fee-percent-${acme}`).fill('2.9');
    await page.locator(`#fee-${acme}-flat`).fill('0.30');
    await page.locator(`#fee-${acme}-flat`).blur();
    await page.waitForTimeout(300);
    seen.example = (await page.getByTestId(`processing-fee-example-${acme}`).count()) > 0 ? await words(page.getByTestId(`processing-fee-example-${acme}`)) : '';
    const example = page.getByTestId(`processing-fee-example-${acme}`);
    if ((await example.count()) > 0) {
      const style = await styleOf(example);
      seen.exampleStyle = { muted: style.color === (await tokenColour(page, '--text-muted')), readable: contrast(style.color, await groundOf(example)) >= 4.5 };
    }
    const answered = page.waitForResponse((r) => new URL(r.url()).pathname === UPDATE_PATH && r.request().method() === 'POST', { timeout: WAIT });
    await page.getByTestId(`processing-fee-save-${acme}`).click({ timeout: WAIT });
    await answered;
    await page.waitForTimeout(500);
    seen.saved = await acmeFee();
    seen.sent = sent.map(inputOf);
    const note = page.getByTestId('processing-fees-note');
    seen.warned = { visible: await note.isVisible(), words: (await note.count()) > 0 ? await words(note) : '' };
    const undo = page.getByRole('button', { name: /^undo$/i });
    seen.undoShown = await undo.waitFor({ state: 'visible', timeout: WAIT }).then(
      () => true,
      () => false,
    );
    if (seen.undoShown) {
      await undo.click();
      seen.undone = await until(acmeFee, (f) => f?.on === false, page);
    }
    await page.reload();
    await card.waitFor({ state: 'visible', timeout: WAIT });
    if ((await page.getByTestId('processing-fees-note-dismiss').count()) > 0) await page.getByTestId('processing-fees-note-dismiss').click();
    const gone = (await page.getByTestId('processing-fees-note').count()) === 0;
    await page.reload();
    await card.waitFor({ state: 'visible', timeout: WAIT });
    await page.waitForTimeout(500);
    seen.dismissed = { gone, afterReload: (await page.getByTestId('processing-fees-note').count()) === 0 };
    await page.getByTestId(`processing-fee-on-${acme}`).click({ timeout: WAIT });
    await page.getByTestId(`processing-fee-percent-${acme}`).fill('2.5');
    const answered2 = page.waitForResponse((r) => new URL(r.url()).pathname === UPDATE_PATH && r.request().method() === 'POST', { timeout: WAIT });
    await page.getByTestId(`processing-fee-save-${acme}`).click({ timeout: WAIT });
    await answered2;
    await page.waitForTimeout(500);
    seen.again = await page.getByTestId('processing-fees-note').isVisible();
    await feeOff(h);
    await page.reload();
    await card.waitFor({ state: 'visible', timeout: WAIT });
    await page.waitForTimeout(500);
    const before = sent.length;
    await page.getByTestId(`processing-fee-on-${acme}`).click({ timeout: WAIT });
    await page.getByTestId(`processing-fee-percent-${acme}`).fill('12');
    await page.waitForTimeout(300);
    const tooMuch = await words(card);
    const tooMuchSave = await page.getByTestId(`processing-fee-save-${acme}`).isDisabled();
    await page.getByTestId(`processing-fee-percent-${acme}`).fill('');
    await page.waitForTimeout(300);
    const empty = await words(card);
    const emptySave = await page.getByTestId(`processing-fee-save-${acme}`).isDisabled();
    await page.getByTestId(`processing-fee-percent-${acme}`).press('Enter');
    await page.waitForTimeout(800);
    seen.refusals = { tooMuch, tooMuchSave, empty, emptySave, requests: sent.length - before };
    await page.getByTestId(`processing-fee-percent-${acme}`).fill('10');
    await page.locator(`#fee-${acme}-flat`).fill('150');
    await page.locator(`#fee-${acme}-flat`).blur();
    await page.waitForTimeout(300);
    const capExample = page.getByTestId(`processing-fee-example-${acme}`);
    seen.cap = { example: (await capExample.count()) > 0 ? await words(capExample) : '', save: await page.getByTestId(`processing-fee-save-${acme}`).isEnabled(), card: await words(card) };
    await page.setViewportSize({ width: 390, height: 844 });
    await page.waitForTimeout(400);
    seen.phone = await overflows(page);
    await page.close();

    await asRole(h, 'Sam', { rights: { payments: ROLE_ACTIONS.filter((a) => a !== 'manage-settings') } }, async () => {
      const sam = await open('Sam');
      await sam.getByTestId(`processing-fee-on-${acme}`).click({ timeout: WAIT });
      await sam.getByTestId(`processing-fee-percent-${acme}`).fill('3');
      const refused = sam.waitForResponse((r) => new URL(r.url()).pathname === UPDATE_PATH && r.request().method() === 'POST', { timeout: WAIT });
      await sam.getByTestId(`processing-fee-save-${acme}`).click({ timeout: WAIT });
      await refused;
      await sam.getByTestId('settings-read-only').waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
      seen.readOnly = {
        notice: await sam.getByTestId('settings-read-only').isVisible(),
        on: await sam.getByTestId(`processing-fee-on-${acme}`).isDisabled(),
        percent: await sam.getByTestId(`processing-fee-percent-${acme}`).isDisabled(),
        save: await sam.getByTestId(`processing-fee-save-${acme}`).isDisabled(),
      };
      await sam.close();
    });
    await feeOff(h);
  }, 2 * LONG);

  it('opens with the account off: switch off, no percentage or flat amount, cards ticked, the ways to pay in words, the note on where it is restricted, and no message key on screen', () => {
    expect({ ...seen.first, title: /Processing fees/.test(seen.first?.title ?? ''), methods: seen.first?.methods, note: /restricted/.test(seen.first?.note ?? '') }).toEqual({
      title: true,
      on: 'false',
      percent: '',
      flat: '',
      card: 'true',
      methods: 'Card Apple Pay Google Pay Bank debit',
      note: true,
      rawKey: null,
    });
  });
  it('switched on at 2.9% and 0.30, the example says a payer paying 100.00 pays 3.20 more, in the muted text token and readable', () => {
    expect({ example: /100\.00.*pay.*3\.20 more/.test(seen.example), style: seen.exampleStyle }, seen.example).toEqual({ example: true, style: { muted: true, readable: true } });
  });
  it('Save sends the fee once, in basis points with the flat amount in millionths, and the account then has it', () => {
    expect({ sent: seen.sent.map((s) => ({ on: s['on'], basisPoints: s['basisPoints'], flat: s['flat'] })), saved: seen.saved }).toEqual({
      sent: [{ on: true, basisPoints: 290, flat: { amountMicros: 300_000, currency: 'USD' } }],
      saved: { on: true, basisPoints: 290, flat: { amountMicros: 300_000, currency: 'USD' }, methods: ['card'] },
    });
  });
  it('the save answers the surcharging warning in the note', () => {
    expect({ visible: seen.warned?.visible, restricted: /restricted/.test(seen.warned?.words ?? '') }).toEqual({ visible: true, restricted: true });
  });
  it('the save shows Undo, which switches the fee off again', () => {
    expect({ shown: seen.undoShown, undone: seen.undone?.on }).toEqual({ shown: true, undone: false });
  });
  it('the note can be put away, and stays away when the page is loaded again', () => {
    expect(seen.dismissed).toEqual({ gone: true, afterReload: true });
  });
  it('switching a fee on again shows the warning, though the note was put away', () => {
    expect(seen.again).toBe(true);
  });
  it('12% and a fee switched on with nothing are said in words with Save disabled, and Enter sends nothing', () => {
    expect({
      tooMuch: /percentage from 0 to 10/.test(seen.refusals?.tooMuch ?? ''),
      tooMuchSave: seen.refusals?.tooMuchSave,
      empty: /Add a percentage or a flat amount/.test(seen.refusals?.empty ?? ''),
      emptySave: seen.refusals?.emptySave,
      requests: seen.refusals?.requests,
    }).toEqual({ tooMuch: true, tooMuchSave: true, empty: true, emptySave: true, requests: 0 });
  });
  it('at 10% and a flat 150.00 the example says the capped fee (a payer paying 100.00 pays 10.00 more), the flat amount is not refused, Save is offered, and the hint says the 10% cap', () => {
    expect(
      { example: /100\.00.*pay.*\b10\.00 more/.test(seen.cap?.example ?? ''), save: seen.cap?.save, refused: /at most 100/.test(seen.cap?.card ?? ''), cap: /within the 10% cap/.test(seen.cap?.card ?? '') },
      JSON.stringify(seen.cap),
    ).toEqual({ example: true, save: true, refused: false, cap: true });
  });
  it("nothing is wider than a phone's screen (390px)", () => {
    expect(seen.phone).toBe(false);
  });
  it('a Role without manage-settings is refused its first save, and the section then reads read only', () => {
    expect(seen.readOnly).toEqual({ notice: true, on: true, percent: true, save: true });
  });
});

interface PayLook {
  fee: string;
  button: string;
  feeAboveButton: boolean;
  feeMuted: boolean;
  feeReadable: boolean;
  rawKey: string | null;
}
async function payLook(page: Page, frame: string, fee: Locator, button: Locator): Promise<PayLook> {
  await button.waitFor({ state: 'visible', timeout: WAIT });
  await page.waitForTimeout(500);
  const has = (await fee.count()) > 0;
  const feeBox = has ? await fee.boundingBox() : null;
  const buttonBox = await button.boundingBox();
  const style = has ? await styleOf(fee) : null;
  const text = await words(page.getByTestId(frame));
  return {
    fee: has ? await words(fee) : '',
    button: await words(button),
    feeAboveButton: feeBox !== null && buttonBox !== null && feeBox.y + feeBox.height <= buttonBox.y,
    feeMuted: style !== null && style.color === (await tokenColour(page, '--text-muted')),
    feeReadable: style !== null && has && contrast(style.color, await groundOf(fee)) >= 4.5,
    rawKey: RAW_KEY.exec(text)?.[0] ?? null,
  };
}

describe('the invoice pay page', () => {
  const seen = {
    look: null as PayLook | null,
    sent: [] as Record<string, unknown>[],
    charged: [] as number[],
    done: '',
    phone: null as boolean | null,
    stale: null as { before: PayLook | null; refused: string; after: PayLook | null; sent: unknown[]; charged: number[]; done: string } | null,
    capped: null as { look: PayLook; sent: unknown[]; charged: number[]; done: string } | null,
  };
  beforeAll(async () => {
    await setFee(h, { basisPoints: 290, flat: usd(0.3) });
    const browser = await h.browser();
    const host = h.world.brand(BRAND).host;
    const openPay = async (payUrl: string): Promise<Page> => {
      const page = await browser.page({ host });
      await page.goto(`https://${host}${new URL(payUrl).pathname}`);
      return page;
    };
    const frame = '[data-testid="invoice-pay"] iframe';
    const button = (page: Page) => page.locator('[data-testid="invoice-pay"] button[type="submit"]');
    const invoice = await invoiceOf(h, usd(100));
    const page = await openPay(invoice.payUrl);
    seen.look = await payLook(page, 'invoice-pay', page.getByTestId('invoice-pay-fee'), button(page));
    await page.setViewportSize({ width: 390, height: 844 });
    await page.waitForTimeout(300);
    seen.phone = await overflows(page);
    await page.setViewportSize({ width: 1280, height: 900 });
    const sent = bodiesTo(page, 'invoices/pay');
    await typeCard(page, frame);
    const mark = h.fakes.payments.sent.length;
    await button(page).click({ timeout: WAIT });
    await page.getByTestId('invoice-pay-done-fee').waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
    seen.done = (await page.getByTestId('invoice-pay-done-fee').count()) > 0 ? await words(page.getByTestId('invoice-pay-done-fee')) : '';
    seen.sent = sent.map(inputOf);
    seen.charged = chargedSince(h, mark);
    await page.close();

    const stale = await invoiceOf(h, usd(100));
    const sp = await openPay(stale.payUrl);
    const before = await payLook(sp, 'invoice-pay', sp.getByTestId('invoice-pay-fee'), button(sp));
    await setFee(h, { basisPoints: 300, flat: usd(0.3) });
    const staleSent = bodiesTo(sp, 'invoices/pay');
    await typeCard(sp, frame);
    const m2 = h.fakes.payments.sent.length;
    const refusedAnswer = sp.waitForResponse((r) => r.url().includes('invoices/pay') && r.request().method() === 'POST', { timeout: WAIT });
    await button(sp).click({ timeout: WAIT });
    await refusedAnswer;
    for (let i = 0; i < 40 && !/3\.30/.test((await sp.getByTestId('invoice-pay-fee').count()) > 0 ? await words(sp.getByTestId('invoice-pay-fee')) : ''); i++) await sp.waitForTimeout(250);
    const refused = await words(sp.getByTestId('invoice-pay'));
    const after = await payLook(sp, 'invoice-pay', sp.getByTestId('invoice-pay-fee'), button(sp));
    await typeCard(sp, frame).catch(() => undefined);
    await button(sp).click({ timeout: WAIT });
    await sp.getByTestId('invoice-pay-done-fee').waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
    const done = (await sp.getByTestId('invoice-pay-done-fee').count()) > 0 ? await words(sp.getByTestId('invoice-pay-done-fee')) : '';
    seen.stale = { before, refused, after, sent: staleSent.map((b) => inputOf(b)['confirmFee']), charged: chargedSince(h, m2), done };
    await sp.close();

    await setFee(h, { basisPoints: 0, flat: usd(25) });
    const capped = await invoiceOf(h, usd(100));
    const cp = await openPay(capped.payUrl);
    const capLook = await payLook(cp, 'invoice-pay', cp.getByTestId('invoice-pay-fee'), button(cp));
    const capSent = bodiesTo(cp, 'invoices/pay');
    await typeCard(cp, frame);
    const m3 = h.fakes.payments.sent.length;
    await button(cp).click({ timeout: WAIT });
    await cp.getByTestId('invoice-pay-done-fee').waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
    const capDone = (await cp.getByTestId('invoice-pay-done-fee').count()) > 0 ? await words(cp.getByTestId('invoice-pay-done-fee')) : '';
    seen.capped = { look: capLook, sent: capSent.map((b) => inputOf(b)['confirmFee']), charged: chargedSince(h, m3), done: capDone };
    await cp.close();
    await feeOff(h);
  }, 2 * LONG);

  it('shows the fee as its own line, "Processing fee $3.20", above the pay button, in the muted text token and readable, with no message key', () => {
    expect({ ...seen.look, fee: /^Processing fee \S*3\.20$/.test(seen.look?.fee ?? ''), button: undefined }, seen.look?.fee).toEqual({ fee: true, button: undefined, feeAboveButton: true, feeMuted: true, feeReadable: true, rawKey: null });
  });
  it('the pay button says the sum, 103.20', () => {
    expect(seen.look?.button).toMatch(/103\.20/);
  });
  it('paying confirms that very fee (3.20) and the provider is asked 103.20; the page then says the fee it included', () => {
    expect({ confirmFee: seen.sent.map((s) => s['confirmFee']), charged: seen.charged, done: /Includes a \S*3\.20 processing fee/.test(seen.done) }, seen.done).toEqual({ confirmFee: [{ amountMicros: 3_200_000, currency: 'USD' }], charged: [103_200_000], done: true });
  });
  it("nothing is wider than a phone's screen (390px)", () => {
    expect(seen.phone).toBe(false);
  });
  it('a fee raised by staff while the page was open is refused with nothing charged, read again and shown (3.30, the button 103.30), and then pays 103.30', () => {
    expect({
      before: /3\.20/.test(seen.stale?.before?.fee ?? ''),
      refusedSays: /processing fee is now/i.test(seen.stale?.refused ?? ''),
      after: /^Processing fee \S*3\.30$/.test(seen.stale?.after?.fee ?? ''),
      button: /103\.30/.test(seen.stale?.after?.button ?? ''),
      sent: seen.stale?.sent,
      charged: seen.stale?.charged,
      done: /3\.30/.test(seen.stale?.done ?? ''),
    }, JSON.stringify(seen.stale)).toEqual({
      before: true,
      refusedSays: true,
      after: true,
      button: true,
      sent: [
        { amountMicros: 3_200_000, currency: 'USD' },
        { amountMicros: 3_300_000, currency: 'USD' },
      ],
      charged: [103_300_000],
      done: true,
    });
  });
  it('at the 10% cap (a flat 25.00 on 100.00) the page shows "Processing fee $10.00", the button 110.00, confirms 10.00, and the provider is asked 110.00', () => {
    expect(
      {
        fee: /^Processing fee \S*10\.00$/.test(seen.capped?.look.fee ?? ''),
        button: /110\.00/.test(seen.capped?.look.button ?? ''),
        sent: seen.capped?.sent,
        charged: seen.capped?.charged,
        done: /Includes a \S*10\.00 processing fee/.test(seen.capped?.done ?? ''),
      },
      JSON.stringify(seen.capped),
    ).toEqual({ fee: true, button: true, sent: [{ amountMicros: 10_000_000, currency: 'USD' }], charged: [110_000_000], done: true });
  });
});

describe('the checkout pay page', () => {
  const seen = { look: null as PayLook | null, cash: null as { fee: number; button: string } | null, back: '', sent: [] as unknown[], charged: [] as number[], status: '' };
  beforeAll(async () => {
    await setFee(h, { basisPoints: 250 });
    ok(await owner(h).call('payments.manual-methods.update', { methods: [{ method: 'cash', on: true, instructions: 'Pay at the front desk.' }] }), 'switching cash on');
    const kit = await product(h, { oneTime: usd(49) });
    const co = await checkout(h, [{ priceId: oneTime(kit).id, quantity: 1 }]);
    const browser = await h.browser();
    const host = h.world.brand(BRAND).host;
    const page = await browser.page({ host });
    await page.goto(`https://${host}/checkouts/${co.id}`);
    const submit = page.getByTestId('checkout-submit');
    seen.look = await payLook(page, 'checkout-pay', page.getByTestId('checkout-fee'), submit);
    await page.getByTestId('checkout-way-cash').check({ timeout: WAIT });
    await page.waitForTimeout(300);
    seen.cash = { fee: await page.getByTestId('checkout-fee').count(), button: await words(submit) };
    await page.getByTestId('checkout-way-card').check({ timeout: WAIT });
    await page.waitForTimeout(300);
    seen.back = (await page.getByTestId('checkout-fee').count()) > 0 ? await words(page.getByTestId('checkout-fee')) : '';
    const sent = bodiesTo(page, 'checkouts/complete');
    await typeCard(page, '[data-testid="checkout-pay"] iframe');
    const mark = h.fakes.payments.sent.length;
    await submit.click({ timeout: WAIT });
    for (let i = 0; i < 40 && chargedSince(h, mark).length === 0; i++) await page.waitForTimeout(250);
    await page.waitForTimeout(500);
    seen.sent = sent.map((b) => inputOf(b)['confirmFee']);
    seen.charged = chargedSince(h, mark);
    seen.status = ok<{ checkout: { status: string } }>(await visitor(h).call('payments.checkout-pages.get', { checkoutId: co.id }), 'reading the checkout').checkout.status;
    await page.close();
    ok(await owner(h).call('payments.manual-methods.update', { methods: [{ method: 'cash', on: false }] }), 'switching cash off');
    await feeOff(h);
  }, 2 * LONG);

  it('shows the fee as its own line, "Processing fee $1.23" on 49.00, above the pay button, muted and readable, with no message key; the button says 50.23', () => {
    expect({ ...seen.look, fee: /^Processing fee \S*1\.23$/.test(seen.look?.fee ?? ''), button: /50\.23/.test(seen.look?.button ?? '') }, JSON.stringify(seen.look)).toEqual({ fee: true, button: true, feeAboveButton: true, feeMuted: true, feeReadable: true, rawKey: null });
  });
  it('choosing cash takes the fee line away and places the order for 49.00; back on card it returns', () => {
    expect({ cashFee: seen.cash?.fee, cashButton: /Place order for \S*49\.00/.test(seen.cash?.button ?? ''), back: /1\.23/.test(seen.back) }, JSON.stringify(seen.cash)).toEqual({ cashFee: 0, cashButton: true, back: true });
  });
  it('paying by card confirms the 1.23 and the provider is asked 50.23', () => {
    expect({ sent: seen.sent, charged: seen.charged, status: seen.status }).toEqual({ sent: [{ amountMicros: 1_230_000, currency: 'USD' }], charged: [50_230_000], status: 'paid' });
  });
});

describe("staff's screens", () => {
  const seen = { row: '', panel: '', invoiceRow: '', dialog: '', invoiceDialog: '', order: '', rawKey: null as string | null };
  beforeAll(async () => {
    await setFee(h, { basisPoints: 290, flat: usd(0.3) });
    const invoice = await invoiceOf(h, usd(100), {}, 'Acme', `Crown fitting ${randomUUID().slice(0, 4)}`);
    const paid: Paid = await payAsShown(h, invoice);
    await feeOff(h);
    const browser = await h.browser();
    const page = await browser.page({ as: 'Acme Admin', subAccount: 'Acme' });
    await page.setViewportSize({ width: 1440, height: 1000 });
    await page.goto(browser.path('Acme', 'payments?type=transactions'));
    const row = page.getByTestId(`transaction-row-${paid.payment.id}`);
    await row.waitFor({ state: 'visible', timeout: WAIT });
    seen.row = await words(row);
    await row.locator('td').filter({ hasText: '103.20' }).first().click();
    const panel = page.getByTestId('transaction-fee');
    await panel.waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
    seen.panel = (await panel.count()) > 0 ? await words(panel) : '';
    await page.getByTestId('transaction-refund').click({ timeout: WAIT });
    const dialog = page.getByTestId('refund-dialog');
    await dialog.getByTestId('refund-submit').waitFor({ state: 'visible', timeout: WAIT });
    seen.dialog = await words(dialog);
    await page.keyboard.press('Escape');
    await page.goto(browser.path('Acme', `payments/invoices/${invoice.id}`));
    const payment = page.getByTestId('invoice-payment-payment');
    await payment.waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
    seen.invoiceRow = (await payment.count()) > 0 ? await words(payment) : '';
    await page.getByTestId('invoice-refund').first().click({ timeout: WAIT });
    await dialog.getByTestId('refund-submit').filter({ hasText: /103\.20/ }).waitFor({ state: 'visible', timeout: WAIT });
    seen.invoiceDialog = await words(dialog);
    seen.rawKey = RAW_KEY.exec(`${seen.row} ${seen.panel} ${seen.dialog} ${seen.invoiceDialog}`)?.[0] ?? null;
    await setFee(h, { basisPoints: 250 });
    const kit = await product(h, { oneTime: usd(49) });
    const co = await checkout(h, [{ priceId: oneTime(kit).id, quantity: 1 }]);
    const placed = ok<{ order: { number: string } | null }>(await visitor(h).call('payments.checkouts.complete', { id: co.id, card: CARD, confirmFee: { amountMicros: 1_230_000, currency: 'USD' } }, { operationId: randomUUID() }), 'paying the order');
    await feeOff(h);
    await page.goto(browser.path('Acme', 'payments?type=orders'));
    const orderRow = page.getByTestId(`order-row-${placed.order?.number ?? ''}`);
    await orderRow.waitFor({ state: 'visible', timeout: WAIT });
    await orderRow.locator('td').first().click();
    const line = page.getByTestId('order-payment').first();
    await line.waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
    await page.waitForTimeout(800);
    seen.order = (await line.count()) > 0 ? await words(line) : '';
    await page.close();
  }, 2 * LONG);

  it('the order panel says the fee inside its payment (50.23): "incl. $1.23 processing fee"', () => {
    expect(seen.order).toMatch(/50\.23/);
    expect(seen.order).toMatch(/incl\. \S*1\.23 processing fee/);
  });
  it('the transactions list says the fee inside the payment: 103.20, "incl. $3.20 processing fee"', () => {
    expect({ amount: /103\.20/.test(seen.row), fee: /incl\. \S*3\.20 processing fee/.test(seen.row) }, seen.row).toEqual({ amount: true, fee: true });
  });
  it("the transaction's panel has a row for it: \"Processing fee included $3.20\"", () => {
    expect(seen.panel).toMatch(/^Processing fee included \S*3\.20$/);
  });
  it("the invoice's payments say the fee inside the payment too", () => {
    expect({ amount: /103\.20/.test(seen.invoiceRow), fee: /incl\. \S*3\.20 processing fee/.test(seen.invoiceRow) }, seen.invoiceRow).toEqual({ amount: true, fee: true });
  });
  it('both refund dialogs open and offer what goes back in all, the fee\'s share included: "Refund $103.20 (includes $3.20 processing fee)", never $100.00, with no message key', () => {
    const says = 'Refund $103.20 (includes $3.20 processing fee)';
    expect(
      { left: seen.dialog.includes(says), invoiceLeft: seen.invoiceDialog.includes(says), hundred: /\$100\.00/.test(`${seen.dialog} ${seen.invoiceDialog}`), rawKey: seen.rawKey },
      `${seen.dialog} | ${seen.invoiceDialog}`,
    ).toEqual({ left: true, invoiceLeft: true, hundred: false, rawKey: null });
  });
  it('regression: both refund dialogs say the processing fee goes back with a refund of a payment that bore one (103.20 leaves, and the dialogs say so)', () => {
    expect({ transactions: /processing fee/i.test(seen.dialog), invoice: /processing fee/i.test(seen.invoiceDialog) }, `${seen.dialog} | ${seen.invoiceDialog}`).toEqual({ transactions: true, invoice: true });
  });
});
