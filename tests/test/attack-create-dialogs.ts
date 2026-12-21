// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { BrowserPage, HarnessBrowser } from '../src/browser.ts';
import type { Harness } from '../src/index.ts';
import { OWNER, inSub, ok } from './attack-shared.ts';
import { WAIT, close, sent, shows, words } from './attack-template-library.ts';

export function must(broken: readonly string[], what: string): void {
  if (broken.length > 0) throw new Error(`${what}:\n- ${broken.join('\n- ')}`);
}

export interface Look {
  name: string;
  theme: 'light' | 'dark';
  width: number;
  height: number;
}

export const LOOKS: readonly Look[] = [
  { name: 'desktop-light', theme: 'light', width: 1280, height: 800 },
  { name: 'desktop-dark', theme: 'dark', width: 1280, height: 800 },
  { name: 'phone-light', theme: 'light', width: 390, height: 844 },
  { name: 'phone-dark', theme: 'dark', width: 390, height: 844 },
];

export interface Break {
  name: string;
  module: RegExp;
  find: string | RegExp;
  put: string;
}

export interface Ctx {
  h: Harness;
  browser: HarnessBrowser;
  breaks?: readonly Break[];
}

const SUB = 'Acme';
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
let n = 0;
const tagOf = () => `${Date.now().toString(36)}${++n}`;

async function serveBreaks(ctx: Ctx, page: BrowserPage, applied: Set<string>): Promise<void> {
  for (const b of ctx.breaks ?? []) {
    await page.route(b.module, async (route) => {
      const url = new URL(route.request().url());
      const response = await route.fetch({ url: `${ctx.browser.origin}${url.pathname}${url.search}` });
      const body = await response.text();
      const next = typeof b.find === 'string' ? body.split(b.find).join(b.put) : body.replace(b.find, b.put);
      if (next !== body) applied.add(b.name);
      await route.fulfill({ response, body: next });
    });
  }
}

export function breaksServed(ctx: Ctx, applied: ReadonlySet<string>): string[] {
  return (ctx.breaks ?? []).filter((b) => !applied.has(b.name)).map((b) => `the break "${b.name}" was never served (its module never asked, or its text not found)`);
}

async function themed(page: BrowserPage, look: Look): Promise<void> {
  await page.setViewportSize({ width: look.width, height: look.height });
  await page.emulateMedia({ colorScheme: look.theme });
  await page.context().addInitScript({ content: `(() => { try { const k = 'madops.preferences'; const was = JSON.parse(localStorage.getItem(k) || '{}'); localStorage.setItem(k, JSON.stringify({ ...was, theme: ${JSON.stringify(look.theme)} })); } catch {} })();` });
}

async function staffPage(ctx: Ctx, look: Look, at: string, applied: Set<string>): Promise<BrowserPage> {
  const page = await ctx.browser.page({ as: OWNER, subAccount: SUB });
  await themed(page, look);
  await serveBreaks(ctx, page, applied);
  await page.goto(ctx.browser.path(SUB, at));
  return page;
}

function shotDir(): string {
  const logs = fileURLToPath(new URL('../../.check/logs/', import.meta.url));
  let newest = '';
  let at = 0;
  try {
    for (const name of readdirSync(logs)) {
      const s = statSync(join(logs, name));
      if (s.isDirectory() && s.mtimeMs > at) {
        at = s.mtimeMs;
        newest = name;
      }
    }
  } catch {
  }
  const dir = join(logs, newest, 'create-dialogs');
  mkdirSync(dir, { recursive: true });
  return dir;
}

async function shot(page: BrowserPage, name: string, look: Look): Promise<void> {
  await sleep(300);
  await page.screenshot({ path: join(shotDir(), `${name}-${look.name}.png`), animations: 'disabled', caret: 'hide' }).catch(() => undefined);
}

async function inTheme(page: BrowserPage, look: Look): Promise<string | null> {
  const dark = await page.evaluate(() => (globalThis as unknown as { document: { documentElement: { classList: { contains(c: string): boolean } } } }).document.documentElement.classList.contains('dark'));
  return dark === (look.theme === 'dark') ? null : `the page is ${dark ? 'dark' : 'light'}, not ${look.theme}`;
}

const dialogOf = (page: BrowserPage) => page.getByTestId('create-project-dialog');

async function openNew(page: BrowserPage, list: string, broken: string[]): Promise<boolean> {
  await page.getByTestId('create-project').click({ timeout: WAIT });
  const dialog = dialogOf(page);
  if (!(await shows(dialog))) {
    broken.push(`${list}: New opened no dialog; the page says ${await words(page, 400)}`);
    return false;
  }
  const manual = dialog.getByTestId('choice-manual');
  const ai = dialog.getByTestId('choice-ai');
  if (!(await shows(manual, 8_000)) || !(await shows(ai, 2_000))) {
    broken.push(`${list}: New opens on no Create manually and Create with AI; the dialog says ${(await dialog.innerText().catch(() => '')).replace(/\s+/g, ' ').slice(0, 300)}`);
    return false;
  }
  const text = (await dialog.innerText()).replace(/\s+/g, ' ');
  if (!/Create manually/.test(text) || !/Create with AI/.test(text)) broken.push(`${list}: the ways do not read Create manually and Create with AI: ${text.slice(0, 300)}`);
  const own = dialog.getByTestId('create-own-assistant');
  if (!(await shows(own, 2_000))) broken.push(`${list}: no line offers building it through one's own assistant`);
  else {
    const line = (await own.innerText()).replace(/\s+/g, ' ');
    if (!/\/mcp\b/.test(line)) broken.push(`${list}: the own-assistant line shows no MCP server address: ${line}`);
    const address = (await dialog.getByTestId('create-mcp-address').innerText().catch(() => '')).trim();
    if (!/\/mcp$/.test(address)) broken.push(`${list}: the MCP server address offered is "${address}"`);
  }
  if (!(await dialog.getByTestId('create-project-next').isDisabled())) broken.push(`${list}: Next is on before a way is picked`);
  return true;
}

async function pick(page: BrowserPage, way: 'manual' | 'ai'): Promise<string> {
  const dialog = dialogOf(page);
  await dialog.getByTestId(`choice-${way}`).click({ timeout: WAIT });
  const next = dialog.getByTestId('create-project-next');
  const label = (await next.innerText()).trim();
  await next.click({ timeout: WAIT });
  return label;
}

const TYPES = ['website', 'funnel', 'store', 'webinar', 'blog', 'form', 'survey', 'quiz'] as const;

async function cardsShown(page: BrowserPage): Promise<string[]> {
  const out: string[] = [];
  for (const type of TYPES) if (await dialogOf(page).getByTestId(`create-type-${type}`).isVisible().catch(() => false)) out.push(type);
  return out;
}

function londonLocal(at: number): string {
  const parts = Object.fromEntries(new Intl.DateTimeFormat('en-GB', { timeZone: 'Europe/London', year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }).formatToParts(new Date(at)).map((p) => [p.type, p.value]));
  return `${parts['year']}-${parts['month']}-${parts['day']}T${parts['hour']}:${parts['minute']}`;
}

const minuteAfter = (h: Harness, ahead: number): number => Math.ceil((h.clock.now() + ahead) / 60_000) * 60_000;

async function fillWebinar(page: BrowserPage, name: string, at: number): Promise<void> {
  const dialog = dialogOf(page);
  await dialog.getByTestId('create-project-name').fill(name);
  await dialog.getByTestId('create-webinar-starts').fill(londonLocal(at));
}

export interface MadeWebinar {
  id: string;
  name: string;
  startsAt: string;
  sessionId: string;
}

export async function sitesNewOffersBothWays(ctx: Ctx, looks: readonly Look[], create = true): Promise<MadeWebinar | null> {
  const broken: string[] = [];
  const applied = new Set<string>();
  let made: MadeWebinar | null = null;
  for (const [index, look] of looks.entries()) {
    const making = create && index === 0;
    const at = (where: string) => `${look.name}, ${where}`;

    let page = await staffPage(ctx, look, 'sites', applied);
    try {
      if (await openNew(page, at('the whole Sites list'), broken)) {
        const themeWrong = await inTheme(page, look);
        if (themeWrong) broken.push(at(themeWrong));
        await shot(page, 'sites-new-ways', look);
        await pick(page, 'manual');
        const cards = await cardsShown(page);
        if (cards.length !== TYPES.length) broken.push(`${at('the whole Sites list')}: Create manually shows the types ${JSON.stringify(cards)}, not every type`);
        if (await dialogOf(page).getByTestId('create-type-chosen').isVisible().catch(() => false)) broken.push(`${at('the whole Sites list')}: Create manually shows one chosen type, not every type`);
        await shot(page, 'sites-new-manual-all', look);
        if (making) {
          await dialogOf(page).getByTestId('create-type-website').click({ timeout: WAIT });
          await dialogOf(page).getByTestId('create-project-name').fill(`Bayside Dental ${tagOf()}`);
          const out = await sent(page, 'sites.projects.create', () => dialogOf(page).getByTestId('create-project-submit').click({ timeout: WAIT }));
          if (out.status >= 300 || out.body['type'] !== 'website') broken.push(`${at('the whole Sites list')}: making a website sent ${JSON.stringify(out.body)} and got ${out.status}`);
          else if (!(await waitPath(page, /\/sites\/[0-9a-f-]{36}/))) broken.push(`${at('the whole Sites list')}: the new website did not open (${page.url()})`);
        }
      }
    } finally {
      await close(page);
    }
    page = await staffPage(ctx, look, 'sites', applied);
    try {
      if (await openNew(page, at('the whole Sites list, with AI'), broken)) {
        const label = await pick(page, 'ai');
        if (label !== 'Describe your Site') broken.push(`${at('the whole Sites list')}: with AI the button reads "${label}", not Describe your Site`);
        const studio = page.getByRole('dialog').getByTestId('ai-studio');
        if (!(await shows(studio))) broken.push(`${at('the whole Sites list')}: Create with AI did not open a Site description dialog (${page.url()}); the page says ${await words(page, 300)}`);
        else if ((await studio.getAttribute('data-type')) !== 'website') broken.push(`${at('the whole Sites list')}: the Site description dialog opened on ${await studio.getAttribute('data-type')}, not a website`);
      }
    } finally {
      await close(page);
    }

    for (const [type, tab, word] of [['funnel', 'Funnels', 'Funnel'], ['website', 'Websites', 'Website']] as const) {
      page = await staffPage(ctx, look, `sites?type=${type}`, applied);
      try {
        if (await openNew(page, at(tab), broken)) {
          await pick(page, 'manual');
          const chosen = dialogOf(page).getByTestId('create-type-chosen');
          if (!(await shows(chosen, 8_000))) broken.push(`${at(tab)}: Create manually shows no chosen type; it shows ${JSON.stringify(await cardsShown(page))}`);
          else {
            const text = (await chosen.innerText()).replace(/\s+/g, ' ');
            if (!new RegExp(word, 'i').test(text)) broken.push(`${at(tab)}: the chosen type reads "${text}", not ${word}`);
            const cards = await cardsShown(page);
            if (cards.length > 0) broken.push(`${at(tab)}: beside the chosen ${type} the dialog shows the cards ${JSON.stringify(cards)}`);
            await shot(page, `sites-new-${type}-chosen`, look);
            await chosen.getByTestId('create-type-change').click({ timeout: WAIT });
            const all = await cardsShown(page);
            if (all.length !== TYPES.length) broken.push(`${at(tab)}: Change shows ${JSON.stringify(all)}, not every type`);
            if ((await dialogOf(page).getByTestId(`create-type-${type}`).getAttribute('data-state')) !== 'checked') broken.push(`${at(tab)}: after Change the ${type} is not still picked`);
            await shot(page, `sites-new-${type}-change`, look);
            if (making && type === 'funnel') {
              await dialogOf(page).getByTestId('create-project-name').fill(`Whitening offer ${tagOf()}`);
              const out = await sent(page, 'sites.projects.create', () => dialogOf(page).getByTestId('create-project-submit').click({ timeout: WAIT }));
              if (out.status >= 300 || out.body['type'] !== 'funnel') broken.push(`${at(tab)}: making a funnel sent ${JSON.stringify(out.body)} and got ${out.status}`);
            }
          }
        }
      } finally {
        await close(page);
      }
      page = await staffPage(ctx, look, `sites?type=${type}`, applied);
      try {
        if (await openNew(page, at(`${tab}, with AI`), broken)) {
          await pick(page, 'ai');
          const studio = page.getByRole('dialog').getByTestId('ai-studio');
          if (!(await shows(studio))) broken.push(`${at(tab)}: Create with AI did not open a Site description dialog (${page.url()})`);
          else if ((await studio.getAttribute('data-type')) !== type) broken.push(`${at(tab)}: the Site description dialog opened on ${await studio.getAttribute('data-type')}, not ${type}s`);
          else await shot(page, `sites-new-${type}-studio`, look);
        }
      } finally {
        await close(page);
      }
    }

    page = await staffPage(ctx, look, 'sites?type=webinar', applied);
    try {
      if (await openNew(page, at('Webinars'), broken)) {
        await pick(page, 'manual');
        const dialog = dialogOf(page);
        const chosen = dialog.getByTestId('create-type-chosen');
        if (!(await shows(chosen, 8_000)) || !/webinar/i.test(await chosen.innerText())) broken.push(`${at('Webinars')}: Create manually shows no chosen Webinar; it shows ${JSON.stringify(await cardsShown(page))}`);
        const session = dialog.getByTestId('create-webinar-session');
        if (!(await shows(session, 8_000))) broken.push(`${at('Webinars')}: Create manually asks no first session`);
        else if (look.width < 640) {
          const name = await dialog.getByTestId('create-project-name').boundingBox();
          const box = await session.boundingBox();
          if (!name || !box || name.y + name.height > look.height || box.y > look.height) broken.push(`${at('Webinars')}: on a phone the name (${JSON.stringify(name)}) and the session (${JSON.stringify(box)}) do not start in the first screen (${look.height} high)`);
        }
        await shot(page, 'sites-new-webinar-manual', look);
        if (making) {
          const name = `Implant consult evening ${tagOf()}`;
          const startsAt = minuteAfter(ctx.h, 5 * 60_000);
          await fillWebinar(page, name, startsAt);
          const out = await sent(page, 'sites.webinars.create', () => dialog.getByTestId('create-project-submit').click({ timeout: WAIT }));
          const data = (out.answer['data'] ?? out.answer) as { webinarId?: string; sessions?: { id: string; startsAt: string | null }[] };
          const sessions = out.body['sessions'] as { mode?: string; startsAt?: string; recurrence?: unknown }[] | undefined;
          const first = sessions?.[0];
          if (out.status >= 300 || !data.webinarId) broken.push(`${at('Webinars')}: making the webinar sent ${JSON.stringify(out.body)} and got ${out.status}: ${JSON.stringify(out.answer).slice(0, 300)}`);
          else if (sessions?.length !== 1 || first?.mode !== 'live' || first.recurrence !== null || Date.parse(first.startsAt ?? '') !== startsAt) broken.push(`${at('Webinars')}: the webinar was made with ${JSON.stringify(sessions)}, not one live session at ${new Date(startsAt).toISOString()}`);
          else {
            made = { id: data.webinarId, name, startsAt: new Date(startsAt).toISOString(), sessionId: data.sessions?.[0]?.id ?? '' };
            if (!(await waitPath(page, new RegExp(`/sites/${data.webinarId}(/editor)?$`)))) broken.push(`${at('Webinars')}: the new webinar did not open on its page (${page.url()})`);
          }
        }
      }
    } finally {
      await close(page);
    }
    page = await staffPage(ctx, look, 'sites?type=webinar', applied);
    try {
      if (await openNew(page, at('Webinars, with AI'), broken)) {
        const label = await pick(page, 'ai');
        if (label !== 'Next') broken.push(`${at('Webinars')}: with AI the first step's button reads "${label}", not Next`);
        const dialog = dialogOf(page);
        if (!(await shows(dialog.getByTestId('create-webinar-session'), 8_000))) broken.push(`${at('Webinars')}: with AI asks no first session`);
        const submit = (await dialog.getByTestId('create-project-submit').innerText().catch(() => '')).trim();
        if (submit !== 'Create and write with AI') broken.push(`${at('Webinars')}: with AI the button reads "${submit}", not Create and write with AI`);
        await shot(page, 'sites-new-webinar-ai', look);
        if (making) {
          await fillWebinar(page, `Aligner open evening ${tagOf()}`, minuteAfter(ctx.h, 3 * 86_400_000));
          const out = await sent(page, 'sites.webinars.create', () => dialog.getByTestId('create-project-submit').click({ timeout: WAIT }));
          const id = ((out.answer['data'] ?? out.answer) as { webinarId?: string }).webinarId;
          if (out.status >= 300 || !id) broken.push(`${at('Webinars')}: making a webinar with AI got ${out.status}: ${JSON.stringify(out.answer).slice(0, 300)}`);
          else if (!(await waitPath(page, new RegExp(`/sites/${id}/editor`)))) broken.push(`${at('Webinars')}: the webinar made with AI did not open in the editor (${page.url()})`);
        }
      }
    } finally {
      await close(page);
    }
  }
  must([...broken, ...breaksServed(ctx, applied)], 'Sites › New lost a way');
  return made;
}

async function waitPath(page: BrowserPage, path: RegExp): Promise<boolean> {
  return page.waitForURL((url) => path.test(url.pathname), { timeout: WAIT }).then(
    () => true,
    () => false,
  );
}

interface Hit {
  inView: boolean;
  hit: boolean;
  uncovered: boolean;
  scrolled: string[];
  overflows: boolean;
  box: { x: number; y: number; width: number; height: number } | null;
}

async function saveSpot(page: BrowserPage): Promise<Hit> {
  return page.evaluate(() => {
    type El = { getBoundingClientRect(): { x: number; y: number; width: number; height: number; top: number; bottom: number }; contains(o: unknown): boolean; querySelectorAll(s: string): ArrayLike<El>; closest(s: string): El | null; scrollTop: number; scrollHeight: number; clientHeight: number; getAttribute(n: string): string | null; tagName: string; className: unknown };
    const doc = (globalThis as unknown as { document: { querySelector(s: string): El | null; querySelectorAll(s: string): ArrayLike<El>; elementFromPoint(x: number, y: number): El | null }; innerHeight: number; innerWidth: number; scrollY: number }).document;
    const win = globalThis as unknown as { innerHeight: number; innerWidth: number; scrollY: number };
    const dialog = doc.querySelector('[role="dialog"]');
    const save = doc.querySelector('[data-testid="add-record-save"]');
    if (!dialog || !save) return { inView: false, hit: false, uncovered: false, scrolled: ['no dialog or no Save'], overflows: false, box: null };
    const r = save.getBoundingClientRect();
    const inView = r.top >= 0 && r.bottom <= win.innerHeight && r.width > 0;
    const at = doc.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2);
    const hit = at !== null && (at === save || save.contains(at));
    const footer = save.closest('[data-slot="create-footer"]') ?? save;
    const uncovered = at !== null && (at === footer || footer.contains(at));
    const scrolled: string[] = [];
    if (win.scrollY !== 0) scrolled.push(`the window, by ${win.scrollY}`);
    let overflows = false;
    const all: El[] = [dialog, ...Array.from<El>(dialog.querySelectorAll('*'))];
    for (const el of all) {
      if (el.scrollTop > 0) scrolled.push(`${el.tagName.toLowerCase()}${el.getAttribute('data-testid') ? `[${el.getAttribute('data-testid')}]` : ''}, by ${el.scrollTop}`);
      if (el.scrollHeight > el.clientHeight + 4 && el.clientHeight > 0) overflows = true;
    }
    return { inView, hit, uncovered, scrolled, overflows, box: { x: r.x, y: r.y, width: r.width, height: r.height } };
  });
}

const RECORDS = [
  { what: 'Contact', path: 'contacts', tool: 'contacts.create', fill: { firstName: 'Marisol', email: 'marisol.@baysidedental.example' } },
  { what: 'Company', path: 'companies', tool: 'companies.create', fill: { name: 'Seaside Orthodontics' } },
] as const;

export async function addDialogsSaveInView(ctx: Ctx, looks: readonly Look[]): Promise<void> {
  const broken: string[] = [];
  const applied = new Set<string>();
  for (const look of looks) {
    const short: Look = { ...look, height: look.width < 640 ? 640 : 560 };
    for (const record of RECORDS) {
      const where = `${look.name}, Add ${record.what} (window ${short.width}×${short.height})`;
      const page = await staffPage(ctx, short, record.path, applied);
      try {
        await page.getByTestId('add-record-button').click({ timeout: WAIT });
        if (!(await shows(page.getByTestId('add-record-dialog')))) {
          broken.push(`${where}: no dialog opened; the page says ${await words(page, 300)}`);
          continue;
        }
        await page.getByTestId('add-record-save').waitFor({ state: 'attached', timeout: WAIT });
        await sleep(500);
        const opened = await saveSpot(page);
        if (!opened.overflows) broken.push(`${where}: the dialog's form fits the window, so this look proves nothing (make the window shorter)`);
        if (!opened.inView || !opened.uncovered) broken.push(`${where}: Save is not in view to press as the dialog opens (in view ${opened.inView}, uncovered ${opened.uncovered}, at ${JSON.stringify(opened.box)})`);
        if (opened.scrolled.length > 0) broken.push(`${where}: something is scrolled as it opens: ${opened.scrolled.join('; ')}`);
        await shot(page, `add-${record.what.toLowerCase()}`, short);
        for (const [key, value] of Object.entries(record.fill)) await page.locator(`#add-${key}`).fill(key === 'email' ? value.replace('.@', `.${tagOf()}@`) : `${value} ${tagOf()}`);
        await sleep(200);
        const filled = await saveSpot(page);
        if (!filled.inView || !filled.hit || filled.box === null) {
          broken.push(`${where}: with the required field filled, Save is not in view to press (${JSON.stringify(filled)})`);
          continue;
        }
        if (filled.scrolled.length > 0) broken.push(`${where}: filling the first fields scrolled ${filled.scrolled.join('; ')}`);
        const box = filled.box;
        const out = await sent(page, record.tool, () => page.mouse.click(box.x + box.width / 2, box.y + box.height / 2));
        if (out.status >= 300) broken.push(`${where}: Save at its place sent ${JSON.stringify(out.body)} and got ${out.status}: ${JSON.stringify(out.answer).slice(0, 300)}`);
        else if (!(await waitPath(page, new RegExp(`/${record.path}/[0-9a-f-]{36}$`)))) broken.push(`${where}: the new ${record.what} did not open (${page.url()})`);
      } finally {
        await close(page);
      }
    }
  }
  must([...broken, ...breaksServed(ctx, applied)], 'Add Contact or Add Company needs a scroll to save');
}

async function visitorPage(ctx: Ctx, look: Look, applied: Set<string>, address: string): Promise<BrowserPage> {
  const page = await ctx.browser.page({});
  await themed(page, look);
  const brand = ctx.h.world.brands.find((b) => b.id === ctx.h.world.subAccount(SUB).brandId)?.host ?? '';
  const web = new URL(ctx.browser.origin);
  await page.context().route(
    (url) => url.host !== web.host && /^https?:$/.test(url.protocol),
    async (route) => {
      const request = route.request();
      const target = new URL(request.url());
      try {
        if (target.host === brand && !target.pathname.startsWith('/api/')) {
          const response = await route.fetch({ url: `${ctx.browser.origin}${target.pathname}${target.search}`, headers: { ...request.headers(), 'x-forwarded-host': brand } });
          await route.fulfill({ response });
          return;
        }
        if (target.host === brand) target.pathname = target.pathname.replace(/^\/api/, '');
        const headers = new Headers(await request.allHeaders());
        if (request.resourceType() === 'document' && request.frame().parentFrame() !== null) headers.set('sec-fetch-dest', 'iframe');
        headers.set('host', target.host);
        headers.set('x-forwarded-for', address);
        const body = request.postDataBuffer();
        const answer = await ctx.h.api.fetch(new Request(target.href, { method: request.method(), headers, ...(body === null ? {} : { body }) }));
        await route.fulfill({ status: answer.status, headers: Object.fromEntries(answer.headers), body: Buffer.from(await answer.arrayBuffer()) });
      } catch (error) {
        if (!/disposed|has been closed|Target closed/i.test(String(error))) throw error;
      }
    },
  );
  await serveBreaks(ctx, page, applied);
  return page;
}

async function roomParts(frame: ReturnType<BrowserPage['frameLocator']>): Promise<{ media: string[]; leave: boolean; chat: boolean; recording: boolean }> {
  const media: string[] = [];
  for (const name of ['Microphone', 'Camera', 'Share your screen']) if ((await frame.getByRole('button', { name, exact: true }).count()) > 0) media.push(name);
  return {
    media,
    leave: await frame.getByTestId('live-leave').isVisible().catch(() => false),
    chat: (await frame.getByPlaceholder('Message everyone').count()) + (await frame.getByRole('textbox', { name: /message/i }).count()) > 0,
    recording: await frame.getByTestId('live-recording-notice').isVisible().catch(() => false),
  };
}

export async function webinarRegisteredAndWatched(ctx: Ctx, looks: readonly Look[], given: MadeWebinar | null): Promise<void> {
  const broken: string[] = [];
  const applied = new Set<string>();
  const host = inSub(ctx.h, SUB);
  let w = given;
  if (w === null) {
    const startsAt = new Date(minuteAfter(ctx.h, 5 * 60_000)).toISOString();
    const name = `Implant consult evening ${tagOf()}`;
    const out = ok<{ webinarId: string; sessions: { id: string }[] }>(await host.call('sites.webinars.create', { name, sessions: [{ startsAt, recurrence: null, mode: 'live' }] }), 'making the webinar');
    w = { id: out.webinarId, name, startsAt, sessionId: out.sessions[0]?.id ?? '' };
  }
  ok(await host.call('sites.projects.publish', { id: w.id }), 'publishing the webinar');
  const live = ok<{ live: { url: string } | null }>(await host.call('sites.projects.get', { id: w.id }), 'reading the webinar').live;
  if (!live) throw new Error('the webinar is not live after publishing');
  const session = w.sessionId || ok<{ sessions: { id: string }[] }>(await host.call('sites.webinars.get', { webinarId: w.id }), 'reading its sessions').sessions[0]?.id || '';
  ok(await host.call('sites.webinars.live.start', { webinarId: w.id, sessionId: session, startsAt: w.startsAt, record: true }), 'the host going live, recording');

  for (const [index, look] of looks.entries()) {
    const where = (step: string) => `${look.name}, ${step}`;
    const email = `visitor.${look.name}.${tagOf()}@baysidedental.example`;
    const page = await visitorPage(ctx, look, applied, `81.2.69.${20 + index}`);
    try {
      await page.goto(live.url);
      const slot = page.locator('.ps-webinar-slot');
      if (!(await shows(slot))) {
        broken.push(where(`the registration page lists no time; it says ${await words(page, 400)}`));
        continue;
      }
      await page.locator('form.ps-webinar-register input[name="firstName"]').fill('Marisol');
      await page.locator('form.ps-webinar-register input[name="email"]').fill(email);
      await shot(page, 'webinar-registration', look);
      await page.locator('form.ps-webinar-register button[type="submit"]').click({ timeout: WAIT });
      const join = page.locator('[data-webinar-join]');
      if (!(await shows(join))) {
        broken.push(where(`registering showed no confirmation with a watch link; the page says ${await words(page, 400)} (${page.url()})`));
        continue;
      }
      const when = (await page.locator('.ps-webinar-when').innerText().catch(() => '')).trim();
      if (when === '') broken.push(where('the confirmation shows no time'));
      await shot(page, 'webinar-confirmation', look);
      const link = (await join.getAttribute('href')) ?? '';
      if (!/\/watch\/[A-Za-z0-9_-]{20,}$/.test(link)) {
        broken.push(where(`the confirmation's watch link is "${link}"`));
        continue;
      }
      const { rows } = await ctx.h.pools.admin.query<{ id: string; contact_id: string | null }>('SELECT id::text, contact_id::text FROM sites_webinar_registrants WHERE project_id = $1 AND email = $2', [w.id, email]);
      const registrant = rows[0];
      if (!registrant || registrant.contact_id === null) broken.push(where(`the registration is not kept with a Contact: ${JSON.stringify(rows)}`));

      await page.goto(link);
      const frame = page.frameLocator('iframe.ps-webinar-frame');
      const room = frame.getByTestId('live-room');
      if (!(await shows(room))) {
        broken.push(where(`the watch page shows no live room; its frame says ${(await frame.locator('body').innerText({ timeout: 3_000 }).catch(() => '')).replace(/\s+/g, ' ').slice(0, 300)}`));
        continue;
      }
      await sleep(800);
      const parts = await roomParts(frame);
      if (parts.media.length > 0) broken.push(where(`the attendee's room shows ${parts.media.join(', ')}: someone there only to watch is offered to speak, show a camera or share a screen`));
      if (!parts.leave) broken.push(where("the attendee's room has no Leave"));
      if (!parts.chat) broken.push(where("the attendee's room has no chat box"));
      if (!parts.recording) broken.push(where("the attendee's room, recording, shows no recording notice"));
      await shot(page, 'webinar-watch-live', look);
      if (registrant) {
        const grants = ctx.h.fakes.rooms.grants.filter((g) => g.identity === `registrant:${registrant.id}`);
        if (grants.length === 0 || grants.some((g) => g.access !== 'watch')) broken.push(where(`the attendee's room tokens grant ${JSON.stringify(grants.map((g) => g.access))}, not watch only`));
      }
    } finally {
      await close(page);
    }
  }
  must([...broken, ...breaksServed(ctx, applied)], "a webinar's visitor cannot register and watch, or watches with more than watching");
}

const importAccounts = new WeakMap<Harness, Promise<string>>();
function importAccount(h: Harness): Promise<string> {
  let got = importAccounts.get(h);
  if (got === undefined) {
    got = (async () => {
      const name = `Bayside Dental page ${tagOf()}`;
      const made = h.fakes.marketing.social.account({ name });
      const out = ok<{ accounts: { id: string; name: string }[] }>(await inSub(h, SUB).call('social-accounts.connect', { network: 'fake-social', code: made.code }), 'connecting a page for the import');
      if (!out.accounts.some((a) => a.name === name)) throw new Error(`guard: connecting the page answered ${JSON.stringify(out.accounts)}`);
      return name;
    })();
    importAccounts.set(h, got);
  }
  return got;
}

interface Box {
  top: number;
  bottom: number;
  left: number;
  right: number;
}

interface ImportSpot {
  found: boolean;
  panel: Box | null;
  footer: Box | null;
  window: { width: number; height: number };
  sideways: boolean;
  overflows: boolean;
  buttons: { id: string | null; text: string; disabled: boolean; box: Box }[];
  uncovered: boolean;
  rejected: { inFooter: boolean; text: string } | null;
}

async function importSpot(page: BrowserPage): Promise<ImportSpot> {
  return page.evaluate(() => {
    type R = { top: number; bottom: number; left: number; right: number; x: number; y: number; width: number; height: number };
    type El = { getBoundingClientRect(): R; contains(o: unknown): boolean; querySelector(s: string): El | null; querySelectorAll(s: string): ArrayLike<El>; closest(s: string): El | null; firstElementChild: El | null; scrollHeight: number; clientHeight: number; getAttribute(n: string): string | null; textContent: string | null; disabled?: boolean };
    const doc = (globalThis as unknown as { document: { querySelector(s: string): El | null; elementFromPoint(x: number, y: number): El | null; documentElement: { scrollWidth: number; clientWidth: number } } }).document;
    const win = globalThis as unknown as { innerHeight: number; innerWidth: number };
    const box = (r: R) => ({ top: r.top, bottom: r.bottom, left: r.left, right: r.right });
    const dialog = doc.querySelector('[data-testid="import-dialog"]');
    const panel = dialog?.firstElementChild ?? null;
    const footer = dialog?.querySelector('[data-slot="create-footer"]') ?? null;
    const window = { width: win.innerWidth, height: win.innerHeight };
    const sideways = doc.documentElement.scrollWidth > doc.documentElement.clientWidth + 1;
    if (!dialog || !panel || !footer) return { found: false, panel: null, footer: null, window, sideways, overflows: false, buttons: [], uncovered: false, rejected: null };
    const buttons = Array.from<El>(footer.querySelectorAll('button'))
      .map((b) => ({ id: b.getAttribute('data-testid'), text: (b.textContent ?? '').replace(/\s+/g, ' ').trim(), disabled: b.disabled === true, box: box(b.getBoundingClientRect()) }))
      .sort((a, b) => a.box.left - b.box.left);
    const primary = footer.querySelector('[data-testid="import-run"], [data-testid="import-done"]');
    const p = primary?.getBoundingClientRect();
    const at = p ? doc.elementFromPoint(p.x + p.width / 2, p.y + p.height / 2) : null;
    const rejected = dialog.querySelector('[data-testid="import-rejected"]');
    return {
      found: true,
      panel: box(panel.getBoundingClientRect()),
      footer: box(footer.getBoundingClientRect()),
      window,
      sideways,
      overflows: panel.scrollHeight > panel.clientHeight + 4,
      buttons,
      uncovered: at !== null && (at === footer || footer.contains(at)),
      rejected: rejected ? { inFooter: rejected.closest('[data-slot="create-footer"]') !== null, text: (rejected.textContent ?? '').replace(/\s+/g, ' ').trim() } : null,
    };
  });
}

function footerProblems(spot: ImportSpot, where: string, ids: readonly string[]): string[] {
  const out: string[] = [];
  if (!spot.found || !spot.panel || !spot.footer) return [`${where}: the import dialog shows no create footer`];
  const { panel, footer, window } = spot;
  if (footer.top < 0 || footer.bottom > window.height + 1) out.push(`${where}: the footer is not in the window (${JSON.stringify(footer)}, window ${window.width}×${window.height})`);
  if (Math.abs(panel.bottom - footer.bottom) > 2) out.push(`${where}: the footer is not at the dialog's bottom (footer ends at ${Math.round(footer.bottom)}, the dialog at ${Math.round(panel.bottom)}${spot.overflows ? ', its content scrolling under it' : ''})`);
  const got = spot.buttons.map((b) => b.id ?? b.text);
  if (JSON.stringify(got) !== JSON.stringify(ids)) out.push(`${where}: the footer holds ${JSON.stringify(got)}, not ${JSON.stringify(ids)} in that order`);
  for (const b of spot.buttons) {
    if (b.box.left < footer.left - 1 || b.box.right > footer.right + 1 || b.box.left < 0 || b.box.right > window.width + 1) out.push(`${where}: the footer's "${b.text}" sits outside it (${Math.round(b.box.left)}–${Math.round(b.box.right)} in a footer ${Math.round(footer.left)}–${Math.round(footer.right)}, window ${window.width})`);
  }
  if (!spot.uncovered) out.push(`${where}: the footer's primary action is covered where it sits`);
  if (spot.sideways) out.push(`${where}: the page scrolls sideways`);
  return out;
}

async function downloaded(page: BrowserPage, click: () => Promise<void>): Promise<{ name: string; text: string }> {
  const [download] = await Promise.all([page.waitForEvent('download', { timeout: WAIT }), click()]);
  const path = await download.path();
  return { name: download.suggestedFilename(), text: path === null ? '' : readFileSync(path, 'utf8') };
}

async function rejectedFileProblems(page: BrowserPage, where: string, rejected: readonly string[], ready: readonly string[]): Promise<string[]> {
  const out: string[] = [];
  const button = page.getByTestId('import-dialog').getByTestId('import-rejected');
  if (!(await shows(button, 8_000))) return [`${where}: no Rejected rows download in the dialog`];
  const covered = await page.getByTestId('import-dialog').evaluate(async (dialog) => {
    type El = { firstElementChild: El | null; scrollTop: number; scrollHeight: number; querySelector(s: string): El | null; getBoundingClientRect(): { x: number; y: number; width: number; height: number }; contains(o: unknown): boolean; closest(s: string): El | null; getAttribute(n: string): string | null; tagName: string; textContent: string | null };
    const panel = (dialog as unknown as El).firstElementChild;
    if (panel) panel.scrollTop = panel.scrollHeight;
    await new Promise((resolve) => setTimeout(resolve, 200));
    const button = (dialog as unknown as El).querySelector('[data-testid="import-rejected"]');
    if (!button) return 'gone';
    const r = button.getBoundingClientRect();
    const at = (globalThis as unknown as { document: { elementFromPoint(x: number, y: number): El | null } }).document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2);
    if (at !== null && (at === button || button.contains(at))) return null;
    if (at === null) return 'out of sight';
    const named = at.closest('[data-testid]') ?? at.closest('[data-slot]');
    return `by ${named?.getAttribute('data-testid') ?? named?.getAttribute('data-slot') ?? at.tagName.toLowerCase()} ("${(named?.textContent ?? at.textContent ?? '').replace(/\s+/g, ' ').trim().slice(0, 80)}")`;
  });
  if (covered !== null) out.push(`${where}: the Rejected rows download, with the dialog scrolled to its end, is covered ${covered}`);
  const file = await downloaded(page, () => button.click({ timeout: WAIT }));
  const lines = file.text.trim().split('\n');
  if (file.name !== 'rejected-rows.csv') out.push(`${where}: the rejected rows download as "${file.name}"`);
  if (!/reason/i.test(lines[0] ?? '') || lines.length !== rejected.length + 1) out.push(`${where}: the rejected rows' file is ${JSON.stringify(lines.slice(0, 6))}, not a header with a reason column and ${rejected.length} rows`);
  for (const text of rejected) if (!file.text.includes(text)) out.push(`${where}: the rejected rows' file leaves out "${text}"`);
  for (const text of ready) if (file.text.includes(text)) out.push(`${where}: the rejected rows' file holds the ready row "${text}"`);
  return out;
}

export async function socialImportEndsOnTheFooter(ctx: Ctx, looks: readonly Look[], options: { keepToast?: boolean } = {}): Promise<void> {
  const broken: string[] = [];
  const applied = new Set<string>();
  const account = await importAccount(ctx.h);
  for (const look of looks) {
    const where = (state: string) => `${look.name}, the import dialog ${state}`;
    const key = `${look.name} ${tagOf()}`;
    const hour = (n: number) => new Date(ctx.h.clock.now() + n * 3_600_000).toISOString();
    const ready = Array.from({ length: 9 }, (_, i) => `Whitening week day ${i + 1} (${key})`);
    const rejected = [`Last month's open day (${key})`, `Last week's open evening (${key})`, `Aligner talk for nobody (${key})`];
    const csv = [
      'text,time,accounts',
      ...ready.map((text, i) => `${text},${hour(i + 2)},${account}`),
      `${rejected[0]},${hour(-24 * 30)},${account}`,
      `${rejected[1]},${hour(-24 * 7)},${account}`,
      `${rejected[2]},${hour(30)},Nobody page`,
    ].join('\n');
    const page = await staffPage(ctx, look, 'marketing', applied);
    try {
      await page.getByTestId('marketing-new').click({ timeout: WAIT });
      await page.getByTestId('new-import').click({ timeout: WAIT });
      const dialog = page.getByTestId('import-dialog');
      if (!(await shows(dialog))) {
        broken.push(where(`never opened; the page says ${await words(page, 300)}`));
        continue;
      }
      const themeWrong = await inTheme(page, look);
      if (themeWrong) broken.push(`${look.name}: ${themeWrong}`);
      await sleep(300);
      const opened = await importSpot(page);
      broken.push(...footerProblems(opened, where('as it opens'), ['create-cancel', 'import-preview', 'import-run']));
      if (!opened.buttons.find((b) => b.id === 'import-run')?.disabled) broken.push(where('as it opens offers the import before any row is checked'));
      if (opened.rejected !== null) broken.push(where(`as it opens shows a Rejected rows download (${opened.rejected.text})`));
      await shot(page, 'import-opened', look);

      await dialog.locator('input[type="file"]').setInputFiles({ name: `whitening-week-${look.name}.csv`, mimeType: 'text/csv', buffer: Buffer.from(csv) });
      const preview = await sent(page, 'social.posts.import', () => dialog.getByTestId('import-preview').click({ timeout: WAIT }));
      if (preview.status >= 300 || preview.body['preview'] !== true) broken.push(where(`checking the rows sent ${JSON.stringify(preview.body).slice(0, 200)} and got ${preview.status}`));
      if (!(await shows(dialog.getByTestId('import-rows')))) {
        broken.push(where(`checked lists no rows; it says ${(await dialog.innerText().catch(() => '')).replace(/\s+/g, ' ').slice(0, 300)}`));
        continue;
      }
      await sleep(300);
      const checked = await importSpot(page);
      broken.push(...footerProblems(checked, where('checked'), ['create-cancel', 'import-preview', 'import-run']));
      const run = checked.buttons.find((b) => b.id === 'import-run');
      if (run?.text !== 'Schedule 9 posts' || run.disabled) broken.push(where(`checked offers ${JSON.stringify(run)}, not Schedule 9 posts`));
      if (checked.rejected === null) broken.push(where('checked shows no Rejected rows download'));
      else {
        if (checked.rejected.inFooter) broken.push(where('checked puts the Rejected rows download in the footer, not the dialog'));
        if (!checked.rejected.text.includes('3')) broken.push(where(`checked reads the download "${checked.rejected.text}", not naming the 3 rows`));
      }
      await shot(page, 'import-checked', look);
      broken.push(...(await rejectedFileProblems(page, where('checked'), rejected, ready)));

      if (run === undefined || run.disabled) continue;
      const imported = await sent(page, 'social.posts.import', () => dialog.getByTestId('import-run').click({ timeout: WAIT }));
      const answer = (imported.answer['data'] ?? imported.answer) as { scheduled?: number; rejected?: number };
      if (imported.status >= 300 || imported.body['preview'] === true || answer.scheduled !== 9 || answer.rejected !== 3) broken.push(where(`scheduling sent ${JSON.stringify(imported.body).slice(0, 120)} and got ${imported.status}: ${JSON.stringify(answer).slice(0, 200)}`));
      if (!(await shows(dialog.getByTestId('import-done')))) {
        broken.push(where(`imported offers no Done; it says ${(await dialog.innerText().catch(() => '')).replace(/\s+/g, ' ').slice(0, 300)}`));
        continue;
      }
      await sleep(300);
      const done = await importSpot(page);
      broken.push(...footerProblems(done, where('imported'), ['import-done']));
      if (done.buttons[0]?.text !== 'Done') broken.push(where(`imported reads its action "${done.buttons[0]?.text ?? ''}", not Done`));
      if (done.rejected === null) broken.push(where('imported shows no Rejected rows download'));
      else if (done.rejected.inFooter) broken.push(where('imported puts the Rejected rows download in the footer, not the dialog'));
      await shot(page, 'import-imported', look);
      const toast = page.getByTestId('toast');
      if (options.keepToast !== true && (await toast.isVisible().catch(() => false))) {
        await toast.locator('button').last().click({ timeout: WAIT }).catch(() => undefined);
        await toast.waitFor({ state: 'hidden', timeout: 12_000 }).catch(() => undefined);
      }
      broken.push(...(await rejectedFileProblems(page, where('imported'), rejected, ready)));
      if (options.keepToast && !(await shows(dialog.getByRole('button', { name: 'Undo', exact: true })))) broken.push(where('the imported rows cannot be undone from the result'));
      await dialog.getByTestId('import-done').click({ timeout: WAIT });
      if (!(await dialog.waitFor({ state: 'hidden', timeout: 8_000 }).then(() => true, () => false))) broken.push(where('imported stays open after Done'));
      if (options.keepToast && !(await shows(toast.getByRole('button', { name: 'Undo', exact: true })))) broken.push(where('closing the result loses the import Undo'));
    } finally {
      await close(page);
    }
  }
  must([...broken, ...breaksServed(ctx, applied)], 'the import dialog does not end on its footer, or misplaces the rejected rows');
}
