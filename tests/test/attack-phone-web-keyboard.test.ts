// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Harness } from '../src/index.ts';
import type { BrowserPage, HarnessBrowser } from '../src/browser.ts';
import { COMBOS, KEYBOARD, byId, closing, emailThread, fresh, opened, reach, sentToClient, settled, shot, tapped, textThread, visible, type Client, type Reach, type Size } from './attack-phone-web.ts';

let h: Harness;
let browser: HarnessBrowser;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  browser = await h.browser();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

type Mode = 'over the page' | 'window shrunk';
const MODES: readonly Mode[] = ['over the page', 'window shrunk'];

async function keyboardUp(page: BrowserPage, size: Size, mode: Mode): Promise<void> {
  if (mode === 'over the page') await page.evaluate(`window.__phoneWeb.keyboard(${KEYBOARD})`);
  else await page.setViewportSize({ width: size.width, height: size.height - KEYBOARD });
  await settled(page, 500);
}

async function keyboardDown(page: BrowserPage, size: Size, mode: Mode): Promise<void> {
  if (mode === 'over the page') await page.evaluate('window.__phoneWeb.keyboard(0)');
  else await page.setViewportSize(size);
  await settled(page);
}

function above(r: Reach | null, keyboardTop: number, width: number): boolean {
  return r !== null && r.onTop && r.y >= -0.5 && r.bottom <= keyboardTop + 0.5 && r.x >= -0.5 && r.right <= width + 0.5;
}

interface Seen {
  send: Reach | null;
  box: Reach | null;
  keyboardTop: number;
  tapped: boolean;
  sent: boolean;
  after: Reach | null;
  focused: string;
}

async function replyUnderKeyboard(page: BrowserPage, size: Size, mode: Mode, who: Client, words: string, email: boolean, label: string): Promise<Seen> {
  const box = page.getByTestId('composer-body');
  await box.tap({ timeout: 10_000 });
  if (email) {
    await page.keyboard.press('ControlOrMeta+a');
    await page.keyboard.press('Backspace');
    await page.keyboard.type(words);
  } else {
    await box.fill(words);
  }
  await keyboardUp(page, size, mode);
  const keyboardTop = await page.evaluate<number>('window.__phoneWeb.keyboardTop()');
  const send = await reach(page, byId('composer-send'));
  const field = await reach(page, byId('composer-body'));
  await shot(page, `keyboard-${email ? 'email' : 'text'}-${mode}-${label}`);
  const landed = await tapped(page.getByTestId('composer-send'), 4_000);
  const sent = landed && (await sentToClient(h, who, words));
  const after = await reach(page, byId('composer-send'));
  const focused = await page.evaluate<string>("(document.activeElement && (document.activeElement.getAttribute('data-testid') || document.activeElement.tagName)) || ''");
  if (!sent) await shot(page, `keyboard-${email ? 'email' : 'text'}-${mode}-${label}-after-tap`);
  await keyboardDown(page, size, mode);
  return { send, box: field, keyboardTop, tapped: landed, sent, after, focused };
}

function verdict(seen: Seen, width: number) {
  return {
    sendAbove: above(seen.send, seen.keyboardTop, width),
    boxAbove: seen.box !== null && seen.box.y >= -0.5 && seen.box.bottom <= seen.keyboardTop + 0.5,
    tapped: seen.tapped,
    sent: seen.sent,
  };
}
const good = { sendAbove: true, boxAbove: true, tapped: true, sent: true };

describe.each(COMBOS.filter((combo) => combo.theme === 'light'))('at $name', ({ size, theme, name }) => {
  it(`regression: a text reply at ${name}: with the keyboard over the page and with the window shrunk, Send and the reply box stay above the keyboard and on top, and a tap on Send sends`, async () => {
    const { client: who, conversationId } = await textThread(h);
    const { page, coarse, theme: shown } = await opened(browser, `conversations/${conversationId}`, { size, theme });
    try {
      await visible(page.getByTestId('composer-body'));
      const seen: Record<string, Seen> = {};
      const verdicts: Record<string, ReturnType<typeof verdict>> = {};
      for (const mode of MODES) {
        const one = await replyUnderKeyboard(page, size, mode, who, fresh(`Yes, we can start next week (${mode})`), false, `${size.width}-${theme}`);
        seen[mode] = one;
        verdicts[mode] = verdict(one, size.width);
      }
      expect(
        { coarse, theme: shown, ...verdicts },
        JSON.stringify(seen),
      ).toEqual({ coarse: true, theme, ...Object.fromEntries(MODES.map((mode) => [mode, good])) });
    } finally {
      await closing(page);
    }
  }, 5 * 60_000);

  it(`regression: an email reply at ${name}: with the keyboard over the page and with the window shrunk, Send and the reply box stay above the keyboard and on top, and a tap on Send sends`, async () => {
    const { client: who, conversationId } = await emailThread(h);
    const { page, coarse, theme: shown } = await opened(browser, `conversations/${conversationId}`, { size, theme });
    try {
      await visible(page.locator('[data-testid="composer-body"][data-editor="email"]'));
      const seen: Record<string, Seen> = {};
      const verdicts: Record<string, ReturnType<typeof verdict>> = {};
      for (const mode of MODES) {
        const one = await replyUnderKeyboard(page, size, mode, who, fresh(`Thursday at 3pm works, invite on its way (${mode})`), true, `${size.width}-${theme}`);
        seen[mode] = one;
        verdicts[mode] = verdict(one, size.width);
      }
      expect(
        { coarse, theme: shown, ...verdicts },
        JSON.stringify(seen),
      ).toEqual({ coarse: true, theme, ...Object.fromEntries(MODES.map((mode) => [mode, good])) });
    } finally {
      await closing(page);
    }
  }, 5 * 60_000);

  it(`regression: the dialer at ${name}: with the keyboard over the page and with the window shrunk, the number box and Call stay above the keyboard and on top (nothing is dialled)`, async () => {
    const { page, coarse, theme: shown } = await opened(browser, 'conversations', { size, theme });
    try {
      await page.getByTestId('softphone-toggle').tap({ timeout: 20_000 });
      const number = page.getByTestId('dial-number');
      await visible(number);
      const seen: Record<string, { number: Reach | null; call: Reach | null; keyboardTop: number }> = {};
      for (const mode of MODES) {
        await number.tap({ timeout: 10_000 });
        await number.fill('+12025550143');
        await keyboardUp(page, size, mode);
        const keyboardTop = await page.evaluate<number>('window.__phoneWeb.keyboardTop()');
        seen[mode] = { number: await reach(page, byId('dial-number')), call: await reach(page, byId('dial-call')), keyboardTop };
        await shot(page, `keyboard-dialer-${mode}-${size.width}-${theme}`);
        await keyboardDown(page, size, mode);
      }
      const of = (mode: Mode) => {
        const s = seen[mode];
        return s ? { numberAbove: above(s.number, s.keyboardTop, size.width), callAbove: above(s.call, s.keyboardTop, size.width) } : null;
      };
      expect({ coarse, theme: shown, 'over the page': of('over the page'), 'window shrunk': of('window shrunk') }, JSON.stringify(seen)).toEqual({
        coarse: true,
        theme,
        'over the page': { numberAbove: true, callAbove: true },
        'window shrunk': { numberAbove: true, callAbove: true },
      });
    } finally {
      await closing(page);
    }
  }, 5 * 60_000);
});

describe('found at phone width', () => {
  it('restores the top bar and keeps the unsent reply when the phone keyboard closes', async () => {
    const size = { width: 360, height: 780 };
    const { conversationId } = await textThread(h);
    const { page } = await opened(browser, `conversations/${conversationId}`, { size, theme: 'light' });
    try {
      const box = page.getByTestId('composer-body');
      const menu = page.getByTestId('account-menu');
      await visible(menu);
      await box.tap();
      await box.fill('Please keep this draft.');
      await keyboardUp(page, size, 'window shrunk');
      expect(await menu.isVisible()).toBe(false);
      await page.evaluate('document.activeElement?.blur()');
      await keyboardDown(page, size, 'window shrunk');
      await visible(menu);
      expect(await box.inputValue()).toBe('Please keep this draft.');
    } finally {
      await closing(page);
    }
  }, 5 * 60_000);


  it('regression: at 360 light with the window shrunk for the keyboard, a tap on Send sends a text reply and an email reply', async () => {
    const size = { width: 360, height: 780 };
    const seen: Record<string, Seen> = {};
    for (const email of [false, true]) {
      const { client: who, conversationId } = email ? await emailThread(h) : await textThread(h);
      const { page } = await opened(browser, `conversations/${conversationId}`, { size, theme: 'light' });
      try {
        await visible(page.getByTestId('composer-body'));
        seen[email ? 'email' : 'text'] = await replyUnderKeyboard(page, size, 'window shrunk', who, fresh('Thursday at 3pm works'), email, 'bug-360-light');
      } finally {
        await closing(page);
      }
    }
    expect(
      Object.fromEntries(Object.entries(seen).map(([k, v]) => [k, { sendAbove: above(v.send, v.keyboardTop, size.width), sent: v.sent }])),
      JSON.stringify(seen),
    ).toEqual({ text: { sendAbove: true, sent: true }, email: { sendAbove: true, sent: true } });
  }, 5 * 60_000);
});
