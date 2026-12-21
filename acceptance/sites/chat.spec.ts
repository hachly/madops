// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { BindingFile, Bindings } from '../../tests/src/acceptance/types.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import { throughEdge } from '../../tests/src/acceptance/chat-edge.ts';
import type { Driver } from '../../tests/src/drivers.ts';
import { contract, Id, z } from '../contracts/shared.ts';
import * as AI from '../contracts/ai.ts';
import * as CH from '../contracts/channels.ts';
import * as V from '../contracts/conversations.ts';
import { frontDesk, mark, promptsSince, script } from '../_support/ai-gateway.ts';
import { withEmptyWallet } from '../_support/wallet.ts';
import { funded } from '../_support/email.ts';
import { ada } from '../_support/steps.ts';
import * as K from '../contracts/calendars.ts';
import * as R from '../contracts/records.ts';
import * as CS from '../contracts/consent.ts';
import {
  ADMIN, PARIS, S, USER, addressOf, asKim, bigBody, call, data, done, forbiddenEach, getProject, loggedBy, mentions, needsAttention, open, pageOf, poll, publish, refused, rest, savePage,
  siteWith, undo, userId, view, visitor, visitorFrom, web, without, type Live, type Project,
} from './helpers.ts';

const BASE = ['live-chat.visitor.open', 'live-chat.visitor.write', 'live-chat.visitor.details', 'live-chat.visitor.read', 'conversations.list', 'conversations.messages.list'];
const SITE = ['sites.projects.create', 'sites.projects.get', 'sites.pages.create', 'sites.pages.update', 'sites.projects.publish'];
const AGENT = ['live-ai-agents.create', 'live-ai-agents.get', 'live-ai-agents.update', 'live-ai-agents.publish', 'wallet.topups.create'];
const WIDGET = ['sites.chat-widgets.create', 'sites.chat-widgets.update'];

export const uses: BindingFile['uses'] = {
  'sites.chat-widget.install.ac1': [...BASE, ...SITE, 'contacts.list'],
  'sites.chat-widget.install.ac2': BASE,
  'sites.chat-widget.install.ac3': BASE,
  'sites.chat-widget.install.ac4': BASE,
  'sites.chat-widget.install.ac5': BASE,
  'sites.chat-widget.ai.ac1': [...BASE, ...AGENT],
  'sites.chat-widget.ai.ac2': [...BASE, ...AGENT, 'contacts.create', 'calendars.bookings.list'],
  'sites.chat-widget.ai.ac3': [...BASE, ...AGENT],
  'sites.chat-widget.ai.ac4': [...BASE, ...AGENT, 'sites.chat-widgets.get'],
  'sites.chat-widget.ai.ac5': [...BASE, ...AGENT, 'needs-attention.list'],
  'sites.chat-widget.ai.ac6': [...BASE, ...AGENT],
  'sites.chat-widget.ai.ac7': [...BASE, ...AGENT, 'sites.chat-widgets.get'],
  'sites.chat-widget.analytics.ac1': [...BASE, ...AGENT, 'sites.chat-widgets.create'],
  'sites.chat-widget.analytics.ac2': [...BASE, 'sites.chat-widgets.create'],
  'sites.chat-widget.analytics.ac3': [...BASE, 'sites.chat-widgets.create'],
  'sites.chat-widget.analytics.ac4': [...BASE, ...SITE, 'sites.chat-widgets.create', 'sites.visitor.consent', 'sites.visits.record'],
  'sites.chat-widget.design.ac1': [...BASE, ...SITE, 'sites.chat-widgets.get'],
  'sites.chat-widget.design.ac2': ['sites.chat-widgets.get'],
  'sites.chat-widget.design.ac3': ['sites.chat-widgets.get'],
  'sites.chat-widget.design.ac4': [...BASE, ...SITE, 'sites.analytics.query'],
  'sites.chat-widget.design.ac5': [...BASE, ...SITE, 'sites.analytics.query'],
  'sites.chat-widget.design.ac6': [...BASE, ...SITE],
  'sites.chat-widget.design.ac7': [...BASE, ...SITE],
  'sites.chat-widget.design.ac8': [...BASE, ...SITE, 'sites.chat-widgets.get', 'activity-log.undo'],
  'sites.chat-widget.files.ac1': [...BASE, ...SITE, ...WIDGET, 'records.files.list'],
  'sites.chat-widget.files.ac2': [...BASE, ...WIDGET, 'live-chat.visitor.file'],
  'sites.chat-widget.files.ac3': [...BASE, ...WIDGET],
  'sites.chat-widget.files.ac4': [...BASE, ...SITE, ...WIDGET, 'conversations.attachments.upload', 'conversations.send', 'live-chat.visitor.file'],
  'sites.chat-widget.files.ac5': [...BASE, ...SITE, ...WIDGET],
  'sites.chat-widget.rating.ac1': [...BASE, ...SITE, ...WIDGET, 'conversations.send', 'conversations.update', 'live-chat.visitor.rate', 'sites.analytics.query'],
  'sites.chat-widget.rating.ac2': [...BASE, ...WIDGET, 'conversations.send', 'live-chat.visitor.rate', 'sites.analytics.query'],
  'sites.chat-widget.rating.ac3': [...BASE, ...WIDGET, 'live-chat.visitor.rate'],
  'sites.chat-widget.rating.ac4': [...BASE, ...SITE, ...WIDGET, 'conversations.send', 'conversations.update', 'live-chat.visitor.rate'],
  'sites.chat-widget.rating.ac5': [...BASE, ...SITE, ...WIDGET, 'conversations.send', 'conversations.update'],
  'sites.chat-widget.rating.ac6': [...BASE, ...SITE, ...WIDGET, 'conversations.send'],
  'sites.chat-widget.rating.ac7': [...BASE, ...WIDGET],
  'sites.chat-widget.rating.ac8': [...BASE, ...SITE, ...WIDGET, 'conversations.update'],
  'sites.chat-widget.rating.ac9': [...BASE, ...SITE, ...WIDGET, 'conversations.send', 'conversations.update', 'live-chat.visitor.rate'],
  'sites.chat-widget.rating.ac10': [...BASE, ...SITE, ...WIDGET, 'conversations.send', 'conversations.update', 'live-chat.visitor.rate'],
  'sites.chat-widget.consent.ac1': [...BASE, ...SITE, ...WIDGET, 'consent.list'],
  'sites.chat-widget.consent.ac2': [...BASE, ...SITE, ...WIDGET, 'consent.list'],
  'sites.chat-widget.consent.ac3': [...BASE, ...WIDGET, 'consent.list', 'sites.analytics.query'],
  'sites.chat-widget.consent.ac4': [...WIDGET, 'sites.chat-widgets.get'],
  'sites.chat-widget.design.ac9': ['sites.chat-widgets.create', 'conversations.list'],
  'sites.chat-widget.design.ac10': [...WIDGET, 'live-chat.visitor.open', 'live-chat.visitor.write', 'conversations.list'],
  'sites.chat-widget.design.ac11': ['sites.chat-widgets.create', 'sites.chat-widgets.get'],
};

type Widget = Awaited<ReturnType<typeof widget>>;
type Shown = { messages: { body: string; direction?: string; from?: string }[] };

const HOURS = { timeZone: 'Europe/Paris', weekly: (['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'] as const).map((day) => ({ day, windows: [{ opens: '09:00', closes: '18:00' }] })), exceptions: [] };

async function widget(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], name: string, extra: Partial<Parameters<typeof call>[2] & object> = {}, who = USER) {
  return done(expect, rest(h, who), S.WidgetCreate, { name: `${name} ${Date.now()}`, allowedHosts: [], preChat: ['name', 'email'], ...(extra as object) }, `creating the widget '${name}'`);
}

async function writes(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], w: Widget, pageUrl: string, body: string, details: { name?: string; email?: string } = {}, d: Driver = visitor(h)) {
  const opened = await done(expect, d, CH.VisitorOpen, { widgetKey: w.widgetKey, pageUrl }, `opening '${w.name}'`);
  if (details.name || details.email) await done(expect, d, CH.VisitorDetails, { widgetKey: w.widgetKey, visitorToken: opened.visitorToken, ...details }, 'giving name and email');
  await done(expect, d, CH.VisitorWrite, { widgetKey: w.widgetKey, visitorToken: opened.visitorToken, body }, `writing '${body}'`);
  await h.engine?.settle();
  return { token: opened.visitorToken, d };
}

async function conversationsOf(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], w: Widget) {
  return (await done(expect, rest(h, ADMIN), V.ConversationList, { filter: { channelAccountId: w.channelAccountId }, limit: 100 }, `the conversations of '${w.name}'`)).conversations;
}

const shown = async (h: Parameters<typeof rest>[0], w: Widget, token: string, d: Driver = visitor(h)) => data<Shown>(await call(d, CH.VisitorRead, { widgetKey: w.widgetKey, visitorToken: token }), 'what the widget shows');

async function toParis(h: Parameters<typeof rest>[0], hhmm: string): Promise<void> {
  for (let minutes = 1; minutes <= 24 * 60; minutes++) {
    const at = new Date(h.clock.now() + minutes * 60_000);
    const local = new Intl.DateTimeFormat('en-GB', { timeZone: 'Europe/Paris', hour: '2-digit', minute: '2-digit', hour12: false }).format(at);
    if (local === hhmm) return h.clock.advance(minutes * 60_000);
  }
}

async function liveHome(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0]): Promise<Project & { live: Live }> {
  return publish(h, expect, await siteWith(h, expect, 'Acme home', ['/', '/about']));
}

const OWN_NOTICE = 'You are chatting with our AI assistant; ask for a person any time.';

async function withAgent(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], mode: 'always' | 'outside-hours', handoffTo?: string, aiNotice?: string) {
  await funded(h, expect);
  const agent = await frontDesk(h, expect, `Site agent ${Date.now()}`);
  const w = await widget(h, expect, 'Support', { officeHours: HOURS }, ADMIN);
  const on = await done(expect, rest(h, ADMIN), S.WidgetUpdate, { id: w.id, agentId: agent.id, agentMode: mode, ...(aiNotice === undefined ? {} : { aiNotice }) }, 'connecting the Live AI agent');
  if (handoffTo !== undefined) await done(expect, rest(h, ADMIN), AI.AgentUpdate, { id: agent.id, tools: ['live-ai-agents.handoff'], handoff: { userId: userId(h, handoffTo) } }, `the agent handing chats to ${handoffTo}`);
  await done(expect, rest(h, ADMIN), AI.AgentPublish, { id: agent.id }, 'publishing the agent');
  return { agent, w: on };
}

const DesignShape = z
  .object({
    theme: z.enum(['light', 'dark', 'auto']),
    position: z.enum(['right', 'left']),
    launcherText: z.string().nullable(),
    logoUrl: z.string().nullable(),
    avatarUrl: z.string().nullable(),
    prompt: z.string().nullable(),
    quickReplies: z.array(z.string()),
    devices: z.array(z.enum(['desktop', 'mobile'])),
    pagesShown: z.array(z.string()),
    pagesHidden: z.array(z.string()),
    trigger: z.enum(['load', 'delay', 'scroll', 'exit']),
    triggerPercent: z.number(),
    autoOpenSeconds: z.number().nullable(),
    oncePerVisitor: z.boolean(),
    hideWhenAway: z.boolean(),
    attachments: z.boolean(),
    rating: z.boolean(),
    consent: z.object({ wording: z.string(), channel: z.enum(['sms', 'email']), purpose: z.string(), required: z.boolean(), ticked: z.boolean() }).nullable(),
  })
  .loose();
const Designed = S.Widget.extend({ color: z.string().nullable(), design: DesignShape });
const DesignInput = { color: z.string().nullable().optional(), design: DesignShape.partial().optional() };
const DesignCreate = contract({ ...S.WidgetCreate, input: S.WidgetCreate.input.extend(DesignInput), output: Designed });
const DesignUpdate = contract({ ...S.WidgetUpdate, input: S.WidgetUpdate.input.extend(DesignInput), output: Designed });
const WidgetGet = contract({ name: 'sites.chat-widgets.get', input: z.object({ id: Id }), output: Designed, errors: {} });
type DesignedWidget = z.output<typeof Designed>;

const GREEN = '#16a34a';
const GREEN_RGB = 'rgb(22, 163, 74)';
const DARK_RGB = 'rgb(31, 41, 55)';
const LOGO = 'https://www.acmehome.example/brand/logo.png';
const AVATAR = 'https://www.acmehome.example/brand/team.png';
const PROMPT = 'Questions about delivery? Ask us here.';
const REPLIES = ['See prices', 'Book a visit'];

async function designed(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], input: Partial<z.input<typeof DesignCreate.input>>): Promise<DesignedWidget> {
  return done(expect, rest(h, USER), DesignCreate, { name: `Support ${Date.now()}`, allowedHosts: [], preChat: [], ...input }, "creating the widget 'Support'");
}

const widgetNow = (h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], id: string) => done(expect, rest(h, USER), WidgetGet, { id }, "reading 'Support'");

async function acmeHomeWith(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], paths: readonly string[], long: readonly string[] = []): Promise<Project & { live: Live }> {
  let p = await siteWith(h, expect, 'Acme home', paths);
  for (const path of long) await savePage(h, expect, p, pageOf(p, path).id, { document: web(bigBody(80)) });
  p = await getProject(h, expect, p.id);
  return publish(h, expect, p);
}

async function carrying(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], home: Project, w: DesignedWidget): Promise<Project & { live: Live }> {
  await done(expect, rest(h, USER), DesignUpdate, { id: w.id, projectIds: [home.id] }, "putting 'Support' on 'Acme home'");
  return publish(h, expect, await getProject(h, expect, home.id));
}

async function opensOf(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], w: DesignedWidget, since: number): Promise<unknown> {
  const figures = await done(expect, rest(h, USER), S.AnalyticsQuery, { widgetId: w.id, from: new Date(since - 60_000).toISOString(), to: new Date(h.clock.now() + 60_000).toISOString() }, "reading 'Support''s opens");
  return figures.totals['opens'];
}

type Locator = ReturnType<BrowserPage['locator']>;

let visitors = 0;

async function visitorPage(h: Parameters<typeof rest>[0], options: { phone?: boolean; clock?: boolean } = {}): Promise<BrowserPage> {
  const page = await (await h.browser()).page({});
  visitors += 1;
  await throughEdge(h, page, `198.51.100.${(visitors % 200) + 20}`);
  if (options.phone === true) await page.setViewportSize({ width: 390, height: 844 });
  if (options.clock === true) await page.clock.install();
  return page;
}

async function visit(page: BrowserPage, url: string, w: DesignedWidget): Promise<{ asked: boolean }> {
  let asked = false;
  const heard = (request: { url(): string }) => {
    if (new URL(request.url()).pathname.endsWith('/live-chat/visitor/open')) asked = true;
  };
  page.on('request', heard);
  try {
    const design = page.waitForResponse((r) => r.url().includes(`/_ps/api?key=${encodeURIComponent(w.widgetKey)}`), { timeout: 60_000 });
    await page.goto(url);
    await design;
    await page.waitForLoadState('networkidle');
    await page.waitForTimeout(300);
    return { asked };
  } finally {
    page.off('request', heard);
  }
}

interface Look {
  shown: boolean;
  colour: string | null;
  side: 'left' | 'right' | null;
  words: string | null;
  open: boolean;
  window: string | null;
  logo: string | null;
  avatars: (string | null)[];
  prompt: string | null;
  replies: (string | null)[];
  log: string;
}

type Box = { left: number; width: number };
type Part = { hidden: boolean; textContent: string | null; getAttribute(name: string): string | null; getBoundingClientRect(): Box; getClientRects(): { length: number }; querySelector(selector: string): Part | null };
type Root = { querySelector(selector: string): Part | null; querySelectorAll(selector: string): ArrayLike<Part> };
type Win = { getComputedStyle(part: Part): { backgroundColor: string }; innerWidth: number };

function lookOf(host: Locator): Promise<Look | null> {
  return host.first().evaluate(
    (node) => {
      const root = (node as unknown as { shadowRoot: Root | null }).shadowRoot;
      if (root === null) return null;
      const win = globalThis as unknown as Win;
      const showing = (part: Part | null): part is Part => part !== null && part.getClientRects().length > 0;
      const launcher = root.querySelector('.launcher');
      const panel = root.querySelector('.panel');
      const prompt = root.querySelector('.prompt');
      const logo = root.querySelector('header img.logo');
      const words = launcher?.querySelector('span:not(.badge)') ?? null;
      const box = showing(launcher) ? launcher.getBoundingClientRect() : null;
      const open = showing(panel) && !panel.hidden;
      return {
        shown: box !== null,
        colour: launcher === null ? null : win.getComputedStyle(launcher).backgroundColor,
        side: box === null ? null : box.left + box.width / 2 < win.innerWidth / 2 ? 'left' : 'right',
        words: words?.textContent ?? null,
        open,
        window: open && panel !== null ? win.getComputedStyle(panel).backgroundColor : null,
        logo: logo?.getAttribute('src') ?? null,
        avatars: Array.from(root.querySelectorAll('img.avatar')).filter(showing).map((img) => img.getAttribute('src')),
        prompt: showing(prompt) && !prompt.hidden ? (prompt.querySelector('p')?.textContent ?? null) : null,
        replies: Array.from(root.querySelectorAll('.choices button')).filter(showing).map((b) => b.textContent),
        log: root.querySelector('.log')?.textContent ?? '',
      } satisfies Look;
    },
    undefined,
    { timeout: 5_000 },
  );
}

async function until<T>(read: () => Promise<T>, ok: (value: T) => boolean, what: string, ms = 20_000): Promise<T> {
  const end = Date.now() + ms;
  let last: T | undefined;
  let problem = '';
  for (;;) {
    try {
      last = await read();
      if (ok(last)) return last;
      problem = '';
    } catch (error) {
      problem = String(error).split('\n')[0]?.slice(0, 200) ?? '';
    }
    if (Date.now() > end) throw new Error(`${what}: it showed ${JSON.stringify(last ?? null).slice(0, 600)}${problem === '' ? '' : ` (${problem})`}`);
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
}

const drawnOn = (page: BrowserPage, w: DesignedWidget) => page.locator(`[data-ps-chat="${w.widgetKey}"]`);
const drawn = (page: BrowserPage, w: DesignedWidget, what: string, ms = 20_000) => until(() => lookOf(drawnOn(page, w)), (l) => l?.shown === true, what, ms) as Promise<Look>;

async function shownNow(page: BrowserPage, w: DesignedWidget): Promise<boolean> {
  if ((await drawnOn(page, w).count()) === 0) return false;
  return (await lookOf(drawnOn(page, w)))?.shown === true;
}

const scrollTo = (page: BrowserPage, share: number) => page.evaluate(`window.scrollTo(0, (document.documentElement.scrollHeight - window.innerHeight) * ${share})`);

async function choose(page: BrowserPage, testId: string, option: string): Promise<void> {
  await page.getByTestId(testId).click();
  await page.getByRole('option', { name: option, exact: true }).click();
}

const SentFile = z.object({ fileName: z.string(), contentType: z.string().optional(), contentBase64: z.string() });
const WriteFiles = contract({ ...CH.VisitorWrite, input: CH.VisitorWrite.input.extend({ attachments: z.array(SentFile).optional() }) });
const ChatFile = z.object({ id: Id, name: z.string(), contentType: z.string(), sizeBytes: z.number().int() });
const ReadFiles = contract({
  ...CH.VisitorRead,
  output: z.object({ messages: z.array(CH.VisitorMessage.extend({ files: z.array(ChatFile) })), typing: z.boolean(), aiNotice: z.boolean(), rated: z.enum(['up', 'down']).nullable() }),
});
const FileOpen = contract({
  name: 'live-chat.visitor.file',
  input: z.object({ widgetKey: z.string(), visitorToken: z.string(), fileId: Id }),
  output: z.object({ fileName: z.string(), contentType: z.string(), contentBase64: z.string() }),
  errors: { not_found: "a file of no message in the visitor's own chat" },
});
const Rate = contract({
  name: 'live-chat.visitor.rate',
  input: z.object({ widgetKey: z.string(), visitorToken: z.string(), rating: z.enum(['up', 'down']) }),
  output: z.object({ rated: z.enum(['up', 'down']) }),
  errors: { invalid_input: 'fields[].path "rating": nobody answered yet, or the widget takes no ratings', unauthenticated: 'a token that names no chat of this widget' },
});
const DetailsConsent = contract({ ...CH.VisitorDetails, input: CH.VisitorDetails.input.extend({ consent: z.boolean().optional(), pageUrl: z.string().optional() }) });

const PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64');
const PDF = Buffer.from('%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[]/Count 0>>endobj\ntrailer<</Root 1 0 R>>\n%%EOF\n', 'latin1');
const b64 = (bytes: Buffer) => bytes.toString('base64');

async function chatWith(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], w: DesignedWidget, body: string, files: z.input<typeof SentFile>[] = [], d: Driver = visitor(h)) {
  const opened = await done(expect, d, CH.VisitorOpen, { widgetKey: w.widgetKey, pageUrl: 'https://www.acmehome.example/' }, `opening '${w.name}'`);
  await done(expect, d, WriteFiles, { widgetKey: w.widgetKey, visitorToken: opened.visitorToken, body, ...(files.length ? { attachments: files } : {}) }, `writing '${body}'`);
  await h.engine?.settle();
  return { token: opened.visitorToken, d };
}

const conversationOf = (h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], w: DesignedWidget) =>
  poll(async () => (await conversationsOf(h, expect, w))[0] ?? null, `the conversation of '${w.name}'`, 30_000);

async function answer(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], w: DesignedWidget, body: string, attachmentIds: string[] = []) {
  const convo = await conversationOf(h, expect, w);
  await done(expect, rest(h, ADMIN), V.Send, { conversationId: convo.id, body, ...(attachmentIds.length ? { attachmentIds } : {}) }, `answering '${body}'`);
  await h.engine?.settle();
  return convo;
}

async function endChat(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], w: DesignedWidget): Promise<void> {
  const convo = await conversationOf(h, expect, w);
  await done(expect, rest(h, ADMIN), V.ConversationUpdate, { id: convo.id, status: 'closed' }, `the team ending the chat of '${w.name}'`);
  await h.engine?.settle();
}

const ENDED_WORDS = 'This chat has ended.';
const CLOSED_WORDS = 'This chat closed after a quiet spell.';

async function figuresOf(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], w: DesignedWidget, since: number) {
  return (await done(expect, rest(h, USER), S.AnalyticsQuery, { widgetId: w.id, from: new Date(since - 60_000).toISOString(), to: new Date(h.clock.now() + 60_000).toISOString() }, `reading '${w.name}''s figures`)).totals;
}

const tokenOn = async (page: BrowserPage, w: DesignedWidget): Promise<string> => String(await page.evaluate(`localStorage.getItem(${JSON.stringify(`ps-chat:${w.widgetKey}`)})`));

interface Parts {
  pictures: { alt: string | null; drawn: boolean }[];
  named: string[];
  rate: { words: string; pressed: (string | null)[] } | null;
  attach: boolean;
  form: boolean;
  log: string;
}

type PartEl = { textContent: string | null; getAttribute(name: string): string | null; complete?: boolean; naturalWidth?: number; querySelectorAll(selector: string): ArrayLike<PartEl> };
type PartsRoot = { querySelector(selector: string): PartEl | null; querySelectorAll(selector: string): ArrayLike<PartEl> };

function partsOf(host: Locator): Promise<Parts | null> {
  return host.first().evaluate(
    (node) => {
      const root = (node as unknown as { shadowRoot: PartsRoot | null }).shadowRoot;
      if (root === null) return null;
      const rate = root.querySelector('.rate');
      return {
        pictures: Array.from(root.querySelectorAll('.files img')).map((img) => ({ alt: img.getAttribute('alt'), drawn: img.complete === true && (img.naturalWidth ?? 0) > 0 })),
        named: Array.from(root.querySelectorAll('.files a')).map((a) => a.textContent ?? ''),
        rate: rate === null ? null : { words: rate.textContent ?? '', pressed: Array.from(rate.querySelectorAll('button[aria-pressed="true"]')).map((b) => b.getAttribute('aria-label')) },
        attach: root.querySelector('button.attach') !== null,
        form: root.querySelector('form.details') !== null,
        log: root.querySelector('.log')?.textContent ?? '',
      } satisfies Parts;
    },
    undefined,
    { timeout: 5_000 },
  );
}

async function chatOpen(h: Parameters<typeof rest>[0], home: Project & { live: Live }, w: DesignedWidget, page?: BrowserPage): Promise<{ page: BrowserPage; chat: Locator }> {
  const visiting = page ?? (await visitorPage(h));
  await visit(visiting, addressOf(home), w);
  await drawn(visiting, w, "'Acme home' draws the widget");
  const chat = drawnOn(visiting, w);
  await chat.locator('.launcher').click();
  await until(() => lookOf(chat), (l) => l?.open === true, 'the chat opens');
  return { page: visiting, chat };
}

async function writeIn(chat: Locator, body: string): Promise<void> {
  await chat.locator('textarea').fill(body);
  await chat.locator('button.send').click();
  await until(() => lookOf(chat), (l) => l?.log.includes(body) === true, `the widget shows '${body}'`);
}

const TEXTS_WORDING = 'Yes, Acme Home may text me offers at the number above. Reply STOP to stop.';
const textsBox = (required = false) => ({ wording: TEXTS_WORDING, channel: 'sms' as const, purpose: 'marketing', required, ticked: false });

function phoneOfStep(): { typed: string; kept: string } {
  const digits = String(Date.now() % 10_000).padStart(4, '0');
  return { typed: `+1 (415) 555-${digits}`, kept: `+1415555${digits}` };
}

const ledgerOf = async (h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], phone: string) =>
  (await done(expect, rest(h, ADMIN), CS.ConsentList, { destination: { phone }, limit: 200 }, `reading the consent ledger for ${phone}`)).entries;

async function words(page: BrowserPage, max = 600): Promise<string> {
  const said = await page.locator('body').innerText({ timeout: 3_000 }).catch(() => '');
  return said.replace(/\s+/g, ' ').trim().slice(0, max);
}

async function editorOf(h: Parameters<typeof rest>[0], w: DesignedWidget): Promise<{ page: BrowserPage; frame: ReturnType<BrowserPage['frameLocator']>; preview: Locator }> {
  const browser = await h.browser();
  const page = await browser.page({ as: USER, subAccount: 'Acme' });
  await throughEdge(h, page, '198.51.100.11');
  await page.goto(browser.path('Acme', `sites/chat-widgets/${w.id}`));
  await page.getByTestId('widget-page').waitFor({ timeout: 60_000 });
  const frame = page.frameLocator('[data-testid="preview-frame"]');
  return { page, frame, preview: frame.locator('[data-ps-chat="preview"]') };
}

async function onChatWindow(page: BrowserPage, preview: Locator): Promise<void> {
  await page.getByTestId('widget-tab-window').click();
  await until(() => lookOf(preview), (l) => l !== null && l.shown && l.open, 'the preview draws the chat widget open on the Chat window tab', 30_000);
}

const seen = (part: Locator) => part.first().isVisible().catch(() => false);

const reachedOf = async (h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], w: DesignedWidget) =>
  (await done(expect, rest(h, USER), V.ConversationList, { filter: { channelAccountId: w.channelAccountId }, limit: 20 }, `the conversations of '${w.name}'`)).conversations;

export default {
  'sites.chat-widget.analytics.ac4': async ({ h, expect }) => {
    const home = await liveHome(h, expect);
    const w = await widget(h, expect, 'Support', { projectIds: [home.id], allowedHosts: [new URL(home.live.url).host] });
    const paris = visitorFrom(h, PARIS);
    const choice = await done(expect, paris.driver, S.VisitorConsent, { url: addressOf(home), choices: { necessary: true, preferences: false, analytics: false, marketing: false } }, 'declining analytics');
    const from = new Date(h.clock.now() - 60_000).toISOString();
    await done(expect, paris.driver, CH.VisitorOpen, { widgetKey: w.widgetKey, pageUrl: addressOf(home) }, "opening 'Support'");
    const figures = await done(expect, rest(h, USER), S.AnalyticsQuery, { widgetId: w.id, from, to: new Date(h.clock.now() + 60_000).toISOString(), by: ['day'] }, 'reading the figures');
    expect.equal(figures.totals['opens'], 1, 'the open is counted');
    expect.ok(!JSON.stringify(figures).includes(choice.visitorToken), 'without an identifier');
    const banner = data<{ scripts: { purpose: string | null; loads: string }[] }>(await call(paris.driver, S.VisitorBanner, { url: addressOf(home), visitorToken: choice.visitorToken }), 'the page\'s scripts');
    expect.ok(banner.scripts.filter((s) => s.purpose === 'analytics').every((s) => s.loads !== 'now'), "no event goes to the site's own analytics tool");
    void view;
  },
  'sites.chat-widget.analytics.ac1': async ({ h, expect }) => {
    const w = await widget(h, expect, 'Support', { allowedHosts: [] });
    const from = new Date(h.clock.now() - 60_000).toISOString();
    for (let i = 0; i < 200; i++) {
      const d = visitor(h);
      const opened = await done(expect, d, CH.VisitorOpen, { widgetKey: w.widgetKey, pageUrl: 'https://www.acmehome.example/' }, 'an open');
      if (i < 60) await done(expect, d, CH.VisitorWrite, { widgetKey: w.widgetKey, visitorToken: opened.visitorToken, body: `Question ${i}` }, 'a chat');
      if (i < 40) await done(expect, d, CH.VisitorDetails, { widgetKey: w.widgetKey, visitorToken: opened.visitorToken, email: `chat${i}.${Date.now()}@example.com` }, 'contact details');
    }
    const figures = await done(expect, rest(h, USER), S.AnalyticsQuery, { widgetId: w.id, from, to: new Date(h.clock.now() + 60_000).toISOString() }, "opening 'Support''s analytics");
    expect.equal([figures.totals['opens'], figures.totals['chats'], figures.totals['withDetails']], [200, 60, 40], 'they see 200 opens, 60 chats and 40 with contact details');
    expect.ok('medianFirstReplySeconds' in figures.totals && 'byPerson' in figures.totals && 'byAgent' in figures.totals, 'the median time to first reply, and the share by a person and by the agent');
  },
  'sites.chat-widget.install.ac4': async ({ h, expect }) => {
    const w = await widget(h, expect, 'Support', { officeHours: HOURS, allowedHosts: [] });
    await toParis(h, '22:00');
    const { token } = await writes(h, expect, w, 'https://www.acmehome.example/', 'Are you open tomorrow?');
    mentions(expect, (await shown(h, w, token)).messages.map((m) => m.body).join(' '), ['away'], 'the widget says the team is away');
    const convo = (await conversationsOf(h, expect, w))[0];
    expect.ok(convo?.lastMessage?.body.includes('Are you open tomorrow?'), 'and takes the message');
    const messages = await done(expect, rest(h, ADMIN), V.MessageList, { conversationId: convo?.id ?? '' }, 'reading it');
    expect.ok(/after.?hours/i.test(JSON.stringify(messages)), 'which reaches Conversations marked as after hours');
  },
  'sites.chat-widget.install.ac3': async ({ h, expect }) => {
    const w = await widget(h, expect, 'Support', { allowedHosts: ['www.acmehome.example'] });
    refused(expect, await call(visitor(h), CH.VisitorOpen, { widgetKey: w.widgetKey, pageUrl: 'https://someone-else.example/' }), 'forbidden', 'the widget loading on another website');
    expect.equal((await conversationsOf(h, expect, w)).length, 0, 'messages from it are refused');
  },

  'sites.chat-widget.install.ac1': async ({ h, expect }) => {
    let home = await liveHome(h, expect);
    const w = await widget(h, expect, 'Support', { projectIds: [home.id], allowedHosts: [new URL(home.live.url).host] });
    home = await publish(h, expect, await getProject(h, expect, home.id));
    for (const path of ['/', '/about']) expect.ok((await open(h, addressOf(home, path))).body.includes(w.widgetKey), `the widget shows on ${path}`);
    const email = `visitor.${Date.now()}@example.com`;
    await writes(h, expect, w, addressOf(home), 'Do you deliver to Lyon?', { name: 'Cy Visitor', email });
    const convo = (await conversationsOf(h, expect, w))[0];
    expect.ok(convo?.lastMessage?.body.includes('Do you deliver to Lyon?'), 'the first message reaches Conversations');
    const contact = await done(expect, rest(h, 'Owner of Harbor'), (await import('../contracts/contacts.ts')).ContactList, { filter: { field: 'email', op: 'is', value: email }, limit: 5 }, 'the Contact');
    expect.ok(contact.contacts.some((c) => c.id === convo?.contactId && c.firstName === 'Cy'), 'with the name and email given');
    await loggedBy(h, expect, w.id, USER, 'the widget');
  },
  'sites.chat-widget.install.ac2': async ({ h, expect }) => {
    await asKim(h, without('create'), async (kim) => forbiddenEach(expect, await call(kim, S.WidgetCreate, { name: `Support ${Date.now()}`, allowedHosts: [] }), 'creating a chat widget'));
  },
  'sites.chat-widget.install.ac5': async ({ h, expect }) => {
    const support = await widget(h, expect, 'Support', { allowedHosts: [] });
    const sales = await widget(h, expect, 'Sales', { allowedHosts: [] });
    await writes(h, expect, support, 'https://www.acmehome.example/', 'Help please');
    await writes(h, expect, sales, 'https://shop.acmehome.example/', 'Prices please');
    expect.ok((await conversationsOf(h, expect, support)).every((c) => c.channelAccountId === support.channelAccountId) && (await conversationsOf(h, expect, support)).length === 1, "'Support''s conversation records 'Support'");
    expect.ok((await conversationsOf(h, expect, sales)).length === 1, "'Sales''s conversation records 'Sales'");
  },

  'sites.chat-widget.ai.ac1': async ({ h, expect }) => {
    const { w } = await withAgent(h, expect, 'outside-hours', undefined, OWN_NOTICE);
    expect.equal(w.aiNotice, OWN_NOTICE, 'the widget holds the notice its business wrote');
    await toParis(h, '22:00');
    script(h, [{ text: 'We are open every day from 09:00 to 18:00.' }]);
    const { token } = await writes(h, expect, w, 'https://www.acmehome.example/', 'What are your opening hours?');
    const messages = await poll(async () => {
      const bodies = (await shown(h, w, token)).messages.map((m) => m.body);
      return bodies.some((m) => m.includes('09:00 to 18:00')) ? bodies : null;
    }, 'the reply gives the hours');
    const notice = messages.findIndex((m) => m === w.aiNotice || (w.aiNotice !== null && m.includes(w.aiNotice)));
    const reply = messages.findIndex((m) => m.includes('09:00 to 18:00'));
    expect.ok(notice >= 0 && notice < reply, 'the AI notice shows first');
    const convo = (await conversationsOf(h, expect, w))[0];
    expect.ok(convo?.lastMessage?.body.includes('09:00 to 18:00'), 'the conversation carries the agent\'s reply');
  },
  'sites.chat-widget.ai.ac2': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const { w } = await withAgent(h, expect, 'always');
    const before = mark(h);
    script(h, [{ tool: K.BookingList.name, input: { contactId: a.id } }, { text: 'I can send a one-time code to the email on file.' }]);
    const { token } = await writes(h, expect, w, 'https://www.acmehome.example/', `I am ${a.email}. When is my next booking?`);
    const later = promptsSince(h, before);
    expect.ok(!/"startsAt"|"bookings":\s*\[\s*\{/.test(later), 'the agent got no booking details for an unverified visitor');
    expect.ok(!(await shown(h, w, token)).messages.some((m) => /\d{1,2}:\d{2}.*(booking|appointment)/i.test(m.body)), 'and shares none');
  },
  'sites.chat-widget.ai.ac3': async ({ h, expect }) => {
    await funded(h, expect);
    const agent = await frontDesk(h, expect, `Site agent ${Date.now()}`);
    const w = await widget(h, expect, 'Support', { allowedHosts: [] });
    await asKim(h, without('edit'), async (kim) => forbiddenEach(expect, await call(kim, S.WidgetUpdate, { id: w.id, agentId: agent.id, agentMode: 'always' }), 'connecting a Live AI agent'));
  },
  'sites.chat-widget.ai.ac4': async ({ h, expect }) => {
    const { w } = await withAgent(h, expect, 'always', undefined, OWN_NOTICE);
    refused(expect, await call(rest(h, ADMIN), S.WidgetUpdate, { id: w.id, aiNotice: 'a'.repeat(501) }), 'invalid_input', 'an AI notice of 501 characters', 'aiNotice');
    const after = await widgetNow(h, expect, w.id);
    expect.equal(after.aiNotice, OWN_NOTICE, 'the widget is unchanged');
  },
  'sites.chat-widget.ai.ac7': async ({ h, expect }) => {
    const { w } = await withAgent(h, expect, 'always');
    expect.equal(w.aiNotice, null, 'a new widget has no AI notice');
    script(h, [{ text: 'We are open every day from 09:00 to 18:00.' }]);
    const { token } = await writes(h, expect, w, 'https://www.acmehome.example/', 'What are your opening hours?');
    const messages = await poll(async () => {
      const seen = (await shown(h, w, token)).messages;
      return seen.some((m) => m.body.includes('09:00 to 18:00')) ? seen : null;
    }, 'the reply gives the hours');
    const fromUs = messages.filter((m) => m.from !== 'visitor');
    expect.ok(fromUs[0]?.body.includes('09:00 to 18:00') === true, `the reply is the first message the visitor sees from us: ${JSON.stringify(fromUs.map((m) => m.body))}`);
    await done(expect, rest(h, ADMIN), S.WidgetUpdate, { id: w.id, aiNotice: OWN_NOTICE }, 'writing a notice');
    const emptied = await done(expect, rest(h, ADMIN), S.WidgetUpdate, { id: w.id, aiNotice: '' }, 'emptying it');
    expect.equal(emptied.aiNotice, null, 'emptying the notice is saved as none');
  },
  'sites.chat-widget.ai.ac5': async ({ h, expect }) => {
    const { w } = await withAgent(h, expect, 'always');
    await withEmptyWallet(h, async () => {
      const before = mark(h);
      const { token } = await writes(h, expect, w, 'https://www.acmehome.example/', 'Hello?');
      const said = await poll(async () => {
        const back = (await shown(h, w, token)).messages.filter((m) => m.body !== 'Hello?').map((m) => m.body).join(' ');
        return /message/i.test(back) ? back : null;
      }, 'the widget saying it takes a message', 20_000).catch(async () => (await shown(h, w, token)).messages.map((m) => m.body).join(' '));
      mentions(expect, said, ['message'], 'the widget takes a message instead');
      expect.equal(promptsSince(h, before), '', 'no AI answers');
      mentions(expect, await needsAttention(h), ['wallet'], 'Needs attention says the Wallet is empty');
    });
  },
  'sites.chat-widget.ai.ac6': async ({ h, expect }) => {
    const { w } = await withAgent(h, expect, 'always', USER);
    await toParis(h, '11:00');
    script(h, [{ tool: 'live-ai-agents.handoff', input: { reason: 'The visitor asked for a person' } }, { text: 'Let me get someone from the team.' }]);
    const { token, d } = await writes(h, expect, w, 'https://www.acmehome.example/', 'Can I talk to a person?');
    const convo = await poll(async () => {
      const first = (await conversationsOf(h, expect, w))[0];
      return first !== undefined && first.assigneeId !== null ? first : null;
    }, 'the hand-off', 20_000).catch(async () => (await conversationsOf(h, expect, w))[0]);
    expect.ok(convo !== undefined && convo.assigneeId !== null, `the chat goes to a User in Conversations (${JSON.stringify(convo ?? null).slice(0, 200)})`);
    const history = await done(expect, rest(h, ADMIN), V.MessageList, { conversationId: convo?.id ?? '' }, 'reading the history');
    expect.ok(JSON.stringify(history).includes('Can I talk to a person?'), 'with the full history');
    const before = mark(h);
    await done(expect, d, CH.VisitorWrite, { widgetKey: w.widgetKey, visitorToken: token, body: 'Hello?' }, 'writing again');
    await h.engine?.settle();
    expect.equal(promptsSince(h, before), '', 'the agent stops replying');
  },

  'sites.chat-widget.analytics.ac2': async ({ h, expect }) => {
    const w = await widget(h, expect, 'Support', { allowedHosts: [] });
    await asKim(h, without('view'), async (kim) => forbiddenEach(expect, await call(kim, S.AnalyticsQuery, { widgetId: w.id, from: new Date(h.clock.now() - 86_400_000).toISOString(), to: new Date(h.clock.now()).toISOString() }), 'opening the analytics'));
  },
  'sites.chat-widget.analytics.ac3': async ({ h, expect }) => {
    const w = await widget(h, expect, 'Support', { allowedHosts: [] });
    refused(expect, await call(rest(h, USER), S.AnalyticsQuery, { widgetId: w.id, from: new Date(h.clock.now()).toISOString(), to: new Date(h.clock.now() - 86_400_000).toISOString() }), 'invalid_input', 'a range that ends before it starts', 'to');
  },

  'sites.chat-widget.design.ac1': async ({ h, expect }) => {
    const w = await designed(h, expect, {});
    const home = await carrying(h, expect, await acmeHomeWith(h, expect, ['/']), w);
    const browser = await h.browser();
    const page = await browser.page({ as: USER, subAccount: 'Acme' });
    await throughEdge(h, page, '198.51.100.10');
    await page.goto(browser.path('Acme', `sites/chat-widgets/${w.id}`));
    await page.getByTestId('widget-page').waitFor({ timeout: 60_000 });
    const preview = page.frameLocator('[data-testid="preview-frame"]').locator('[data-ps-chat="preview"]');
    const previewShows = (ok: (l: Look) => boolean, what: string) => until(() => lookOf(preview), (l) => l !== null && ok(l), `the preview, before any save, ${what}`, 30_000);
    const section = async (id: string) => {
      const head = page.getByTestId(id).locator('> button');
      if ((await head.getAttribute('aria-expanded')) !== 'true') await head.click();
    };
    const switchOn = async (id: string) => {
      const sw = page.getByTestId(id);
      if ((await sw.getAttribute('data-state')) !== 'checked') await sw.click();
    };
    await previewShows((l) => l.shown && !l.open, 'draws the widget shut on the Style tab');
    await page.getByTestId('widget-color').fill(GREEN);
    await previewShows((l) => l.colour === GREEN_RGB, 'turns the launcher green');
    await switchOn('widget-promptOn');
    await page.getByTestId('widget-prompt').fill(PROMPT);
    await previewShows((l) => l.prompt === PROMPT, 'shows the prompt beside the shut launcher');
    await section('section-customization');
    await page.getByTestId('widget-spot-bottom-left').click();
    await previewShows((l) => l.side === 'left', 'moves it to the bottom-left corner');
    await switchOn('widget-avatarOn');
    await page.getByTestId('widget-avatarUrl').fill(AVATAR);
    await section('section-more-looks');
    await page.getByTestId('widget-launcherText').fill('Chat with us');
    await previewShows((l) => l.words === 'Chat with us', "has the launcher read 'Chat with us'");
    await choose(page, 'widget-theme', 'Dark');
    await page.getByTestId('widget-logoUrl').fill(LOGO);
    await page.getByTestId('widget-tab-window').click();
    await previewShows((l) => l.shown && l.open, 'draws the widget mid-chat on the Chat window tab');
    await previewShows((l) => l.window === DARK_RGB, 'turns the window dark');
    await previewShows((l) => l.logo === LOGO, 'shows the logo in the header');
    await previewShows((l) => l.avatars.includes(AVATAR), 'shows the avatar beside the reply');
    await section('section-buttons');
    await page.getByTestId('widget-quickReplies').fill(REPLIES.join('\n'));
    await page.getByTestId('widget-tab-style').click();
    await until(
      async () => {
        const shut = await lookOf(preview);
        if (shut !== null && !shut.open) await preview.locator('.launcher').click({ timeout: 5_000 });
        return lookOf(preview);
      },
      (l) => l !== null && l.open && JSON.stringify(l.replies) === JSON.stringify(REPLIES),
      'the preview, before any save, shows the two quick replies as the visitor opens it',
      30_000,
    );
    const unsaved = await widgetNow(h, expect, w.id);
    expect.equal([unsaved.color, unsaved.design.position, unsaved.design.theme, unsaved.design.launcherText, unsaved.design.prompt], [null, 'right', 'light', null, null], 'nothing is saved while the preview shows the changes');

    await page.getByTestId('widget-save').click({ timeout: 10_000 });
    const kept = await until(
      async () => ({
        color: (await widgetNow(h, expect, w.id)).color,
        refused: (await page.getByTestId('widget-refused').allInnerTexts()).join(' '),
        saveEnabled: await page.getByTestId('widget-save').isEnabled(),
        screen: (await page.locator('body').innerText()).replace(/\s+/g, ' ').slice(-700),
        dialogs: (await page.locator('[role="dialog"], [role="alertdialog"], [role="alert"], [data-testid="toast"]').allInnerTexts()).join(' | ').slice(0, 500),
      }),
      (x) => x.color === GREEN || x.refused !== '',
      'Save keeps the changes',
      30_000,
    );
    expect.equal(kept.refused, '', 'Save is not refused');
    const saved = await widgetNow(h, expect, w.id);
    expect.equal(
      { color: saved.color, position: saved.design.position, launcherText: saved.design.launcherText, theme: saved.design.theme, logoUrl: saved.design.logoUrl, avatarUrl: saved.design.avatarUrl, prompt: saved.design.prompt, quickReplies: saved.design.quickReplies },
      { color: GREEN, position: 'left', launcherText: 'Chat with us', theme: 'dark', logoUrl: LOGO, avatarUrl: AVATAR, prompt: PROMPT, quickReplies: REPLIES },
      'the widget keeps every change',
    );

    const visiting = await visitorPage(h, { clock: true });
    await visit(visiting, addressOf(home), w);
    const look = await drawn(visiting, w, "'Acme home' draws the widget");
    expect.equal({ colour: look.colour, side: look.side, words: look.words }, { colour: GREEN_RGB, side: 'left', words: 'Chat with us' }, "'Acme home' draws a green launcher reading 'Chat with us' in the bottom-left corner");
    await visiting.clock.runFor(5_000);
    const prompted = await until(() => lookOf(drawnOn(visiting, w)), (l) => l?.prompt !== null && l?.prompt !== undefined, 'the prompt shows after its delay');
    expect.equal({ prompt: prompted?.prompt, avatars: prompted?.avatars }, { prompt: PROMPT, avatars: [AVATAR] }, 'the prompt shows with the avatar');
    await drawnOn(visiting, w).locator('.launcher').click();
    const opened = await until(() => lookOf(drawnOn(visiting, w)), (l) => l?.open === true, 'the chat opens');
    expect.equal({ window: opened?.window, logo: opened?.logo, replies: opened?.replies }, { window: DARK_RGB, logo: LOGO, replies: REPLIES }, 'a dark window with the logo and the two quick replies');
    await loggedBy(h, expect, w.id, USER, 'saving the design');
  },
  'sites.chat-widget.design.ac2': async ({ h, expect }) => {
    const w = await designed(h, expect, {});
    await asKim(h, without('edit'), async (kim) =>
      forbiddenEach(expect, await call(kim, DesignUpdate, { id: w.id, design: { position: 'left', theme: 'dark', prompt: 'Ask us anything.' } }), "changing 'Support''s design"),
    );
    expect.equal((await widgetNow(h, expect, w.id)).design, w.design, 'the widget is unchanged');
  },
  'sites.chat-widget.design.ac3': async ({ h, expect }) => {
    const w = await designed(h, expect, {});
    const sent = await call(rest(h, USER), DesignUpdate, { id: w.id, design: { logoUrl: 'our logo', quickReplies: ['One', 'Two', 'Three', 'Four', 'Five', 'Six', 'Seven'], devices: [] } });
    for (const field of ['design.logoUrl', 'design.quickReplies', 'design.devices']) refused(expect, sent, 'invalid_input', `the refusal names ${field}`, field);
    expect.equal((await widgetNow(h, expect, w.id)).design, w.design, 'the widget is unchanged');
  },
  'sites.chat-widget.design.ac4': async ({ h, expect }) => {
    const w = await designed(h, expect, { design: { pagesShown: ['/pricing*'], pagesHidden: ['/pricing/team'] } });
    const home = await carrying(h, expect, await acmeHomeWith(h, expect, ['/', '/pricing', '/pricing/team', '/about']), w);
    const since = h.clock.now();
    const page = await visitorPage(h);
    const seen: Record<string, { widget: boolean; opened: boolean }> = {};
    for (const path of ['/pricing', '/pricing/team', '/about']) {
      const { asked } = await visit(page, addressOf(home, path), w);
      if (path === '/pricing') await drawn(page, w, 'the widget shows on /pricing').catch(() => undefined);
      seen[path] = { widget: await shownNow(page, w), opened: asked };
    }
    expect.equal(seen, { '/pricing': { widget: true, opened: true }, '/pricing/team': { widget: false, opened: false }, '/about': { widget: false, opened: false } }, 'the widget shows on /pricing alone');
    expect.equal(await opensOf(h, expect, w, since), 1, 'only /pricing counts as an open');
  },
  'sites.chat-widget.design.ac5': async ({ h, expect }) => {
    const w = await designed(h, expect, { design: { devices: ['desktop'] } });
    const home = await carrying(h, expect, await acmeHomeWith(h, expect, ['/']), w);
    const since = h.clock.now();
    const phone = await visitorPage(h, { phone: true });
    const onPhone = await visit(phone, addressOf(home), w);
    expect.equal({ widget: await shownNow(phone, w), opened: onPhone.asked }, { widget: false, opened: false }, "on a phone 'Acme home' shows no widget and opens no chat");
    expect.equal(await opensOf(h, expect, w, since), 0, 'no open is counted');
    const computer = await visitorPage(h);
    await visit(computer, addressOf(home), w);
    await drawn(computer, w, 'on a computer the widget shows');
    expect.equal(await opensOf(h, expect, w, since), 1, "the computer's open is counted");
  },
  'sites.chat-widget.design.ac6': async ({ h, expect }) => {
    const w = await designed(h, expect, { design: { trigger: 'scroll', triggerPercent: 50, autoOpenSeconds: 10, oncePerVisitor: true } });
    const home = await carrying(h, expect, await acmeHomeWith(h, expect, ['/', '/about'], ['/', '/about']), w);
    const page = await visitorPage(h, { clock: true });
    const first = await visit(page, addressOf(home), w);
    const room = Number(await page.evaluate('document.documentElement.scrollHeight - window.innerHeight'));
    expect.ok(room > 400, `'Acme home' is taller than the screen (${room} pixels to scroll)`);
    expect.equal({ widget: await shownNow(page, w), opened: first.asked }, { widget: false, opened: false }, 'no launcher before the visitor scrolls');
    await scrollTo(page, 0.3);
    await page.waitForTimeout(1_000);
    expect.equal(await shownNow(page, w), false, 'nor at a third of the page');
    await scrollTo(page, 0.55);
    const appeared = await drawn(page, w, 'the launcher appears once half the page is scrolled');
    expect.equal(appeared.open, false, 'the chat is shut as the launcher appears');
    await page.clock.runFor(9_000);
    await page.waitForTimeout(300);
    expect.equal((await lookOf(drawnOn(page, w)))?.open, false, 'still shut 9 seconds later');
    await page.clock.runFor(1_000);
    await until(() => lookOf(drawnOn(page, w)), (l) => l?.open === true, 'the chat opens by itself 10 seconds after the launcher appears');
    await visit(page, addressOf(home, '/about'), w);
    await drawn(page, w, 'on the next page the launcher shows at once, nothing scrolled', 10_000);
    await page.clock.runFor(15_000);
    await page.waitForTimeout(300);
    expect.equal((await lookOf(drawnOn(page, w)))?.open, false, 'and the chat does not open by itself again');
  },
  'sites.chat-widget.design.ac7': async ({ h, expect }) => {
    const w = await designed(h, expect, { officeHours: HOURS, design: { hideWhenAway: true } });
    const home = await carrying(h, expect, await acmeHomeWith(h, expect, ['/']), w);
    const question = 'Do you deliver on Saturdays?';
    await toParis(h, '11:00');
    const earlier = await visitorPage(h);
    await visit(earlier, addressOf(home), w);
    await drawn(earlier, w, 'at 11:00 the widget shows');
    const chat = drawnOn(earlier, w);
    await chat.locator('.launcher').click();
    await chat.locator('textarea').fill(question);
    await chat.locator('button.send').click();
    await until(() => lookOf(chat), (l) => l?.log.includes(question) === true, 'a visitor chats at 11:00');
    await toParis(h, '22:00');
    const late = await visitorPage(h);
    await visit(late, addressOf(home), w);
    expect.equal(await shownNow(late, w), false, "at 22:00 'Acme home' shows a new visitor no widget");
    await visit(earlier, addressOf(home), w);
    await drawn(earlier, w, 'the visitor who chatted earlier that day still sees the widget at 22:00');
    await chat.locator('.launcher').click();
    await until(() => lookOf(chat), (l) => l?.open === true && l.log.includes(question), 'and their chat');
  },
  'sites.chat-widget.design.ac8': async ({ h, expect }) => {
    const w = await designed(h, expect, {});
    const home = await carrying(h, expect, await acmeHomeWith(h, expect, ['/']), w);
    const before = (await widgetNow(h, expect, w.id)).design;
    await done(expect, rest(h, USER), DesignUpdate, { id: w.id, design: { position: 'left', launcherText: 'Talk to us', theme: 'dark' } }, "changing 'Support''s design");
    const page = await visitorPage(h);
    await visit(page, addressOf(home), w);
    const changed = await drawn(page, w, 'the changed design shows');
    expect.equal([changed.side, changed.words], ['left', 'Talk to us'], "'Acme home' draws the change");
    await undo(h, expect, w.id);
    expect.equal((await widgetNow(h, expect, w.id)).design, before, 'the design is back as it was');
    await visit(page, addressOf(home, '/'), w);
    const next = await drawn(page, w, 'the next page draws the widget');
    expect.equal([next.side, next.words], ['right', null], "the next page of 'Acme home' draws it as it was");
  },

  'sites.chat-widget.files.ac1': async ({ h, expect }) => {
    const w = await designed(h, expect, { design: { attachments: true } });
    const home = await carrying(h, expect, await acmeHomeWith(h, expect, ['/']), w);
    const { chat } = await chatOpen(h, home, w);
    await chat.locator('input[type="file"]').setInputFiles([
      { name: 'photo.png', mimeType: 'image/png', buffer: PNG },
      { name: 'policy.pdf', mimeType: 'application/pdf', buffer: PDF },
    ]);
    await until(() => chat.locator('.picked span').count(), (n) => n === 2, 'the widget lists the photo and the PDF to send');
    await writeIn(chat, 'Is this covered?');
    const convo = await conversationOf(h, expect, w);
    const messages = (await done(expect, rest(h, ADMIN), V.MessageList, { conversationId: convo.id, limit: 50 }, 'reading the conversation')).messages;
    const sent = messages.find((m) => m.body === 'Is this covered?');
    const files = (sent?.attachments ?? []).map((a) => ({ name: a.fileName, type: a.contentType, blocked: a.blocked, fileId: a.fileId })).sort((a, b) => a.name.localeCompare(b.name));
    expect.equal(
      files.map(({ name, type, blocked }) => ({ name, type, blocked })),
      [{ name: 'photo.png', type: 'image/png', blocked: false }, { name: 'policy.pdf', type: 'application/pdf', blocked: false }],
      'the message reaches Conversations with both files on it',
    );
    const filed = (await done(expect, rest(h, ADMIN), R.FileList, { recordId: convo.contactId }, "the chat's Contact's files")).files;
    expect.ok(
      files.length === 2 && files.every((f) => f.fileId !== null && filed.some((r) => r.id === f.fileId && r.name === f.name)),
      `both are filed on the chat's Contact (${JSON.stringify(filed.map((r) => r.name))})`,
    );
    const parts = await until(() => partsOf(chat), (p) => p !== null && p.pictures.some((pic) => pic.drawn) && p.named.includes('policy.pdf'), 'the widget shows the photo and the PDF\'s name');
    expect.equal({ pictures: parts?.pictures, named: parts?.named }, { pictures: [{ alt: 'photo.png', drawn: true }], named: ['policy.pdf'] }, "the widget shows the photo and the PDF's name");
  },
  'sites.chat-widget.files.ac2': async ({ h, expect }) => {
    const w = await designed(h, expect, { design: { attachments: true } });
    const theirs = await chatWith(h, expect, w, 'My receipt', [{ fileName: 'receipt.png', contentType: 'image/png', contentBase64: b64(PNG) }]);
    const read = await done(expect, theirs.d, ReadFiles, { widgetKey: w.widgetKey, visitorToken: theirs.token }, "the other visitor's chat");
    const file = read.messages.flatMap((m) => m.files)[0];
    expect.ok(file !== undefined, 'the other visitor sent a file in their own chat');
    const mine = await chatWith(h, expect, w, 'Hello');
    const asked = await call(mine.d, FileOpen, { widgetKey: w.widgetKey, visitorToken: mine.token, fileId: file?.id ?? '' });
    refused(expect, asked, 'not_found', "asking for the other visitor's file by its id");
    expect.ok(!JSON.stringify(asked).includes(b64(PNG)) && !JSON.stringify(asked).includes('receipt.png'), `nothing of it is answered (${JSON.stringify(asked).slice(0, 300)})`);
  },
  'sites.chat-widget.files.ac3': async ({ h, expect }) => {
    const w = await designed(h, expect, { design: { attachments: true } });
    const d = visitor(h);
    const opened = await done(expect, d, CH.VisitorOpen, { widgetKey: w.widgetKey, pageUrl: 'https://www.acmehome.example/' }, "opening 'Support'");
    const page = Buffer.from('<!doctype html><html><body><h1>Claim</h1><script>alert(document.cookie)</script></body></html>', 'utf8');
    const large = Buffer.concat([PNG, Buffer.alloc(10 * 1024 * 1024 + 1 - PNG.length)]);
    const sent = await call(d, WriteFiles, {
      widgetKey: w.widgetKey,
      visitorToken: opened.visitorToken,
      body: 'Two files',
      attachments: [
        { fileName: 'photo.png', contentType: 'image/png', contentBase64: b64(page) },
        { fileName: 'scan.png', contentType: 'image/png', contentBase64: b64(large) },
      ],
    });
    const said = refused(expect, sent, 'invalid_input', 'the two files are refused', 'attachments');
    const paths = sent.ok ? [] : (sent.error.fields ?? []).map((f) => f.path);
    expect.ok(paths.includes('attachments.0') && paths.includes('attachments.1'), `the refusal names each file (fields ${JSON.stringify(paths)})`);
    mentions(expect, said, ['photo.png', 'scan.png'], 'the refusal names each file');
    expect.equal((await done(expect, d, ReadFiles, { widgetKey: w.widgetKey, visitorToken: opened.visitorToken }, 'the chat')).messages, [], 'no message is kept in the chat');
    expect.equal((await conversationsOf(h, expect, w)).length, 0, 'nor in Conversations');
  },
  'sites.chat-widget.files.ac4': async ({ h, expect }) => {
    const w = await designed(h, expect, { design: { attachments: true } });
    const home = await carrying(h, expect, await acmeHomeWith(h, expect, ['/']), w);
    const { page, chat } = await chatOpen(h, home, w);
    await writeIn(chat, 'Can you send me the claim form?');
    const convo = await conversationOf(h, expect, w);
    const pdf = await done(expect, rest(h, ADMIN), V.Upload, { conversationId: convo.id, fileName: 'claim-form.pdf', contentType: 'application/pdf', contentBase64: b64(PDF), channel: 'live-chat' }, 'uploading the PDF');
    await answer(h, expect, w, 'Here is the form.', [pdf.id]);
    await until(() => partsOf(chat), (p) => p?.named.includes('claim-form.pdf') === true, 'the visitor sees the PDF in the widget', 30_000);
    const heard: string[] = [];
    let finish: (address: string) => void = () => undefined;
    const reached = new Promise<string>((resolve) => {
      const timer = setTimeout(() => resolve(''), 20_000);
      finish = (address) => {
        clearTimeout(timer);
        resolve(address);
      };
    });
    page.on('download', (saved) => finish(saved.url()));
    page.once('popup', (tab) => {
      heard.push(`a tab opened at ${tab.url() || '(blank)'}`);
      tab.on('download', (saved) => finish(saved.url()));
      tab.on('framenavigated', (frame) => {
        if (frame === tab.mainFrame() && frame.url().startsWith('blob:')) finish(frame.url());
      });
    });
    await chat.locator('.files a', { hasText: 'claim-form.pdf' }).click();
    const address = await reached;
    const bytes = address === '' ? '' : String(await page.evaluate(`fetch(${JSON.stringify(address)}).then(async (r) => r.headers.get('content-type') + ' ' + (await r.text()).slice(0, 8))`));
    expect.equal({ blob: address.startsWith('blob:'), bytes }, { blob: true, bytes: `application/pdf ${PDF.toString('latin1').slice(0, 8)}` }, `and opens it: the PDF in a tab of its own (${heard.join('; ').slice(0, 400)})`);
  },
  'sites.chat-widget.files.ac5': async ({ h, expect }) => {
    const w = await designed(h, expect, { design: { attachments: true } });
    const home = await carrying(h, expect, await acmeHomeWith(h, expect, ['/']), w);
    await done(expect, rest(h, USER), DesignUpdate, { id: w.id, design: { attachments: false } }, "switching files off on 'Support'");
    const { chat } = await chatOpen(h, home, w);
    expect.equal((await partsOf(chat))?.attach, false, 'the widget shows no attach button');
    const d = visitor(h);
    const opened = await done(expect, d, CH.VisitorOpen, { widgetKey: w.widgetKey, pageUrl: addressOf(home) }, "opening 'Support'");
    const sent = await call(d, WriteFiles, { widgetKey: w.widgetKey, visitorToken: opened.visitorToken, body: 'A picture', attachments: [{ fileName: 'photo.png', contentType: 'image/png', contentBase64: b64(PNG) }] });
    mentions(expect, refused(expect, sent, 'invalid_input', 'the picture is refused', 'attachments'), ['takes no files'], 'saying the chat takes no files');
  },

  'sites.chat-widget.rating.ac1': async ({ h, expect }) => {
    const since = h.clock.now();
    const w = await designed(h, expect, { design: { rating: true } });
    const home = await carrying(h, expect, await acmeHomeWith(h, expect, ['/']), w);
    const { page, chat } = await chatOpen(h, home, w);
    await writeIn(chat, 'Do you deliver on Sundays?');
    await answer(h, expect, w, 'Yes, every Sunday morning.');
    await endChat(h, expect, w);
    await until(() => partsOf(chat), (p) => p?.rate !== null && p?.rate !== undefined, 'the widget asks for a rating once the team answered and ended the chat', 30_000);
    await chat.locator('.rate button[aria-label="Good"]').click();
    await until(() => partsOf(chat), (p) => JSON.stringify(p?.rate?.pressed) === '["Good"]', 'rated thumbs up');
    await chat.locator('.rate button[aria-label="Not good"]').click();
    await until(() => partsOf(chat), (p) => JSON.stringify(p?.rate?.pressed) === '["Not good"]', 'rated thumbs down');
    const again = await chatOpen(h, home, w, page);
    const shownNext = await until(() => partsOf(again.chat), (p) => p?.rate !== null && p?.rate !== undefined, 'the widget shows the rating on the next page');
    expect.equal(shownNext?.rate?.pressed, ['Not good'], 'the widget shows their rating as thumbs down');
    const figures = await figuresOf(h, expect, w, since);
    expect.equal([figures['ratedDown'], figures['ratedUp']], [1, 0], "the widget's figures count one chat rated down and none up");
  },
  'sites.chat-widget.rating.ac2': async ({ h, expect }) => {
    const since = h.clock.now();
    const w = await designed(h, expect, { design: { rating: true } });
    const sales = await designed(h, expect, { design: { rating: true } });
    const theirs = await chatWith(h, expect, w, 'Is the sofa in stock?');
    await answer(h, expect, w, 'It is.');
    await done(expect, theirs.d, Rate, { widgetKey: w.widgetKey, visitorToken: theirs.token, rating: 'up' }, 'the other visitor rating their chat up');
    const elsewhere = await chatWith(h, expect, sales, 'Hello sales');
    await answer(h, expect, sales, 'Hello!');
    const d = visitor(h);
    for (const [token, what] of [
      [elsewhere.token, "a token of a chat on another widget"],
      [`${'x'.repeat(40)}`, 'a token of no chat'],
    ] as const) {
      const sent = await call(d, Rate, { widgetKey: w.widgetKey, visitorToken: token, rating: 'down' });
      expect.ok(!sent.ok, `rating with ${what} is refused (${JSON.stringify(sent).slice(0, 200)})`);
    }
    expect.equal((await done(expect, theirs.d, ReadFiles, { widgetKey: w.widgetKey, visitorToken: theirs.token }, "the other visitor's chat")).rated, 'up', "the other visitor's rating is unchanged");
    const figures = await figuresOf(h, expect, w, since);
    expect.equal([figures['ratedUp'], figures['ratedDown']], [1, 0], "no chat's rating changes");
  },
  'sites.chat-widget.rating.ac3': async ({ h, expect }) => {
    const w = await designed(h, expect, { design: { rating: true } });
    const mine = await chatWith(h, expect, w, 'Anyone there?');
    const sent = await call(mine.d, Rate, { widgetKey: w.widgetKey, visitorToken: mine.token, rating: 'up' });
    mentions(expect, refused(expect, sent, 'invalid_input', 'rating an unanswered chat', 'rating'), ['once someone has answered'], 'saying a chat can be rated once someone has answered it');
  },
  'sites.chat-widget.rating.ac4': async ({ h, expect }) => {
    const w = await designed(h, expect, { design: { rating: true } });
    const home = await carrying(h, expect, await acmeHomeWith(h, expect, ['/']), w);
    await done(expect, rest(h, USER), DesignUpdate, { id: w.id, design: { rating: false } }, "switching ratings off on 'Support'");
    const { page, chat } = await chatOpen(h, home, w);
    await writeIn(chat, 'Can I return a lamp?');
    await answer(h, expect, w, 'Within 30 days, yes.');
    await until(() => partsOf(chat), (p) => p?.log.includes('Within 30 days') === true, "the widget shows the team's answer", 30_000);
    await endChat(h, expect, w);
    const ended = await until(() => partsOf(chat), (p) => p?.log.includes(ENDED_WORDS) === true, 'the widget says the chat has ended', 30_000);
    expect.equal(ended?.rate, null, 'the widget shows no rating');
    const sent = await call(visitor(h), Rate, { widgetKey: w.widgetKey, visitorToken: await tokenOn(page, w), rating: 'up' });
    refused(expect, sent, 'invalid_input', 'a rating sent anyway is refused', 'rating');
  },

  'sites.chat-widget.rating.ac6': async ({ h, expect }) => {
    const w = await designed(h, expect, { design: { rating: true, closeMinutes: 1 } });
    const home = await carrying(h, expect, await acmeHomeWith(h, expect, ['/']), w);
    const { page, chat } = await chatOpen(h, home, w, await visitorPage(h, { clock: true }));
    await writeIn(chat, 'Is the showroom open today?');
    await answer(h, expect, w, 'Until six this evening.');
    const going = await until(() => partsOf(chat), (p) => p?.log.includes('Until six this evening.') === true, "the widget shows the team's answer", 30_000);
    expect.equal(going?.rate ?? null, null, 'while the chat goes on, the widget does not ask how it was');
    await page.clock.fastForward(Math.max(0, h.clock.now() - Date.now()) + 2 * 60_000);
    const closed = await until(() => partsOf(chat), (p) => p?.log.includes(CLOSED_WORDS) === true, 'after its quiet time the widget says the chat closed', 30_000);
    expect.ok(closed?.rate !== null && (closed?.rate?.words ?? '').includes('How was this chat?'), `and asks how it was (${JSON.stringify(closed?.rate)})`);
  },
  'sites.chat-widget.rating.ac7': async ({ h, expect }) => {
    const w = await designed(h, expect, { design: { rating: true } });
    const { page, preview } = await editorOf(h, w);
    try {
      await onChatWindow(page, preview);
      await new Promise((resolve) => setTimeout(resolve, 1_500));
      const going = await partsOf(preview);
      expect.ok(going !== null && going.log !== '', `the preview draws a chat going on (${JSON.stringify(going?.log)})`);
      expect.equal(going?.rate ?? null, null, 'and does not ask how it was');
      await page.getByTestId('widget-tab-messaging').click();
      const ended = await until(() => partsOf(preview), (p) => p?.log.includes(ENDED_WORDS) === true, 'the preview draws the chat ended on the Messaging tab', 30_000);
      expect.ok(ended?.rate !== null && (ended?.rate?.words ?? '').includes('How was this chat?'), `and there it asks how the chat was (${JSON.stringify(ended?.rate)})`);
    } finally {
      await page.close();
    }
  },
  'sites.chat-widget.rating.ac8': async ({ h, expect }) => {
    const w = await designed(h, expect, { design: { rating: true } });
    const home = await carrying(h, expect, await acmeHomeWith(h, expect, ['/']), w);
    const { chat } = await chatOpen(h, home, w);
    await writeIn(chat, 'Do you sell garden benches?');
    await conversationOf(h, expect, w);
    await endChat(h, expect, w);
    const ended = await until(() => partsOf(chat), (p) => p?.log.includes(ENDED_WORDS) === true, 'the widget says the unanswered chat has ended', 30_000);
    expect.equal(ended?.rate ?? null, null, 'a chat nobody answered is not asked about');
    const quiet = await designed(h, expect, { design: { rating: true, closeMinutes: 1 } });
    const other = await carrying(h, expect, await acmeHomeWith(h, expect, ['/']), quiet);
    const silent = await chatOpen(h, other, quiet, await visitorPage(h, { clock: true }));
    await silent.page.clock.fastForward(Math.max(0, h.clock.now() - Date.now()) + 2 * 60_000);
    await new Promise((resolve) => setTimeout(resolve, 2_000));
    const left = await partsOf(silent.chat);
    expect.ok(left !== null && !left.log.includes(CLOSED_WORDS) && left.rate === null, `a visitor who never wrote is not asked either (${JSON.stringify({ log: left?.log, rate: left?.rate })})`);
  },
  'sites.chat-widget.rating.ac9': async ({ h, expect }) => {
    const w = await designed(h, expect, { design: { rating: true } });
    const home = await carrying(h, expect, await acmeHomeWith(h, expect, ['/']), w);
    const { page, chat } = await chatOpen(h, home, w);
    await writeIn(chat, 'Can you deliver to Boulder?');
    await answer(h, expect, w, 'Yes, on Thursdays.');
    await until(() => partsOf(chat), (p) => p?.log.includes('Yes, on Thursdays.') === true, "the widget shows the team's answer", 30_000);
    const token = await tokenOn(page, w);
    await done(expect, visitor(h), Rate, { widgetKey: w.widgetKey, visitorToken: token, rating: 'up' }, 'a rating sent to the server while the chat goes on');
    expect.equal((await done(expect, visitor(h), ReadFiles, { widgetKey: w.widgetKey, visitorToken: token }, 'reading the chat')).rated, 'up', 'the rating is taken while the chat goes on');
    await new Promise((resolve) => setTimeout(resolve, 2_000));
    expect.equal((await partsOf(chat))?.rate ?? null, null, 'though the widget does not ask for one');
    await endChat(h, expect, w);
    const ended = await until(() => partsOf(chat), (p) => p?.log.includes(ENDED_WORDS) === true && p.rate !== null, 'once the chat has ended the widget asks how it was', 30_000);
    expect.equal(ended?.rate?.pressed, ['Good'], 'showing the rating already given');
  },
  'sites.chat-widget.rating.ac10': async ({ h, expect }) => {
    const w = await designed(h, expect, { design: { rating: true } });
    const home = await carrying(h, expect, await acmeHomeWith(h, expect, ['/']), w);
    const { chat } = await chatOpen(h, home, w);
    await writeIn(chat, 'Do you repair rattan chairs?');
    const convo = await answer(h, expect, w, 'We do, bring it in any day.');
    await endChat(h, expect, w);
    await until(() => partsOf(chat), (p) => p?.log.includes(ENDED_WORDS) === true && p.rate !== null, 'given the chat ended and the widget asking how it was', 30_000);
    await writeIn(chat, 'One more thing: do you collect?');
    const again = await until(() => partsOf(chat), (p) => p !== null && !p.log.includes(ENDED_WORDS) && p.rate === null, 'the widget no longer says the chat ended or asks how it was', 30_000);
    expect.ok(again?.log.includes('One more thing: do you collect?') === true, 'and shows what they wrote');
    const status = await poll(async () => {
      const now = (await conversationsOf(h, expect, w)).find((c) => c.id === convo.id);
      return now?.status === 'open' ? now.status : null;
    }, 'the conversation being open again', 30_000);
    expect.equal(status, 'open', 'the chat is open again for the team');
  },

  'sites.chat-widget.consent.ac1': async ({ h, expect }) => {
    const w = await designed(h, expect, { preChat: ['name', 'phone'], design: { consent: textsBox() } });
    const home = await carrying(h, expect, await acmeHomeWith(h, expect, ['/']), w);
    const phone = phoneOfStep();
    const { chat } = await chatOpen(h, home, w);
    await chat.locator('form.details textarea[name="message"]').fill('Do you repair rattan chairs?');
    await chat.locator('form.details input[name="name"]').fill('Cy Visitor');
    await chat.locator('form.details input[name="phone"]').fill(phone.typed);
    await chat.locator('form.details label.tick input[type="checkbox"]').check();
    await chat.locator('form.details button[type="submit"]').click();
    await until(() => partsOf(chat), (p) => p?.form === false, 'the chat starts');
    const entries = await poll(async () => {
      const found = await ledgerOf(h, expect, phone.kept);
      return found.length ? found : null;
    }, 'the consent ledger holding the tick', 20_000).catch(() => []);
    const entry = entries.find((e) => e.kind === 'consent');
    expect.equal(
      { channel: entry?.channel, purpose: entry?.purpose, destination: entry?.destination, wording: entry?.wording, source: entry?.source, page: entry?.evidence.pageUrl },
      { channel: 'sms', purpose: 'marketing', destination: { phone: phone.kept }, wording: TEXTS_WORDING, source: 'web-form', page: addressOf(home) },
      'the consent ledger holds consent for that phone for marketing texts, with the box\'s exact words and the page, as a web form',
    );
  },
  'sites.chat-widget.consent.ac2': async ({ h, expect }) => {
    const theirs = 'I agree to nothing at all.';
    const w = await designed(h, expect, { preChat: ['name', 'phone'], design: { consent: textsBox() } });
    const home = await carrying(h, expect, await acmeHomeWith(h, expect, ['/']), w);
    const onPage = phoneOfStep();
    const { chat } = await chatOpen(h, home, w);
    await chat.locator('form.details label.tick span').evaluate((node, words) => {
      (node as unknown as { textContent: string }).textContent = words;
    }, theirs);
    await chat.locator('form.details textarea[name="message"]').fill('Do you repair rattan chairs?');
    await chat.locator('form.details input[name="name"]').fill('Cy Visitor');
    await chat.locator('form.details input[name="phone"]').fill(onPage.typed);
    await chat.locator('form.details label.tick input[type="checkbox"]').check();
    await chat.locator('form.details button[type="submit"]').click();
    await until(() => partsOf(chat), (p) => p?.form === false, 'the chat starts');
    const byHand = { typed: '+1 (415) 555-0199', kept: '+14155550199' };
    const d = visitor(h);
    const opened = await done(expect, d, CH.VisitorOpen, { widgetKey: w.widgetKey, pageUrl: addressOf(home) }, "opening 'Support'");
    await d.call(DetailsConsent.name, { widgetKey: w.widgetKey, visitorToken: opened.visitorToken, name: 'Di Visitor', phone: byHand.typed, consent: true, pageUrl: addressOf(home), wording: theirs });
    const kept = [...(await ledgerOf(h, expect, onPage.kept)), ...(await ledgerOf(h, expect, byHand.kept))];
    expect.ok(kept.some((e) => e.destination !== null && 'phone' in e.destination && e.destination.phone === onPage.kept && e.wording === TEXTS_WORDING), 'the ledger keeps the widget\'s own words for the tick');
    expect.equal(kept.filter((e) => e.wording !== TEXTS_WORDING).map((e) => e.wording), [], 'never theirs');
  },
  'sites.chat-widget.consent.ac3': async ({ h, expect }) => {
    const since = h.clock.now();
    const w = await designed(h, expect, { preChat: ['name', 'phone'], design: { consent: textsBox(true) } });
    const phone = phoneOfStep();
    const d = visitor(h);
    const opened = await done(expect, d, CH.VisitorOpen, { widgetKey: w.widgetKey, pageUrl: 'https://www.acmehome.example/' }, "opening 'Support'");
    for (const consent of [undefined, false]) {
      const sent = await call(d, DetailsConsent, { widgetKey: w.widgetKey, visitorToken: opened.visitorToken, name: 'Cy Visitor', phone: phone.typed, ...(consent === undefined ? {} : { consent }) });
      mentions(expect, refused(expect, sent, 'invalid_input', `starting the chat with the box ${consent === undefined ? 'left' : 'unticked'}`, 'consent'), ['tick'], 'saying to tick the box');
    }
    expect.equal((await conversationsOf(h, expect, w)).length, 0, 'no chat is opened');
    const figures = await figuresOf(h, expect, w, since);
    expect.equal([figures['chats'], figures['withDetails']], [0, 0], 'none is counted');
    expect.equal(await ledgerOf(h, expect, phone.kept), [], 'and no consent is recorded');
  },
  'sites.chat-widget.consent.ac4': async ({ h, expect }) => {
    const w = await designed(h, expect, { preChat: ['name'] });
    const sent = await call(rest(h, USER), DesignUpdate, { id: w.id, design: { consent: textsBox() } });
    mentions(expect, refused(expect, sent, 'invalid_input', 'adding a consent box for texts'), ['phone number'], 'the form must ask for a phone number');
    expect.equal((await widgetNow(h, expect, w.id)).design.consent, null, 'the widget has no consent box');
  },

  'sites.chat-widget.design.ac9': async ({ h, expect }) => {
    const w = await designed(h, expect, { name: 'Bayside Dental website chat' });
    const body = 'Hi, do you have any openings for a cleaning next week?';
    const { page, frame, preview } = await editorOf(h, w);
    try {
      await onChatWindow(page, preview);
      const before = (await lookOf(preview))?.log ?? '';
      expect.ok(before !== '' && !before.includes(body), `the preview shows its sample conversation: ${JSON.stringify(before)}`);
      const typed = await preview.getByRole('textbox').last().fill(body, { timeout: 5_000 }).then(() => true, () => false);
      if (typed) await preview.locator('button.send').click({ timeout: 5_000 }).catch(() => undefined);
      const took = typed && (await until(() => lookOf(preview), (l) => l?.log.includes(body) === true, 'the preview takes the message', 5_000).then(() => true, () => false));
      const marked = (await seen(page.getByTestId('chat-preview-sample'))) || (await seen(frame.getByTestId('chat-preview-sample')));
      if (!took) {
        expect.ok(marked, `a preview that takes no message is marked as a sample; the page says: ${await words(page)}`);
        return;
      }
      await h.engine?.settle();
      const arrived = await until(() => reachedOf(h, expect, w), (list) => list.some((c) => c.lastMessage?.body.includes(body) === true), 'the message reaches Conversations', 15_000).then(() => true, () => false);
      expect.ok(
        arrived,
        `the preview took ${JSON.stringify(body)} into its chat (it now reads ${JSON.stringify((await lookOf(preview))?.log ?? '')}; marked as a sample: ${marked}) and it reached no conversation of the chat widget, which has ${(await reachedOf(h, expect, w)).length}`,
      );
    } finally {
      await page.context().close();
    }
  },
  'sites.chat-widget.design.ac10': async ({ h, expect }) => {
    const made = await designed(h, expect, { name: 'Bayside Dental front desk chat' });
    const w = await done(expect, rest(h, USER), DesignUpdate, { id: made.id, color: '#0e9384' }, `saving '${made.name}'`);
    const body = 'Hello, can I book a check-up for Thursday morning?';
    const { page } = await editorOf(h, w);
    try {
      await page.getByTestId('widget-save').waitFor({ timeout: 20_000 });
      const control = page.getByTestId('chat-test-page').or(page.getByRole('button', { name: /test page/i })).or(page.getByRole('link', { name: /test page/i })).first();
      const offered = await control.waitFor({ state: 'visible', timeout: 15_000 }).then(() => true, () => false);
      expect.ok(offered, `the editor of a saved chat widget offers 'Open test page'; the page says: ${await words(page)}`);
      await until(() => control.isEnabled(), (on) => on, "'Open test page' can be pressed for a saved chat widget", 10_000);
      const [tab] = await Promise.all([page.context().waitForEvent('page', { timeout: 30_000 }), control.click()]);
      await tab.waitForLoadState();
      const chat = drawnOn(tab, w);
      await drawn(tab, w, `the test page (${tab.url()}) draws the chat widget`, 30_000);
      if ((await lookOf(chat))?.open !== true) await chat.locator('.launcher').click();
      await until(() => lookOf(chat), (l) => l?.open === true, 'the chat opens on the test page');
      await writeIn(chat, body);
      await h.engine?.settle();
      const list = await until(() => reachedOf(h, expect, w), (all) => all.some((c) => c.lastMessage?.body.includes(body) === true), "the visitor's message reaches Conversations", 30_000).catch(() => reachedOf(h, expect, w));
      const convo = list.find((c) => c.lastMessage?.body.includes(body) === true);
      expect.ok(convo !== undefined, `the message written on the test page reaches Conversations in Acme; the chat widget has ${list.length} conversations`);
      expect.equal({ channel: convo?.channel, direction: convo?.lastMessage?.direction }, { channel: 'live-chat', direction: 'inbound' }, "as a live chat conversation, the message the visitor's");
    } finally {
      await page.context().close();
    }
  },
  'sites.chat-widget.design.ac11': async ({ h, expect }) => {
    const w = await designed(h, expect, { name: 'Bayside Dental new patients chat', preChat: ['name', 'phone'] });
    const design = w.design as { contactForm?: unknown; formIntro?: unknown };
    const message = typeof design.formIntro === 'string' ? design.formIntro : '';
    expect.ok(design.contactForm === true && message !== '', `the chat widget asks for contact details, with a contact form message: ${JSON.stringify({ contactForm: design.contactForm, formIntro: design.formIntro })}`);
    const BUTTON = 'Request a call back';
    const { page, preview } = await editorOf(h, w);
    try {
      await onChatWindow(page, preview);
      const ticked = async (field: string) => (await page.getByTestId(`widget-ask-${field}`).getAttribute('data-state')) === 'checked';
      expect.equal({ name: await ticked('name'), email: await ticked('email'), phone: await ticked('phone') }, { name: true, email: false, phone: true }, 'the contact form fields start as Name and Phone');
      await page.getByTestId('widget-ask-phone').click();
      await page.getByTestId('widget-ask-email').click();
      await page.getByTestId('widget-startLabel').fill(BUTTON);
      expect.equal(
        { name: await ticked('name'), email: await ticked('email'), phone: await ticked('phone'), button: await page.getByTestId('widget-startLabel').inputValue() },
        { name: true, email: true, phone: false, button: BUTTON },
        'the editor holds Name and Email and the new button text',
      );
      const form = async () => ({
        name: await seen(preview.getByRole('textbox', { name: /^Name/ })),
        email: await seen(preview.getByRole('textbox', { name: /^Email/ })),
        phone: await seen(preview.getByRole('textbox', { name: /^Phone/ })),
        button: await seen(preview.getByRole('button', { name: BUTTON })),
        message: await seen(preview.getByText(message)),
      });
      const wanted = { name: true, email: true, phone: false, button: true, message: true };
      const shows = await until(form, (f) => JSON.stringify(f) === JSON.stringify(wanted), 'the preview draws the contact form', 20_000).catch(() => form());
      expect.equal(shows, wanted, `the preview draws the contact form step: its message, Name and Email and no Phone, and the button '${BUTTON}'; the preview reads ${JSON.stringify((await lookOf(preview))?.log ?? '')}`);
      const unsaved = await widgetNow(h, expect, w.id);
      expect.equal(unsaved.preChat, ['name', 'phone'], 'nothing is saved while the preview shows the changes');
    } finally {
      await page.context().close();
    }
  },

  'sites.chat-widget.rating.ac5': async ({ h, expect }) => {
    const w = await designed(h, expect, { design: { rating: true } });
    const home = await carrying(h, expect, await acmeHomeWith(h, expect, ['/']), w);
    const { chat } = await chatOpen(h, home, w);
    await writeIn(chat, 'Do you fit kitchen taps?');
    await answer(h, expect, w, 'We do, any weekday.');
    await until(() => partsOf(chat), (p) => p?.log.includes('We do, any weekday.') === true, "the widget shows the team's answer", 30_000);
    await new Promise((resolve) => setTimeout(resolve, 2_000));
    const going = await partsOf(chat);
    expect.equal(going?.rate ?? null, null, `while the chat goes on, the widget does not ask how it was (its log reads ${JSON.stringify(going?.log)})`);
    await endChat(h, expect, w);
    const ended = await until(() => partsOf(chat), (p) => p?.log.includes(ENDED_WORDS) === true && p.rate !== null, 'once the team ended the chat, the widget says so and asks how it was', 30_000);
    expect.ok((ended?.rate?.words ?? '').includes('How was this chat?'), `with the words 'How was this chat?' (${JSON.stringify(ended?.rate)})`);
  },
} satisfies Bindings;
