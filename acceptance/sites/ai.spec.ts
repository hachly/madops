// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { BindingFile, Bindings } from '../../tests/src/acceptance/types.ts';
import { AI, aiReservationIds, aiUsage, charged, features, mark, newSince, script, sent, settleUsage } from '../_support/ai-gateway.ts';
import { K, calendar } from '../_support/calendars.ts';
import { funded } from '../_support/email.ts';
import { channelAccount } from '../_support/messaging.ts';
import { getContact, ident } from '../_support/steps.ts';
import { reservation } from '../_support/wallet-tools.ts';
import { withEmptyWallet } from '../_support/wallet.ts';
import * as M from '../contracts/media.ts';
import type { Out } from '../contracts/shared.ts';
import {
  NEW_YORK, PL, S, USER, addressOf, approvalOf, asKim, assistant, brandPrimary, call, contactOf, done, editorDriver, files, forbiddenEach, getProject, heading, listed, mentions, open, openEditor, pageFile, pageOf, poll, preview, publish, refused, rest, savePage, section, shaped, submit, text, view, visitorFrom, web, without,
  type Component, type Project,
} from './helpers.ts';

const BASE = ['sites.projects.get', 'sites.projects.list', 'wallet.usage.list', 'wallet.topups.create'];

export const uses: BindingFile['uses'] = {
  'sites.ai.generate.ac1': [...BASE, 'sites.previews.create'],
  'sites.ai.generate.ac2': BASE,
  'sites.ai.generate.ac3': BASE,
  'sites.ai.generate.ac4': [...BASE, 'grants.create'],
  'sites.ai.generate.ac5': [...BASE, 'wallet.reservations.get'],
  'sites.ai.generate.ac6': [...BASE, 'calendars.create', 'calendars.list', 'sites.files.read', 'sites.previews.create'],
  'sites.ai.generate.ac7': [...BASE, 'sites.files.read', 'sites.forms.get', 'sites.projects.publish', 'sites.visits.record', 'sites.forms.submit', 'sites.submissions.get', 'contacts.get'],
  'sites.ai.generate.ac8': [...BASE, 'sites.files.read', 'sites.forms.get', 'media.files.list'],
  'sites.ai.generate.ac9': [...BASE, 'sites.files.read', 'notifications.list'],
  'sites.ai.generate.ac10': [...BASE, 'sites.files.read', 'notifications.list', 'ai.usage.list', 'wallet.reservations.get'],
  'sites.ai.generate.ac11': [...BASE, 'sites.files.read', 'ai.usage.list'],
  'sites.ai.generate.ac12': BASE,
  'sites.ai.generate.ac13': [...BASE, 'sites.files.read', 'ai.usage.list', 'wallet.reservations.get'],
  'sites.ai.generate.ac14': [...BASE, 'sites.files.read', 'media.files.list'],
  'sites.ai.generate.ac20': [...BASE, 'ai.usage.list', 'wallet.reservations.get'],
  'sites.ai.generate.ac21': [...BASE, 'ai.usage.list', 'ai.settings.get', 'ai.settings.update'],
  'sites.ai.generate.ac22': BASE,
  'sites.ai.generate.ac23': [...BASE, 'wallet.reservations.get'],
  'sites.ai.generate.ac24': [...BASE, 'sites.files.read', 'wallet.reservations.get'],
  'sites.ai.generate.ac25': [...BASE, 'sites.files.read', 'sites.pages.update'],
  'sites.ai.generate.ac26': [...BASE, 'sites.editor.open', 'sites.editor.generation', 'sites.editor.close'],
  'sites.ai.generate.ac15': [...BASE, 'calendars.create', 'calendars.list', 'sites.files.read'],
  'sites.ai.generate.ac16': [...BASE, 'calendars.create', 'calendars.list', 'sites.files.read', 'sites.forms.get'],
  'sites.ai.generate.ac17': [...BASE, 'sites.files.read', 'sites.forms.get'],
  'sites.ai.generate.ac18': [...BASE, 'sites.files.read', 'sites.forms.get', 'sites.projects.publish'],
  'sites.ai.generate.ac19': [...BASE, 'calendars.create', 'calendars.reminders.set', 'channel-accounts.list', 'sites.files.read'],
};

type Kind = 'opt-in' | 'sales' | 'webinar' | 'booking' | 'thank-you' | 'home' | 'services' | 'about' | 'contact' | 'landing';
type Planned = { path: string; title: string; kind: Kind };
type Section = { block: string } & Record<string, unknown>;

const json = (value: unknown) => ({ text: JSON.stringify(value) });
const outlineOf = (business: string, pages: readonly Planned[]) => json({ business, pages });
const pageOfAnswer = (title: string, sections: readonly Section[]) => json({ title, description: `${title}, in a sentence for search engines.`, sections });

const plain = (headline: string): Section[] => [
  { block: 'hero', headline, subheadline: 'Fast, friendly plumbers in Lyon.', buttonText: 'Call a plumber', layout: 'centered' },
  { block: 'features', title: 'What we fix', items: [{ title: 'Leaks', text: 'Found and fixed the same day.' }, { title: 'Boilers', text: 'Serviced and repaired.' }, { title: 'Drains', text: 'Cleared without mess.' }] },
  { block: 'cta', title: 'Need a plumber today?', buttonText: 'Call a plumber' },
];

const PROMPT = 'A 5-page website for a plumbing business in Lyon';
const LYON: readonly Planned[] = [
  { path: '/', title: 'Lyon plumbing', kind: 'home' },
  { path: '/services', title: 'Services', kind: 'services' },
  { path: '/emergencies', title: 'Emergencies', kind: 'landing' },
  { path: '/about', title: 'About', kind: 'about' },
  { path: '/contact', title: 'Contact', kind: 'contact' },
];

type Answer = Parameters<typeof script>[1][number];

const inTurn = (drafts: readonly Answer[], reviews: readonly Answer[] = drafts): Answer[] => drafts.flatMap((d, i) => [d, reviews[i] ?? d]);

const FAILS: readonly Answer[] = [{ fail: true }, { fail: true }, { fail: true }, { fail: true }];

function generation(h: Parameters<typeof script>[0], refusedAt?: number): void {
  const pages = LYON.map((p) => pageOfAnswer(`Lyon plumbing ${p.path}`, plain(`Plumbing ${p.path}`)));
  const after = refusedAt === undefined ? inTurn(pages) : [...inTurn(pages.slice(0, refusedAt)), { tooLong: true as const }];
  script(h, [outlineOf('A plumbing business in Lyon', LYON), ...after]);
}

const websites = async (h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0]) => (await listed(h, expect, { type: 'website' })).length;

function everyNode(body: readonly Component[]): Component[] {
  const out: Component[] = [];
  const walk = (list: readonly Component[]) => {
    for (const one of list) {
      out.push(one);
      walk(one.children ?? []);
    }
  };
  walk(body);
  return out;
}

function buttonsOf(body: readonly Component[]): { type: string; href: unknown }[] {
  const out: { type: string; href: unknown }[] = [];
  for (const node of everyNode(body)) {
    const p = node.props ?? {};
    for (const [text, href] of [['buttonText', 'buttonHref'], ['secondaryText', 'secondaryHref']] as const) if (p[text] !== undefined || p[href] !== undefined) out.push({ type: node.type, href: p[href] });
    for (const plan of Array.isArray(p['plans']) ? (p['plans'] as Record<string, unknown>[]) : []) if (plan['buttonText'] !== undefined || plan['buttonHref'] !== undefined) out.push({ type: `${node.type} plan`, href: plan['buttonHref'] });
    if (node.type === 'button') out.push({ type: 'button', href: p['href'] });
  }
  return out;
}

async function bodies(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], p: Project): Promise<Map<string, Component[]>> {
  const read = await files(h, expect, p);
  return new Map(p.pages.map((page) => [page.path, pageFile(read, page.id).json.body]));
}

const heroOf = (body: readonly Component[]) => body.find((n) => n.type === 'hero');

async function generated(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], input: { type: 'website' | 'funnel'; prompt: string; pages?: number }, what: string): Promise<Project> {
  const made = await done(expect, rest(h, USER), S.ProjectGenerate, { ...input, confirm: true }, what);
  if (!made.project) throw new Error(`${what}: no draft appeared`);
  return made.project;
}

type Generation = Out<typeof S.GenerationGet>;

const REQUEST_MS = 40_000;

function gate(): { wait: Promise<void>; open: () => void } {
  let open = () => {};
  const wait = new Promise<void>((resolve) => {
    open = resolve;
  });
  return { wait, open };
}

const textCalls = (h: Parameters<typeof script>[0], since: number) => sent(h, since).filter((c) => c.kind === 'text');
const answeredText = (h: Parameters<typeof script>[0], since: number) => textCalls(h, since).filter((c) => c.result === 'answered');
const draftsAsked = (h: Parameters<typeof script>[0], since: number) => answeredText(h, since).flatMap((c) => /Write the [a-z-]+ page "([^"]+)"/.exec(c.prompt)?.slice(1, 2) ?? []);
const reviewsAsked = (h: Parameters<typeof script>[0], since: number) => answeredText(h, since).filter((c) => c.prompt.includes('Here is a drafted '));

async function outlasting(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], input: { type: 'website' | 'funnel'; prompt: string; pages: number }, held: { open: () => void }, at: number, what: string): Promise<Out<typeof S.ProjectGenerate>> {
  const since = mark(h);
  let settled = false;
  const pending = call(rest(h, USER), S.ProjectGenerate, { ...input, confirm: true }).finally(() => {
    settled = true;
  });
  try {
    await poll(async () => (settled || textCalls(h, since).length >= at ? true : null), `${what}: the model being asked for its answer ${at}`, 60_000);
    await h.clock.advance(REQUEST_MS + 1_000);
  } finally {
    held.open();
  }
  return shaped(expect, S.ProjectGenerate, await pending, what);
}

function ended(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], id: string, what: string): Promise<Generation> {
  return poll(async () => {
    const g = await done(expect, rest(h, USER), S.GenerationGet, { id }, `${what}: reading the draft being written`);
    return g.status === 'running' ? null : g;
  }, `${what}: the draft being written in the background to end`, 90_000);
}

async function endedOverTries(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], id: string, what: string, seen: Generation[] = []): Promise<Generation> {
  for (let minute = 0; minute < 12; minute++) {
    const g = await done(expect, rest(h, USER), S.GenerationGet, { id }, `${what}: reading the draft being written`);
    seen.push(g);
    if (g.status !== 'running') return g;
    await h.clock.advance(60_000);
  }
  throw new Error(`${what}: the draft was still being written after 12 minutes of tries`);
}

const draftRequests = (h: Parameters<typeof script>[0], since: number, title: string) => new Set(textCalls(h, since).filter((c) => c.prompt.includes(`page "${title}"`) && /Write the [a-z-]+ page/.test(c.prompt)).map((c) => c.requestId)).size;

function notifiedOf(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], words: readonly string[], what: string) {
  return poll(async () => {
    const list = await done(expect, rest(h, USER), PL.NotificationList, {}, `${what}: reading Sam's Notifications`);
    return list.notifications.find((n) => words.every((w) => n.title.toLowerCase().includes(w.toLowerCase()))) ?? null;
  }, `${what}: a Notification saying ${JSON.stringify(words)}`, 60_000);
}

async function turnCalls(h: Parameters<typeof rest>[0], id: string): Promise<{ attempt: string; open: boolean; waived: boolean; cost: number }[]> {
  const { rows } = await h.pools.migrator.query<{ turn_id: string; turn_open: boolean; waived: boolean; cost: string | null }>(
    "SELECT turn_id, turn_open, waived, cost_micros::text AS cost FROM ai_calls WHERE turn_id LIKE 'sites.generation:' || $1 || ':%' ORDER BY at",
    [id],
  );
  return rows.map((r) => ({ attempt: r.turn_id.split(':').at(-1) ?? '', open: r.turn_open, waived: r.waived, cost: Number(r.cost ?? 0) }));
}

async function textCharges(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], before: Awaited<ReturnType<typeof aiUsage>>): Promise<{ item: string; micros: number }[]> {
  return charged(newSince(await aiUsage(h, expect), before))
    .filter((u) => u.item !== IMAGE)
    .map((u) => ({ item: u.item, micros: u.charge?.amountMicros ?? 0 }));
}

async function aiCost(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0]): Promise<number> {
  let total = 0;
  let cursor: string | undefined;
  for (;;) {
    const page: Out<typeof AI.UsageList> = await done(expect, rest(h, USER), AI.UsageList, { limit: 200, ...(cursor ? { cursor } : {}) }, 'Sam reading AI usage');
    total += page.lines.reduce((sum, line) => sum + (line.cost?.amountMicros ?? 0), 0);
    if (!page.cursor) return total;
    cursor = page.cursor;
  }
}

async function stillHeld(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], holds: readonly string[]): Promise<string[]> {
  const fresh = (await aiReservationIds(h)).filter((id) => !holds.includes(id));
  const states = await Promise.all(fresh.map(async (id) => ({ id, state: (await reservation(h, expect, id)).state })));
  return states.filter((r) => r.state === 'held').map((r) => r.id);
}

async function openTransactions(h: Parameters<typeof rest>[0]): Promise<number> {
  const { rows } = await h.pools.admin.query<{ n: number }>(
    "SELECT count(*) FILTER (WHERE state LIKE 'idle in transaction%')::int AS n FROM pg_stat_activity WHERE datname = current_database() AND pid <> pg_backend_pid() AND backend_type = 'client backend'",
  );
  return rows[0]?.n ?? -1;
}

async function heldOpen(h: Parameters<typeof rest>[0]): Promise<number> {
  let fewest = await openTransactions(h);
  for (let look = 1; look < 8 && fewest > 0; look++) {
    await new Promise((resolve) => setTimeout(resolve, 25));
    fewest = Math.min(fewest, await openTransactions(h));
  }
  return fewest;
}

async function orDiscard<T>(h: Parameters<typeof rest>[0], id: string, fn: () => Promise<T>): Promise<T> {
  try {
    return await fn();
  } catch (error) {
    await call(rest(h, USER), S.GenerationDiscard, { id }).catch(() => undefined);
    throw error;
  }
}

const TURN_RESTS_MS = 61 * 60_000;

const FOUR: readonly Planned[] = [
  { path: '/', title: 'Home', kind: 'home' },
  { path: '/services', title: 'Services', kind: 'services' },
  { path: '/about', title: 'About us', kind: 'about' },
  { path: '/contact', title: 'Contact', kind: 'contact' },
];
const firstDraft = (p: Planned) => pageOfAnswer(p.title, plain(`First draft of ${p.title}`));
const review = (p: Planned) => pageOfAnswer(p.title, plain(`${p.title}, as reviewed`));
const pageAt = (n: number): Planned => FOUR[n] ?? { path: '/', title: 'Home', kind: 'home' };

async function stoppedAfterTwo(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0], business: string) {
  await funded(h, expect);
  await settleUsage();
  const before = await aiUsage(h, expect);
  const since = mark(h);
  const held = gate();
  script(h, [outlineOf(business, FOUR), { ...firstDraft(pageAt(0)), wait: held.wait }, review(pageAt(0)), firstDraft(pageAt(1)), review(pageAt(1)), ...FAILS]);
  const asked = await outlasting(h, expect, { type: 'website', prompt: `A 4-page website for ${business}, a family plumber in Lyon`, pages: 4 }, held, 2, 'Sam drafting a 4-page website the model answers slowly');
  if (asked.generation?.status !== 'running') throw new Error(`the draft did not go on in the background: ${JSON.stringify(asked)}`);
  const id = asked.generation.id;
  const stopped = await orDiscard(h, id, () => endedOverTries(h, expect, id, 'the model failing on the third page each time it is tried'));
  return { asked, stopped, before, since };
}

function pageIs(body: readonly Component[], title: string): 'reviewed' | 'drafted' | 'placeholder' | 'other' {
  const words = JSON.stringify(body);
  if (words.includes(`${title}, as reviewed`)) return 'reviewed';
  if (words.includes(`First draft of ${title}`)) return 'drafted';
  if (/being written/i.test(words)) return 'placeholder';
  return 'other';
}

async function library(h: Parameters<typeof rest>[0], expect: Parameters<typeof done>[0]): Promise<Out<typeof M.MediaList>['files']> {
  const out: Out<typeof M.MediaList>['files'] = [];
  let cursor: string | undefined;
  for (;;) {
    const page: Out<typeof M.MediaList> = await done(expect, rest(h, USER), M.MediaList, { limit: 200, ...(cursor ? { cursor } : {}) }, 'opening the media library');
    out.push(...page.files);
    if (!page.cursor) return out;
    cursor = page.cursor;
  }
}

const IMAGE = 'ai.image';

const picturedSections = (title: string): Section[] => [
  { block: 'hero', headline: `${title}: plumbing done right in Lyon`, subheadline: 'A family plumber since 1998.', buttonText: 'Ask for a quote', layout: 'split', imagePrompt: `A plumber fixing a kitchen sink, for the ${title} page.`, imageAlt: `A plumber fixing a kitchen sink (${title})` },
  { block: 'features', title: 'What we do', items: [{ title: 'Repairs', text: 'Leaks, taps and toilets.' }, { title: 'Boilers', text: 'Servicing and repair.' }, { title: 'Bathrooms', text: 'Fitted from start to finish.' }] },
  { block: 'feature-row', title: 'Why Lyon families call us', text: 'We turn up when we say.', bullets: ['Fixed prices', 'Clean work'], imagePrompt: `A plumber talking with a family at their door, for the ${title} page.`, imageAlt: `A plumber greeting a family at their front door (${title})`, buttonText: 'Talk to us' },
  { block: 'cta', title: 'Need a plumber?', buttonText: 'Ask for a quote' },
];

function bookingFunnel(h: Parameters<typeof script>[0], business: string, steps: readonly Planned[]): void {
  const booking: Section[] = [
    { block: 'hero', headline: `Book a visit at ${business}`, subheadline: 'Thirty minutes, at a time that suits you.', layout: 'split' },
    { block: 'steps', title: 'What to expect', items: [{ title: 'Pick a time', text: 'Choose a slot that suits you.' }, { title: 'Meet us', text: 'A friendly first visit.' }], buttonText: 'Book my visit' },
    { block: 'cta', title: 'Ready to come in?', buttonText: 'Book my visit' },
  ];
  const thanks: Section[] = [
    { block: 'hero', headline: 'You are booked', subheadline: 'See you at your visit.', layout: 'centered' },
    { block: 'steps', title: 'Before your visit', items: [{ title: 'Note the time', text: 'Put it in your diary.' }, { title: 'Arrive early', text: 'Five minutes is plenty.' }] },
  ];
  const answers = [pageOfAnswer(steps[0]?.title ?? 'Book', booking), pageOfAnswer(steps[1]?.title ?? 'Booked', thanks)];
  script(h, [outlineOf(business, steps), ...inTurn(answers)]);
}

const bookingPath = (link: string): string => (/^https?:\/\//.test(link) ? new URL(link).pathname : link);

async function cssOf(h: Parameters<typeof open>[0], url: string, html: string): Promise<string> {
  const own = [...html.matchAll(/<style[^>]*>([\s\S]*?)<\/style>/g)].map((m) => m[1] ?? '');
  const linked = await Promise.all(
    [...html.matchAll(/<link[^>]*rel="stylesheet"[^>]*>/g)].flatMap((m) => {
      const href = /href="([^"]+)"/.exec(m[0])?.[1];
      return href === undefined ? [] : [open(h, new URL(href.replaceAll('&amp;', '&'), url).href).then((r) => r.body)];
    }),
  );
  return [...own, ...linked].join('\n');
}

export default {
  'sites.ai.generate.ac1': async ({ h, expect }) => {
    await funded(h, expect);
    const panel = h.inAppAssistant(USER, { subAccount: 'Acme' }).driver('internal');
    const quote = await done(expect, panel, S.ProjectGenerate, { type: 'website', prompt: PROMPT, pages: 5 }, 'the assistant asking the cost first');
    expect.equal(quote.project, null, 'nothing is made before the cost is shown');
    const before = await aiUsage(h, expect);
    generation(h);
    const made = await done(expect, panel, S.ProjectGenerate, { type: 'website', prompt: PROMPT, pages: 5, confirm: true }, 'the assistant generating it');
    if (!made.project) throw new Error('no draft appeared');
    expect.equal([made.project.status, made.project.pages.length, made.project.live], ['draft', 5, null], 'a draft website with 5 pages appears, and nothing is published');
    expect.ok((await open(h, (await preview(h, expect, made.project)).url)).body.toLowerCase().includes(await brandPrimary(h, expect)), "in the Brand's styles");
    await settleUsage();
    const spent = charged(newSince(await aiUsage(h, expect), before)).reduce((sum, u) => sum + (u.charge?.amountMicros ?? 0), 0);
    expect.ok(spent > 0 && spent <= quote.cost.amountMicros, `the cost shown beforehand is charged to the Wallet (${spent} of ${quote.cost.amountMicros})`);
  },
  'sites.ai.generate.ac2': async ({ h, expect }) => {
    await funded(h, expect);
    const before = await aiUsage(h, expect);
    await asKim(h, without('create'), async (kim) => forbiddenEach(expect, await call(kim, S.ProjectGenerate, { type: 'website', prompt: PROMPT, confirm: true }), 'asking for a website from a prompt'));
    await settleUsage();
    expect.equal(newSince(await aiUsage(h, expect), before).length, 0, 'nothing is generated or charged');
  },
  'sites.ai.generate.ac3': async ({ h, expect }) => {
    const count = await websites(h, expect);
    await withEmptyWallet(h, async () => {
      const message = refused(expect, await call(rest(h, USER), S.ProjectGenerate, { type: 'website', prompt: PROMPT, pages: 5, confirm: true }), 'quota_exceeded', 'generating with an empty Wallet');
      mentions(expect, message, ['wallet'], 'the message says the Wallet is too low');
      expect.ok(/top up|fund/i.test(message), `with a way to fund it: ${message}`);
    });
    expect.equal(await websites(h, expect), count, 'nothing is generated');
  },
  'sites.ai.generate.ac4': async ({ h, expect }) => {
    await funded(h, expect);
    const { driver } = await assistant(h, expect, { spendingCap: { amountMicros: 1, currency: 'USD' } });
    const before = await aiUsage(h, expect);
    const count = await websites(h, expect);
    approvalOf(expect, await call(driver, S.ProjectGenerate, { type: 'website', prompt: PROMPT, pages: 5, confirm: true }), 'the assistant generating past its cap');
    await settleUsage();
    expect.equal(newSince(await aiUsage(h, expect), before).length, 0, 'nothing is charged until someone approves');
    expect.equal(await websites(h, expect), count, 'and nothing is generated');
  },
  'sites.ai.generate.ac5': async ({ h, expect }) => {
    await funded(h, expect);
    const holds = await aiReservationIds(h);
    const before = await aiUsage(h, expect);
    const count = await websites(h, expect);
    const drafts = (await done(expect, rest(h, USER), S.GenerationList, {}, 'the drafts being written before')).generations.map((g) => g.id);
    generation(h, 3);
    const message = refused(expect, await call(rest(h, USER), S.ProjectGenerate, { type: 'website', prompt: PROMPT, pages: 5, confirm: true }), 'invalid_input', 'a generation the model refuses after page 3, as more than it reads at once');
    mentions(expect, message, ['more than', 'less'], 'the message says why: more than the AI reads at once, so send less');
    expect.equal(await websites(h, expect), count, 'no partial draft is kept');
    expect.equal((await done(expect, rest(h, USER), S.GenerationList, {}, 'the drafts being written after')).generations.filter((g) => !drafts.includes(g.id)).map((g) => g.status), [], 'and no draft is left being written or stopped');
    const fresh = (await aiReservationIds(h)).filter((id) => !holds.includes(id));
    for (const id of fresh) expect.ok((await reservation(h, expect, id)).state !== 'held', 'the Reservation is released');
    await settleUsage();
    expect.equal(charged(newSince(await aiUsage(h, expect), before)).length, 0, 'nothing is charged');
  },

  'sites.ai.generate.ac6': async ({ h, expect }) => {
    await funded(h, expect);
    await calendar(h, expect, 'Free check-up');
    const calendars = (await done(expect, rest(h, USER), K.CalendarList, {}, 'listing the Calendars')).calendars;
    const steps: Planned[] = [
      { path: '/', title: 'Book your free check-up', kind: 'booking' },
      { path: '/thank-you', title: 'You are booked', kind: 'thank-you' },
    ];
    const booking: Section[] = [
      { block: 'hero', eyebrow: 'Free for new patients', headline: 'A free check-up at Riviere Dental', subheadline: 'A 30-minute check-up with a dentist in central Lyon.', layout: 'split' },
      { block: 'steps', title: 'What to expect', items: [{ title: 'Pick a time', text: 'Choose a slot that suits you.' }, { title: 'Meet your dentist', text: 'A gentle look at your teeth and gums.' }, { title: 'Get a plan', text: 'Clear advice, with no obligation.' }], buttonText: 'Book my check-up' },
      { block: 'features', title: 'Why patients choose us', items: [{ title: 'Gentle care', text: 'We go at your pace.' }, { title: 'Central Lyon', text: 'Two minutes from the metro.' }, { title: 'Evening slots', text: 'Open until 8pm on weekdays.' }] },
      { block: 'faq', title: 'Questions', items: [{ question: 'Is it really free?', answer: 'Yes, for new patients.' }, { question: 'How long does it take?', answer: 'About 30 minutes.' }] },
      { block: 'cta', title: 'Ready for your check-up?', buttonText: 'Book my check-up' },
    ];
    const thanks: Section[] = [
      { block: 'hero', headline: 'Your check-up is booked', subheadline: 'We have sent the details to your email.', layout: 'centered' },
      { block: 'steps', title: 'Before your visit', items: [{ title: 'Check your email', text: 'Your booking details are there.' }, { title: 'Bring your card', text: 'Your health card, if you have one.' }] },
      { block: 'cta', title: 'See you soon' },
    ];
    const answers = [pageOfAnswer('Book your free check-up', booking), pageOfAnswer('You are booked', thanks)];
    script(h, [outlineOf('Riviere Dental', steps), ...inTurn(answers)]);
    const funnel = await generated(h, expect, { type: 'funnel', prompt: 'A 2-step funnel booking a free check-up at Riviere Dental, a dental practice in Lyon', pages: 2 }, 'Sam asking for a 2-step booking funnel');
    expect.equal([funnel.type, funnel.status, funnel.live, funnel.pages.map((p) => p.path)], ['funnel', 'draft', null, ['/', '/thank-you']], 'a draft funnel of 2 steps appears, and nothing is published');

    const body = (await bodies(h, expect, funnel)).get('/') ?? [];
    const hero = heroOf(body);
    const framed = (hero?.children ?? []).find((n) => n.type === 'calendar');
    const link = typeof framed?.props?.['link'] === 'string' ? framed.props['link'] : '';
    const page = /^https?:\/\//.test(link) ? new URL(link).pathname : '';
    expect.ok(page !== '' && calendars.some((c) => c.link === page || c.link === link), `the first step's hero frames a Calendar's booking page (it holds ${JSON.stringify(hero?.children ?? null)}; Acme's Calendars ${JSON.stringify(calendars.map((c) => c.link))})`);
    const shown = (await open(h, (await preview(h, expect, funnel, { pageId: pageOf(funnel, '/').id })).url)).body;
    const heroAt = shown.search(/<section\b[^>]*\sid="book"/);
    const heroEnd = heroAt < 0 ? -1 : shown.indexOf('</section>', heroAt);
    const noteAt = shown.search(/<div\b[^>]*class="[^"]*\bps-preview-note\b[^"]*"[^>]*>The booking calendar shows here on the published page\.<\/div>/);
    expect.ok(heroAt >= 0 && noteAt > heroAt && noteAt < heroEnd, `the first step's preview shows the booking page's note in its hero, where the published page frames it (hero at ${heroAt}, note at ${noteAt}, hero ends at ${heroEnd})`);
    expect.ok(!/class="[^"]*\bps-calendar\b/.test(shown), 'and frames no booking page, which cannot run in the preview');
    const buttons = buttonsOf(body.filter((n) => n !== hero && n.type !== 'header'));
    expect.ok(buttons.length > 0, 'the sections after the hero have buttons');
    expect.equal(buttons.filter((b) => b.href !== '#book'), [], 'every button after the hero goes to the booking');
    expect.equal(hero?.props?.['id'], 'book', 'which is the hero framing the Calendar');

    const second = (await bodies(h, expect, funnel)).get('/thank-you') ?? [];
    expect.equal([pageOf(funnel, '/thank-you').name, heroOf(second)?.props?.['headline']], ['You are booked', 'Your check-up is booked'], 'the second step is the thank-you page');
    expect.equal([everyNode(second).filter((n) => n.type === 'form' || n.type === 'calendar').length, buttonsOf(second.filter((n) => n.type !== 'header'))], [0, []], 'which, as the last step, asks for nothing more');
  },

  'sites.ai.generate.ac7': async ({ h, expect }) => {
    await funded(h, expect);
    const steps: Planned[] = [
      { path: '/', title: 'Get the free guide', kind: 'opt-in' },
      { path: '/thank-you', title: 'Your guide is on its way', kind: 'thank-you' },
    ];
    const optIn = (headline: string, cta: string): Section[] => [
      { block: 'hero', headline, subheadline: 'Ten changes that cut a home energy bill, in a free 12-page guide.', layout: 'split' },
      { block: 'features', title: 'Inside the guide', items: [{ title: 'Heating', text: 'Settings that save without the cold.' }, { title: 'Insulation', text: 'Where heat escapes first.' }, { title: 'Tariffs', text: 'How to compare them.' }] },
      { block: 'cta', title: cta, buttonText: 'Send me the guide' },
    ];
    const thanks = (headline: string): Section[] => [
      { block: 'hero', headline, subheadline: 'Check your inbox in a minute.', layout: 'centered' },
      { block: 'steps', title: 'What next', items: [{ title: 'Open the email', text: 'The guide is attached.' }, { title: 'Start with heating', text: 'It saves the most.' }] },
      { block: 'cta', title: 'Enjoy the guide' },
    ];
    const DRAFT = 'First draft words';
    script(h, [
      outlineOf('Verdant Energy Advice', steps),
      ...inTurn(
        [pageOfAnswer('Get the free guide', optIn(`${DRAFT}: a guide`, `${DRAFT}: get it`)), pageOfAnswer('Your guide is on its way', thanks(`${DRAFT}: thanks`))],
        [pageOfAnswer('Get the free guide', optIn('Cut your energy bill this winter', 'Get your free guide now')), pageOfAnswer('Your guide is on its way', thanks('Your guide is on its way'))],
      ),
    ]);
    const built = await generated(h, expect, { type: 'funnel', prompt: 'A 2-step funnel giving away a free guide, "10 ways to cut your energy bill", from Verdant Energy Advice', pages: 2 }, 'Sam asking for a 2-step guide funnel');
    const drafted = await bodies(h, expect, built);
    const first = drafted.get('/') ?? [];
    const words = (path: string) => JSON.stringify(drafted.get(path) ?? []);
    expect.ok(words('/').includes('Cut your energy bill this winter') && words('/thank-you').includes('Your guide is on its way'), "each page kept is the AI's reviewed answer");
    expect.ok(!words('/').includes(DRAFT) && !words('/thank-you').includes(DRAFT), 'not its first draft');

    const held = (heroOf(first)?.children ?? []).find((n) => n.type === 'form');
    const formId = typeof held?.props?.['formId'] === 'string' ? held.props['formId'] : null;
    if (formId === null) throw new Error(`the first step's hero holds no form: ${JSON.stringify(heroOf(first) ?? null)}`);
    const form = await done(expect, rest(h, USER), S.FormGet, { id: formId }, 'reading the form in the hero');
    expect.equal(form.status, 'published', "the first step's hero holds a published form");
    const mapped = (to: readonly string[]) => form.fields.some((f) => typeof f.mapTo === 'string' && to.includes(f.mapTo));
    const onlyNameAndEmail = form.fields.every((f) => typeof f.mapTo === 'string' && ['contact.name', 'contact.firstName', 'contact.lastName', 'contact.email'].includes(f.mapTo));
    expect.ok(mapped(['contact.name', 'contact.firstName']) && mapped(['contact.email']) && onlyNameAndEmail, `asking name and email only, mapped to the Contact: ${JSON.stringify(form.fields.map((f) => [f.key, f.mapTo]))}`);

    const live = await publish(h, expect, built);
    const step = addressOf(live, '/');
    const d = visitorFrom(h, NEW_YORK).driver;
    const seen = expect.done<{ visitorToken: string | null }>(await view(d, step), 'the visitor opening the first step');
    const email = ident(h, 'guide.reader@example.com');
    const answers: Record<string, unknown> = {};
    for (const f of form.fields) {
      if (f.mapTo === 'contact.email') answers[f.key] = email;
      else if (f.mapTo === 'contact.phone') answers[f.key] = ident(h, '+12025550143');
      else if (f.mapTo === 'contact.name' || f.mapTo === 'contact.firstName') answers[f.key] = 'Grace Reader';
    }
    const sent = expect.done<{ status: string; submissionId: string | null; result: { url: string | null } | null }>(
      await submit(d, formId, answers, { pageUrl: step, ...(seen.visitorToken === null ? {} : { deviceToken: seen.visitorToken }) }),
      'the visitor sending the first step\'s form',
    );
    expect.equal(sent.status, 'saved', 'the form is taken');
    expect.equal(sent.result?.url ?? null, addressOf(live, '/thank-you'), 'the visitor is taken to the thank-you step');
    const contactId = await contactOf(h, expect, sent.submissionId);
    expect.ok(contactId !== null, 'the visitor becomes a Contact');
    if (contactId !== null) expect.equal((await getContact(expect, rest(h, USER), contactId)).email, email, 'with the email they typed');
  },

  'sites.ai.generate.ac8': async ({ h, expect }) => {
    await funded(h, expect);
    const business = 'Martin Plumbing';
    const pages: Planned[] = [
      { path: '/', title: 'Home', kind: 'home' },
      { path: '/services', title: 'Services', kind: 'services' },
      { path: '/about', title: 'About us', kind: 'about' },
      { path: '/contact', title: 'Contact', kind: 'contact' },
    ];
    const pictured = (title: string): Section[] => [
      { block: 'hero', headline: `${title}: plumbing done right in Lyon`, subheadline: 'A family plumber since 1998.', buttonText: 'Ask for a quote', layout: 'split', imagePrompt: `A plumber fixing a kitchen sink, for the ${title} page.`, imageAlt: `A plumber fixing a kitchen sink (${title})` },
      { block: 'features', title: 'What we do', items: [{ title: 'Repairs', text: 'Leaks, taps and toilets.' }, { title: 'Boilers', text: 'Servicing and repair.' }, { title: 'Bathrooms', text: 'Fitted from start to finish.' }] },
      { block: 'feature-row', title: 'Why Lyon families call us', text: 'We turn up when we say.', bullets: ['Fixed prices', 'Clean work'], imagePrompt: `A plumber talking with a family at their door, for the ${title} page.`, imageAlt: `A plumber greeting a family at their front door (${title})`, buttonText: 'Talk to us' },
      { block: 'steps', title: 'How it works', items: [{ title: 'Call', text: 'Tell us what is wrong.' }, { title: 'Visit', text: 'We come the same day.' }, { title: 'Fixed', text: 'Done, and cleaned up.' }], buttonText: 'Book a visit' },
      { block: 'cta', title: 'Need a plumber?', buttonText: 'Ask for a quote' },
    ];
    const contact: Section[] = [
      { block: 'hero', headline: 'Talk to Martin Plumbing', subheadline: 'We answer within the hour.', layout: 'centered' },
      { block: 'features', title: 'Reach us', items: [{ title: 'Phone', text: 'Call during opening hours.' }, { title: 'Email', text: 'Write to us any time.' }, { title: 'Hours', text: 'Monday to Saturday.' }] },
      { block: 'faq', title: 'Practical questions', items: [{ question: 'Do you cover all of Lyon?', answer: 'Yes, and the suburbs.' }, { question: 'Do you work weekends?', answer: 'On Saturdays.' }] },
      { block: 'cta', title: 'Send us a message', buttonText: 'Send a message' },
    ];
    const answers = pages.map((p) => pageOfAnswer(p.title, p.kind === 'contact' ? contact : pictured(p.title)));
    script(h, [outlineOf(business, pages), ...inTurn(answers)]);
    const before = new Set((await library(h, expect)).map((f) => f.id));
    const asked = await done(expect, rest(h, USER), S.ProjectGenerate, { type: 'website', prompt: 'A 4-page website for Martin Plumbing, a family plumber in Lyon, with a contact page', pages: 4, confirm: true }, 'Sam asking for a 4-page website');
    const id = asked.generation?.id;
    if (id === undefined) throw new Error(`no draft was started: ${JSON.stringify(asked)}`);
    const end = asked.project !== null ? asked.generation : await orDiscard(h, id, () => ended(h, expect, id, 'the pictured draft going on in the background'));
    expect.equal([end?.status, end?.error], ['done', null], 'the draft is done');
    const projectId = end?.projectId ?? null;
    if (projectId === null) throw new Error(`the draft ended with no project: ${JSON.stringify(end)}`);
    const site = await getProject(h, expect, projectId);
    expect.equal(site.pages.map((p) => p.path), pages.map((p) => p.path), 'a website of 4 pages appears');
    const drafted = await bodies(h, expect, site);

    for (const [path, body] of drafted) {
      const header = body[0];
      expect.equal([header?.type, header?.props?.['name']], ['header', business], `the ${path} page's header shows the business's name`);
      const linked = new Set(['/', ...(Array.isArray(header?.props?.['links']) ? (header.props['links'] as { href?: unknown }[]).map((l) => l.href) : [])]);
      const others = pages.map((p) => p.path).filter((p) => p !== path);
      expect.equal(others.filter((p) => !linked.has(p)), [], `the ${path} page's header links the other pages`);
    }
    for (const [path, body] of drafted) {
      if (path === '/contact') continue;
      const buttons = buttonsOf(body);
      expect.ok(buttons.length > 0, `the ${path} page has buttons`);
      expect.equal(buttons.filter((b) => b.href !== '/contact'), [], `every button on the ${path} page leads to the contact page`);
    }

    const held = everyNode(drafted.get('/contact') ?? []).find((n) => n.type === 'form');
    const formId = typeof held?.props?.['formId'] === 'string' ? held.props['formId'] : null;
    if (formId === null) throw new Error('the contact page holds no form');
    const form = await done(expect, rest(h, USER), S.FormGet, { id: formId }, 'reading the contact form');
    expect.ok(form.status === 'published' && form.fields.some((f) => f.mapTo === 'contact.email') && form.fields.some((f) => (f.mapTo ?? null) === null && f.type === 'text'), `the contact page holds a contact form, published, taking an email and a message: ${JSON.stringify(form.fields.map((f) => [f.key, f.type, f.mapTo]))}, ${form.status}`);

    const placed = [...drafted.values()].flatMap((body) => everyNode(body)).filter((n) => typeof n.props?.['image'] === 'string').map((n) => ({ type: n.type, image: String(n.props?.['image']), alt: n.props?.['imageAlt'] }));
    const made = (await library(h, expect)).filter((f) => !before.has(f.id) && f.kind === 'image');
    expect.ok(made.length >= 1 && made.length <= 4, `up to 4 pictures are made (${made.length})`);
    expect.equal(made.filter((f) => !placed.some((p) => p.image === f.publicUrl)).map((f) => f.name), [], 'each picture made is the one a page shows');
    expect.equal(placed.filter((p) => !made.some((f) => f.publicUrl === p.image)), [], 'and each picture a page shows is in the media library');
    expect.equal(placed.filter((p) => typeof p.alt !== 'string' || !/plumber/i.test(p.alt)), [], 'with words saying what it shows');
  },

  'sites.ai.generate.ac9': async ({ h, expect }) => {
    await funded(h, expect);
    const business = 'Martin Plumbing';
    const count = await websites(h, expect);
    const since = mark(h);
    const held = gate();
    script(h, [outlineOf(business, FOUR), { ...firstDraft(pageAt(0)), wait: held.wait }, review(pageAt(0)), ...inTurn(FOUR.slice(1).map(firstDraft), FOUR.slice(1).map(review))]);
    const asked = await outlasting(h, expect, { type: 'website', prompt: `A 4-page website for ${business}, a family plumber in Lyon`, pages: 4 }, held, 2, 'Sam drafting a 4-page website the model answers slowly');
    const g = asked.generation;
    expect.equal([asked.project, g?.status], [null, 'running'], 'the call answers the draft as being written');
    if (!g) throw new Error(`no generation answered: ${JSON.stringify(asked)}`);
    expect.ok(g.done > 0 && g.done < g.total && /writing|reviewing/i.test(g.doing), `with its progress (${g.done} of ${g.total}, "${g.doing}")`);

    const end = await ended(h, expect, g.id, 'the draft going on in the background');
    expect.equal([end.status, end.error], ['done', null], 'it goes on in the background until it is done');
    expect.equal(draftsAsked(h, since), FOUR.map((p) => p.title), 'every page is drafted');
    expect.equal(reviewsAsked(h, since).length, FOUR.length, 'and reviewed');
    if (end.projectId === null) throw new Error('the draft ended done with no project');
    const site = await getProject(h, expect, end.projectId);
    expect.equal([site.type, site.status, site.live, site.pages.map((p) => p.path)], ['website', 'draft', null, FOUR.map((p) => p.path)], 'the draft website has its 4 pages, unpublished');
    const notReviewed = [...(await bodies(h, expect, site)).entries()].filter(([path, body]) => {
      const words = JSON.stringify(body);
      const page = FOUR.find((p) => p.path === path);
      return page === undefined || !words.includes(`${page.title}, as reviewed`) || words.includes('First draft of');
    });
    expect.equal(notReviewed.map(([path]) => path), [], 'each page kept is its review');
    expect.ok((await listed(h, expect, { type: 'website' })).some((p) => p.id === end.projectId), 'the draft website appears with the other projects');
    expect.equal(await websites(h, expect), count + 1, 'as one more website');
    const told = await notifiedOf(h, expect, [business, 'ready'], 'the draft being done');
    expect.ok(told.title.includes(business), `Sam gets a Notification that it is ready: ${told.title}`);
  },

  'sites.ai.generate.ac10': async ({ h, expect }) => {
    const business = 'Dubois Plumbing';
    await funded(h, expect);
    const count = await websites(h, expect);
    const cost = await aiCost(h, expect);
    const holds = await aiReservationIds(h);
    const { stopped, before, since } = await stoppedAfterTwo(h, expect, business);
    expect.equal(stopped.status, 'failed', 'the run stops');
    if (stopped.projectId === null) throw new Error(`the stopped draft kept no project: ${JSON.stringify(stopped)}`);
    expect.equal(await websites(h, expect), count + 1, 'the project it made stays, as one more website');
    const site = await getProject(h, expect, stopped.projectId);
    expect.equal([site.status, site.live, site.pages.map((p) => p.path)], ['draft', null, FOUR.map((p) => p.path)], 'an unpublished draft with every planned page listed');
    const drafted = await bodies(h, expect, site);
    expect.equal(FOUR.map((p) => pageIs(drafted.get(p.path) ?? [], p.title)), ['reviewed', 'reviewed', 'placeholder', 'placeholder'], 'Home and Services kept as reviewed, About us and Contact still saying they are being written');
    expect.equal(answeredText(h, since).length, 5, 'after the model answered the outline and two pages, each drafted and reviewed');
    expect.equal(draftRequests(h, since, 'About us'), 4, 'the third page is asked four times before the run stops');

    await settleUsage();
    const charges = await textCharges(h, expect, before);
    expect.equal(charges.length, 1, `what it wrote is charged to the Wallet once (${JSON.stringify(charges)})`);
    const spent = (await aiCost(h, expect)) - cost;
    expect.ok(spent > 0, `AI usage shows its cost (${spent})`);
    expect.equal(await stillHeld(h, expect, holds), [], "the Wallet's hold is released");
    const calls = await turnCalls(h, stopped.id);
    expect.ok(calls.length === 5 && calls.every((c) => !c.waived && !c.open), `its 5 AI answers are charged, its turn closed: ${JSON.stringify(calls)}`);

    const shown = (await done(expect, rest(h, USER), S.GenerationList, {}, 'Sam opening the projects list')).generations.find((g) => g.id === stopped.id);
    expect.equal([shown?.status, shown?.doing, shown?.name, shown?.projectId], ['failed', 'Stopped', business, stopped.projectId], 'the projects list shows the draft stopped, with its project');
    mentions(expect, shown?.error ?? '', ['About us', 'could not answer', 'Home', 'Services', 'retry'], 'with why, what it kept and a way to retry it');
    const told = await notifiedOf(h, expect, [business, 'stopped'], 'the draft stopping');
    expect.ok(told.body.includes('About us'), `Sam gets a Notification that it stopped, saying why: ${told.title}: ${told.body}`);

    const charged1 = await aiCost(h, expect);
    await h.clock.advance(TURN_RESTS_MS);
    await settleUsage();
    const still = await done(expect, rest(h, USER), S.GenerationGet, { id: stopped.id }, 'reading the stopped draft an hour later');
    expect.equal([still.status, (await textCharges(h, expect, before)).length, await aiCost(h, expect)], ['failed', 1, charged1], 'and nothing more is charged later');

    const gone = await done(expect, rest(h, USER), S.GenerationDiscard, { id: stopped.id }, 'Sam discarding the stopped draft');
    expect.equal([gone.status, gone.projectId], ['discarded', stopped.projectId], 'a way to discard it, which keeps the project as made');
    expect.ok(!(await done(expect, rest(h, USER), S.GenerationList, {}, 'the projects list after')).generations.some((g) => g.id === stopped.id), 'and takes it off the list');
    await settleUsage();
    expect.equal([await websites(h, expect), (await textCharges(h, expect, before)).length, await aiCost(h, expect)], [count + 1, 1, charged1], 'the website stays, and discarding charges nothing more');
  },

  'sites.ai.generate.ac11': async ({ h, expect }) => {
    const business = 'Garnier Plumbing';
    const prompt = `A 4-page website for ${business}, a family plumber in Lyon`;
    const { stopped } = await stoppedAfterTwo(h, expect, business);
    expect.equal(stopped.status, 'failed', 'given a draft that stopped after its second page');
    if (stopped.projectId === null) throw new Error(`the stopped draft kept no project: ${JSON.stringify(stopped)}`);
    const id = stopped.projectId;
    const kept = await bodies(h, expect, await getProject(h, expect, id));
    const quote = await done(expect, rest(h, USER), S.ProjectGenerate, { type: 'website', prompt, pages: 4 }, 'the most such a draft costs');
    const count = await websites(h, expect);
    await settleUsage();
    const before = await aiUsage(h, expect);
    const cost = await aiCost(h, expect);
    script(h, inTurn(FOUR.slice(2).map(firstDraft), FOUR.slice(2).map(review)));
    const since = mark(h);
    const again = await done(expect, rest(h, USER), S.GenerationRetry, { id: stopped.id }, 'Sam retrying the draft');
    expect.equal([again.status, again.error, again.projectId], ['running', null, id], 'it goes on in the background, in the same project');
    const end = await orDiscard(h, stopped.id, () => ended(h, expect, stopped.id, 'the retried draft'));
    expect.equal([end.status, end.error, end.projectId], ['done', null, id], 'until it is done');
    expect.equal(draftsAsked(h, since), ['About us', 'Contact'], 'only the pages it had not written are drafted');
    expect.equal(reviewsAsked(h, since).length, 2, 'and reviewed');
    expect.equal(answeredText(h, since).length, 4, 'and the AI is asked nothing else: no outline, nothing about the pages it wrote');
    const site = await getProject(h, expect, id);
    expect.equal([site.status, site.live, site.pages.map((p) => p.path)], ['draft', null, FOUR.map((p) => p.path)], 'the draft website has its 4 pages');
    const now = await bodies(h, expect, site);
    expect.equal(FOUR.map((p) => pageIs(now.get(p.path) ?? [], p.title)), ['reviewed', 'reviewed', 'reviewed', 'reviewed'], 'each page now its review');
    expect.equal(['/', '/services'].filter((path) => JSON.stringify(now.get(path)) !== JSON.stringify(kept.get(path))), [], 'Home and Services as they were when it stopped');
    expect.ok((await listed(h, expect, { type: 'website' })).some((p) => p.id === id), 'and it is with the other projects');
    expect.equal(await websites(h, expect), count, 'as the same website, not a second one');

    await settleUsage();
    const charges = charged(newSince(await aiUsage(h, expect), before));
    const spent = charges.reduce((sum, u) => sum + (u.charge?.amountMicros ?? 0), 0);
    const made = [...now.values()].flatMap((body) => everyNode(body)).filter((n) => typeof n.props?.['image'] === 'string').length;
    const texts = charges.filter((u) => u.item !== IMAGE);
    const pictures = charges.filter((u) => u.item === IMAGE);
    expect.ok(texts.length === 1 && pictures.length === made && spent > 0 && spent <= quote.cost.amountMicros, `the Wallet is charged once for the text the retry wrote and once for each of its ${made} pictures (${JSON.stringify(charges.map((u) => u.item))}, ${spent} of at most ${quote.cost.amountMicros})`);
    const shown = (await aiCost(h, expect)) - cost;
    expect.ok(shown > 0, `AI usage shows its cost (${shown})`);
    const calls = await turnCalls(h, stopped.id);
    const first = calls.filter((c) => c.attempt === '1');
    const second = calls.filter((c) => c.attempt === '2');
    expect.ok(first.length === 5 && first.every((c) => !c.waived && !c.open), `what the stopped try wrote stays charged once, on its own turn (${JSON.stringify(first)})`);
    expect.ok(second.length === 4 && second.every((c) => !c.waived && !c.open), `and the retry's 4 answers are one turn of their own, settled (${JSON.stringify(second)})`);
  },
  'sites.ai.generate.ac13': async ({ h, expect }) => {
    const business = 'Petit Plumbing';
    await funded(h, expect);
    const count = await websites(h, expect);
    await settleUsage();
    const before = await aiUsage(h, expect);
    const cost = await aiCost(h, expect);
    const holds = await aiReservationIds(h);
    const since = mark(h);
    const asking = gate();
    const writing = gate();
    let id = '';
    let projectId: string | null = null;
    try {
      script(h, [outlineOf(business, FOUR), { ...firstDraft(pageAt(0)), wait: asking.wait }, { ...review(pageAt(0)), wait: writing.wait }]);
      const asked = await outlasting(h, expect, { type: 'website', prompt: `A 4-page website for ${business}, a family plumber in Lyon`, pages: 4 }, asking, 2, 'Sam drafting a 4-page website the model answers slowly');
      const g = asked.generation;
      if (g?.status !== 'running') throw new Error(`the draft did not go on in the background: ${JSON.stringify(asked)}`);
      id = g.id;
      await poll(async () => (textCalls(h, since).length >= 3 ? true : null), 'the background step asking the model to review Home', 60_000);
      const going = await done(expect, rest(h, USER), S.GenerationGet, { id: g.id }, 'Sam reading the draft');
      expect.equal(going.status, 'running', 'given a draft being written in the background');
      projectId = going.projectId;
      const discarding = call(rest(h, USER), S.GenerationDiscard, { id: g.id });
      const first = await Promise.race([discarding.then(() => 'answered'), new Promise<string>((resolve) => setTimeout(() => resolve('still waiting'), 15_000))]);
      expect.equal(first, 'answered', 'the discard answers at once, while the AI is still writing the page');
      const gone = shaped(expect, S.GenerationDiscard, await discarding, 'Sam discarding the draft being written');
      expect.ok(gone.status === 'discarded' && gone.projectId !== null && gone.projectId === projectId, `it is discarded, keeping the project as made (${gone.status}, ${String(gone.projectId)})`);
    } finally {
      asking.open();
      writing.open();
    }
    await h.clock.advance(6 * 60_000);
    expect.equal(draftsAsked(h, since), ['Home'], 'the AI is asked for no later page');
    expect.equal(await websites(h, expect), count + 1, 'the project it made stays, as one more website');
    if (projectId === null) throw new Error('the draft had no project while it was being written');
    const home = (await bodies(h, expect, await getProject(h, expect, projectId))).get('/') ?? [];
    expect.equal(pageIs(home, 'Home'), 'drafted', "Home keeps the draft saved before the discard: the review that came after is not saved");

    await settleUsage();
    const charges = await textCharges(h, expect, before);
    expect.equal(charges.length, 1, `what it wrote before the discard (its plan and Home's draft) is charged once (${JSON.stringify(charges)})`);
    expect.equal(await stillHeld(h, expect, holds), [], "the Wallet's hold is released");
    const shownCost = await aiCost(h, expect);
    expect.ok(shownCost > cost, `AI usage shows that cost (${shownCost - cost})`);
    expect.equal((await done(expect, rest(h, USER), S.GenerationGet, { id }, 'Sam reading the draft after')).status, 'discarded', 'the draft stays discarded');
    expect.ok(!(await done(expect, rest(h, USER), S.GenerationList, {}, 'the projects list')).generations.some((g) => g.id === id), 'and is off the projects list');
    const calls = await turnCalls(h, id);
    expect.ok(calls.filter((c) => !c.waived).length === 2 && calls.every((c) => !c.open), `the 2 answers taken before the discard are charged, any answer after it waived, no turn left open: ${JSON.stringify(calls)}`);

    await h.clock.advance(TURN_RESTS_MS);
    await settleUsage();
    expect.equal([(await textCharges(h, expect, before)).length, await aiCost(h, expect), await websites(h, expect)], [1, shownCost, count + 1], 'and nothing more is charged later');
  },

  'sites.ai.generate.ac12': async ({ h, expect }) => {
    await funded(h, expect);
    const asking = gate();
    const writing = gate();
    try {
      const home: readonly Planned[] = [{ path: '/', title: 'Home', kind: 'home' }];
      const page = pageOfAnswer('Home', plain('A bakery in Lyon'));
      const names = ['Boulangerie Petit', 'Boulangerie Roux', 'Boulangerie Blanc'];
      script(h, [...names.map((n) => ({ ...outlineOf(n, home), wait: asking.wait })), ...names.map(() => ({ ...page, wait: writing.wait })), ...names.map(() => page)]);
      const since = mark(h);
      const count = await websites(h, expect);
      const pending = names.map((n) => call(rest(h, USER), S.ProjectGenerate, { type: 'website', prompt: `A 1-page website for ${n}, a bakery in Lyon`, pages: 1, confirm: true }));
      await poll(async () => (textCalls(h, since).length >= names.length ? true : null), 'the three drafts asking the model for their outlines', 60_000);
      await h.clock.advance(REQUEST_MS + 1_000);
      asking.open();
      const three = (await Promise.all(pending)).map((o, i) => shaped(expect, S.ProjectGenerate, o, `Sam starting draft ${i + 1}`).generation);
      expect.equal(three.map((g) => g?.status), ['running', 'running', 'running'], 'given 3 drafts being written in Acme');
      const ids = three.flatMap((g) => (g ? [g.id] : []));

      const before = await aiUsage(h, expect);
      const holds = await aiReservationIds(h);
      const fourth = await call(rest(h, USER), S.ProjectGenerate, { type: 'website', prompt: 'A 1-page website for Fleurs Lambert, a florist in Lyon', pages: 1, confirm: true });
      const message = refused(expect, fourth, 'invalid_input', 'Sam starting a fourth draft', 'confirm');
      mentions(expect, message, ['3 drafts', 'being written', 'when one'], 'refused, saying 3 drafts are being written and to start this one when one is done');
      await settleUsage();
      expect.equal([newSince(await aiUsage(h, expect), before).length, (await aiReservationIds(h)).filter((id) => !holds.includes(id)).length], [0, 0], 'nothing is charged or held');
      const running = (await done(expect, rest(h, USER), S.GenerationList, {}, 'Sam opening the projects list')).generations.filter((g) => g.status === 'running');
      expect.equal(running.map((g) => g.id).sort(), [...ids].sort(), 'the 3 go on, and no fourth is being written');

      writing.open();
      const ends = await Promise.all(ids.map((id, i) => ended(h, expect, id, `draft ${i + 1}`)));
      expect.equal(ends.map((g) => g.status), ['done', 'done', 'done'], 'each of the 3 is done');
      expect.equal(await websites(h, expect), count + 3, 'and its website appears');
    } finally {
      asking.open();
      writing.open();
    }
  },

  'sites.ai.generate.ac14': async ({ h, expect }) => {
    await funded(h, expect);
    await settleUsage();
    const business = 'Rousseau Plumbing';
    const before = await aiUsage(h, expect);
    const kept = new Set((await library(h, expect)).map((f) => f.id));
    const answer = (p: Planned) => pageOfAnswer(p.title, p.kind === 'contact' ? plain(`Talk to ${business}`) : picturedSections(p.title));
    const held = gate();
    script(h, [outlineOf(business, FOUR), { ...answer(pageAt(0)), wait: held.wait }, answer(pageAt(0)), ...inTurn(FOUR.slice(1).map(answer))]);
    const asked = await outlasting(h, expect, { type: 'website', prompt: `A 4-page website for ${business}, a family plumber in Lyon, with photos`, pages: 4 }, held, 2, 'Sam drafting a pictured 4-page website the model answers slowly');
    const g = asked.generation;
    if (g?.status !== 'running') throw new Error(`the draft did not go on in the background: ${JSON.stringify(asked)}`);
    const end = await ended(h, expect, g.id, 'the pictured draft going on in the background');
    expect.equal([end.status, end.error], ['done', null], 'it is delivered in the background');
    if (end.projectId === null) throw new Error('the draft ended done with no project');
    const site = await getProject(h, expect, end.projectId);
    const placed = [...(await bodies(h, expect, site)).values()].flatMap((body) => everyNode(body)).filter((n) => typeof n.props?.['image'] === 'string').map((n) => String(n.props?.['image']));
    const made = (await library(h, expect)).filter((f) => !kept.has(f.id) && f.kind === 'image');
    expect.ok(made.length >= 1 && made.length <= 4, `the pictures its pages ask for are made in the background (${made.length}; notes ${JSON.stringify(end.notes)})`);
    expect.equal(made.filter((f) => !placed.includes(f.publicUrl ?? '')).map((f) => f.name), [], 'each picture made is kept in the media library and shown on its page');
    expect.equal(placed.filter((url) => !made.some((f) => f.publicUrl === url)), [], 'and each picture a page shows is one of them');
    expect.equal(end.notes.filter((n) => /picture/i.test(n)), [], 'the draft notes no picture missing');
    await settleUsage();
    const charges = charged(newSince(await aiUsage(h, expect), before));
    expect.equal(
      [charges.filter((u) => u.item !== IMAGE).length, charges.filter((u) => u.item === IMAGE).length],
      [1, made.length],
      `once delivered, the Wallet is charged once for its text and once for each picture (${JSON.stringify(charges.map((u) => u.item))})`,
    );
  },

  'sites.ai.generate.ac15': async ({ h, expect }) => {
    await funded(h, expect);
    await calendar(h, expect, 'Free check-up');
    const chosen = await calendar(h, expect, 'Teeth whitening');
    const calendars = (await done(expect, rest(h, USER), K.CalendarList, {}, 'listing the Calendars')).calendars;
    const link = calendars.find((c) => c.id === chosen.id)?.link ?? '';
    const steps: Planned[] = [
      { path: '/', title: 'Book your free check-up', kind: 'booking' },
      { path: '/thank-you', title: 'You are booked', kind: 'thank-you' },
    ];
    bookingFunnel(h, 'Riviere Dental', steps);
    const made = await done(expect, rest(h, USER), S.ProjectGenerate, { type: 'funnel', prompt: 'A 2-step funnel booking a free check-up at Riviere Dental, a dental practice in Lyon', pages: 2, calendarId: chosen.id, confirm: true }, "Sam asking for a booking funnel on the 'Teeth whitening' Calendar");
    if (!made.project) throw new Error(`no draft appeared: ${JSON.stringify(made.generation)}`);
    const hero = heroOf((await bodies(h, expect, made.project)).get('/') ?? []);
    const framed = (hero?.children ?? []).find((n) => n.type === 'calendar');
    const at = typeof framed?.props?.['link'] === 'string' ? framed.props['link'] : '';
    expect.ok(at !== '' && link !== '' && bookingPath(at) === bookingPath(link), `the first step's hero frames the 'Teeth whitening' Calendar's booking page (it frames ${JSON.stringify(at)}; that Calendar's is ${link})`);
    const named = calendars.filter((c) => c.name === 'Free check-up').map((c) => bookingPath(c.link));
    expect.ok(!named.includes(bookingPath(at)), 'not the one the description names');
  },

  'sites.ai.generate.ac16': async ({ h, expect }) => {
    await funded(h, expect);
    await calendar(h, expect, 'Aligner fitting');
    await calendar(h, expect, 'Brace adjustment');
    const prompt = 'A 2-step booking funnel for Zephyrine Orthodontics in Leeds';
    const steps: Planned[] = [
      { path: '/', title: 'Book at Zephyrine', kind: 'booking' },
      { path: '/thank-you', title: 'You are booked', kind: 'thank-you' },
    ];
    const words = (text: string) => text.toLowerCase().match(/[a-z0-9]{3,}/g) ?? [];
    const said = new Set(words(`${prompt} ${steps.map((p) => p.title).join(' ')}`));
    const calendars = (await done(expect, rest(h, USER), K.CalendarList, {}, 'listing the Calendars')).calendars;
    expect.ok(calendars.length > 1, `given several Calendars (${calendars.length})`);
    expect.equal(calendars.filter((c) => words(c.name).some((w) => said.has(w))).map((c) => c.name), [], 'none named in the description or the page titles');
    bookingFunnel(h, 'Zephyrine Orthodontics', steps);
    const made = await done(expect, rest(h, USER), S.ProjectGenerate, { type: 'funnel', prompt, pages: 2, confirm: true }, 'Sam asking for a booking funnel, choosing no Calendar');
    if (!made.project) throw new Error(`no draft appeared: ${JSON.stringify(made.generation)}`);
    const hero = heroOf((await bodies(h, expect, made.project)).get('/') ?? []);
    expect.equal((hero?.children ?? []).filter((n) => n.type === 'calendar').length, 0, "the first step's hero frames no Calendar");
    const held = (hero?.children ?? []).find((n) => n.type === 'form');
    const formId = typeof held?.props?.['formId'] === 'string' ? held.props['formId'] : null;
    if (formId === null) throw new Error(`the booking step's hero holds no form: ${JSON.stringify(hero ?? null)}`);
    const form = await done(expect, rest(h, USER), S.FormGet, { id: formId }, 'reading the form in the hero');
    expect.ok(form.status === 'published' && form.fields.some((f) => f.mapTo === 'contact.email'), `but holds a published form to ask for a time: ${form.status}, ${JSON.stringify(form.fields.map((f) => [f.key, f.mapTo]))}`);
    const notes = made.generation?.notes ?? [];
    expect.ok(notes.some((n) => /Calendar/.test(n) && /editor/i.test(n)), `the draft notes that a Calendar should be put in its hero in the editor: ${JSON.stringify(notes)}`);
  },

  'sites.ai.generate.ac17': async ({ h, expect }) => {
    await funded(h, expect);
    const steps: Planned[] = [
      { path: '/', title: 'Get the free guide', kind: 'opt-in' },
      { path: '/thank-you', title: 'Thank you', kind: 'thank-you' },
    ];
    const optIn: Section[] = [
      { block: 'hero', headline: 'Cut your water bill this summer', subheadline: 'Eight changes in a free guide.', layout: 'split' },
      { block: 'features', title: 'Inside the guide', items: [{ title: 'Taps', text: 'Small fixes that save the most.' }, { title: 'Gardens', text: 'Watering at the right time.' }, { title: 'Meters', text: 'Reading yours.' }] },
      { block: 'cta', title: 'Get the guide', buttonText: 'Send me the guide' },
    ];
    const thanks: Section[] = [
      { block: 'hero', headline: 'Thank you for asking for the guide', subheadline: 'We have sent you an email with the guide. Your download link is on its way.', layout: 'centered' },
      { block: 'steps', title: 'What next', items: [{ title: 'Check your inbox', text: 'The guide is attached.' }, { title: 'Start with the taps', text: 'They save the most.' }] },
    ];
    const answers = [pageOfAnswer('Get the free guide', optIn), pageOfAnswer('Thank you', thanks)];
    script(h, [outlineOf('Clearwater Advice', steps), ...inTurn(answers)]);
    const built = await generated(h, expect, { type: 'funnel', prompt: 'A 2-step funnel giving away a free guide, "8 ways to cut your water bill", from Clearwater Advice', pages: 2 }, 'Sam asking for a 2-step guide funnel');
    const drafted = await bodies(h, expect, built);

    const held = (heroOf(drafted.get('/') ?? [])?.children ?? []).find((n) => n.type === 'form');
    const formId = typeof held?.props?.['formId'] === 'string' ? held.props['formId'] : null;
    if (formId === null) throw new Error("the opt-in step's hero holds no form");
    const form = await done(expect, rest(h, USER), S.FormGet, { id: formId }, 'reading the opt-in form');
    expect.equal(form.submitText ?? null, 'Send me the guide', "the opt-in form's button says the page's own button words");
    const hosted = form.url === null ? '' : (await open(h, form.url)).body;
    expect.ok(/<button type="submit">Send me the guide<\/button>/.test(hosted), `on its hosted form too (${form.url ?? 'no hosted link'})`);

    const page = JSON.stringify(drafted.get('/thank-you') ?? []);
    expect.equal(
      ['sent you an email', 'download link', 'on its way', 'Check your inbox'].filter((said) => page.includes(said)),
      [],
      'the thank-you page kept promises no email: the sentences saying one was sent, and the step telling the visitor to open it, are taken out',
    );
    expect.ok(page.includes('Thank you for asking for the guide') && page.includes('Start with the taps'), `while the rest stays: ${page}`);
  },

  'sites.ai.generate.ac18': async ({ h, expect }) => {
    await funded(h, expect);
    const business = 'Lefebvre Plumbing';
    const answers = FOUR.map((p) => pageOfAnswer(p.title, plain(`${p.title} at ${business}`)));
    script(h, [outlineOf(business, FOUR), ...inTurn(answers)]);
    const site = await generated(h, expect, { type: 'website', prompt: `A 4-page website for ${business}, a family plumber in Lyon, with a contact page`, pages: 4 }, 'Sam asking for a 4-page website');
    const drafted = await bodies(h, expect, site);

    const held = everyNode(drafted.get('/contact') ?? []).find((n) => n.type === 'form');
    const formId = typeof held?.props?.['formId'] === 'string' ? held.props['formId'] : null;
    if (formId === null) throw new Error('the contact page holds no form');
    const form = await done(expect, rest(h, USER), S.FormGet, { id: formId }, 'reading the contact form');
    const asks = (to: string) => form.fields.some((f) => f.mapTo === to);
    const message = form.fields.find((f) => (f.mapTo ?? null) === null && f.type === 'text');
    expect.ok(asks('contact.name') && asks('contact.email') && asks('contact.phone'), `the contact form asks for name, email and phone: ${JSON.stringify(form.fields.map((f) => [f.key, f.mapTo]))}`);
    expect.equal([message?.multiline ?? false, message?.required ?? false], [true, true], `and a required message written over several lines: ${JSON.stringify(message ?? null)}`);
    const hosted = form.url === null ? '' : (await open(h, form.url)).body;
    expect.ok(message !== undefined && new RegExp(`<textarea[^>]*name="${message.key}"[^>]*required`).test(hosted), `a text box on its hosted form (${form.url ?? 'no hosted link'})`);
    expect.ok(hosted.includes("type:'ps-height'"), 'the hosted form tells its frame its height');

    const live = await publish(h, expect, site);
    for (const p of FOUR) {
      const url = addressOf(live, p.path);
      const html = (await open(h, url)).body;
      expect.ok(/<details class="ps-burger"/.test(html), `the ${p.path} page's header has a menu button for its links`);
      expect.ok(/@media \(min-width:900px\)\{\.ps-burger\{display:none\}\}/.test(await cssOf(h, url, html)), `which shows below 900 px alone (the ${p.path} page)`);
    }
    const contact = (await open(h, addressOf(live, '/contact'))).body;
    expect.ok(/class="ps-form"/.test(contact) && contact.includes("'ps-height'"), 'the contact page sizes the form\'s frame to the height the form tells it');
  },

  'sites.ai.generate.ac19': async ({ h, expect }) => {
    await funded(h, expect);
    const cal = await calendar(h, expect, `Dental visit ${Date.now().toString(36)}`);
    const steps: Planned[] = [
      { path: '/', title: 'Book your visit', kind: 'booking' },
      { path: '/thank-you', title: 'You are booked', kind: 'thank-you' },
    ];
    const TEXT = 'We text you the day before with directions and parking.';
    const EMAIL = "You'll get a confirmation email.";
    const booking: Section[] = [
      { block: 'hero', headline: 'Book a visit at Clarke Dental', subheadline: `Thirty minutes with a dentist. ${EMAIL}`, layout: 'split' },
      { block: 'steps', title: 'What to expect', items: [{ title: 'Pick a time', text: 'Choose a slot that suits you.' }, { title: 'The day before', text: TEXT }], buttonText: 'Book my visit' },
      { block: 'cta', title: 'Ready to come in?', buttonText: 'Book my visit' },
    ];
    const thanks: Section[] = [{ block: 'hero', headline: 'You are booked', subheadline: 'See you at your visit.', layout: 'centered' }];
    const draft = async (what: string): Promise<string> => {
      const answers = [pageOfAnswer('Book your visit', booking), pageOfAnswer('You are booked', thanks)];
      script(h, [outlineOf('Clarke Dental', steps), ...inTurn(answers)]);
      const made = await done(expect, rest(h, USER), S.ProjectGenerate, { type: 'funnel', prompt: 'A 2-step funnel booking a visit at Clarke Dental', pages: 2, calendarId: cal.id, confirm: true }, what);
      if (!made.project) throw new Error(`${what}: no draft appeared: ${JSON.stringify(made.generation)}`);
      return JSON.stringify((await bodies(h, expect, made.project)).get('/') ?? []);
    };
    const first = await draft('Sam asking for a booking funnel on a Calendar that texts no reminder');
    expect.equal([first.includes(EMAIL), first.includes('We text you')], [true, false], 'the first draft keeps the confirmation email but no promise of a text');

    const number = await channelAccount(h, expect, 'Acme main number');
    await done(expect, rest(h, 'Acme Admin'), K.RemindersSet, { calendarId: cal.id, reminders: [{ minutesBefore: 1_440, channel: 'sms', channelAccountId: number.id, body: 'See you tomorrow at Clarke Dental.' }], window: null }, 'a text reminder the day before');
    const second = await draft('Sam asking again, once the Calendar texts a reminder');
    expect.equal([second.includes(EMAIL), second.includes(TEXT)], [true, true], 'once the Calendar texts a reminder, the text promise stays too');
  },

  'sites.ai.generate.ac20': async ({ h, expect }) => {
    const business = 'Moreau Plumbing';
    await funded(h, expect);
    const count = await websites(h, expect);
    await settleUsage();
    const before = await aiUsage(h, expect);
    const holds = await aiReservationIds(h);
    const since = mark(h);
    const held = gate();
    const empty = pageOfAnswer('About us', []);
    script(h, [outlineOf(business, FOUR), { ...firstDraft(pageAt(0)), wait: held.wait }, review(pageAt(0)), firstDraft(pageAt(1)), review(pageAt(1)), empty, empty, empty, empty]);
    const asked = await outlasting(h, expect, { type: 'website', prompt: `A 4-page website for ${business}, a family plumber in Lyon`, pages: 4 }, held, 2, 'Sam drafting a 4-page website the model answers slowly');
    if (asked.generation?.status !== 'running') throw new Error(`the draft did not go on in the background: ${JSON.stringify(asked)}`);
    const id = asked.generation.id;
    await orDiscard(h, id, async () => {
      const stopped = await endedOverTries(h, expect, id, 'the AI answering About us with no sections each time');
      expect.equal(stopped.status, 'failed', 'the run stops');
      expect.ok((stopped.error ?? '').startsWith('It stopped writing About us: '), `saying "It stopped writing About us: ..." (${stopped.error ?? ''})`);
      mentions(expect, stopped.error ?? '', ['Home', 'Services', 'retry'], 'what it kept, and that Retry goes on from there');
      expect.equal(draftRequests(h, since, 'About us'), 4, 'once About us was asked four times');
      if (stopped.projectId === null) throw new Error(`the stopped draft kept no project: ${JSON.stringify(stopped)}`);
      expect.equal(await websites(h, expect), count + 1, 'its project stays, as one more website');
      await settleUsage();
      expect.equal((await textCharges(h, expect, before)).length, 1, 'what it wrote is charged to the Wallet once');
      expect.equal(await stillHeld(h, expect, holds), [], "the Wallet's hold is released");

      script(h, inTurn(FOUR.slice(2).map(firstDraft), FOUR.slice(2).map(review)));
      const again = await done(expect, rest(h, USER), S.GenerationRetry, { id }, 'Sam retrying the draft');
      expect.equal([again.status, again.error], ['running', null], 'Retry goes on with it');
      const end = await ended(h, expect, id, 'the retried draft');
      expect.equal([end.status, end.error, end.projectId], ['done', null, stopped.projectId], 'and it is done, in the same project');
      expect.equal(await websites(h, expect), count + 1, 'still one more website');
    });
  },

  'sites.ai.generate.ac21': async ({ h, expect }) => {
    const business = 'Fabre Plumbing';
    await funded(h, expect);
    const count = await websites(h, expect);
    await settleUsage();
    const before = await aiUsage(h, expect);
    const since = mark(h);
    const held = gate();
    script(h, [outlineOf(business, FOUR), { ...firstDraft(pageAt(0)), wait: held.wait }]);
    let settledAsk = false;
    const pending = call(rest(h, USER), S.ProjectGenerate, { type: 'website', prompt: `A 4-page website for ${business}, a family plumber in Lyon`, pages: 4, confirm: true }).finally(() => {
      settledAsk = true;
    });
    let id = '';
    let stopped: Generation;
    let switchMs = -1;
    try {
      await poll(async () => (settledAsk || textCalls(h, since).length >= 2 ? true : null), 'the model being asked for Home', 60_000);
      const switching = Date.now();
      await features(h, expect, { drafting: false });
      switchMs = Date.now() - switching;
      await h.clock.advance(REQUEST_MS + 1_000);
      held.open();
      const asked = shaped(expect, S.ProjectGenerate, await pending, 'Sam drafting a 4-page website the model answers slowly');
      if (asked.generation?.status !== 'running') throw new Error(`the draft did not go on in the background: ${JSON.stringify(asked)}`);
      id = asked.generation.id;
      stopped = await ended(h, expect, id, "the run asking for Home's review with drafting off");
    } catch (error) {
      if (id !== '') await call(rest(h, USER), S.GenerationDiscard, { id }).catch(() => undefined);
      throw error;
    } finally {
      held.open();
      await features(h, expect, { drafting: true });
    }
    await orDiscard(h, id, async () => {
      expect.equal(stopped.status, 'failed', 'the run stops');
      const asked = answeredText(h, since).map((c) => (c.prompt.includes('Here is a drafted ') ? 'review' : /Write the [a-z-]+ page/.test(c.prompt) ? 'draft' : 'outline'));
      expect.ok((stopped.error ?? '').startsWith('It stopped reviewing Home: '), `saying "It stopped reviewing Home: ..." (${stopped.error ?? ''}; the model answered ${JSON.stringify(asked)}; the model's attempts ended ${JSON.stringify(textCalls(h, since).map((c) => c.result))}; switching drafting off took ${switchMs} ms; the turn's calls ${JSON.stringify(await turnCalls(h, id))})`);
      mentions(expect, stopped.error ?? '', ['retry'], 'and that Retry goes on from there');
      expect.ok(stopped.projectId !== null, 'its project stays');
      expect.equal(await websites(h, expect), count + 1, 'as one more website');
      await settleUsage();
      expect.equal((await textCharges(h, expect, before)).length, 1, 'what it wrote before (its plan and Home\'s draft) is charged once');

      script(h, [review(pageAt(0)), ...inTurn(FOUR.slice(1).map(firstDraft), FOUR.slice(1).map(review))]);
      const since2 = mark(h);
      const again = await done(expect, rest(h, USER), S.GenerationRetry, { id }, 'Sam retrying the draft with drafting on again');
      expect.equal([again.status, again.error], ['running', null], 'Retry goes on with it');
      const end = await ended(h, expect, id, 'the retried draft');
      expect.equal([end.status, end.error, end.projectId], ['done', null, stopped.projectId], 'and it is done, in the same project');
      expect.equal(draftsAsked(h, since2), FOUR.slice(1).map((p) => p.title), 'the AI asked for no page it had written');
      expect.equal(await websites(h, expect), count + 1, 'still one more website');
    });
  },

  'sites.ai.generate.ac22': async ({ h, expect }) => {
    const business = 'Lambert Plumbing';
    await funded(h, expect);
    const since = mark(h);
    const asking = gate();
    const writing = gate();
    let seen = -1;
    let id = '';
    try {
      script(h, [outlineOf(business, FOUR), { ...firstDraft(pageAt(0)), wait: asking.wait }, { ...review(pageAt(0)), wait: writing.wait }, ...inTurn(FOUR.slice(1).map(firstDraft), FOUR.slice(1).map(review))]);
      const asked = await outlasting(h, expect, { type: 'website', prompt: `A 4-page website for ${business}, a family plumber in Lyon`, pages: 4 }, asking, 2, 'Sam drafting a 4-page website the model answers slowly');
      if (asked.generation?.status !== 'running') throw new Error(`the draft did not go on in the background: ${JSON.stringify(asked)}`);
      id = asked.generation.id;
      await poll(async () => (textCalls(h, since).length >= 3 ? true : null), "the background step asking the model for Home's review", 60_000);
      seen = await heldOpen(h);
    } finally {
      asking.open();
      writing.open();
    }
    await orDiscard(h, id, async () => {
      expect.equal(seen, 0, 'no connection waits idle in a transaction while the AI writes the page');
      const end = await ended(h, expect, id, 'the draft once the AI answers');
      expect.equal(end.status, 'done', `the run is done once the AI answers (${end.error ?? ''})`);
    });
  },

  'sites.ai.generate.ac23': async ({ h, expect }) => {
    const business = 'Bernard Plumbing';
    await funded(h, expect);
    const holds = await aiReservationIds(h);
    const { stopped, before } = await stoppedAfterTwo(h, expect, business);
    expect.equal(stopped.status, 'failed', 'given a draft that stopped after its second page');
    await orDiscard(h, stopped.id, async () => {
      script(h, FAILS);
      const quiet = mark(h);
      await done(expect, rest(h, USER), S.GenerationRetry, { id: stopped.id }, 'Sam retrying the draft');
      const again = await endedOverTries(h, expect, stopped.id, 'the retry failing on About us each time');
      expect.equal([again.status, answeredText(h, quiet).length], ['failed', 0], 'the retry stops again, the AI having answered nothing');
      await settleUsage();
      const afterSecond = await textCharges(h, expect, before);
      expect.equal(afterSecond.length, 1, `the try that wrote nothing is charged nothing: still the first try's one charge (${JSON.stringify(afterSecond)})`);

      script(h, inTurn(FOUR.slice(2).map(firstDraft), FOUR.slice(2).map(review)));
      await done(expect, rest(h, USER), S.GenerationRetry, { id: stopped.id }, 'Sam retrying it once more');
      const end = await ended(h, expect, stopped.id, 'the second retry');
      expect.equal([end.status, end.error], ['done', null], 'the second retry finishes it');

      await settleUsage();
      const charges = await textCharges(h, expect, before);
      const calls = await turnCalls(h, stopped.id);
      const of = (attempt: string) => calls.filter((c) => c.attempt === attempt);
      expect.equal(charges.length, 2, `the Wallet is charged once for each try that wrote something, the first at its stop and the last when done (${JSON.stringify(charges)})`);
      expect.ok(of('1').length === 5 && of('2').every((c) => c.waived) && of('3').length === 4, `each answer is on its own try's turn: 5, none charged, 4 (${JSON.stringify(calls)})`);
      const live = calls.filter((c) => !c.waived);
      expect.ok(live.length === 9 && calls.every((c) => !c.open), `each of the AI's 9 answers is charged once, and no turn is left open (${JSON.stringify(calls)})`);
      const billed = charges.reduce((sum, c) => sum + c.micros, 0);
      const used = live.reduce((sum, c) => sum + c.cost, 0);
      expect.ok(Math.abs(billed - used) <= live.length, `the Wallet is charged what those 9 answers cost, to the rounding of a micro a call: no answer twice, none free (${billed} charged, ${used} used)`);
      expect.equal(await stillHeld(h, expect, holds), [], 'and no hold is left');
      await h.clock.advance(TURN_RESTS_MS);
      await settleUsage();
      expect.equal((await textCharges(h, expect, before)).length, 2, 'nothing more is charged later');
    });
  },

  'sites.ai.generate.ac24': async ({ h, expect }) => {
    const business = 'Leroy Plumbing';
    await funded(h, expect);
    await settleUsage();
    const before = await aiUsage(h, expect);
    const holds = await aiReservationIds(h);
    const since = mark(h);
    const held = gate();
    script(h, [outlineOf(business, FOUR), { ...firstDraft(pageAt(0)), wait: held.wait }, review(pageAt(0)), { fail: true }, ...inTurn(FOUR.slice(1).map(firstDraft), FOUR.slice(1).map(review))]);
    const asked = await outlasting(h, expect, { type: 'website', prompt: `A 4-page website for ${business}, a family plumber in Lyon`, pages: 4 }, held, 2, 'Sam drafting a 4-page website the model answers slowly');
    if (asked.generation?.status !== 'running') throw new Error(`the draft did not go on in the background: ${JSON.stringify(asked)}`);
    const id = asked.generation.id;
    await orDiscard(h, id, async () => {
      const waiting = await poll(async () => {
        const g = await done(expect, rest(h, USER), S.GenerationGet, { id }, 'Sam reading the draft');
        return g.status !== 'running' || /trying again/i.test(g.doing) ? g : null;
      }, 'the draft saying it will ask the AI again', 60_000);
      expect.equal([waiting.status, waiting.error], ['running', null], 'after the failed answer the draft is still being written, with no error');
      expect.ok(/Writing Services/i.test(waiting.doing) && /trying again/i.test(waiting.doing), `saying it tries Services again shortly ("${waiting.doing}")`);
      const seen: Generation[] = [];
      const end = await endedOverTries(h, expect, id, 'the draft once the AI answers again', seen);
      expect.equal([end.status, end.error], ['done', null], 'it is done, without a stop');
      expect.equal(seen.filter((g) => g.status === 'failed').length, 0, 'and was never shown stopped');
      expect.equal(draftRequests(h, since, 'Services'), 2, 'Services is asked twice: the failed answer and its try again');
      expect.equal([draftsAsked(h, since), reviewsAsked(h, since).length], [FOUR.map((p) => p.title), 4], 'every page drafted and reviewed once');
      if (end.projectId === null) throw new Error('the draft ended done with no project');
      const now = await bodies(h, expect, await getProject(h, expect, end.projectId));
      expect.equal(FOUR.map((p) => pageIs(now.get(p.path) ?? [], p.title)), ['reviewed', 'reviewed', 'reviewed', 'reviewed'], 'each page its review');
      await settleUsage();
      const charges = await textCharges(h, expect, before);
      const calls = await turnCalls(h, id);
      expect.equal(charges.length, 1, `the Wallet is charged once for its text (${JSON.stringify(charges)})`);
      expect.ok(calls.length === 9 && calls.every((c) => c.attempt === '1' && !c.waived && !c.open), `its 9 answers on one turn, settled; the failed answer is no call charged (${JSON.stringify(calls)})`);
      const billed = charges.reduce((sum, c) => sum + c.micros, 0);
      const used = calls.reduce((sum, c) => sum + c.cost, 0);
      expect.ok(Math.abs(billed - used) <= calls.length, `charged what its answers cost, to the rounding of a micro a call (${billed} charged, ${used} used)`);
      expect.equal(await stillHeld(h, expect, holds), [], 'and no hold is left');
    });
  },

  'sites.ai.generate.ac25': async ({ h, expect }) => {
    const business = 'Mercier Plumbing';
    const OWN = 'Mercier Plumbing, family run since 1987';
    await funded(h, expect);
    const since = mark(h);
    const asking = gate();
    const writing = gate();
    let id = '';
    try {
      script(h, [outlineOf(business, FOUR), { ...firstDraft(pageAt(0)), wait: asking.wait }, { ...review(pageAt(0)), wait: writing.wait }, ...inTurn(FOUR.slice(1).map(firstDraft), FOUR.slice(1).map(review))]);
      const asked = await outlasting(h, expect, { type: 'website', prompt: `A 4-page website for ${business}, a family plumber in Lyon`, pages: 4 }, asking, 2, 'Sam drafting a 4-page website the model answers slowly');
      if (asked.generation?.status !== 'running') throw new Error(`the draft did not go on in the background: ${JSON.stringify(asked)}`);
      id = asked.generation.id;
      await poll(async () => (textCalls(h, since).length >= 3 ? true : null), 'the background step asking the AI to review Home', 60_000);
      const going = await done(expect, rest(h, USER), S.GenerationGet, { id }, 'Sam reading the draft');
      if (going.projectId === null) throw new Error(`the draft being written has no project yet: ${JSON.stringify(going)}`);
      const site = await getProject(h, expect, going.projectId);
      await savePage(h, expect, site, pageOf(site, '/').id, { document: web([section(heading(OWN), text('Call Paul on weekdays for a quote.'))]) });
    } finally {
      asking.open();
      writing.open();
    }
    await orDiscard(h, id, async () => {
      const end = await ended(h, expect, id, 'the draft once the AI answers');
      expect.equal([end.status, end.error], ['done', null], 'the draft is done');
      if (end.projectId === null) throw new Error('the draft ended done with no project');
      const now = await bodies(h, expect, await getProject(h, expect, end.projectId));
      const home = now.get('/') ?? [];
      expect.ok(JSON.stringify(home).includes(OWN) && pageIs(home, 'Home') === 'other', `Home keeps Sam's version, not the AI's review: ${JSON.stringify(home).slice(0, 300)}`);
      expect.equal(FOUR.slice(1).map((p) => pageIs(now.get(p.path) ?? [], p.title)), ['reviewed', 'reviewed', 'reviewed'], "the other pages are the AI's reviews");
      expect.ok(end.notes.some((n) => n.includes('Home') && /editor/i.test(n)), `the draft notes that Home was changed in the editor, so the AI's version was not saved over it: ${JSON.stringify(end.notes)}`);
    });
  },

  'sites.ai.generate.ac26': async ({ h, expect }) => {
    const business = 'Girard Plumbing';
    await funded(h, expect);
    const since = mark(h);
    const asking = gate();
    const writing = gate();
    const want = [['/', 'done'], ['/services', 'reviewing'], ['/about', 'waiting'], ['/contact', 'waiting']];
    const states = (g: Generation | null | undefined) => (g?.pages ?? []).map((p) => [p.path, p.state]);
    let id = '';
    let token: string | null = null;
    try {
      script(h, [outlineOf(business, FOUR), { ...firstDraft(pageAt(0)), wait: asking.wait }, review(pageAt(0)), firstDraft(pageAt(1)), { ...review(pageAt(1)), wait: writing.wait }, ...inTurn(FOUR.slice(2).map(firstDraft), FOUR.slice(2).map(review))]);
      const asked = await outlasting(h, expect, { type: 'website', prompt: `A 4-page website for ${business}, a family plumber in Lyon`, pages: 4 }, asking, 2, 'Sam drafting a 4-page website the model answers slowly');
      if (asked.generation?.status !== 'running') throw new Error(`the draft did not go on in the background: ${JSON.stringify(asked)}`);
      id = asked.generation.id;
      await poll(async () => (textCalls(h, since).length >= 5 ? true : null), 'the background step asking the AI to review Services', 60_000);
      const g = await done(expect, rest(h, USER), S.GenerationGet, { id }, 'Sam reading the draft');
      expect.equal(states(g), want, 'each page shows where it is: Home done, Services being reviewed, About us and Contact waiting');
      expect.equal(g.pages.map((p) => p.title), FOUR.map((p) => p.title), 'each by its title');
      expect.ok(g.projectId !== null && g.done > 0 && g.done < g.total && /Reviewing Services/i.test(g.doing), `with its project, steps done of all and what it is doing (${g.done} of ${g.total}, "${g.doing}")`);
      const inList = (await done(expect, rest(h, USER), S.GenerationList, {}, 'Sam opening the projects list')).generations.find((x) => x.id === id);
      expect.equal(states(inList), want, 'the projects list shows the same, page by page');
      if (g.projectId === null) throw new Error('the draft being written has no project');
      const site = await getProject(h, expect, g.projectId);
      const session = await openEditor(h, expect, site);
      token = session.token;
      const followed = await done(expect, editorDriver(h, session.token), S.EditorGeneration, { projectId: site.id }, 'the editor following the draft of its project');
      expect.equal([followed.generation?.id, followed.generation?.status, states(followed.generation)], [id, 'running', want], 'the editor reads the same progress, page by page');
    } finally {
      asking.open();
      writing.open();
    }
    await orDiscard(h, id, async () => {
      const end = await ended(h, expect, id, 'the draft once the AI answers');
      expect.equal([end.status, states(end)], ['done', FOUR.map((p) => [p.path, 'done'])], 'once done, every page shows done');
      if (token !== null) {
        const followed = await done(expect, editorDriver(h, token), S.EditorGeneration, { projectId: end.projectId ?? '' }, 'the editor reading the draft once done');
        expect.equal([followed.generation?.status, states(followed.generation)], ['done', FOUR.map((p) => [p.path, 'done'])], 'and so does the editor');
        await done(expect, rest(h, USER), S.EditorClose, { token }, 'Sam closing the editor');
      }
    });
  },
} satisfies Bindings;
