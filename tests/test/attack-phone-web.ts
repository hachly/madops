// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac, randomUUID } from 'node:crypto';
import { mkdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import type { Harness, Outcome } from '../src/index.ts';
import type { BrowserPage, HarnessBrowser } from '../src/browser.ts';
import { attackCheck } from '../src/acceptance/attacks.ts';
import { acceptanceExpect } from './attack-acceptance.ts';

export const SUB = 'Acme';
export const USER = 'Sam';
export const KIM = 'Kim';
export const WAIT = 20_000;
export const KEYBOARD = 300;
export const TAP = 44;

export interface Size {
  width: number;
  height: number;
}
export type Theme = 'light' | 'dark';
export const PHONES: readonly Size[] = [
  { width: 390, height: 844 },
  { width: 360, height: 780 },
];
export const THEMES: readonly Theme[] = ['light', 'dark'];
export const COMBOS = PHONES.flatMap((size) => THEMES.map((theme) => ({ size, theme, name: `${size.width} ${theme}` })));

const SHOTS = fileURLToPath(new URL('../.check/screens/', import.meta.url));
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

export type Locator = ReturnType<BrowserPage['locator']>;

export function ok<T = Record<string, unknown>>(outcome: Outcome, what: string): T {
  if (!outcome.ok) throw new Error(`${what}: ${JSON.stringify(outcome.error)}`);
  return outcome.data as T;
}

export const rest = (h: Harness, who: string = USER) => h.as(who, { subAccount: SUB }).driver('rest');
export const userIdOf = (h: Harness, who: string) => h.world.user(who).id;

const PAGE_TOOLS = String.raw`(() => {
  const real = window.visualViewport;
  let keyboard = 0;
  if (real) {
    const view = new EventTarget();
    for (const key of ['width', 'offsetLeft', 'offsetTop', 'pageLeft', 'pageTop', 'scale']) Object.defineProperty(view, key, { get: () => real[key] });
    Object.defineProperty(view, 'height', { get: () => Math.max(0, real.height - keyboard) });
    view.onresize = null;
    view.onscroll = null;
    real.addEventListener('resize', () => view.dispatchEvent(new Event('resize')));
    real.addEventListener('scroll', () => view.dispatchEvent(new Event('scroll')));
    Object.defineProperty(window, 'visualViewport', { configurable: true, get: () => view });
  }
  const shown = (el) => {
    if (!(el instanceof Element)) return false;
    if (el.closest('[aria-hidden="true"], [inert], #__phone-keyboard')) return false;
    const style = getComputedStyle(el);
    if (style.display === 'none' || style.visibility === 'hidden' || Number(style.opacity) === 0) return false;
    const r = el.getBoundingClientRect();
    return r.width > 1 && r.height > 1;
  };
  const words = (el) => (el.getAttribute('aria-label') || el.getAttribute('title') || el.textContent || '').trim().replace(/\s+/g, ' ').slice(0, 40);
  const named = (el) => {
    const id = el.getAttribute('data-testid');
    return (id ? id + ' ' : '') + '"' + words(el) + '"';
  };
  const box = (el) => {
    const r = el.getBoundingClientRect();
    return { x: Math.round(r.left), y: Math.round(r.top), w: Math.round(r.width), h: Math.round(r.height), right: Math.round(r.right), bottom: Math.round(r.bottom) };
  };
  const CONTROLS = 'button, a[href], input:not([type="hidden"]), select, textarea, summary, [role="button"], [role="link"], [role="tab"], [role="checkbox"], [role="switch"], [role="radio"], [role="combobox"], [role="menuitem"], [role="menuitemradio"], [role="menuitemcheckbox"], [role="option"], [role="slider"]';
  const FIELDS = 'textarea, input:not([type]), input[type="text"], input[type="search"], input[type="email"], input[type="tel"], input[type="url"], input[type="number"], input[type="password"], input[type="datetime-local"], input[type="date"], input[type="time"], [contenteditable="true"], [role="textbox"]';
  const OVERLAYS = '[role="dialog"], [role="alertdialog"], [role="menu"], [role="listbox"], [data-radix-popper-content-wrapper] > *';
  const roots = (css) => (css ? [...document.querySelectorAll(css)].filter(shown) : [document.body]);
  window.__phoneWeb = {
    keyboard(px) {
      keyboard = px;
      let block = document.getElementById('__phone-keyboard');
      if (px > 0) {
        if (!block) {
          block = document.createElement('div');
          block.id = '__phone-keyboard';
          block.setAttribute('aria-hidden', 'true');
          Object.assign(block.style, { position: 'fixed', left: '0', right: '0', bottom: '0', zIndex: '2147483647', background: 'rgb(128, 128, 128)', opacity: '0.9' });
          document.documentElement.appendChild(block);
        }
        block.style.height = px + 'px';
      } else if (block) {
        block.remove();
      }
      window.visualViewport.dispatchEvent(new Event('resize'));
    },
    keyboardTop() {
      return window.innerHeight - keyboard;
    },
    reach(css) {
      const el = [...document.querySelectorAll(css)].find(shown);
      if (!el) return null;
      const r = el.getBoundingClientRect();
      const at = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
      const onTop = at !== null && el.contains(at);
      return { ...box(el), onTop, hit: onTop || !at ? '' : named(at.closest('[data-testid]') || at), disabled: el.matches(':disabled') };
    },
    part(css, index, part) {
      const row = [...document.querySelectorAll(css)].filter(shown)[index];
      const el = row ? [...row.querySelectorAll(part)].find(shown) : undefined;
      if (!el) return null;
      const r = el.getBoundingClientRect();
      const at = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
      const onTop = at !== null && el.contains(at);
      return { ...box(el), onTop, hit: onTop || !at ? '' : named(at.closest('[data-testid]') || at), disabled: el.matches(':disabled') };
    },
    boxes(css) {
      return [...document.querySelectorAll(css)].filter(shown).map(box);
    },
    shows(css) {
      return [...document.querySelectorAll(css)].some(shown);
    },
    sideways(css) {
      const out = [];
      const doc = document.documentElement;
      const page = Math.max(doc.scrollWidth, document.body.scrollWidth) - doc.clientWidth;
      if (page > 1) out.push('the page scrolls ' + page + 'px sideways');
      for (const root of roots(css)) {
        for (const el of [root, ...root.querySelectorAll('*')]) {
          if (!shown(el)) continue;
          const style = getComputedStyle(el);
          if ((style.overflowX === 'auto' || style.overflowX === 'scroll') && el.scrollWidth - el.clientWidth > 1) out.push(named(el) + ' scrolls ' + (el.scrollWidth - el.clientWidth) + 'px sideways');
        }
      }
      for (const el of document.querySelectorAll(OVERLAYS)) {
        if (!shown(el)) continue;
        const r = el.getBoundingClientRect();
        if (r.left < -1 || r.right > window.innerWidth + 1) out.push(named(el) + ' runs from ' + Math.round(r.left) + ' to ' + Math.round(r.right) + ' of ' + window.innerWidth);
      }
      return [...new Set(out)];
    },
    small(css, min) {
      const seen = new Set();
      const out = [];
      for (const root of roots(css)) {
        for (const el of root.matches(CONTROLS) ? [root, ...root.querySelectorAll(CONTROLS)] : root.querySelectorAll(CONTROLS)) {
          if (seen.has(el) || !shown(el) || el.matches(FIELDS)) continue;
          seen.add(el);
          const r = el.getBoundingClientRect();
          if (r.right <= 0 || r.left >= window.innerWidth) continue;
          let w = r.width;
          let h = r.height;
          const after = getComputedStyle(el, '::after');
          if (after.content && after.content !== 'none' && after.position === 'absolute') {
            w = Math.max(w, parseFloat(after.width) || 0);
            h = Math.max(h, parseFloat(after.height) || 0);
          }
          if (Math.min(w, h) < min - 0.5) out.push(named(el) + ' ' + Math.round(w) + 'x' + Math.round(h));
        }
      }
      return out;
    },
  };
})();`;

export interface Reach {
  x: number;
  y: number;
  w: number;
  h: number;
  right: number;
  bottom: number;
  onTop: boolean;
  hit: string;
  disabled: boolean;
}

const call = <T>(page: BrowserPage, expression: string): Promise<T> => page.evaluate<T>(expression);
const arg = (value: unknown) => JSON.stringify(value);

export const reach = (page: BrowserPage, css: string) => call<Reach | null>(page, `window.__phoneWeb.reach(${arg(css)})`);
export const byId = (id: string) => `[data-testid="${id}"]`;
export const reachPart = (page: BrowserPage, css: string, index: number, part: string) => call<Reach | null>(page, `window.__phoneWeb.part(${arg(css)}, ${index}, ${arg(part)})`);
export const boxes = (page: BrowserPage, css: string) => call<Omit<Reach, 'onTop' | 'hit' | 'disabled'>[]>(page, `window.__phoneWeb.boxes(${arg(css)})`);
export const shows = (page: BrowserPage, css: string) => call<boolean>(page, `window.__phoneWeb.shows(${arg(css)})`);
export const sideways = (page: BrowserPage, css: string | null = null) => call<string[]>(page, `window.__phoneWeb.sideways(${arg(css)})`);
export const small = (page: BrowserPage, css: string | null = null) => call<string[]>(page, `window.__phoneWeb.small(${arg(css)}, ${TAP})`);
export const OVERLAY = '[role="dialog"], [role="alertdialog"], [role="menu"], [data-radix-popper-content-wrapper]';

export async function settled(page: BrowserPage, ms = 300): Promise<void> {
  await sleep(ms);
  await page.evaluate('new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve(null))))');
}

export async function shot(page: BrowserPage, name: string): Promise<void> {
  mkdirSync(SHOTS, { recursive: true });
  await page.screenshot({ path: `${SHOTS}phone-web-${name.replace(/[^a-z0-9-]+/gi, '-').toLowerCase()}.png` }).catch(() => undefined);
}

export interface Opened {
  page: BrowserPage;
  coarse: boolean;
  theme: Theme;
}

export async function opened(browser: HarnessBrowser, path: string, options: { size?: Size; theme: Theme; as?: string; desktop?: boolean }): Promise<Opened> {
  const page = await browser.page({ as: options.as ?? USER, subAccount: SUB, ...(options.desktop ? {} : { phone: options.size ?? PHONES[0] }) });
  if (options.desktop) await page.setViewportSize({ width: 1440, height: 960 });
  await page.context().addInitScript({ content: `try { window.localStorage.setItem('madops.preferences', ${arg(JSON.stringify({ theme: options.theme, timeZone: 'Europe/London' }))}); } catch {}` });
  await page.context().addInitScript({ content: PAGE_TOOLS });
  await page.goto(browser.path(SUB, path));
  await page.locator('#main').waitFor({ state: 'attached', timeout: WAIT });
  const coarse = await page.evaluate<boolean>("window.matchMedia('(pointer: coarse)').matches");
  const theme = (await page.evaluate<boolean>("document.documentElement.classList.contains('dark')")) ? 'dark' : 'light';
  return { page, coarse, theme };
}

export async function closing(...pages: (BrowserPage | undefined)[]): Promise<void> {
  for (const page of pages) await page?.context().close().catch(() => undefined);
}

export async function tapped(target: Locator, ms = 5_000): Promise<boolean> {
  return target.tap({ timeout: ms }).then(
    () => true,
    () => false,
  );
}

export const visible = (target: Locator, ms = WAIT): Promise<boolean> => target.waitFor({ state: 'visible', timeout: ms }).then(() => true, () => false);

export async function opensOnTap(page: BrowserPage, trigger: Locator): Promise<{ shown: boolean; tapped: boolean; opened: boolean }> {
  const shown = await visible(trigger, 5_000);
  if (!shown) return { shown, tapped: false, opened: false };
  const landed = await tapped(trigger);
  let opened = false;
  for (let i = 0; landed && i < 40 && !opened; i++) {
    const controls = await trigger.getAttribute('aria-controls');
    opened = (await trigger.getAttribute('aria-expanded')) === 'true' && controls !== null && (await page.locator(`[id="${controls}"]`).isVisible());
    if (!opened) await sleep(100);
  }
  return { shown, tapped: landed, opened };
}

export async function closeOverlay(page: BrowserPage): Promise<void> {
  await page.keyboard.press('Escape');
  await page.locator('[data-radix-popper-content-wrapper]').first().waitFor({ state: 'detached', timeout: 5_000 }).catch(() => undefined);
}

let made = 0;
const phoneBase = 2_000_000 + Math.floor(Math.random() * 7_000_000);
export const fresh = (text: string) => `${text} (${Date.now().toString(36)}${++made})`;
const CLIENTS = [
  ['Maya', 'Patel'],
  ['Jordan', 'Reyes'],
  ['Priya', 'Shah'],
  ['Henry', 'Okafor'],
  ['Sofia', 'Rossi'],
  ['Alexandra', 'Montgomery-Fitzwilliam'],
] as const;

export interface Client {
  id: string;
  name: string;
  phone: string;
  email: string;
}

export async function client(h: Harness, index?: number): Promise<Client> {
  const n = ++made;
  const [firstName, lastName] = CLIENTS[(index ?? n) % CLIENTS.length] ?? CLIENTS[0];
  const phone = `+1628${String(phoneBase + n).padStart(7, '0')}`;
  const email = `${firstName.toLowerCase()}.${Date.now().toString(36)}${n}@example.com`;
  const added = ok<{ id: string }>(await h.as('Owner of Harbor', { subAccount: SUB }).driver('rest').call('contacts.create', { firstName, lastName, phone, email }), `adding ${firstName} ${lastName}`);
  return { id: added.id, name: `${firstName} ${lastName}`, phone, email };
}

const setup = (h: Harness, name: string, who: Client, extra: Record<string, string> = {}) =>
  attackCheck<string>('phone-web.ts', name, { h, expect: acceptanceExpect, given: { contactId: who.id, name: who.name, phone: who.phone, email: who.email, ...extra } });

export async function textThread(h: Harness, index?: number): Promise<{ client: Client; conversationId: string }> {
  const who = await client(h, index);
  return { client: who, conversationId: await setup(h, 'the client texts Acme main number', who) };
}

export async function whatsappThread(h: Harness, index?: number): Promise<{ client: Client; conversationId: string }> {
  const who = await client(h, index);
  return { client: who, conversationId: await setup(h, 'the client writes to Acme WhatsApp', who) };
}

export async function emailThread(h: Harness, index?: number): Promise<{ client: Client; conversationId: string }> {
  const who = await client(h, index);
  return { client: who, conversationId: await setup(h, 'Kim emails the client, who answers', who) };
}

export async function sentToClient(h: Harness, who: Client, words: string): Promise<boolean> {
  return (await setup(h, "Sam's reply reached the client", who, { words })) === 'yes';
}

export async function recordedCalls(h: Harness, count: number): Promise<{ clients: Client[]; callIds: string[] }> {
  const main = { id: await attackCheck<string>('phone-web.ts', 'Acme main number', { h, expect: acceptanceExpect }) };
  ok(await rest(h, 'Acme Admin').call('phone-numbers.update', { id: main.id, recording: { record: true, transcribe: true } }), 'turning recording and transcription on for Acme main number');
  const clients: Client[] = [];
  const callIds: string[] = [];
  for (let i = 0; i < count; i++) {
    const who = await client(h, i);
    const mark = h.fakes.voice.calls.length;
    const placed = ok<{ id: string; status: string }>(await rest(h).call('calls.start', { contactId: who.id, channelAccountId: main.id }), `Sam calls ${who.name}`);
    let leg = h.fakes.voice.calls.slice(mark).find((c) => c.direction === 'outbound');
    for (let tries = 0; !leg && tries < 200; tries++) {
      await sleep(50);
      leg = h.fakes.voice.calls.slice(mark).find((c) => c.direction === 'outbound');
    }
    if (!leg) throw new Error(`Sam's call to ${who.name} reached no carrier (${placed.status})`);
    await h.fakes.voice.answer(leg.id);
    await h.fakes.voice.say(leg.id, 'contact', `Hi Sam, this is ${who.name}. The new homepage looks great.`);
    await h.fakes.voice.talk(leg.id, 45 + i * 30);
    await h.fakes.voice.hangup(leg.id);
    clients.push(who);
    callIds.push(placed.id);
  }
  return { clients, callIds };
}

export async function assignedTo(h: Harness, who: string, count: number): Promise<number> {
  for (let i = 0; i < count; i++) {
    const { conversationId } = await textThread(h, i);
    ok(await rest(h, KIM).call('conversations.assign', { id: conversationId, assigneeId: userIdOf(h, who) }), `Kim assigns a conversation to ${who}`);
  }
  const until = Date.now() + 30_000;
  for (;;) {
    const list = ok<{ notifications: { read: boolean }[] }>(await rest(h, who).call('notifications.list', {}), `${who}'s Notifications`);
    const unread = list.notifications.filter((n) => !n.read).length;
    if (unread >= count || Date.now() > until) return unread;
    await sleep(250);
  }
}

const FAKE_SECRET = 'whsec_fake_provider_for_tests_only';

export async function attentionForAdmin(h: Harness): Promise<number> {
  const { account } = ok<{ account: { id: string } }>(await rest(h, 'Acme Admin').call('payments.accounts.connect', { provider: 'fake' }), "Acme's Admin connects a Payment account");
  const payload = JSON.stringify({ id: `evt_${randomUUID()}`, type: 'account.updated', data: { ready: false, requirements: ['identity_document'], lossesCarriedBy: 'provider' } });
  const signature = createHmac('sha256', FAKE_SECRET).update(payload).digest('hex');
  ok(await h.anonymous('Harbor Digital').driver('rest').call('payments.events.receive', { provider: 'fake', paymentAccountId: account.id, payload, signature }), "the provider's account.updated");
  const until = Date.now() + 30_000;
  for (;;) {
    const items = ok<{ items: unknown[] }>(await rest(h, 'Acme Admin').call('needs-attention.list', {}), "Acme's Admin's Needs attention").items.length;
    if (items > 0 || Date.now() > until) return items;
    await sleep(250);
  }
}
