// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Page, Request } from '@playwright/test';
import { newId } from '@mados/shared';
import { ROLE_ACTIONS, type RoleAction } from '@mados/tools';
import type { Driver, Harness } from '../src/index.ts';
import { KESTREL, OWNER, acct, asRole, inSub, ok, said, sub } from './attack-shared.ts';
import { cardsOf, fixture } from './attack-templates.ts';

export const WAIT = 30_000;
const SHORT = 8_000;

export const OLD_DOCUMENT_STARTERS = [
  { title: 'Service agreement', words: ['What we will do', 'Either side may end this agreement with 30 days written notice'] },
  { title: 'Proposal', words: ['Thank you for the chance to work with you', 'The plan', 'Investment'] },
  { title: 'Non-disclosure agreement', words: ['agree to keep private what each shares with the other'] },
] as const;

export const LIVE_LINES = ['upcoming-bookings  - 4', 'unread-conversations  - 4', 'my-tasks  - 4'] as const;

export const OLD_DASHBOARDS: Readonly<Record<string, readonly string[]>> = {
  'Business overview': [...LIVE_LINES, 'number contacts.new - 3', 'number opportunities.won-revenue - 3', 'number payments.collected - 3', 'number calendars.bookings - 3', 'line contacts.new - 8', 'pie contacts.new source 4', 'line opportunities.won-revenue - 6', 'bar calendars.bookings status 6'],
  Contacts: ['number contacts.new - 4', 'number sites.opt-ins - 4', 'number sites.form-submissions - 4', 'line contacts.new - 8', 'pie contacts.new source 4', 'table contacts.new ownerId 6', 'bar contacts.new utmCampaign 6', 'heatmap contacts.new source,ownerId 12'],
  Opportunities: ['number opportunities.won-revenue - 6', 'number contacts.new - 6', 'line opportunities.won-revenue - 12', 'table opportunities.won-revenue ownerId 6', 'pie opportunities.won-revenue source 6', 'bar opportunities.won-revenue pipelineId,ownerId 12'],
  Payments: ['number payments.collected - 4', 'number payments.count - 4', 'number payments.refunded - 4', 'line payments.collected - 12', 'bar payments.count - 6', 'line payments.refunded - 6'],
  Conversations: ['number conversations.messages-received - 3', 'number conversations.messages-sent - 3', 'number calls.count - 3', 'number calls.answer-rate - 3', 'line conversations.messages-received - 8', 'pie conversations.messages-received channel 4', 'bar calls.count status 6', 'table calls.count userId 6'],
  Calendars: ['number calendars.bookings - 6', 'number calendars.unique-bookers - 6', 'line calendars.bookings - 8', 'pie calendars.bookings status 4', 'table calendars.bookings calendarId 6', 'table calendars.bookings userId 6', 'heatmap calendars.bookings userId,status 12'],
  Reputation: ['number reputation.reviews - 3', 'number reputation.average-rating - 3', 'number reputation.reply-rate - 3', 'number reputation.reply-time - 3', 'line reputation.reviews - 8', 'pie reputation.reviews rating 4', 'bar reputation.reviews site 6', 'bar reputation.requests-sent - 6'],
  Ads: ['number ads.spend - 4', 'number ads.new-contacts - 4', 'number ads.cost-per-new-contact - 4', 'line ads.spend - 8', 'table ads.new-contacts campaignId 4', 'bar ads.spend campaignId 6', 'bar ads.new-contacts - 6'],
  'Sites and funnels': ['number sites.page-views - 3', 'number sites.unique-visitors - 3', 'number sites.opt-ins - 3', 'number sites.conversion-rate - 3', 'line sites.page-views - 8', 'funnel sites.page-views step 4', 'table sites.page-views pageId 6', 'bar sites.form-submissions formId 6'],
};

export const categoryOfRecipe = (type: string): string => (type.startsWith('informational:') ? type.slice('informational:'.length) : type);

export async function words(page: Page, max = 1500): Promise<string> {
  const text = await page.locator('body').innerText({ timeout: 3_000 }).catch(() => '');
  return text.replace(/\s+/g, ' ').trim().slice(0, max);
}

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

export async function opened(h: Harness, who: string, subAccount: string | null, at: string): Promise<Page> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(subAccount === null ? at : browser.path(subAccount, at));
  return page;
}

export async function close(page: Page): Promise<void> {
  await page.unrouteAll({ behavior: 'ignoreErrors' }).catch(() => undefined);
  await page.context().close().catch(() => undefined);
}

export async function shows(locator: ReturnType<Page['locator']>, timeout = WAIT): Promise<boolean> {
  return locator.first().waitFor({ state: 'visible', timeout }).then(
    () => true,
    () => false,
  );
}

const RAW_KEY = /\b(?:templates|snapshots|automation|money|marketing|ads|portal|tasks|settings|reputation|records|shell|conversations|sites|shared|core|account)\.[a-z][a-zA-Z-]*(?:\.[a-zA-Z-]+)*\b/;
const CRASH = /TypeError|ReferenceError|Cannot read propert|is not a function|\[object Object\]|\bundefined\b|\bNaN\b/;

export function rawKeysIn(text: string): string | null {
  return RAW_KEY.exec(text)?.[0] ?? null;
}

export async function pageHas(page: Page, text: string): Promise<boolean> {
  const end = Date.now() + WAIT;
  while (Date.now() < end) {
    if ((await words(page, 20_000)).includes(text)) return true;
    for (const field of await page.locator('input, textarea').all()) if ((await field.inputValue().catch(() => '')).includes(text)) return true;
    await sleep(300);
  }
  return false;
}

export async function tap(page: Page, testId: string): Promise<void> {
  try {
    await page.getByTestId(testId).first().click({ timeout: WAIT });
  } catch (error) {
    throw new Error(`no "${testId}" to press at ${page.url()}; the page says: ${await words(page, 1200)} (${String(error).slice(0, 200)})`, { cause: error });
  }
}

export async function library(page: Page, prefix: string): Promise<void> {
  const search = page.getByTestId(`${prefix}s-search`);
  if (!(await shows(search))) throw new Error(`the Template library (${prefix}s) did not open; the page says: ${await words(page)}`);
  const end = Date.now() + WAIT;
  while (Date.now() < end) {
    const settled = (await page.getByTestId(`${prefix}s-grid`).count()) + (await page.getByTestId(`${prefix}s-list`).count()) + (await page.getByTestId(`${prefix}s-empty`).count()) + (await page.getByTestId(`${prefix}s-no-match`).count());
    if (settled > 0) return;
    await sleep(200);
  }
}

export const sheet = (page: Page) => page.getByRole('dialog').last();

export async function cardNames(page: Page, prefix: string): Promise<string[]> {
  const names: string[] = [];
  for (const li of await page.locator(`[data-testid="${prefix}s-grid"] > li`).all()) {
    const id = (await li.getAttribute('data-testid')) ?? '';
    names.push(id.slice(prefix.length + 1));
  }
  return names;
}

export async function choose(page: Page, prefix: string, name: string): Promise<void> {
  const card = page.getByTestId(`${prefix}-use-${name}`).first();
  if (!(await shows(card))) throw new Error(`the library shows no card "${name}"; it shows ${JSON.stringify(await cardNames(page, prefix))}`);
  await card.click();
}

export function templateReads(page: Page): string[] {
  const asked: string[] = [];
  page.on('request', (r: Request) => {
    if (r.url().includes('/api/templates/list')) asked.push(`${decodeURIComponent(r.url())} ${r.postData() ?? ''}`);
  });
  return asked;
}

export async function sent(page: Page, tool: string, act: () => Promise<void>): Promise<{ status: number; body: Record<string, unknown>; answer: Record<string, unknown> }> {
  const at = `/api/${tool.split('.').join('/')}`;
  const request = page.waitForRequest((r) => new URL(r.url()).pathname === at && r.method() === 'POST', { timeout: WAIT });
  await act();
  const r = await request;
  const response = await r.response();
  const body = JSON.parse(r.postData() ?? '{}') as Record<string, unknown>;
  const answer = ((await response?.json().catch(() => ({}))) ?? {}) as Record<string, unknown>;
  return { status: response?.status() ?? 0, body, answer };
}

const dataOf = (answer: Record<string, unknown>): Record<string, unknown> => (answer['data'] && typeof answer['data'] === 'object' ? (answer['data'] as Record<string, unknown>) : answer);

export function must(broken: readonly string[], what: string): void {
  if (broken.length) throw new Error(`${what}:\n- ${broken.join('\n- ')}`);
}

const tagOf = () => newId().slice(-6);

function texts(value: unknown): string[] {
  const out: string[] = [];
  const walk = (v: unknown) => {
    if (typeof v === 'string') return;
    if (Array.isArray(v)) return v.forEach(walk);
    if (v && typeof v === 'object') {
      for (const [k, x] of Object.entries(v)) {
        if ((k === 'text' || k === 'label') && typeof x === 'string' && x.trim().length > 3) out.push(x.trim());
        else walk(x);
      }
    }
  };
  walk(value);
  return out;
}

export async function emailStartsFromEveryKind(h: Harness): Promise<void> {
  const f = await fixture(h);
  const acme = inSub(h, 'Acme');
  const { starters } = ok<{ starters: { id: string; name: string; document: { body: unknown } }[] }>(await acme.call('builder.starters.list', { kind: 'email' }), 'listing the email layouts');
  const broken: string[] = [];
  if (starters.length === 0) broken.push('builder.starters.list names no email layout to start from');
  const make = async (pick: string, name: string) => {
    const page = await opened(h, OWNER, 'Acme', 'email-templates');
    try {
      await tap(page, 'new-template');
      await page.getByTestId('template-name').fill(name);
      await tap(page, 'template-start-browse');
      await library(page, 'template');
      const names = await cardNames(page, 'template');
      for (const s of starters) if (!names.includes(s.name)) broken.push(`the email Start from library lacks the layout "${s.name}" (shows ${JSON.stringify(names)})`);
      if (!names.includes(f.saved.Acme.email.name)) broken.push(`the email Start from library lacks Acme's saved "${f.saved.Acme.email.name}"`);
      if (names.includes(f.saved.Birch.email.name)) broken.push(`the email Start from library in Acme shows Birch's "${f.saved.Birch.email.name}"`);
      const raw = rawKeysIn(await sheet(page).innerText());
      if (raw) broken.push(`the email library shows the raw key ${raw}`);
      await choose(page, 'template', pick);
      const field = (await page.getByTestId('template-start-name').innerText({ timeout: SHORT }).catch(() => '')).trim();
      if (field !== pick) broken.push(`after choosing "${pick}" the Start from field says "${field}"`);
      const made = await sent(page, 'email-templates.create', () => page.getByTestId('template-create').click());
      if (made.status >= 300) {
        broken.push(`creating from "${pick}" was refused (${made.status}): ${JSON.stringify(made.answer).slice(0, 300)}`);
        return null;
      }
      return made.body;
    } finally {
      await close(page);
    }
  };
  for (const s of starters) {
    const body = await make(s.name, `From ${s.name} ${tagOf()}`);
    if (!body) continue;
    const expected = texts(s.document.body);
    const got = JSON.stringify(body['document'] ?? null);
    if (expected.length === 0) broken.push(`the layout "${s.name}" has no words to compare`);
    for (const w of expected.slice(0, 4)) if (!got.includes(JSON.stringify(w).slice(1, -1))) broken.push(`an email template started from the layout "${s.name}" lacks its words "${w}" (sent ${got.slice(0, 300)})`);
  }
  const savedBody = await make(f.saved.Acme.email.name, `From saved ${tagOf()}`);
  if (savedBody) {
    if (!JSON.stringify(savedBody['document'] ?? null).includes('Book your tune-up this week.')) broken.push(`an email template started from Acme's saved template lacks its words (sent ${JSON.stringify(savedBody).slice(0, 300)})`);
    if (savedBody['subject'] !== 'Spring offer from Acme') broken.push(`an email template started from Acme's saved template, its subject left empty, has the subject ${JSON.stringify(savedBody['subject'])}, not the saved template's`);
  }
  must(broken, 'email Start from lost something');
}

export async function documentsStartFromEveryKind(h: Harness): Promise<void> {
  const f = await fixture(h);
  const broken: string[] = [];
  const editorFrom = async (pick: string, title: string) => {
    const page = await opened(h, OWNER, 'Acme', 'payments/documents/templates/new');
    try {
      await tap(page, 'starters');
      await library(page, 'template');
      const names = await cardNames(page, 'template');
      for (const s of OLD_DOCUMENT_STARTERS) if (!names.includes(s.title)) broken.push(`the document editor's Start from lacks the starter "${s.title}" (shows ${JSON.stringify(names)})`);
      if (!names.includes(f.saved.Acme.document.name)) broken.push(`the document editor's Start from lacks Acme's saved "${f.saved.Acme.document.name}"`);
      if (names.includes(f.saved.Birch.document.name)) broken.push(`the document editor's Start from in Acme shows Birch's "${f.saved.Birch.document.name}"`);
      const twice = [...new Set(names.filter((n, i) => names.indexOf(n) !== i))];
      if (twice.length) {
        const listed = (await cardsOf(inSub(h, 'Acme'), 'document')).map((c) => `${c.source}:${c.name}`);
        broken.push(`the document editor's Start from shows ${JSON.stringify(twice)} twice (templates.list document answers ${JSON.stringify(listed)})`);
      }
      await choose(page, 'template', pick);
      await sleep(500);
      const said = await words(page, 6000);
      const made = await sent(page, 'payments.documents.templates.create', () => page.getByTestId('template-save').click());
      if (made.status >= 300) broken.push(`saving the document started from "${pick}" was refused (${made.status}): ${JSON.stringify(made.answer).slice(0, 300)}`);
      else {
        const id = (dataOf(made.answer)['id'] ?? (dataOf(made.answer)['template'] as { id?: string } | undefined)?.id) as string | undefined;
        if (id) await inSub(h, 'Acme').call('payments.documents.templates.delete', { id });
      }
      return { said, body: made.body, title };
    } finally {
      await close(page);
    }
  };
  for (const s of OLD_DOCUMENT_STARTERS) {
    const got = await editorFrom(s.title, s.title);
    const json = JSON.stringify(got.body);
    for (const w of s.words) {
      if (!got.said.includes(w)) broken.push(`the editor started from "${s.title}" does not show "${w}"; it shows: ${got.said.slice(0, 400)}`);
      if (!json.includes(w)) broken.push(`the document saved from the starter "${s.title}" lacks "${w}"`);
    }
    if (got.body['title'] !== s.title) broken.push(`the document saved from the starter "${s.title}" is titled ${JSON.stringify(got.body['title'])}`);
  }
  const saved = await editorFrom(f.saved.Acme.document.name, f.saved.Acme.document.name);
  if (!saved.said.includes('Service agreement')) broken.push(`the editor started from Acme's saved document does not show its heading "Service agreement"; it shows: ${saved.said.slice(0, 300)}`);
  if (saved.body['title'] !== f.saved.Acme.document.name) broken.push(`the document saved from Acme's saved template is titled ${JSON.stringify(saved.body['title'])}`);

  const page = await opened(h, OWNER, 'Acme', 'payments?type=documents');
  try {
    await tap(page, 'new-documents');
    await tap(page, 'document-template-browse');
    await library(page, 'template');
    const names = await cardNames(page, 'template');
    if (!names.includes(f.saved.Acme.document.name)) broken.push(`the new-document dialog's library lacks Acme's saved "${f.saved.Acme.document.name}" (shows ${JSON.stringify(names)})`);
    for (const s of OLD_DOCUMENT_STARTERS) if (names.includes(s.title)) broken.push(`the new-document dialog's library offers the starter "${s.title}", which no document is made from until written`);
    await choose(page, 'template', f.saved.Acme.document.name);
    const field = (await page.getByTestId('document-template-name').innerText({ timeout: SHORT }).catch(() => '')).trim();
    if (field !== f.saved.Acme.document.name) broken.push(`the new-document dialog's template field says "${field}" after choosing "${f.saved.Acme.document.name}"`);
  } finally {
    await close(page);
  }
  must(broken, 'documents Start from lost something');
}

const widgetLine = (w: { type: string; metric: string | null; breakdowns?: string[]; layout?: { w: number } }) => `${w.type} ${w.metric ?? ''} ${(w.breakdowns ?? []).length ? (w.breakdowns ?? []).join(',') : '-'} ${w.layout?.w ?? ''}`;
const sorted = (xs: readonly string[]) => [...xs].sort();

export async function dashboardsFromEveryTemplate(h: Harness): Promise<void> {
  const f = await fixture(h);
  const acme = inSub(h, 'Acme');
  const readable = new Set(ok<{ metrics: { key: string }[] }>(await acme.call('metrics.list', {}), 'listing the readable Metrics').metrics.map((m) => m.key));
  const saved = (await cardsOf(acme, 'dashboard')).filter((c) => c.source === 'saved');
  const harbor = saved.find((c) => c.id === f.dashboards.harbor);
  const broken: string[] = [];
  if (!harbor) broken.push("templates.list dashboard lacks Harbor's saved dashboard template");
  const make = async (pick: string) => {
    const page = await opened(h, OWNER, 'Acme', 'home');
    try {
      await tap(page, 'new-dashboard');
      await page.getByTestId('dashboard-dialog').waitFor({ state: 'visible', timeout: WAIT });
      await page.getByTestId('dashboard-dialog').getByTestId('dashboard-template-browse').click({ timeout: WAIT });
      await library(page, 'template');
      const names = await cardNames(page, 'template');
      for (const name of Object.keys(OLD_DASHBOARDS)) if (!names.includes(name)) broken.push(`the New dashboard library lacks the ready-made "${name}" (shows ${JSON.stringify(names)})`);
      if (harbor && !names.includes(harbor.name)) broken.push(`the New dashboard library lacks the Account's saved "${harbor.name}"`);
      if (names.some((n) => n.startsWith('Kestrel overview'))) broken.push("the New dashboard library in Harbor's Acme shows Kestrel's dashboard template");
      if (pick === 'Business overview') {
        const card = ((await page.getByTestId('template-Business overview').first().innerText().catch(() => '')) || '').replace(/\s+/g, ' ');
        if (!card.includes('New Contacts, Won revenue')) broken.push(`the Business overview card does not preview its widgets' titles: "${card}"`);
        if (/(^|[^,]), ,|,\s*,|undefined|null/.test(card)) broken.push(`the Business overview card previews an empty or missing title: "${card}"`);
      }
      await choose(page, 'template', pick);
      const name = `${pick} ${tagOf()}`;
      await page.getByTestId('dashboard-name').fill(name);
      const made = await sent(page, 'dashboards.create', () => page.getByTestId('dashboard-create').click());
      if (made.status >= 300) {
        broken.push(`making a dashboard from "${pick}" was refused (${made.status}): ${JSON.stringify(made.answer).slice(0, 300)}`);
        return null;
      }
      return made.body as { widgets?: { type: string; metric: string | null; breakdowns?: string[]; layout?: { w: number } }[] };
    } finally {
      await close(page);
    }
  };
  for (const [name, old] of Object.entries(OLD_DASHBOARDS)) {
    const body = await make(name);
    if (!body) continue;
    const expected = sorted(old.filter((line) => (line.split(' ')[1] ?? '') === '' || readable.has(line.split(' ')[1] ?? '')));
    const got = sorted((body.widgets ?? []).map(widgetLine));
    if (JSON.stringify(got) !== JSON.stringify(expected)) broken.push(`a dashboard made from "${name}" holds ${JSON.stringify(got)}, not as before ${JSON.stringify(expected)}`);
  }
  if (harbor) {
    const tpl = ok<{ templates: { id: string; widgets: unknown[] }[] }>(await acme.call('dashboard-templates.list', {}), 'listing the dashboard templates').templates.find((x) => x.id === harbor.id);
    const body = await make(harbor.name);
    if (body && (body.widgets ?? []).length !== (tpl?.widgets.length ?? -1)) broken.push(`a dashboard made from the saved "${harbor.name}" holds ${(body.widgets ?? []).length} widgets, the template ${tpl?.widgets.length}`);
    if (body && !JSON.stringify(body.widgets).includes('contacts.new')) broken.push(`a dashboard made from the saved "${harbor.name}" lacks its New Contacts widget: ${JSON.stringify(body.widgets)}`);
  }
  must(broken, 'New dashboard lost something');
}

interface Recipe {
  id: string;
  name: string;
  type: string;
  description: string;
}

export async function workflowsFromEveryCategory(h: Harness): Promise<void> {
  const acme = inSub(h, 'Acme');
  const { recipes } = ok<{ recipes: Recipe[] }>(await acme.call('workflows.recipes.list', {}), 'listing the ready-made workflows');
  const categories = [...new Set(recipes.map((r) => categoryOfRecipe(r.type)))];
  const broken: string[] = [];
  if (categories.length < 2) broken.push(`workflows.recipes.list answers ${categories.length} categories`);
  for (const category of categories) {
    const r = recipes.find((x) => categoryOfRecipe(x.type) === category);
    if (!r) continue;
    const page = await opened(h, OWNER, 'Acme', 'automation');
    try {
      await tap(page, 'create-workflow');
      await tap(page, 'create-from-template');
      await library(page, 'workflow-template');
      const all = await cardNames(page, 'workflow-template');
      for (const x of recipes) if (!all.includes(x.name)) broken.push(`the workflow library lacks "${x.name}"`);
      const text = await sheet(page).innerText();
      if (/recipe/i.test(text)) broken.push(`the workflow library says "recipe": ${text.slice(0, 300)}`);
      const raw = rawKeysIn(text);
      if (raw) broken.push(`the workflow library shows the raw key ${raw}`);
      const box = page.getByTestId(`workflow-templates-category-${category}`);
      if (!(await shows(box, SHORT))) {
        broken.push(`the workflow library has no category "${category}" (it says ${text.slice(0, 300)})`);
        continue;
      }
      await box.click();
      await sleep(200);
      const inIt = await cardNames(page, 'workflow-template');
      const own = recipes.filter((x) => categoryOfRecipe(x.type) === category).map((x) => x.name);
      if (JSON.stringify(sorted(inIt)) !== JSON.stringify(sorted(own))) broken.push(`the category "${category}" shows ${JSON.stringify(inIt)}, not its own ${JSON.stringify(own)}`);
      await choose(page, 'workflow-template', r.name);
      const dialog = page.getByTestId('create-workflow-dialog');
      if (!(await shows(dialog, SHORT))) {
        broken.push(`choosing "${r.name}" opened no name dialog; the page says: ${await words(page)}`);
        continue;
      }
      const name = `${r.name} ${tagOf()}`;
      const initial = await page.locator('#create-workflow-dialog-name').inputValue();
      if (initial !== r.name) broken.push(`the name dialog for "${r.name}" starts with "${initial}"`);
      await page.locator('#create-workflow-dialog-name').fill(name);
      const made = await sent(page, 'workflows.create', () => page.getByTestId('create-workflow-dialog-submit').click());
      if (made.status >= 300) broken.push(`making a workflow from "${r.name}" was refused: ${JSON.stringify(made.answer).slice(0, 300)}`);
      else if (made.body['type'] !== r.type || made.body['from'] === undefined) broken.push(`a workflow made from "${r.name}" was sent as type ${JSON.stringify(made.body['type'])} with${made.body['from'] === undefined ? 'out' : ''} its definition`);
    } finally {
      await close(page);
    }
  }
  must(broken, 'workflows From a template lost something');
}

export async function customObjectsFromTemplates(h: Harness): Promise<void> {
  const acme = inSub(h, 'Acme');
  const { templates } = ok<{ templates: { id: string; name: string; singular: string; plural: string }[] }>(await acme.call('custom-objects.templates.list', {}), 'listing the object templates');
  const broken: string[] = [];
  const page = await opened(h, OWNER, 'Acme', 'settings/objects');
  try {
    await tap(page, 'new-object');
    await tap(page, 'object-template-browse');
    await library(page, 'template');
    const names = await cardNames(page, 'template');
    for (const t of templates) if (!names.includes(t.name)) broken.push(`the custom object library lacks "${t.name}" (shows ${JSON.stringify(names)})`);
    const t = templates[0];
    if (t) {
      await choose(page, 'template', t.name);
      const singular = await page.locator('#object-singular').inputValue();
      const plural = await page.locator('#object-plural').inputValue();
      if (singular !== t.singular || plural !== t.plural) broken.push(`choosing "${t.name}" fills ${singular}/${plural}, not ${t.singular}/${t.plural}`);
      const made = await sent(page, 'custom-objects.create', () => page.getByTestId('dialog-submit').click());
      if (made.status >= 300 || made.body['templateId'] !== t.id) broken.push(`Add from "${t.name}" sent ${JSON.stringify(made.body)} and got ${made.status}`);
    }
  } finally {
    await close(page);
  }
  must(broken, 'custom objects lost a template');
}

export async function projectsFromSavedAndShared(h: Harness): Promise<void> {
  const f = await fixture(h);
  const acme = inSub(h, 'Acme');
  const cards = await cardsOf(acme, 'project');
  const linked = cards.find((c) => c.id === f.linked.project);
  const broken: string[] = [];
  if (!linked) broken.push("templates.list project lacks Acme's linked copy of Harbor's Project template");
  for (const [pick, task] of [[f.saved.Acme.project.name, 'Spring kick-off'], ...(linked ? [[linked.name, 'Kick-off call']] : [])] as [string, string][]) {
    const page = await opened(h, OWNER, 'Acme', 'tasks?view=projects');
    try {
      await tap(page, 'from-template');
      await library(page, 'template');
      const names = await cardNames(page, 'template');
      if (names.includes(f.saved.Birch.project.name)) broken.push(`the Project library in Acme shows Birch's "${f.saved.Birch.project.name}"`);
      await choose(page, 'template', pick);
      const name = `From ${pick.slice(0, 20)} ${tagOf()}`;
      const box = page.locator('#from-template-name');
      if (!(await shows(box, SHORT))) {
        broken.push(`choosing the Project template "${pick}" opened nothing; the page says: ${await words(page)}`);
        continue;
      }
      await box.fill(name);
      const made = await sent(page, 'projects.create-from-template', () => page.getByTestId('from-template-submit').click());
      if (made.status >= 300) {
        broken.push(`starting a Project from "${pick}" was refused: ${JSON.stringify(made.answer).slice(0, 300)}`);
        continue;
      }
      await page.waitForURL(/\/tasks\/projects\//, { timeout: WAIT }).catch(() => undefined);
      if (!(await shows(page.getByText(task), WAIT))) broken.push(`the Project started from "${pick}" does not show its task "${task}"; the page says: ${await words(page)}`);
    } finally {
      await close(page);
    }
  }
  must(broken, 'Projects From template lost something');
}

export async function socialFromSavedAndShared(h: Harness): Promise<void> {
  const f = await fixture(h);
  const acme = inSub(h, 'Acme');
  const cards = await cardsOf(acme, 'social');
  const linked = cards.find((c) => c.id === f.linked.social);
  const broken: string[] = [];
  if (!linked) broken.push("templates.list social lacks Acme's linked copy of Harbor's Campaign template");
  for (const [pick, text] of [[f.saved.Acme.social.name, 'Spring tune-ups are 10% off this week.'], ...(linked ? [[linked.name, 'Tip: book your spring tune-up before the rush.']] : [])] as [string, string][]) {
    const page = await opened(h, OWNER, 'Acme', 'marketing?type=templates');
    try {
      await tap(page, 'campaign-templates-library');
      await library(page, 'template');
      const names = await cardNames(page, 'template');
      if (names.includes(f.saved.Birch.social.name)) broken.push(`the social library in Acme shows Birch's "${f.saved.Birch.social.name}"`);
      const used = await sent(page, 'campaign-templates.use', () => choose(page, 'template', pick));
      if (used.status >= 300) {
        broken.push(`starting a post from "${pick}" was refused: ${JSON.stringify(used.answer).slice(0, 300)}`);
        continue;
      }
      await page.waitForURL(/\/marketing\/posts\//, { timeout: WAIT }).catch(() => undefined);
      if (!/\/marketing\/posts\//.test(page.url())) broken.push(`starting a post from "${pick}" did not open the post (at ${page.url()})`);
      if (!JSON.stringify(dataOf(used.answer)).includes(text) && !(await shows(page.getByText(text), SHORT))) broken.push(`the post started from "${pick}" does not hold "${text}"; the page says: ${await words(page)}`);
    } finally {
      await close(page);
    }
  }
  must(broken, 'social From templates lost something');
}

export async function certificatesFromSaved(h: Harness): Promise<void> {
  const f = await fixture(h);
  const broken: string[] = [];
  const page = await opened(h, OWNER, 'Acme', 'memberships/certificates');
  try {
    await tap(page, 'certificate-issue');
    await tap(page, 'issue-template-browse');
    await library(page, 'template');
    const names = await cardNames(page, 'template');
    if (!names.includes(f.saved.Acme.certificate.name)) broken.push(`the certificate library lacks Acme's "${f.saved.Acme.certificate.name}" (shows ${JSON.stringify(names)})`);
    if (names.includes(f.saved.Birch.certificate.name)) broken.push(`the certificate library in Acme shows Birch's "${f.saved.Birch.certificate.name}"`);
    await choose(page, 'template', f.saved.Acme.certificate.name);
    const field = (await page.getByTestId('issue-template-name').innerText({ timeout: SHORT }).catch(() => '')).trim();
    if (field !== f.saved.Acme.certificate.name) broken.push(`the Issue dialog's template says "${field}" after choosing "${f.saved.Acme.certificate.name}"`);
  } finally {
    await close(page);
  }
  must(broken, 'certificates lost something');
}

export async function widgetsWithLivePreview(h: Harness): Promise<void> {
  const acme = inSub(h, 'Acme');
  const out = ok<{ templates: { id: string; name: string }[] }>(await acme.call('review-widgets.templates.list', {}), 'listing the widget templates');
  const broken: string[] = [];
  const page = await opened(h, OWNER, 'Acme', 'reputation/widgets');
  try {
    await tap(page, 'widget-templates-library');
    await library(page, 'template');
    const names = await cardNames(page, 'template');
    for (const t of out.templates) if (!names.includes(t.name)) broken.push(`the widget library lacks "${t.name}" (shows ${JSON.stringify(names)})`);
    const first = out.templates[0];
    if (first) {
      await page.getByTestId(`template-preview-${first.name}`).click({ force: true, timeout: WAIT });
      const preview = page.getByTestId('template-preview');
      if (!(await shows(preview))) broken.push(`Preview of "${first.name}" opened nothing`);
      else if (!(await shows(preview.getByTestId('widget-preview-frame')))) broken.push(`Preview of "${first.name}" draws no live widget; it says: ${await preview.innerText()}`);
      await tap(page, 'template-preview-choose');
      if (await shows(page.getByTestId('templates-search'), 2_000)) broken.push('Choose in the preview left the library open');
    }
  } finally {
    await close(page);
  }
  must(broken, 'Review widgets lost something');
}

export async function sitesFromTemplate(h: Harness): Promise<void> {
  const acme = inSub(h, 'Acme');
  const funnels = await cardsOf(acme, 'funnel');
  const broken: string[] = [];
  const first = funnels[0];
  if (!first) broken.push('templates.list funnel answers no template');
  const page = await opened(h, OWNER, 'Acme', 'sites');
  try {
    if (first) {
      await tap(page, 'create-project');
      await tap(page, 'choice-manual');
      await tap(page, 'create-project-next');
      await tap(page, 'create-type-funnel');
      await page.getByTestId('create-project-name').fill(`Spring funnel ${tagOf()}`);
      await tap(page, 'create-project-start');
      await page.getByRole('option', { name: 'A template' }).click({ timeout: WAIT });
      await tap(page, 'create-project-template-browse');
      await library(page, 'template');
      const names = await cardNames(page, 'template');
      for (const c of funnels) if (!names.includes(c.name)) broken.push(`the funnel library lacks "${c.name}"`);
      await choose(page, 'template', first.name);
      await page.getByTestId('create-type-website').click();
      const cleared = (await page.getByTestId('create-project-template-name').innerText({ timeout: SHORT }).catch(() => '')).trim();
      if (cleared === first.name) broken.push(`after switching to a website the template field still names the funnel template "${first.name}"`);
      await page.getByTestId('create-type-funnel').click();
      await tap(page, 'create-project-template-browse');
      await library(page, 'template');
      await choose(page, 'template', first.name);
      const made = await sent(page, 'sites.projects.create', () => page.getByTestId('create-project-submit').click());
      const start = made.body['start'] as { kind?: string; templateId?: string } | undefined;
      if (made.status >= 300 || start?.kind !== 'template' || start.templateId !== first.id) broken.push(`creating from "${first.name}" sent ${JSON.stringify(made.body)} and got ${made.status}`);
    }
  } finally {
    await close(page);
  }
  must(broken, 'Sites lost something');
}

export async function snapshotStarters(h: Harness, part: 'copy' | 'words'): Promise<void> {
  const wordsBroken: string[] = [];
  const owner = acct(h);
  const { starters } = ok<{ starters: { id: string; name: string }[] }>(await owner.call('snapshots.starters.list', {}), 'listing the starters');
  const broken: string[] = [];
  const page = await opened(h, OWNER, null, '/agency/snapshots');
  try {
    const section = page.getByTestId('snapshot-starters');
    if (await shows(section)) {
      const text = await section.innerText();
      if (/template/i.test(text)) wordsBroken.push(`the Snapshots page's starters section says "template": ${text}`);
    }
    await tap(page, 'snapshot-starters-browse');
    await library(page, 'snapshot-starter');
    const names = await cardNames(page, 'snapshot-starter');
    for (const s of starters) if (!names.includes(s.name)) broken.push(`the starter library lacks "${s.name}" (shows ${JSON.stringify(names)})`);
    const said = (where: string, text: string) => {
      const found = /[^.\s]*template[^.\s]*/i.exec(text);
      if (found) wordsBroken.push(`starter Snapshots ${where} say "${found[0]}": ${text.replace(/\s+/g, ' ').slice(0, 400)}`);
      const raw = rawKeysIn(text);
      if (raw) wordsBroken.push(`starter Snapshots ${where} show the raw key ${raw}`);
    };
    said('in the grid', await sheet(page).innerText());
    const labels: string[] = [];
    for (const named of await sheet(page).locator('[aria-label]').all()) labels.push((await named.getAttribute('aria-label')) ?? '');
    const accessible = labels.join(' | ');
    said('in their controls\' names', accessible);
    await page.getByTestId('snapshot-starters-layout-list').click();
    said('in the list', await sheet(page).innerText());
    const tableLabel = (await page.getByTestId('snapshot-starters-list').getAttribute('aria-label').catch(() => null)) ?? '';
    said("in the list's name", tableLabel);
    await page.getByTestId('snapshot-starters-search').fill('zzqx nothing');
    said('with nothing found', await sheet(page).innerText());
    await page.getByTestId('snapshot-starters-search').fill('');
    await page.getByTestId('snapshot-starters-layout-grid').click();
    const first = starters[0];
    if (first) {
      const before = JSON.stringify(ok(await owner.call('snapshots.list', {}), 'listing the Snapshots')).split(first.name).length;
      await choose(page, 'snapshot-starter', first.name);
      const chosen = page.getByTestId('snapshot-starter-chosen');
      if (!(await shows(chosen))) broken.push(`choosing the starter "${first.name}" opened nothing`);
      else {
        said('once chosen', await chosen.innerText());
        await page.getByTestId('snapshot-starter-copy').click();
        let after = before;
        for (let i = 0; i < 50 && after === before; i++) {
          await sleep(200);
          after = JSON.stringify(ok(await owner.call('snapshots.list', {}), 'listing the Snapshots')).split(first.name).length;
        }
        if (after === before) broken.push(`Copy of the starter "${first.name}" made no Snapshot`);
      }
    }
  } finally {
    await close(page);
  }
  if (part === 'words') must(wordsBroken, 'starter Snapshots say template');
  else must(broken, 'starter Snapshots lost something');
}

export async function adLibraryExtras(h: Harness): Promise<void> {
  const f = await fixture(h);
  const acme = inSub(h, 'Acme');
  const { adAccounts } = ok<{ adAccounts: { id: string; name: string; network: string }[] }>(await acme.call('ad-accounts.list', {}), 'listing the ad accounts');
  const account = adAccounts[0];
  const name = f.saved.Acme.ad.name;
  const broken: string[] = [];
  if (!account) throw new Error('Acme has no ad account');
  const page = await opened(h, OWNER, 'Acme', 'marketing/ads');
  try {
    await tap(page, 'ads-create');
    await page.getByTestId(`ads-create-network-${account.network}`).getByTestId(`ads-create-account-${account.name}`).click({ timeout: WAIT });
    await tap(page, 'ads-create-next');
    await tap(page, 'ads-create-start-template');
    await tap(page, 'ads-create-go');
    await library(page, 'ads-template');
    const names = await cardNames(page, 'ads-template');
    if (!names.includes(name)) broken.push(`the ad library lacks Acme's "${name}" (shows ${JSON.stringify(names)})`);
    if (names.includes(f.saved.Birch.ad.name)) broken.push(`the ad library in Acme shows Birch's "${f.saved.Birch.ad.name}"`);
    const goal = page.getByTestId('ads-templates-objective-leads');
    if (!(await shows(goal, SHORT))) broken.push(`the ad library has no Leads goal filter; it says ${(await sheet(page).innerText()).slice(0, 300)}`);
    else {
      await goal.click();
      if (!(await cardNames(page, 'ads-template')).includes(name)) broken.push(`the Leads goal hides "${name}", a leads template`);
      await goal.click();
    }
    const heart = page.getByTestId(`ads-template-favourite-${name}`);
    const fav = await sent(page, 'ad-templates.update', () => heart.click()).catch((e: unknown) => ({ status: 0, body: {}, answer: { error: String(e) } }));
    if (fav.status === 0 || fav.status >= 300) broken.push(`the heart on "${name}" sent no favourite (${JSON.stringify(fav.answer).slice(0, 200)})`);
    else {
      await tap(page, 'ads-templates-view-favourites');
      await sleep(300);
      if (!(await cardNames(page, 'ads-template')).includes(name)) broken.push(`Favourites does not show "${name}" after its heart`);
      await page.getByTestId('ads-templates-view-all').click();
    }
    await page.getByTestId('ads-templates-layout-list').click();
    const row = page.getByTestId(`ads-template-row-${name}`);
    if (!(await shows(row, SHORT))) broken.push(`the list layout has no row "${name}"`);
    else {
      const text = await row.innerText();
      if (!/lead/i.test(text)) broken.push(`the list row of "${name}" names no goal: ${text}`);
      await page.getByTestId(`ads-template-row-use-${name}`).click();
      await page.waitForURL(/\/marketing\/ad-campaigns\//, { timeout: WAIT }).catch(() => undefined);
      if (!/\/marketing\/ad-campaigns\//.test(page.url())) broken.push(`starting from the row "${name}" opened no Ad campaign; the page says: ${await words(page)}`);
    }
  } finally {
    await close(page);
  }
  must(broken, 'the ad library lost an extra');
}

export type SaveKind = 'ad' | 'social' | 'project' | 'dashboard';

interface SaveSurface {
  open: (page: Page) => Promise<string>;
  at: (h: Harness) => Promise<string>;
  count: (h: Harness, name: string) => Promise<number>;
  type: 'ad' | 'social' | 'project' | 'dashboard';
}

const countNamed = async (d: Driver, tool: string, key: string, name: string): Promise<number> => {
  const out = await d.call(tool, {});
  if (!out.ok) throw new Error(`${tool}: ${said(out)}`);
  return ((out.data as Record<string, { name: string }[]>)[key] ?? []).filter((t) => t.name === name).length;
};

const SAVES: Record<SaveKind, SaveSurface> = {
  ad: {
    type: 'ad',
    at: () => Promise.resolve('marketing/ads'),
    open: async (page) => {
      const f = await fixtureOfPage(page);
      const row = page.getByTestId('ads-campaign-row').filter({ hasText: `Acme check-up ${f}` });
      await row.getByTestId('ads-campaign-menu').click({ timeout: WAIT });
      await tap(page, 'ads-campaign-template');
      return 'ads-template';
    },
    count: (h, name) => countNamed(inSub(h, 'Acme'), 'ad-templates.list', 'templates', name),
  },
  social: {
    type: 'social',
    at: async (h) => {
      const f = await fixture(h);
      const post = ok<{ id: string }>(await inSub(h, 'Acme').call('campaign-templates.use', { id: f.saved.Acme.social.id }), 'starting a post');
      return `marketing/posts/${post.id}`;
    },
    open: async (page) => {
      await tap(page, 'post-template');
      return 'template';
    },
    count: (h, name) => countNamed(inSub(h, 'Acme'), 'campaign-templates.list', 'templates', name),
  },
  project: {
    type: 'project',
    at: async (h) => {
      const f = await fixture(h);
      const made = ok<{ project: { id: string } }>(await inSub(h, 'Acme').call('projects.create-from-template', { templateId: f.saved.Acme.project.id, name: `Spring project ${tagOf()}` }), 'starting a Project');
      return `tasks/projects/${made.project.id}`;
    },
    open: async (page) => {
      await tap(page, 'save-template');
      return 'save-template';
    },
    count: (h, name) => countNamed(inSub(h, 'Acme'), 'projects.templates.list', 'templates', name),
  },
  dashboard: {
    type: 'dashboard',
    at: async (h) => {
      const made = ok<{ id: string }>(await inSub(h, 'Acme').call('dashboards.create', { name: `Spring board ${tagOf()}`, widgets: [{ type: 'number', title: 'New Contacts', metric: 'contacts.new' }] }), 'making a dashboard');
      void made;
      return 'home';
    },
    open: async (page) => {
      await tap(page, 'dashboard-menu');
      await page.getByRole('menu').getByTestId('dashboard-template').click({ timeout: WAIT });
      return 'dashboard-template';
    },
    count: (h, name) => countNamed(inSub(h, 'Acme'), 'dashboard-templates.list', 'templates', name),
  },
};

const pageTags = new WeakMap<Page, string>();
const fixtureOfPage = (page: Page): Promise<string> => Promise.resolve(pageTags.get(page) ?? '');

const LIBRARY_AT: Record<SaveKind, { at: string; open: (page: Page) => Promise<void>; prefix: string }> = {
  ad: { at: 'marketing/ads', open: () => Promise.resolve(), prefix: 'template' },
  social: { at: 'marketing?type=templates', open: (page) => tap(page, 'campaign-templates-library'), prefix: 'template' },
  project: { at: 'tasks?view=projects', open: (page) => tap(page, 'from-template'), prefix: 'template' },
  dashboard: {
    at: 'home',
    open: async (page) => {
      await tap(page, 'new-dashboard');
      await page.getByTestId('dashboard-dialog').getByTestId('dashboard-template-browse').click({ timeout: WAIT });
    },
    prefix: 'template',
  },
};

async function inLibrary(h: Harness, kind: SaveKind, name: string): Promise<boolean> {
  if (kind === 'ad') return (await cardsOf(inSub(h, 'Acme'), 'ad')).some((c) => c.name === name);
  const where = LIBRARY_AT[kind];
  const page = await opened(h, OWNER, 'Acme', where.at);
  try {
    await where.open(page);
    await library(page, where.prefix);
    return (await cardNames(page, where.prefix)).includes(name);
  } finally {
    await close(page);
  }
}

export async function savesOnceAndUndoes(h: Harness, kind: SaveKind): Promise<void> {
  const f = await fixture(h);
  const surface = SAVES[kind];
  const broken: string[] = [];
  const at = await surface.at(h);
  const save = async (page: Page, name: string) => {
    const prefix = await surface.open(page);
    const dialog = page.getByTestId(`${prefix}-dialog`);
    if (!(await shows(dialog))) throw new Error(`Save as template on the ${kind} opened no dialog; the page says: ${await words(page)}`);
    const box = dialog.getByTestId(`${prefix}-name`);
    await box.fill(name);
    await box.press('Enter');
    await dialog.getByTestId(`${prefix}-save`).dblclick({ timeout: 2_000 }).catch(() => undefined);
    const toast = page.getByTestId('toast');
    if (!(await shows(toast))) broken.push(`saving the ${kind} as a template showed no toast; the page says: ${await words(page)}`);
    return toast;
  };
  const undone = `Undone ${kind} ${tagOf()}`;
  const page = await opened(h, OWNER, 'Acme', at);
  pageTags.set(page, f.tag);
  try {
    const toast = await save(page, undone);
    const toastText = (await toast.innerText().catch(() => '')).trim();
    if (rawKeysIn(toastText)) broken.push(`the ${kind}'s save toast shows a raw key: ${toastText}`);
    const undo = toast.getByRole('button', { name: 'Undo' });
    const canUndo = await shows(undo, SHORT);
    const saved = await surface.count(h, undone);
    if (saved !== 1) broken.push(`Save as template on the ${kind}, pressed with Enter and twice, kept ${saved} templates named "${undone}"`);
    if (!canUndo) broken.push(`the ${kind}'s save toast offers no Undo: "${toastText}"`);
    else {
      await undo.click();
      let left = await surface.count(h, undone);
      for (let i = 0; i < 25 && left > 0; i++) {
        await sleep(200);
        left = await surface.count(h, undone);
      }
      if (left !== 0) broken.push(`Undo of the ${kind}'s Save as template left ${left} named "${undone}"`);
      else if (await inLibrary(h, kind, undone)) broken.push(`the ${kind} template "${undone}" still shows in its library after Undo`);
    }
  } finally {
    await close(page);
  }
  const kept = `Kept ${kind} ${tagOf()}`;
  const again = await opened(h, OWNER, 'Acme', at);
  pageTags.set(again, f.tag);
  try {
    await save(again, kept);
    let count = 0;
    for (let i = 0; i < 25 && count === 0; i++) {
      await sleep(200);
      count = await surface.count(h, kept);
    }
    if (count !== 1) broken.push(`Save as template on the ${kind} kept ${count} templates named "${kept}"`);
  } finally {
    await close(again);
  }
  if (!(await inLibrary(h, kind, kept))) broken.push(`the ${kind} template "${kept}" does not show in its library after saving`);
  must(broken, `Save as template on the ${kind}`);
}

export async function agencyPageKeepsToReach(h: Harness): Promise<void> {
  const f = await fixture(h);
  const broken: string[] = [];
  const acme = sub(h, 'Acme');
  const birch = sub(h, 'Birch');
  const kestrel = sub(h, 'Kestrel');
  const look = async (who: string, query: string) => {
    const page = await opened(h, who, null, `/agency/templates?${query}`);
    const asked = templateReads(page);
    await page.getByTestId('agency-templates').waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
    await sleep(1_500);
    return { page, asked };
  };
  {
    const { page } = await look(OWNER, `type=email&client=${acme}`);
    try {
      await library(page, 'agency-template');
      const names = await cardNames(page, 'agency-template');
      if (!names.includes(f.saved.Acme.email.name) || names.includes(f.saved.Birch.email.name)) broken.push(`?client=Acme shows ${JSON.stringify(names)}`);
      await tap(page, 'agency-templates-client');
      await page.getByRole('option', { name: 'Birch', exact: true }).click({ timeout: WAIT });
      await page.waitForURL((u) => u.searchParams.get('client') === birch, { timeout: WAIT }).catch(() => undefined);
      await library(page, 'agency-template');
      await sleep(500);
      const after = await cardNames(page, 'agency-template');
      if (!after.includes(f.saved.Birch.email.name) || after.includes(f.saved.Acme.email.name)) broken.push(`switching the client to Birch shows ${JSON.stringify(after)}`);
      if (new URL(page.url()).searchParams.get('type') !== 'email') broken.push(`switching the client lost the type: ${page.url()}`);
    } finally {
      await close(page);
    }
  }
  const nothing = async (who: string, label: string, query: string, outside: string, names: readonly string[]) => {
    const { page, asked } = await look(who, query);
    try {
      const text = await words(page, 4000);
      for (const n of names) if (text.includes(n)) broken.push(`${label}: the page shows "${n}"`);
      const leaked = asked.filter((a) => a.includes(outside));
      if (leaked.length) broken.push(`${label}: the page asked templates.list for the Sub-account outside reach: ${leaked[0]}`);
      if (!(await shows(page.getByTestId('agency-templates-pick'), SHORT)) && !(await shows(page.getByTestId('agency-templates-no-clients'), 1_000))) broken.push(`${label}: the page does not ask for a Sub-account; it says ${text.slice(0, 300)}`);
    } finally {
      await close(page);
    }
  };
  await nothing(OWNER, "Harbor's Owner naming Kestrel's Sub-account", `type=email&client=${kestrel}`, kestrel, []);
  await nothing('Lee', 'Lee (Birch and Cedar) naming Acme', `type=email&client=${acme}`, acme, [f.saved.Acme.email.name]);
  await nothing(KESTREL, "Kestrel's Owner naming Acme", `type=social&client=${acme}`, acme, [f.saved.Acme.social.name]);
  {
    const { page } = await look(KESTREL, 'type=dashboard');
    try {
      await library(page, 'agency-template');
      const names = await cardNames(page, 'agency-template');
      if (names.some((n) => n.startsWith('Harbor overview'))) broken.push(`Kestrel's dashboard templates show Harbor's: ${JSON.stringify(names)}`);
    } finally {
      await close(page);
    }
  }
  must(broken, 'the agency Template library reached past the caller');
}

export async function librariesKeepToTheirSubAccount(h: Harness): Promise<void> {
  const f = await fixture(h);
  const broken: string[] = [];
  const surfaces: [string, string, (page: Page) => Promise<void>, keyof Fixture['saved']['Acme']][] = [
    ['email', 'email-templates', async (page) => {
      await tap(page, 'new-template');
      await tap(page, 'template-start-browse');
    }, 'email'],
    ['social', 'marketing?type=templates', (page) => tap(page, 'campaign-templates-library'), 'social'],
    ['project', 'tasks?view=projects', (page) => tap(page, 'from-template'), 'project'],
    ['document', 'payments/documents/templates/new', (page) => tap(page, 'starters'), 'document'],
  ];
  for (const [label, at, open, kind] of surfaces) {
    const page = await opened(h, OWNER, 'Acme', at);
    try {
      await open(page);
      await library(page, 'template');
      const names = await cardNames(page, 'template');
      if (!names.includes(f.saved.Acme[kind].name)) broken.push(`the ${label} library in Acme lacks Acme's "${f.saved.Acme[kind].name}"`);
      if (names.includes(f.saved.Birch[kind].name)) broken.push(`the ${label} library in Acme shows Birch's "${f.saved.Birch[kind].name}"`);
      await page.getByTestId('templates-search').fill('Birch');
      await sleep(200);
      const found = await cardNames(page, 'template');
      if (found.some((n) => n.startsWith('Birch'))) broken.push(`searching the ${label} library in Acme for "Birch" finds ${JSON.stringify(found)}`);
    } finally {
      await close(page);
    }
  }
  must(broken, "a library showed another Sub-account's templates");
}

type Fixture = Awaited<ReturnType<typeof fixture>>;

function rightsBut(h: Harness, given: Record<string, readonly RoleAction[] | null>): Record<string, readonly RoleAction[]> {
  const modules = [...new Set(h.registry.tools.map((t) => t.permission?.module).filter((m): m is string => typeof m === 'string'))];
  const out: Record<string, readonly RoleAction[]> = {};
  for (const m of modules) {
    const own = given[m];
    if (own === null) continue;
    out[m] = own ?? ROLE_ACTIONS;
  }
  return out;
}

async function clean(page: Page, label: string, hidden: readonly string[], broken: string[]): Promise<void> {
  const end = Date.now() + WAIT;
  while (Date.now() < end) {
    const drawn = await words(page, 6000);
    const busy = await page.locator('[aria-busy="true"]').count().catch(() => 1);
    if (drawn.length >= 40 && busy === 0) break;
    await sleep(300);
  }
  await sleep(1_500);
  const text = await words(page, 6000);
  if (text.length < 10) broken.push(`${label}: the screen says nothing`);
  const crash = CRASH.exec(text);
  if (crash) broken.push(`${label}: the screen says "${crash[0]}": ${text.slice(0, 300)}`);
  const raw = rawKeysIn(text);
  if (raw) broken.push(`${label}: the screen shows the raw key ${raw}`);
  for (const n of hidden) if (text.includes(n)) broken.push(`${label}: the screen shows "${n}"`);
}

export async function noMarketingSeesNoneCleanly(h: Harness): Promise<void> {
  const f = await fixture(h);
  const broken: string[] = [];
  const hidden = [f.saved.Acme.social.name, f.saved.Acme.ad.name, f.linked.social];
  const gates = ['campaign-templates.list', 'ad-templates.list', 'review-widgets.templates.list'].map((t) => h.registry.get(t)?.permission?.module).filter((m): m is string => typeof m === 'string');
  const rights = rightsBut(h, Object.fromEntries(['marketing', 'reputation', ...gates].map((m) => [m, null])));
  await asRole(h, 'Admin of Harbor', rights, async () => {
    const control = await opened(h, 'Admin of Harbor', null, `/agency/templates?type=email&client=${sub(h, 'Acme')}`);
    try {
      await library(control, 'agency-template');
      if (!(await cardNames(control, 'agency-template')).includes(f.saved.Acme.email.name)) broken.push(`a Role without Marketing does not see Acme's email templates on the agency page either; it says ${await words(control, 400)}`);
    } finally {
      await close(control);
    }
    for (const type of ['social', 'ad', 'review-widget']) {
      const page = await opened(h, 'Admin of Harbor', null, `/agency/templates?type=${type}&client=${sub(h, 'Acme')}`);
      try {
        await clean(page, `the agency library of ${type} for a Role without Marketing`, hidden, broken);
      } finally {
        await close(page);
      }
    }
  });
  await asRole(h, 'Sam', rights, async () => {
    for (const at of ['marketing?type=templates', 'reputation/widgets', 'marketing/ads']) {
      const page = await opened(h, 'Sam', 'Acme', at);
      try {
        await clean(page, `${at} for a Role without Marketing`, hidden, broken);
      } finally {
        await close(page);
      }
    }
    const page = await opened(h, 'Sam', 'Acme', 'email-templates');
    try {
      await tap(page, 'new-template');
      await tap(page, 'template-start-browse');
      await library(page, 'template');
      if (!(await cardNames(page, 'template')).includes(f.saved.Acme.email.name)) broken.push('a Role without Marketing lost the email library too');
    } finally {
      await close(page);
    }
  });
  must(broken, 'a Role without Marketing saw templates or an unclean screen');
}

export async function viewOnlyCannotSave(h: Harness): Promise<void> {
  const broken: string[] = [];
  const at: Record<SaveKind, string> = { ad: '', social: '', project: '', dashboard: '' };
  for (const kind of ['social', 'project', 'dashboard', 'ad'] as SaveKind[]) at[kind] = await SAVES[kind].at(h);
  const f = await fixture(h);
  const viewOnly: RoleAction[] = ['view'];
  const saveModules = ['ad-templates.create', 'campaign-templates.create', 'projects.templates.create', 'dashboard-templates.create'].map((t) => h.registry.get(t)?.permission?.module);
  const narrowed = Object.fromEntries(saveModules.filter((m): m is string => typeof m === 'string').map((m) => [m, viewOnly]));
  await asRole(h, 'Sam', rightsBut(h, narrowed), async () => {
    for (const kind of ['social', 'project', 'dashboard', 'ad'] as SaveKind[]) {
      const page = await opened(h, 'Sam', 'Acme', at[kind]);
      pageTags.set(page, f.tag);
      try {
        const seen: Partial<Record<SaveKind, string>> = { social: 'Spring tune-ups are 10% off this week.', ad: `Acme check-up ${f.tag}`, project: 'Spring kick-off' };
        const expected = seen[kind];
        if (expected !== undefined && !(await pageHas(page, expected))) {
          broken.push(`a view-only Role does not see the ${kind} it may view ("${expected}"); the page says ${await words(page, 400)}`);
          continue;
        }
        await sleep(1_000);
        let prefix: string | null = null;
        try {
          prefix = await Promise.race([SAVES[kind].open(page), sleep(6_000).then(() => null)]);
        } catch {
          prefix = null;
        }
        if (prefix === null) continue;
        const dialog = page.getByTestId(`${prefix}-dialog`);
        if (!(await shows(dialog, SHORT))) continue;
        const name = `Refused ${kind} ${tagOf()}`;
        await dialog.getByTestId(`${prefix}-name`).fill(name);
        await dialog.getByTestId(`${prefix}-save`).click();
        const refused = dialog.getByTestId(`${prefix}-error`);
        if (!(await shows(refused, SHORT))) broken.push(`a view-only Role pressed Save as template on the ${kind}: no refusal shows; the page says ${await words(page)}`);
        else {
          const text = await refused.innerText();
          if (rawKeysIn(text) || CRASH.test(text)) broken.push(`the ${kind}'s refusal for a view-only Role is not clean: ${text}`);
        }
        if ((await SAVES[kind].count(h, name)) !== 0) broken.push(`a view-only Role saved the ${kind} as a template`);
      } finally {
        await close(page);
      }
    }
  });
  must(broken, 'a Role without create rights could save, or was refused uncleanly');
}

