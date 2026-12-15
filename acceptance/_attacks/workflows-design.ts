// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AttackChecks, AttackContext } from '../../tests/src/acceptance/attacks.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import { USER, enrolled, key, poll, rest, settle, type Enrollment, type Workflow } from '../_support/workflows.ts';

type Theme = 'light' | 'dark';
type Locator = ReturnType<BrowserPage['getByTestId']>;
interface Box {
  x: number;
  y: number;
  width: number;
  height: number;
}

interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
  top: number;
  bottom: number;
}
interface El {
  tagName: string;
  id: string;
  textContent: string | null;
  scrollWidth: number;
  clientWidth: number;
  scrollHeight: number;
  clientHeight: number;
  children: ArrayLike<El>;
  firstElementChild: El | null;
  getAttribute(name: string): string | null;
  closest(selector: string): El | null;
  querySelectorAll(selector: string): Iterable<El>;
  getBoundingClientRect(): Rect;
}
interface Win {
  document: { activeElement: El | null; documentElement: { classList: { contains(name: string): boolean }; lang: string }; querySelectorAll(selector: string): Iterable<El> };
  getComputedStyle(el: El): { backgroundColor: string; backdropFilter: string; overflowY: string };
}

const WAIT = 20_000;
const SIZE = { width: 1440, height: 900 } as const;
const ZONE = 'Europe/London';
const OWNER = 'Owner of Harbor';

const themeOf = (ctx: AttackContext): Theme => (ctx.given?.['theme'] === 'dark' ? 'dark' : 'light');
const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const visible = (l: Locator, ms = WAIT): Promise<boolean> => l.waitFor({ state: 'visible', timeout: ms }).then(() => true, () => false);
const words = (text: string): string => JSON.stringify(text.replace(/\s+/g, ' ').trim().slice(0, 600));

async function raw<T>(h: Harness, expect: Expect, tool: string, input: Record<string, unknown>, what: string, who = USER, subAccount: string | null = 'Acme'): Promise<T> {
  return expect.done<T>(await rest(h, who, subAccount).call(tool, input), what);
}

async function closing(page: BrowserPage | undefined): Promise<void> {
  await page?.context().close().catch(() => undefined);
}

async function open(h: Harness, theme: Theme, where: string, size: { width: number; height: number } = SIZE, fixedAt?: number): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ as: USER, subAccount: 'Acme' });
  await page.setViewportSize(size);
  if (fixedAt !== undefined) await page.clock.setFixedTime(new Date(fixedAt));
  await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)} }))` });
  await page.goto(browser.path('Acme', where));
  await page.waitForFunction((t) => (globalThis as unknown as Win).document.documentElement.classList.contains(t), theme, { timeout: WAIT });
  return page;
}

async function editor(h: Harness, theme: Theme, id: string, size: { width: number; height: number } = SIZE, fixedAt?: number): Promise<BrowserPage> {
  const page = await open(h, theme, `automation/workflows/${id}`, size, fixedAt);
  await page.getByTestId('workflow-editor').waitFor({ state: 'visible', timeout: WAIT });
  await page.locator('.react-flow__node').first().waitFor({ state: 'visible', timeout: WAIT });
  await pause(600);
  return page;
}

async function ownerPage(h: Harness, theme: Theme, path: string): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ as: OWNER, subAccount: 'Acme' });
  await page.setViewportSize(SIZE);
  await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)} }))` });
  await page.goto(path.startsWith('/') ? path : browser.path('Acme', path));
  return page;
}

const boxOf = (l: Locator): Promise<Box | null> => l.boundingBox();
const nodeBox = (page: BrowserPage, id: string): Promise<Box | null> => boxOf(page.locator(`.react-flow__node[data-id="${id}"]`));
const overlaps = (p: Box | null, q: Box | null, slack = 1): boolean =>
  !!p && !!q && p.x + slack < q.x + q.width && q.x + slack < p.x + p.width && p.y + slack < q.y + q.height && q.y + slack < p.y + p.height;
const round = (b: Box | null): string => (b ? `${Math.round(b.x)},${Math.round(b.y)} ${Math.round(b.width)}x${Math.round(b.height)}` : 'none');

async function cards(page: BrowserPage): Promise<Map<string, Box>> {
  const out = new Map<string, Box>();
  for (const node of await page.locator('.react-flow__node').all()) {
    const id = await node.getAttribute('data-id');
    const b = await node.boundingBox();
    if (id && b) out.set(id, b);
  }
  return out;
}

async function focusOf(page: BrowserPage): Promise<{ said: string; tag: string; id: string; testid: string; label: string; seen: boolean; dialogBox: boolean; inDialog: boolean }> {
  return page.evaluate(() => {
    const el = (globalThis as unknown as Win).document.activeElement;
    if (!el) return { said: 'nothing', tag: '', id: '', testid: '', label: '', seen: false, dialogBox: false, inDialog: false };
    const r = el.getBoundingClientRect();
    const tag = el.tagName.toLowerCase();
    const testid = el.getAttribute('data-testid') ?? '';
    const label = el.getAttribute('aria-label') ?? el.textContent?.trim().slice(0, 40) ?? '';
    const hiddenBox = el.closest('[aria-hidden="true"]') !== null;
    const seen = r.width > 4 && r.height > 4 && !hiddenBox;
    const dialogBox = el.getAttribute('role') === 'dialog';
    return { said: `${tag}${el.id ? `#${el.id}` : ''}${testid ? ` [${testid}]` : ''} "${label}" ${Math.round(r.width)}x${Math.round(r.height)}${hiddenBox ? ' aria-hidden' : ''}`, tag, id: el.id, testid, label, seen, dialogBox, inDialog: el.closest('[data-slot="dialog"]') !== null };
  });
}

const tagStep = (id: string, name: string, tag: string, next: string | null = null) => ({ id, kind: 'tags', name, action: 'add', tags: [tag], next });

function welcome(tag: string, triggers = 1): Record<string, unknown> {
  const more = Array.from({ length: triggers - 1 }, (_, i) => ({ id: `trigger-${i + 2}`, kind: 'tag.added', options: { tag: `${tag} ${i + 2}` }, start: 'wait-1', filter: null }));
  return {
    format: 1,
    triggers: [{ id: 'trigger-1', kind: 'tag.added', options: { tag }, start: 'wait-1', filter: null }, ...more],
    steps: [
      { id: 'wait-1', kind: 'wait', for: { amount: 2, unit: 'minutes' }, next: 'email-1' },
      {
        id: 'email-1',
        kind: 'send',
        channel: 'email',
        name: 'Welcome email',
        from: 'frontdesk.welcome.desk@baysidedental.example',
        subject: 'Welcome to Bayside Dental, {{contact.first_name|there}}',
        body: 'Dear {{contact.first_name}},\n\nWelcome to our practice.',
        next: 'if-else-1',
      },
      {
        id: 'if-else-1',
        kind: 'if-else',
        name: 'Insurance pending',
        branches: [
          { id: 'yes', name: 'Insurance pending', condition: { field: 'tags', op: 'contains', value: 'insurance pending' }, next: 'tag-1' },
          { id: 'none', name: '', next: 'tag-2' },
        ],
      },
      tagStep('tag-1', 'Flag for an insurance call', 'insurance check call'),
      tagStep('tag-2', 'Mark ready for first visit', 'ready for first visit'),
    ],
    settings: { timeZone: ZONE },
  };
}

function branchy(tag: string): Record<string, unknown> {
  return {
    format: 1,
    triggers: [{ id: 'trigger-1', kind: 'tag.added', options: { tag }, start: 'if-else-1', filter: null }],
    steps: [
      {
        id: 'if-else-1',
        kind: 'if-else',
        name: 'Insurance pending',
        branches: [
          { id: 'yes', name: 'Insurance pending', condition: { field: 'tags', op: 'contains', value: 'insurance pending' }, next: 'tag-1' },
          { id: 'none', name: '', next: 'tag-2' },
        ],
      },
      tagStep('tag-1', 'Flag for an insurance call', 'insurance check call'),
      tagStep('tag-2', 'Mark ready for first visit', 'ready for first visit'),
    ],
    settings: { timeZone: ZONE },
  };
}

async function create(h: Harness, expect: Expect, name: string, from?: Record<string, unknown>): Promise<Workflow> {
  return raw<Workflow>(h, expect, 'workflows.create', { name: `${name} ${key('w')}`, type: 'marketing', ...(from ? { from } : {}) }, `creating '${name}'`);
}

async function published(h: Harness, expect: Expect, name: string, from: Record<string, unknown>): Promise<{ workflow: Workflow; publishedAt: number }> {
  const made = await create(h, expect, name, from);
  const out = await raw<{ workflow: Workflow }>(h, expect, 'workflows.publish', { id: made.id }, `publishing '${name}'`);
  const at = (out.workflow as unknown as { lastPublished?: { publishedAt?: string } | null }).lastPublished?.publishedAt;
  return { workflow: out.workflow, publishedAt: at ? Date.parse(at) : Date.now() };
}

async function person(h: Harness, expect: Expect, firstName: string, lastName: string): Promise<{ id: string }> {
  const email = `${firstName}.${lastName}.${key('p')}@baysidedental.example`.toLowerCase();
  return raw<{ id: string }>(h, expect, 'contacts.create', { firstName, lastName, email }, `adding ${firstName} ${lastName}`);
}

async function ranThroughNone(h: Harness, expect: Expect, name: string): Promise<{ workflow: Workflow; enrollment: Enrollment; tag: string }> {
  const tag = `design walk ${key('t')}`;
  const { workflow } = await published(h, expect, name, branchy(tag));
  const noah = await person(h, expect, 'Noah', 'Ellis');
  await raw(h, expect, 'records.tags.add', { recordId: noah.id, tags: [tag] }, 'tagging Noah');
  const started = await enrolled(h, expect, workflow.id, noah.id, 'Noah enrolled by the tag', USER, 60_000);
  const enrollment = await settle(h, expect, started.id, (e) => e.status !== 'active', 'Noah run to the end', USER, 60_000);
  return { workflow, enrollment, tag };
}

async function runSheet(page: BrowserPage): Promise<Locator> {
  await page.getByRole('tab', { name: 'Enrollment history' }).click({ timeout: WAIT });
  await page.getByTestId('enrollment-row').first().click({ timeout: WAIT });
  const sheet = page.getByTestId('enrollment-sheet');
  await sheet.getByTestId('enrollment-log').waitFor({ state: 'visible', timeout: WAIT });
  await pause(400);
  return sheet;
}

async function groundOf(sheet: Locator): Promise<{ colour: string; alpha: number; filter: string }> {
  return sheet.evaluate((node: unknown) => {
    const style = (globalThis as unknown as Win).getComputedStyle(node as El);
    const colour = style.backgroundColor;
    const parts = /rgba?\(([^)]+)\)/.exec(colour)?.[1]?.split(',').map((s) => Number(s.trim())) ?? [];
    const alpha = parts.length === 4 ? (parts[3] ?? 1) : 1;
    return { colour, alpha, filter: style.backdropFilter || 'none' };
  });
}

function clockIn(at: number): string {
  return new Intl.DateTimeFormat('en-GB', { hour: '2-digit', minute: '2-digit', hourCycle: 'h23', timeZone: ZONE }).format(at);
}

function dateIn(at: number): string {
  return new Intl.DateTimeFormat('en-CA', { year: 'numeric', month: '2-digit', day: '2-digit', timeZone: ZONE }).format(at);
}

async function dayWords(page: BrowserPage, at: number): Promise<string> {
  return page.evaluate(([when, zone]) => new Intl.DateTimeFormat((globalThis as unknown as Win).document.documentElement.lang || 'en', { weekday: 'long', day: 'numeric', month: 'long', timeZone: zone as string }).format(when as number), [at, ZONE] as const);
}

async function scheduled(h: Harness, expect: Expect, name: string, triggers: Record<string, unknown>[]): Promise<Workflow> {
  const list = await raw<{ id: string }>(h, expect, 'records.smart-lists.save', { name: `Winter check-up reminders ${key('l')}`, kind: 'contact', filter: { field: 'tags', op: 'is', value: 'winter check-up' } }, 'saving the smart list');
  return create(h, expect, name, {
    format: 1,
    triggers: triggers.map((options, i) => ({ id: `trigger-${i + 1}`, kind: 'schedule', options: { ...options, smartListId: list.id }, start: 'tag-1', filter: null })),
    steps: [tagStep('tag-1', 'Mark reminder sent', 'winter reminder sent')],
    settings: { timeZone: ZONE },
  });
}

const checks: AttackChecks = {
  'New workflow starts focus in its Name box, so a name typed at once lands there': async (ctx) => {
    const { h, expect } = ctx;
    let page: BrowserPage | undefined;
    try {
      page = await open(h, themeOf(ctx), 'automation');
      await page.getByTestId('create-workflow').click({ timeout: WAIT });
      await page.getByTestId('create-from-scratch').click({ timeout: WAIT });
      await page.getByTestId('new-workflow-dialog').waitFor({ state: 'visible', timeout: WAIT });
      await pause(500);
      const at = await focusOf(page);
      expect.equal(at.id, 'new-workflow-dialog-name', `focus starts in the Name box, not ${at.said}`);
      await page.keyboard.type('Recall reminders');
      expect.equal(await page.locator('#new-workflow-dialog-name').inputValue(), 'Recall reminders', `a name typed at once lands in the Name box (focus on ${at.said})`);
    } finally {
      await closing(page);
    }
  },

  'Move to (a folder picker first, in no form) starts focus on its folder picker, so a keyboard can choose at once': async (ctx) => {
    const { h, expect } = ctx;
    const made = await create(h, expect, 'Move me');
    let page: BrowserPage | undefined;
    try {
      page = await open(h, themeOf(ctx), 'automation');
      await page.getByRole('button', { name: `Actions for ${made.name}` }).first().click({ timeout: WAIT });
      await page.getByRole('menuitem', { name: 'Move to' }).click({ timeout: WAIT });
      await page.getByTestId('move-dialog').waitFor({ state: 'visible', timeout: WAIT });
      await pause(500);
      const at = await focusOf(page);
      expect.ok(at.inDialog && at.seen && !at.dialogBox, `focus starts on something a person sees, not the dialog's box or a hidden element: ${at.said}`);
      expect.equal(at.id, 'move-folder', `focus starts on the folder picker, the dialog's first control (focus on ${at.said})`);
    } finally {
      await closing(page);
    }
  },

  'the Erase dialog (no field, a destructive button, opened from a menu) starts on its close button, and Enter pressed at once erases no one': async (ctx) => {
    const { h, expect } = ctx;
    const rosa = await person(h, expect, 'Rosa', 'Delgado');
    let page: BrowserPage | undefined;
    try {
      const browser = await h.browser();
      page = await browser.page({ as: OWNER, subAccount: 'Acme' });
      await page.setViewportSize(SIZE);
      await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(themeOf(ctx))} }))` });
      await page.goto(browser.path('Acme', `contacts/${rosa.id}`));
      await page.getByTestId('record-menu').click({ timeout: WAIT });
      await page.getByTestId('contact-erase').click({ timeout: WAIT });
      await page.getByTestId('erase-dialog').waitFor({ state: 'visible', timeout: WAIT });
      await pause(500);
      const at = await focusOf(page);
      expect.ok(at.inDialog && at.testid !== 'erase-confirm' && at.tag === 'button' && at.label === 'Close', `focus starts on the close button, never on Erase: ${at.said}`);
      await page.keyboard.press('Enter');
      await pause(1_500);
      const kept = await raw<{ firstName?: string | null; email?: string | null }>(h, expect, 'contacts.get', { id: rosa.id }, 'reading Rosa', OWNER, 'Acme');
      expect.equal(kept.firstName, 'Rosa', `Enter pressed as the dialog opens erases no one (focus on ${at.said})`);
    } finally {
      await closing(page);
    }
  },

  'a dialog opened on a Contact picker (Add to workflow) opens no list and asks for no Contacts as it opens': async (ctx) => {
    const { h, expect } = ctx;
    const { workflow } = await published(h, expect, 'Enrol by hand', branchy(`design enrol ${key('t')}`));
    let page: BrowserPage | undefined;
    try {
      page = await editor(h, themeOf(ctx), workflow.id);
      await page.getByRole('tab', { name: 'Enrollment history' }).click({ timeout: WAIT });
      await page.getByTestId('enrol-open').click({ timeout: WAIT });
      const asked: string[] = [];
      page.on('request', (r) => {
        if (r.url().includes('/api/') && /contacts|records\/(list|search)|search/.test(new URL(r.url()).pathname)) asked.push(new URL(r.url()).pathname);
      });
      await page.getByTestId('enrol-dialog').waitFor({ state: 'visible', timeout: WAIT });
      await pause(800);
      const at = await focusOf(page);
      expect.ok(at.inDialog && at.seen, `focus starts on something in the dialog a person sees: ${at.said}`);
      expect.equal(await page.locator('[data-slot="combobox-content"]').count(), 0, `no picker list opens by itself (focus on ${at.said})`);
      expect.equal(asked, [], `opening the dialog asks for no Contacts (focus on ${at.said})`);
      expect.equal(await page.getByTestId('enrol-dialog').isVisible(), true, 'the dialog stays open');
    } finally {
      await closing(page);
    }
  },

  'Copy to (a Sub-account picker first inside a form) starts focus on a field a person sees, and a key pressed changes nothing unseen': async (ctx) => {
    const { h, expect } = ctx;
    const made = await create(h, expect, 'Copy me');
    let page: BrowserPage | undefined;
    try {
      const browser = await h.browser();
      page = await browser.page({ as: OWNER, subAccount: 'Acme' });
      await page.setViewportSize(SIZE);
      await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(themeOf(ctx))} }))` });
      await page.goto(browser.path('Acme', 'automation'));
      await page.getByRole('button', { name: `Actions for ${made.name}` }).first().click({ timeout: WAIT });
      await page.getByTestId('workflow-copy-to').click({ timeout: WAIT });
      await page.getByTestId('copy-to-dialog').waitFor({ state: 'visible', timeout: WAIT });
      await pause(600);
      const place = await page.getByTestId('copy-to-place').innerText();
      const at = await focusOf(page);
      const first = await page.getByTestId('copy-to-dialog').evaluate((node: unknown) => {
        const field = [...(node as El).querySelectorAll('input:not([type="hidden"]), textarea, select')][0];
        return field ? `${field.tagName.toLowerCase()}${field.id ? `#${field.id}` : ''}${field.getAttribute('aria-hidden') === 'true' ? ' aria-hidden' : ''} tabindex=${field.getAttribute('tabindex') ?? '-'}` : 'none';
      });
      await page.keyboard.press('ArrowDown');
      await pause(300);
      expect.equal(await page.getByTestId('copy-to-place').innerText(), place, `a key pressed as it opens changes no destination unseen (focus on ${at.said})`);
      expect.ok(at.inDialog && at.seen && !at.dialogBox, `focus starts on a field or button a person sees, not on the dialog's box or a hidden element: ${at.said} (the dialog's first field in its markup: ${first})`);
    } finally {
      await closing(page);
    }
  },

  'New client (a search first) starts in its search, which asks for nothing and picks nothing as focus lands, and takes what is typed': async (ctx) => {
    const { h, expect } = ctx;
    let page: BrowserPage | undefined;
    try {
      const browser = await h.browser();
      page = await browser.page({ as: OWNER, subAccount: 'Acme' });
      await page.setViewportSize(SIZE);
      await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(themeOf(ctx))} }))` });
      await page.goto('/agency/clients');
      await page.getByTestId('create-client-open').click({ timeout: WAIT });
      const writes: string[] = [];
      page.on('request', (r) => {
        const path = new URL(r.url()).pathname;
        if (r.method() !== 'GET' && path.startsWith('/api/')) writes.push(path);
      });
      const dialog = page.getByTestId('create-client');
      await dialog.waitFor({ state: 'visible', timeout: WAIT });
      await pause(800);
      const at = await focusOf(page);
      expect.equal(at.testid, 'client-start-search', `focus starts in the search for a starting point, not ${at.said}`);
      expect.equal(writes, [], `focus landing in the search changes nothing (focus on ${at.said})`);
      expect.ok((await dialog.getByTestId('client-start-from').isVisible()) && !(await dialog.getByTestId('create-client-back').isVisible()), 'the dialog stays on choosing where to start');
      await page.keyboard.type('dental');
      expect.equal(await dialog.getByTestId('client-start-search').inputValue(), 'dental', 'what is typed goes into the search');
    } finally {
      await closing(page);
    }
  },

  "Move to step (a step picker first inside a form, opened from a row menu) starts focus on its step picker the first time it opens, though the picker is drawn only once the workflow's version is read, and again when opened with the version known": async (ctx) => {
    const { h, expect } = ctx;
    const tag = `design move ${key('t')}`;
    const { workflow } = await published(h, expect, 'Recall wait', {
      format: 1,
      triggers: [{ id: 'trigger-1', kind: 'tag.added', options: { tag }, start: 'wait-1', filter: null }],
      steps: [{ id: 'wait-1', kind: 'wait', for: { amount: 2, unit: 'hours' }, next: 'tag-1' }, tagStep('tag-1', 'Mark reminded', 'reminded')],
      settings: { timeZone: ZONE },
    });
    const noah = await person(h, expect, 'Noah', 'Ellis');
    const made = await raw<{ enrollments: { id: string }[] }>(h, expect, 'workflows.enrol', { workflowId: workflow.id, recordIds: [noah.id] }, 'enrolling Noah by hand');
    const first = made.enrollments[0];
    expect.ok(first !== undefined, 'Noah is enrolled');
    await settle(h, expect, first?.id ?? '', (e) => e.waitingOn?.kind === 'wait', 'Noah waiting on the two hours', USER, 60_000);
    let page: BrowserPage | undefined;
    try {
      page = await editor(h, themeOf(ctx), workflow.id);
      await page.getByRole('tab', { name: 'Enrollment history' }).click({ timeout: WAIT });
      const dialog = page.getByTestId('move-step-dialog');
      await page.getByTestId('enrollment-actions').first().click({ timeout: WAIT });
      await page.getByTestId('enrollment-move-item').click({ timeout: WAIT });
      await dialog.waitFor({ state: 'visible', timeout: WAIT });
      await dialog.getByTestId('move-step-select').waitFor({ state: 'visible', timeout: WAIT });
      await pause(400);
      const first = await focusOf(page);
      expect.ok(first.inDialog && first.seen && !first.dialogBox, `the first time, focus starts on something a person sees, not the dialog's box or a hidden element: ${first.said}`);
      expect.equal(first.testid, 'move-step-select', `the first time, focus moves to the step picker as it is drawn, the dialog's first field (focus on ${first.said})`);
      await page.keyboard.press('Escape');
      await dialog.waitFor({ state: 'hidden', timeout: WAIT });
      await page.getByTestId('enrollment-actions').first().click({ timeout: WAIT });
      await page.getByTestId('enrollment-move-item').click({ timeout: WAIT });
      await dialog.waitFor({ state: 'visible', timeout: WAIT });
      await pause(600);
      const at = await focusOf(page);
      expect.ok(at.inDialog && at.seen && !at.dialogBox, `focus starts on something a person sees, not the dialog's box or a hidden element: ${at.said}`);
      expect.equal(at.testid, 'move-step-select', `opened with its picker drawn, focus starts on the step picker, the dialog's first field (focus on ${at.said}; the first time, on ${first.said})`);
    } finally {
      await closing(page);
    }
  },

  "Mark as lost (a reason picker first inside a form, opened from a card's menu) starts focus on the picker a person sees, and marks nothing lost as it opens": async (ctx) => {
    const { h, expect } = ctx;
    const pipe = await raw<{ id: string; stages: { id: string; name: string }[] }>(h, expect, 'pipelines.create', { name: `Harbourside kitchen refits ${key('p')}`, stages: [{ name: 'Enquiry' }, { name: 'Proposal sent' }] }, 'making a pipeline', OWNER, 'Acme');
    const rosa = await person(h, expect, 'Rosa', 'Delgado');
    const deal = await raw<{ id: string; name: string }>(h, expect, 'opportunities.create', { name: `Delgado kitchen refit ${key('o')}`, pipelineId: pipe.id, stageId: pipe.stages[0]?.id, contactId: rosa.id }, 'adding the kitchen refit', OWNER, 'Acme');
    let page: BrowserPage | undefined;
    try {
      page = await ownerPage(h, themeOf(ctx), `opportunities?pipeline=${pipe.id}`);
      const card = page.locator(`[data-testid="board-card"][data-name="${deal.name}"]`);
      await card.getByTestId('card-menu').click({ timeout: WAIT });
      await page.getByRole('menuitem', { name: 'Lost', exact: true }).click({ timeout: WAIT });
      await page.getByTestId('lost-dialog').waitFor({ state: 'visible', timeout: WAIT });
      await pause(800);
      const at = await focusOf(page);
      expect.ok(at.inDialog && at.seen && !at.dialogBox, `focus starts on something a person sees, not the dialog's box or a hidden element: ${at.said}`);
      expect.equal(at.testid, 'lost-reason', `focus starts on the reason picker, the dialog's first field (focus on ${at.said})`);
      const still = await raw<{ status: string }>(h, expect, 'opportunities.get', { id: deal.id }, 'reading the refit', OWNER, 'Acme');
      expect.equal(still.status, 'open', 'opening the dialog marks nothing lost');
    } finally {
      await closing(page);
    }
  },

  "a trigger's first step stands straight under it, and no two cards cover each other with one or two triggers": async (ctx) => {
    const { h, expect } = ctx;
    const one = await create(h, expect, 'New patient welcome', welcome(`first visit booked ${key('t')}`));
    const two = await create(h, expect, 'Two triggers', welcome(`first visit booked ${key('t')}`, 2));
    let page: BrowserPage | undefined;
    try {
      page = await editor(h, themeOf(ctx), one.id);
      const trigger = await nodeBox(page, 't:trigger-1');
      const first = await nodeBox(page, 's:wait-1');
      const dx = trigger && first ? Math.round(trigger.x + trigger.width / 2 - (first.x + first.width / 2)) : null;
      expect.ok(dx !== null && Math.abs(dx) <= 2, `the first step's centre is its trigger's (within 2px): off by ${dx}px (trigger ${round(trigger)}, step ${round(first)})`);
      for (const [name, id] of [['one trigger', one.id], ['two triggers', two.id]] as const) {
        if (id !== one.id) {
          await closing(page);
          page = await editor(h, themeOf(ctx), id);
        }
        const all = [...(await cards(page)).entries()];
        const over = all.flatMap(([a, p], i) => all.slice(i + 1).flatMap(([b, q]) => (overlaps(p, q) ? [`${a} over ${b}`] : [])));
        expect.equal(over, [], `${name}: no two cards cover each other (${all.map(([k, b]) => `${k} ${round(b)}`).join('; ')})`);
      }
    } finally {
      await closing(page);
    }
  },

  'Fit to screen leaves the toolbar and the zoom bar over no card': async (ctx) => {
    const { h, expect } = ctx;
    const made = await create(h, expect, 'New patient welcome', welcome(`first visit booked ${key('t')}`));
    let page: BrowserPage | undefined;
    try {
      page = await editor(h, themeOf(ctx), made.id);
      await page.getByRole('button', { name: 'Fit to screen' }).click({ timeout: WAIT });
      await pause(700);
      const bars = { toolbar: await boxOf(page.locator('.react-flow__panel.top.right').first()), 'zoom bar': await boxOf(page.locator('.react-flow__panel.bottom.left').first()) };
      const all = await cards(page);
      const covered = Object.entries(bars).flatMap(([bar, b]) => [...all.entries()].flatMap(([id, c]) => (overlaps(b, c) ? [`${bar} over ${id}`] : [])));
      expect.equal(covered, [], `after Fit to screen no bar covers a card (toolbar ${round(bars.toolbar)}, zoom ${round(bars['zoom bar'])}; ${[...all.entries()].map(([k, b]) => `${k} ${round(b)}`).join('; ')})`);
    } finally {
      await closing(page);
    }
  },

  "the map is hidden while a step's panel narrows the canvas, so it covers no step, and shown on the wide canvas": async (ctx) => {
    const { h, expect } = ctx;
    const made = await create(h, expect, 'New patient welcome', welcome(`first visit booked ${key('t')}`));
    let page: BrowserPage | undefined;
    try {
      page = await editor(h, themeOf(ctx), made.id);
      const map = page.locator('.react-flow__minimap').first();
      expect.ok(await map.isVisible(), 'with no panel open the wide canvas shows its map');
      await page.getByTestId('step-email-1').click({ timeout: WAIT });
      await page.getByTestId('step-panel').waitFor({ state: 'visible', timeout: WAIT });
      await pause(700);
      const canvas = await boxOf(page.getByTestId('workflow-canvas'));
      const shown = await map.isVisible();
      const mapBox = shown ? await map.boundingBox() : null;
      const covered = [...(await cards(page)).entries()].flatMap(([id, c]) => (overlaps(mapBox, c) ? [id] : []));
      expect.ok(!shown, `with a step's panel open the canvas is ${Math.round(canvas?.width ?? 0)}px wide and its map is hidden: shown at ${round(mapBox)}, over ${covered.join(', ') || 'no card'}`);
      await page.getByTestId('step-panel').getByRole('button', { name: 'Close' }).first().click({ timeout: WAIT });
      await pause(700);
      expect.ok(await map.isVisible(), 'the panel closed, the map shows again');
    } finally {
      await closing(page);
    }
  },

  "an if/else's last path reads None on the canvas, in its panel and in the run log, never its id": async (ctx) => {
    const { h, expect } = ctx;
    const { workflow, enrollment } = await ranThroughNone(h, expect, 'Insurance branch');
    const taken = enrollment.log.find((e) => e.stepId === 'if-else-1')?.branch ?? null;
    expect.equal(taken, 'none', 'Noah took the None path');
    let page: BrowserPage | undefined;
    try {
      page = await editor(h, themeOf(ctx), workflow.id);
      const labels = (await page.locator('.react-flow__edgelabel-renderer').allInnerTexts()).join(' | ');
      expect.ok(/\bNone\b/.test(labels) && !/\bnone\b/.test(labels), `the canvas labels the path None: ${words(labels)}`);
      await page.getByTestId('step-if-else-1').click({ timeout: WAIT });
      const panel = page.getByTestId('step-panel');
      await panel.waitFor({ state: 'visible', timeout: WAIT });
      const said = await panel.innerText();
      expect.ok(/\bNone\b/.test(said), `the if/else's panel names the path None: ${words(said)}`);
      const sheet = await runSheet(page);
      const log = await sheet.getByTestId('enrollment-log').innerText();
      expect.ok(/Branch: None/.test(log) && !/Branch:? none/.test(log), `the run log says Branch: None: ${words(log)}`);
    } finally {
      await closing(page);
    }
  },

  "a find step's fixed paths read Found, Created and Several found on the canvas, and the run log says Branch: Found": async (ctx) => {
    const { h, expect } = ctx;
    const email = `rosa.delgado.${key('p')}@baysidedental.example`;
    await raw(h, expect, 'contacts.create', { firstName: 'Rosa', lastName: 'Delgado', email }, 'adding Rosa');
    const tag = `design find ${key('t')}`;
    const { workflow } = await published(h, expect, 'Find the referrer', {
      format: 1,
      triggers: [{ id: 'trigger-1', kind: 'tag.added', options: { tag }, start: 'find-1', filter: null }],
      steps: [
        { id: 'find-1', kind: 'find-create', name: 'Find the referrer', recordKind: 'contact', by: { field: 'email', value: email }, branches: [{ id: 'found', next: 'tag-1' }, { id: 'created', next: 'tag-2' }, { id: 'several', next: 'tag-3' }] },
        tagStep('tag-1', 'Mark referrer found', 'referrer found'),
        tagStep('tag-2', 'Mark referrer added', 'referrer added'),
        tagStep('tag-3', 'Mark referrer unclear', 'referrer unclear'),
      ],
      settings: { timeZone: ZONE },
    });
    const noah = await person(h, expect, 'Noah', 'Ellis');
    await raw(h, expect, 'records.tags.add', { recordId: noah.id, tags: [tag] }, 'tagging Noah');
    const started = await enrolled(h, expect, workflow.id, noah.id, 'Noah enrolled by the tag', USER, 60_000);
    const ended = await settle(h, expect, started.id, (e) => e.status !== 'active', 'Noah run to the end', USER, 60_000);
    expect.equal(ended.log.find((e) => e.stepId === 'find-1')?.branch ?? null, 'found', 'the find step found Rosa');
    let page: BrowserPage | undefined;
    try {
      page = await editor(h, themeOf(ctx), workflow.id);
      const labels = (await page.locator('.react-flow__edgelabel-renderer').allInnerTexts()).join(' | ');
      for (const want of ['Found', 'Created', 'Several found']) expect.ok(labels.includes(want), `the canvas names the path ${want}: ${words(labels)}`);
      expect.ok(!/\b(found|created|several)\b/.test(labels.replace(/Several found/g, '')), `no path shows its id: ${words(labels)}`);
      const sheet = await runSheet(page);
      const log = await sheet.getByTestId('enrollment-log').innerText();
      expect.ok(/Branch: Found/.test(log), `the run log says Branch: Found: ${words(log)}`);
    } finally {
      await closing(page);
    }
  },

  'every step and trigger panel stands its labels above their fields, and cuts no picker or sender short': async (ctx) => {
    const { h, expect } = ctx;
    const made = await create(h, expect, 'New patient welcome', welcome('first visit booked'));
    let page: BrowserPage | undefined;
    try {
      page = await editor(h, themeOf(ctx), made.id);
      const beside: string[] = [];
      const cut: string[] = [];
      for (const opener of ['trigger-trigger-1', 'step-wait-1', 'step-email-1', 'step-if-else-1', 'step-tag-1']) {
        await page.getByTestId(opener).click({ timeout: WAIT });
        const panel = page.getByTestId(opener.startsWith('trigger') ? 'trigger-panel' : 'step-panel');
        await panel.waitFor({ state: 'visible', timeout: WAIT });
        await pause(600);
        const seen = await panel.evaluate((node: unknown) => {
          const el = node as El;
          const out = { beside: [] as string[], cut: [] as string[] };
          for (const row of el.querySelectorAll('[data-slot="field-row"]')) {
            const label = row.firstElementChild;
            const value = row.children[1];
            if (!label || !value) continue;
            const l = label.getBoundingClientRect();
            const v = value.getBoundingClientRect();
            if (v.height > 0 && l.bottom > v.top + 1) out.beside.push(label.textContent?.trim() ?? '');
          }
          for (const t of el.querySelectorAll('.truncate')) {
            if (t.scrollWidth > t.clientWidth + 1 && t.textContent?.trim()) out.cut.push(t.textContent.trim());
          }
          return out;
        });
        beside.push(...seen.beside.map((l) => `${opener}: ${l}`));
        cut.push(...seen.cut.map((l) => `${opener}: ${l}`));
      }
      expect.equal(beside, [], 'every label stands above its field');
      expect.equal(cut, [], 'no label, picker or sender is cut short');
    } finally {
      await closing(page);
    }
  },

  "Write with AI stays inside the email step's panel, under the bars above it, and a long draft scrolls inside it and is put in": async (ctx) => {
    const { h, expect } = ctx;
    await raw(h, expect, 'wallet.topups.create', { amount: { amountMicros: 100_000_000, currency: 'USD' } }, "topping up Harbor's Wallet", OWNER, null);
    const made = await create(h, expect, 'New patient welcome', welcome(`first visit booked ${key('t')}`));
    let page: BrowserPage | undefined;
    try {
      page = await editor(h, themeOf(ctx), made.id, { width: 1440, height: 760 });
      await page.getByTestId('step-email-1').click({ timeout: WAIT });
      const aside = page.getByTestId('step-panel');
      await aside.waitFor({ state: 'visible', timeout: WAIT });
      await pause(500);
      await aside.getByTestId('send-write-ai-open').click({ timeout: WAIT });
      const pop = page.getByTestId('send-write-ai-panel');
      expect.ok(await visible(pop), 'the Write with AI panel opens');
      await pause(400);
      const inside = async (when: string) => {
        const p = await pop.boundingBox();
        const a = await aside.boundingBox();
        const view = page?.viewportSize() ?? { width: 1440, height: 760 };
        const bars = await page?.evaluate(() => Math.max(0, ...[...(globalThis as unknown as Win).document.querySelectorAll('header')].map((el) => el.getBoundingClientRect().bottom)));
        const ok =
          !!p && !!a && p.x >= a.x + 7 && p.x + p.width <= a.x + a.width - 7 && p.y >= Math.max(a.y, bars ?? 0) + 7 - 0.5 && p.y + p.height <= Math.min(a.y + a.height, view.height) - 7 + 0.5;
        expect.ok(ok, `${when}: the panel sits 8px inside the step's panel and under the bars above (popover ${round(p)}, step panel ${round(a)}, bars end at ${bars ?? 0}, window ${view.width}x${view.height})`);
      };
      await inside('open');
      const long = Array.from({ length: 24 }, (_, i) => `Line ${i + 1}: bring your photo ID, insurance card and a list of your medicines, and arrive ten minutes early.`).join('\n');
      h.fakes.ai.script([{ text: long }]);
      await page.getByTestId('send-write-ai-box-input').fill('A warm welcome for a new patient: what to bring and when to arrive.');
      await page.keyboard.press('Enter');
      expect.ok(await visible(page.getByTestId('send-write-ai-suggestion'), 30_000), `the draft shows: ${words(await pop.innerText().catch(() => '(closed)'))}`);
      await pause(400);
      await inside('with a long draft');
      const scrolls = await pop.evaluate((node: unknown) => {
        const el = node as El;
        const overflow = (globalThis as unknown as Win).getComputedStyle(el).overflowY;
        return el.scrollHeight <= el.clientHeight + 1 || overflow === 'auto' || overflow === 'scroll';
      });
      expect.ok(scrolls, 'what does not fit scrolls inside the panel');
      const wide = await pop.evaluate((node: unknown) => (node as El).scrollWidth <= (node as El).clientWidth + 1);
      expect.ok(wide, 'nothing in the panel runs wider than it');
      await page.getByTestId('send-write-ai-insert').click({ timeout: WAIT });
      const saved = await poll(
        async () => {
          const w = await raw<Workflow>(h, expect, 'workflows.get', { id: made.id }, 'reading the draft');
          const body = (w.draft.steps.find((s) => s.id === 'email-1') as unknown as { body?: string } | undefined)?.body ?? '';
          return body.includes('Line 24:') ? body : null;
        },
        'the draft put in the email and saved',
        WAIT,
      );
      expect.ok(saved.startsWith('Dear {{contact.first_name}},'), 'Insert put the draft after the message, which is kept');
    } finally {
      await closing(page);
    }
  },

  "Write with AI from a Contact's note box (no side panel) opens whole inside the window, 8px clear of its edges, and as wide as its row of choices": async (ctx) => {
    const { h, expect } = ctx;
    const rosa = await person(h, expect, 'Rosa', 'Delgado');
    let page: BrowserPage | undefined;
    try {
      page = await open(h, themeOf(ctx), `contacts/${rosa.id}`, { width: 1280, height: 720 });
      const timeline = page.getByTestId('timeline').first();
      await timeline.getByTestId('note-write-ai-open').click({ timeout: WAIT });
      const pop = page.getByTestId('note-write-ai-panel');
      expect.ok(await visible(pop), 'the Write with AI panel opens');
      await pause(400);
      const p = await pop.boundingBox();
      const view = page.viewportSize() ?? { width: 1280, height: 720 };
      expect.ok(!!p && p.x >= 7.5 && p.y >= 7.5 && p.x + p.width <= view.width - 7.5 && p.y + p.height <= view.height - 7.5, `the panel is inside the window, 8px clear (${round(p)} in ${view.width}x${view.height})`);
      expect.ok(!!p && p.width >= 287, `the panel keeps its width for its tone and length row (${round(p)})`);
    } finally {
      await closing(page);
    }
  },

  "the publish switch says Paused, Unpublished or Draft at its off side and is named for what switching does; live it is as before": async (ctx) => {
    const { h, expect } = ctx;
    const paused = await published(h, expect, 'Recall reminders', branchy(`design pause ${key('t')}`));
    await raw(h, expect, 'workflows.pause', { id: paused.workflow.id }, 'pausing it');
    const gone = await published(h, expect, 'Old recall', branchy(`design gone ${key('t')}`));
    await raw(h, expect, 'workflows.unpublish', { id: gone.workflow.id }, 'unpublishing it');
    const fresh = await create(h, expect, 'Draft recall', branchy(`design draft ${key('t')}`));
    const live = await published(h, expect, 'Live recall', branchy(`design live ${key('t')}`));
    const want: [string, string, RegExp, string, string][] = [
      ['paused', paused.workflow.id, /Paused/, 'Paused: switch on to resume it', 'false'],
      ['unpublished', gone.workflow.id, /Unpublished/, 'Unpublished: switch on to publish it again', 'false'],
      ['draft', fresh.id, /Draft/, 'Draft: switch on to publish it', 'false'],
      ['live', live.workflow.id, /Draft/, 'Published: switch off to take it back to a draft', 'true'],
    ];
    for (const [state, id, off, name, checked] of want) {
      let page: BrowserPage | undefined;
      try {
        page = await editor(h, themeOf(ctx), id);
        const box = page.getByTestId('publish-switch');
        await box.waitFor({ state: 'visible', timeout: WAIT });
        const said = (await box.innerText()).replace(/\s+/g, ' ').trim();
        const toggle = page.getByTestId('publish');
        expect.ok(off.test(said) && (state === 'draft' || state === 'live' || !/Draft/.test(said)), `${state}: the switch reads ${off.source} at its off side: ${words(said)}`);
        expect.equal(await toggle.getAttribute('aria-label'), name, `${state}: the switch is named for what switching does`);
        expect.equal(await toggle.getAttribute('aria-checked'), checked, `${state}: the switch is ${checked === 'true' ? 'on' : 'off'}`);
      } finally {
        await closing(page);
      }
    }
  },

  'the run sheet sits on the denser glass with no colour boost, solid when less transparency is asked for': async (ctx) => {
    const { h, expect } = ctx;
    const theme = themeOf(ctx);
    const { workflow } = await ranThroughNone(h, expect, 'Insurance branch');
    let page: BrowserPage | undefined;
    try {
      page = await editor(h, theme, workflow.id);
      const sheet = await runSheet(page);
      const ground = await groundOf(sheet);
      const least = theme === 'dark' ? 0.965 : 0.955;
      expect.ok(ground.alpha >= least, `the sheet's ground is at least ${least} opaque, so the blue button behind it is only a tint: ${ground.colour}`);
      expect.ok(!/saturate/.test(ground.filter) && /blur/.test(ground.filter), `the sheet blurs what is behind it with no colour boost: ${ground.filter}`);
      const cdp = await page.context().newCDPSession(page);
      await cdp.send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-transparency', value: 'reduce' }] });
      await pause(300);
      const solid = await groundOf(sheet);
      expect.ok(solid.alpha === 1 && !/blur/.test(solid.filter), `with less transparency asked for the sheet is solid: ${solid.colour} ${solid.filter}`);
    } finally {
      await closing(page);
    }
  },

  'the versions sheet sits on the denser glass too': async (ctx) => {
    const { h, expect } = ctx;
    const theme = themeOf(ctx);
    const { workflow } = await published(h, expect, 'Versions', branchy(`design versions ${key('t')}`));
    let page: BrowserPage | undefined;
    try {
      page = await editor(h, theme, workflow.id);
      await page.getByTestId('open-versions').click({ timeout: WAIT });
      const sheet = page.getByTestId('versions-sheet');
      await sheet.waitFor({ state: 'visible', timeout: WAIT });
      await pause(400);
      const ground = await groundOf(sheet);
      const least = theme === 'dark' ? 0.965 : 0.955;
      expect.ok(ground.alpha >= least && !/saturate/.test(ground.filter), `the versions sheet is on the denser glass with no colour boost: ${ground.colour} ${ground.filter}`);
    } finally {
      await closing(page);
    }
  },

  "the run sheet's first line names the trigger as the canvas does": async (ctx) => {
    const { h, expect } = ctx;
    const { workflow, tag } = await ranThroughNone(h, expect, 'Insurance branch');
    let page: BrowserPage | undefined;
    try {
      page = await editor(h, themeOf(ctx), workflow.id);
      const card = (await page.getByTestId('trigger-trigger-1').innerText()).replace(/\s+/g, ' ').trim();
      const sheet = await runSheet(page);
      const log = (await sheet.getByTestId('enrollment-log').innerText()).replace(/\s+/g, ' ');
      expect.ok(log.includes(`Started by the trigger Tag added: ${tag}.`), `the trigger's line reads "Started by the trigger Tag added: ${tag}." as the card says (card: ${words(card)}): ${words(log)}`);
      expect.ok(!/A tag is added to a Contact/.test(log), "the line never gives the kind's description");
    } finally {
      await closing(page);
    }
  },

  'a Scheduler added with nothing set names Repeat, At and Smart list once each in plain words, and its filters say everyone on the smart list enters': async (ctx) => {
    const { h, expect } = ctx;
    const blank = await create(h, expect, 'Winter check-up reminder');
    let page: BrowserPage | undefined;
    try {
      page = await open(h, themeOf(ctx), `automation/workflows/${blank.id}`);
      await page.getByTestId('add-trigger').click({ timeout: WAIT });
      await page.getByTestId('trigger-choice-scheduler').click({ timeout: WAIT });
      const panel = page.getByTestId('trigger-panel');
      await panel.waitFor({ state: 'visible', timeout: WAIT });
      const notice = panel.getByTestId('refusal');
      expect.ok(await visible(notice), 'the panel asks for what the trigger still needs');
      const said = (await notice.innerText()).replace(/\s+/g, ' ').trim();
      expect.ok(!/\b(every|at|smartListId|smart list)\b for this trigger|Set (every|at|smart list|smartListId)\b/i.test(said), `no option's key is named: ${words(said)}`);
      for (const label of ['Repeat', 'At', 'Smart list']) {
        const times = said.split(new RegExp(`\\b${label}:`)).length - 1;
        expect.equal(times, 1, `${label} is named once, by its label: ${words(said)}`);
      }
      const filters = (await panel.getByTestId('trigger-filters').innerText()).replace(/\s+/g, ' ');
      expect.ok(/everyone on the smart list enters/.test(filters) && !/every event this trigger hears/.test(filters), `the filters line speaks of the smart list: ${words(filters)}`);
    } finally {
      await closing(page);
    }
  },

  'a Once schedule says the day it runs (as a draft, live and once passed), and every schedule\'s card says when it runs': async (ctx) => {
    const { h, expect } = ctx;
    const theme = themeOf(ctx);
    const now = Date.now();
    const soon = now + 5 * 60_000;
    const draftOnce = await scheduled(h, expect, 'Winter check-up once', [{ every: 'once', date: dateIn(soon), at: clockIn(soon) }]);
    const undated = await scheduled(h, expect, 'Winter check-up once, no day yet', [{ every: 'once', at: clockIn(soon) }]);
    const many = await scheduled(h, expect, 'Check-up schedules', [
      { every: 'daily', at: '09:00' },
      { every: 'weekly', days: ['mon', 'thu'], at: '09:00' },
      { every: 'monthly', at: '09:00' },
    ]);
    let page: BrowserPage | undefined;
    try {
      page = await editor(h, theme, draftOnce.id);
      const card = (await page.locator('.react-flow__node[data-id="t:trigger-1"]').innerText()).replace(/\s+/g, ' ');
      const minute = clockIn(soon).slice(3);
      expect.ok(new RegExp(`Once at \\d{1,2}:${minute}`).test(card), `the card says when it runs (Once at …:${minute}): ${words(card)}`);
      await page.getByTestId('trigger-trigger-1').click({ timeout: WAIT });
      const panel = page.getByTestId('trigger-panel');
      await panel.waitFor({ state: 'visible', timeout: WAIT });
      await pause(500);
      const day = await dayWords(page, soon);
      const drafted = (await panel.innerText()).replace(/\s+/g, ' ');
      expect.ok(drafted.includes(`Published now, it runs once: ${day} at`) && drafted.includes(':' + minute) && drafted.includes('London time'), `as a draft the panel names the day it would run (${day}): ${words(drafted)}`);
      await closing(page);
      page = undefined;
      page = await editor(h, theme, undated.id);
      await page.getByTestId('trigger-trigger-1').click({ timeout: WAIT });
      await page.getByTestId('trigger-panel').waitFor({ state: 'visible', timeout: WAIT });
      await pause(500);
      const noDay = (await page.getByTestId('trigger-panel').innerText()).replace(/\s+/g, ' ');
      expect.ok(!/it runs once:|Runs once:|Was due once:/.test(noDay), `with no Date the panel names no day it runs: ${words(noDay)}`);
      await closing(page);
      page = undefined;
      const out = await raw<{ workflow: Workflow }>(h, expect, 'workflows.publish', { id: draftOnce.id }, 'publishing the Once schedule');
      const at = (out.workflow as unknown as { lastPublished?: { publishedAt?: string } | null }).lastPublished?.publishedAt;
      expect.ok(typeof at === 'string', 'the workflow says when it was published');
      page = await editor(h, theme, draftOnce.id);
      await page.getByTestId('trigger-trigger-1').click({ timeout: WAIT });
      await page.getByTestId('trigger-panel').waitFor({ state: 'visible', timeout: WAIT });
      await pause(500);
      const living = (await page.getByTestId('trigger-panel').innerText()).replace(/\s+/g, ' ');
      expect.ok(living.includes(`Runs once: ${day} at`), `live, the panel says the day it runs (${day}): ${words(living)}`);
      await closing(page);
      page = undefined;
      page = await editor(h, theme, draftOnce.id, SIZE, soon + 15 * 60_000);
      await page.getByTestId('trigger-trigger-1').click({ timeout: WAIT });
      await page.getByTestId('trigger-panel').waitFor({ state: 'visible', timeout: WAIT });
      await pause(500);
      const passed = (await page.getByTestId('trigger-panel').innerText()).replace(/\s+/g, ' ');
      expect.ok(passed.includes(`Was due once: ${day} at`), `once its time has passed, the panel says it was due then (${day}): ${words(passed)}`);
      await closing(page);
      page = undefined;
      page = await editor(h, theme, many.id);
      const said = await Promise.all([1, 2, 3].map(async (i) => (await page?.locator(`.react-flow__node[data-id="t:trigger-${i}"]`).innerText())?.replace(/\s+/g, ' ') ?? ''));
      expect.ok(/Every day at 09:00/.test(said[0] ?? ''), `a daily schedule's card: ${words(said[0] ?? '')}`);
      expect.ok(/Every Monday and Thursday at 09:00/.test(said[1] ?? ''), `a weekly schedule's card: ${words(said[1] ?? '')}`);
      expect.ok(/Every month on day 1 at 09:00/.test(said[2] ?? ''), `a monthly schedule's card: ${words(said[2] ?? '')}`);
    } finally {
      await closing(page);
    }
  },

  "a new tag step's picker opens on the first click right after its name is typed": async (ctx) => {
    const { h, expect } = ctx;
    const made = await create(h, expect, 'New patient welcome', welcome(`first visit booked ${key('t')}`));
    let page: BrowserPage | undefined;
    try {
      page = await editor(h, themeOf(ctx), made.id);
      await page.getByTestId('add-step-end').first().click({ timeout: WAIT });
      await page.getByTestId('add-step-add-tag').click({ timeout: WAIT });
      const panel = page.getByTestId('step-panel');
      await panel.waitFor({ state: 'visible', timeout: WAIT });
      expect.ok(await visible(panel.getByTestId('refusal')), 'the new step asks for its tag');
      await panel.getByLabel('Action name').fill('Flag for a call back');
      await panel.locator('[data-slot="combobox-trigger"]').first().click({ timeout: WAIT });
      await pause(400);
      expect.ok(await page.locator('[data-slot="combobox-content"]').isVisible(), 'one click opens the tag picker');
    } finally {
      await closing(page);
    }
  },

  "typing a held step's name sends no save; choosing its tag saves it with that name and the notice goes": async (ctx) => {
    const { h, expect } = ctx;
    const made = await create(h, expect, 'New patient welcome', welcome(`first visit booked ${key('t')}`));
    let page: BrowserPage | undefined;
    try {
      page = await editor(h, themeOf(ctx), made.id);
      const sent: { status: number; body: string }[] = [];
      page.on('response', (r) => {
        if (r.request().method() === 'POST' && new URL(r.url()).pathname.endsWith('/workflows/update')) sent.push({ status: r.status(), body: r.request().postData() ?? '' });
      });
      await page.getByTestId('add-step-end').first().click({ timeout: WAIT });
      await page.getByTestId('add-step-add-tag').click({ timeout: WAIT });
      const panel = page.getByTestId('step-panel');
      await panel.waitFor({ state: 'visible', timeout: WAIT });
      expect.ok(await visible(panel.getByTestId('refusal')), 'the new step asks for its tag');
      await pause(1_500);
      const before = sent.length;
      const name = panel.getByLabel('Action name');
      const named = await name.inputValue();
      await name.click({ timeout: WAIT });
      await page.keyboard.press('ControlOrMeta+a');
      await name.pressSequentially('Flag for a call back', { delay: 40 });
      await pause(2_000);
      const typing = sent.slice(before);
      expect.equal(typing.map((s) => s.status), [], `typing the name of a step held for its tag sends no save (${typing.length} sent while typing)`);
      const tag = `call back ${key('t')}`;
      await raw(h, expect, 'tags.create', { name: tag }, 'making the tag in Settings', OWNER, 'Acme');
      await panel.locator('[data-slot="combobox-trigger"]').first().click({ timeout: WAIT });
      await page.locator('[data-slot="combobox-content"] input').fill(tag);
      const option = page.locator('[data-slot="combobox-content"] [role="option"]').filter({ hasText: new RegExp(`^${tag}$`) }).first();
      await option.waitFor({ state: 'visible', timeout: WAIT });
      const offered = await option.innerText();
      await option.click({ timeout: WAIT });
      type Kept = { id: string; kind: string; name?: string; tags?: string[] };
      let last: Kept[] = [];
      const saved = await poll(
        async () => {
          const w = await raw<Workflow>(h, expect, 'workflows.get', { id: made.id }, 'reading the draft');
          last = (w.draft.steps as unknown as Kept[]).filter((s) => s.kind === 'tags' && s.id !== 'tag-1' && s.id !== 'tag-2');
          const step = last.find((s) => (s.tags ?? []).length > 0);
          return step ?? null;
        },
        'the new step saved with a tag',
        WAIT,
      ).catch(async () => {
        throw new Error(`choosing "${offered}" saved no tag on the new step (it read ${words(named)} before; saved now: ${JSON.stringify(last)}; the panel says ${words(await panel.innerText().catch(() => ''))}; saves sent: ${JSON.stringify(sent.map((x) => x.status))})`);
      });
      expect.equal(saved.name, 'Flag for a call back', `the step is saved with the name typed while it was held: ${JSON.stringify(saved)}`);
      expect.ok(await panel.getByTestId('refusal').waitFor({ state: 'hidden', timeout: WAIT }).then(() => true, () => false), 'the notice asking for the tag goes');
    } finally {
      await closing(page);
    }
  },
};

export default checks;
