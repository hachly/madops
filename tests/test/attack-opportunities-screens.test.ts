// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import type { RoleAction } from '@mados/tools';
import { afterAll, afterEach, beforeAll, describe, expect, it } from 'vitest';
import type { BrowserPage, HarnessBrowser } from '../src/browser.ts';
import type { Driver, Harness } from '../src/index.ts';
import { OWNER, asAssigned, code, ok, rest, said, userId, type PipelineOut } from './attack-opportunities.ts';
import { STAFF_ACTIONS, asRole, bootRecords } from './attack-records.ts';
import { clientTree, prose, template } from './attack-documents-fields.ts';

let h: Harness;
let browser: HarnessBrowser;

beforeAll(async () => {
  h = await bootRecords();
  browser = await h.browser();
}, 600_000);
afterAll(async () => {
  await h?.close();
});

const opened: BrowserPage[] = [];
afterEach(async () => {
  for (const page of opened.splice(0)) await page.context().close().catch(() => undefined);
});

const owner = (): Driver => rest(h);
const WAIT = 15_000;

interface Money {
  amountMicros: number;
  currency: string;
}

interface Deal {
  id: string;
  version: number;
  name: string;
  pipelineId: string;
  stageId: string;
  status: string;
  lostReason?: string | null;
  value?: Money;
  ownerId: string | null;
  followerIds: string[];
  contactId: string | null;
  source?: string | null;
  expectedCloseDate?: string | null;
  tags: { name: string }[];
  deletedAt: string | null;
  fields: Record<string, unknown>;
}

interface Page {
  opportunities: Deal[];
  count: number;
  stages?: { stageId: string; count: number; total?: Money }[];
  cardFields?: string[];
}

interface Stage {
  id: string;
  name: string;
  color: string | null;
  probability: number | null;
  inReports: boolean;
}

interface Pipe {
  id: string;
  name: string;
  position: number;
  stages: Stage[];
  visibleTo: string[] | null;
}

interface Forecast {
  months?: { month: string; open: Money; weighted: Money; won: Money }[];
  undated?: { open: Money; weighted: Money; opportunityIds: string[] };
  statuses: Record<'open' | 'won' | 'lost' | 'abandoned', { count: number; total: Money }>;
}

interface El {
  getAttribute(name: string): string | null;
  textContent: string | null;
  querySelector(selector: string): El | null;
  querySelectorAll(selector: string): ArrayLike<El>;
}

const run = newId().slice(-4);
const FIRST = ['Grace', 'Mateo', 'Hannah', 'Omar', 'Priya', 'Lucas', 'Amara', 'Tomasz', 'Ingrid', 'Kwame', 'Sofia', 'Daniel', 'Leila', 'Rafael', 'Mei', 'Owen', 'Nadia', 'Felix', 'Zara', 'Henrik'];
const LAST = ['Okafor', 'Alvarez', 'Lindqvist', 'Haddad', 'Raman', 'Moreau', 'Mensah', 'Nowak', 'Berg', 'Asante', 'Rossi', 'Brennan', 'Farouk', 'Costa', 'Chen', 'Pryce', 'Karimi', 'Weber', 'Hughes', 'Dahl'];
const PLACES = ['Harbourside', 'Riverside', 'Ashford', 'Kingsbury', 'Elmwood', 'Westgate', 'Millbrook', 'Oakridge', 'Fairview', 'Northfield', 'Bramley', 'Larkhill'];
const TRADES = ['kitchen refits', 'roofing jobs', 'solar installs', 'office fit-outs', 'landscaping', 'bathroom remodels', 'loft conversions', 'window replacements'];
let people = 0;
let pipelines = 0;

async function person(first?: string, last?: string, extra: Record<string, unknown> = {}): Promise<{ id: string; name: string; email: string }> {
  const n = people++;
  const firstName = first ?? FIRST[n % FIRST.length] ?? 'Grace';
  const lastName = last ?? LAST[(n * 7 + Math.floor(n / LAST.length)) % LAST.length] ?? 'Okafor';
  const email = `${firstName}.${lastName}.${run}${n}@example.com`.toLowerCase();
  const made = ok<{ id: string }>(await owner().call('contacts.create', { firstName, lastName, email, ...extra }), `adding ${firstName} ${lastName}`);
  return { id: made.id, name: `${firstName} ${lastName}`, email };
}

async function pipeline(stages: (string | { name: string; probability?: number; color?: string })[], name?: string): Promise<Pipe> {
  const n = pipelines++;
  const named = name ?? `${PLACES[n % PLACES.length] ?? 'Harbourside'} ${TRADES[Math.floor(n / PLACES.length) % TRADES.length] ?? 'kitchen refits'}`;
  return ok<Pipe>(await owner().call('pipelines.create', { name: named, stages: stages.map((s) => (typeof s === 'string' ? { name: s } : s)) }), `making the pipeline ${named}`);
}

function stageOf(p: Pipe | PipelineOut, name: string): string {
  const found = p.stages.find((s) => s.name === name);
  if (!found) throw new Error(`no stage ${name} in ${p.name}`);
  return found.id;
}

async function deal(p: Pipe, name: string, input: Record<string, unknown> = {}, d: Driver = owner()): Promise<Deal> {
  const contactId = (input['contactId'] as string | undefined) ?? (await person()).id;
  return ok<Deal>(await d.call('opportunities.create', { name, pipelineId: p.id, stageId: p.stages[0]?.id, contactId, ...input }), `adding ${name}`);
}

async function get(id: string, d: Driver = owner()): Promise<Deal> {
  return ok<Deal>(await d.call('opportunities.get', { id }), `reading ${id}`);
}

async function listOf(input: Record<string, unknown>, d: Driver = owner()): Promise<Page> {
  return ok<Page>(await d.call('opportunities.list', { limit: 200, ...input }), `listing ${JSON.stringify(input)}`);
}

const countWords = (n: number) => (n === 1 ? '1 Opportunity' : `${n} Opportunities`);

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function until<T>(read: () => Promise<T>, done: (value: T) => boolean, ms = WAIT): Promise<T> {
  let value = await read();
  for (const end = Date.now() + ms; !done(value) && Date.now() < end; ) {
    await sleep(250);
    value = await read();
  }
  return value;
}

function decimal(micros: bigint): string {
  const abs = micros < 0n ? -micros : micros;
  const fraction = (abs % 1_000_000n).toString().padStart(6, '0').replace(/0+$/, '');
  return `${micros < 0n ? '-' : ''}${(abs / 1_000_000n).toString()}${fraction ? `.${fraction}` : ''}`;
}

function usd(micros: bigint | number, currency = 'USD'): string {
  const money = new Intl.NumberFormat('en-US', { style: 'currency', currency });
  const value = BigInt(micros);
  const unit = 10n ** BigInt(6 - (money.resolvedOptions().maximumFractionDigits ?? 2));
  const size = value < 0n ? -value : value;
  if (size > 0n && size * 2n < unit) return `${value < 0n ? '-' : ''}<${money.format(decimal(unit) as Intl.StringNumericLiteral)}`;
  return money.format(decimal(value) as Intl.StringNumericLiteral);
}

function cents(n: bigint): string {
  return usd(n * 10_000n);
}

const nearest = (micros: bigint) => String(Number(micros));

async function open(as: string, path: string, subAccount = 'Acme'): Promise<BrowserPage> {
  const page = await browser.page({ as, subAccount, locale: 'en-US', timezoneId: 'UTC' });
  opened.push(page);
  await page.setViewportSize({ width: 1720, height: 1050 });
  await page.goto(browser.path(subAccount, path));
  await page.waitForLoadState('networkidle');
  return page;
}

async function visible(locator: ReturnType<BrowserPage['locator']>, timeout = 10_000): Promise<boolean> {
  return locator
    .first()
    .waitFor({ state: 'visible', timeout })
    .then(
      () => true,
      () => false,
    );
}

async function gone(locator: ReturnType<BrowserPage['locator']>, timeout = 10_000): Promise<boolean> {
  return locator
    .first()
    .waitFor({ state: 'detached', timeout })
    .then(
      () => true,
      () => false,
    );
}

const cardOf = (page: BrowserPage, name: string) => page.locator(`[data-testid="board-card"][data-name="${name}"]`);
const columnOf = (page: BrowserPage, stage: string) => page.locator(`[data-testid="board-column"][data-stage="${stage}"]`);

async function cardsByStage(page: BrowserPage): Promise<Record<string, string[]>> {
  return page.getByTestId('board-column').evaluateAll((columns: El[]) =>
    Object.fromEntries(
      columns.map((c) => [
        c.getAttribute('data-stage') ?? '',
        Array.from(c.querySelectorAll('[data-testid="board-card"]'))
          .map((card) => card.getAttribute('data-name') ?? '')
          .sort(),
      ]),
    ),
  );
}

async function shownTotals(page: BrowserPage): Promise<Record<string, { micros: string | null; text: string }>> {
  return page.getByTestId('board-column').evaluateAll((columns: El[]) =>
    Object.fromEntries(
      columns.map((c) => {
        const total = c.querySelector('[data-testid="stage-total"]');
        return [c.getAttribute('data-stage') ?? '', { micros: total?.getAttribute('data-micros') ?? null, text: (total?.textContent ?? '').trim() }];
      }),
    ),
  );
}

function totalsFor(expected: Record<string, bigint>): Record<string, { micros: string; text: string }> {
  return Object.fromEntries(Object.entries(expected).map(([stage, micros]) => [stage, { micros: nearest(micros), text: usd(micros) }]));
}

async function settledTotals(page: BrowserPage, expected: Record<string, bigint>): Promise<Record<string, { micros: string | null; text: string }>> {
  const want = JSON.stringify(totalsFor(expected));
  return until(() => shownTotals(page), (shown) => JSON.stringify(shown) === want);
}

async function toolTotals(p: Pipe, status: string | null, d: Driver = owner()): Promise<Record<string, { micros: string | null; text: string }>> {
  const page = await listOf({ pipelineId: p.id, ...(status ? { filter: { field: 'status', op: 'is', value: status } } : {}), limit: 1 }, d);
  return Object.fromEntries(
    p.stages.map((s) => {
      const t = page.stages?.find((x) => x.stageId === s.id)?.total;
      return [s.name, { micros: t ? String(t.amountMicros) : null, text: t ? usd(t.amountMicros, t.currency) : '' }];
    }),
  );
}

async function cardMenu(page: BrowserPage, name: string, item: string): Promise<void> {
  await cardOf(page, name).getByTestId('card-menu').click();
  await page.getByRole('menuitem', { name: item, exact: true }).click();
}

async function undoToast(page: BrowserPage, words?: string): Promise<boolean> {
  const toast = words ? page.locator('[data-slot="toast"]').filter({ hasText: words }) : page.locator('[data-slot="toast"]');
  const undo = toast.getByRole('button', { name: 'Undo' });
  return undo
    .first()
    .click({ timeout: 10_000 })
    .then(
      () => true,
      () => false,
    );
}

async function choose(page: BrowserPage, trigger: ReturnType<BrowserPage['locator']>, option: string): Promise<void> {
  await trigger.click();
  await page.getByRole('option', { name: option, exact: true }).click();
}

async function pickPerson(page: BrowserPage, trigger: ReturnType<BrowserPage['locator']>, name: string): Promise<void> {
  await trigger.click();
  await page.getByRole('combobox', { name: 'Search people' }).last().fill(name);
  await page.getByRole('option', { name: new RegExp(`^${name}\\b`) }).first().click();
}

async function words(page: BrowserPage): Promise<string> {
  return (await page.locator('body').innerText({ timeout: 5_000 }).catch(() => '')).replace(/\s+/g, ' ');
}

async function withRole<T>(who: string, rights: Record<string, readonly RoleAction[]>, fn: () => Promise<T>, hiddenFields?: string[]): Promise<T> {
  return asRole(h, who, { rights, ...(hiddenFields ? { hiddenFields } : {}) }, fn);
}

const DEALS: Record<string, readonly RoleAction[]> = { contacts: STAFF_ACTIONS, opportunities: STAFF_ACTIONS, notes: STAFF_ACTIONS, tasks: STAFF_ACTIONS };

describe('the board', () => {
  it('a card dragged to another stage moves there, both totals follow to the micro past 2^53, and Undo puts it back', async () => {
    const p = await pipeline(['New lead', 'Site survey', 'Quote sent']);
    const big = 9_007_199_254_740_990n;
    const harbour = await deal(p, 'Harbourside office fit-out', { value: { amountMicros: Number(big) } });
    await deal(p, 'Riverside warehouse roof', { value: { amountMicros: Number(big) } });
    await deal(p, 'Ashford dental surgery refit', { stageId: stageOf(p, 'Site survey'), value: { amountMicros: 1_234_560_000 } });
    const page = await open(OWNER, `opportunities?pipeline=${p.id}`);

    const before = { 'New lead': 2n * big, 'Site survey': 1_234_560_000n, 'Quote sent': 0n };
    expect(await settledTotals(page, before), 'before the drag').toEqual(totalsFor(before));
    expect(await toolTotals(p, 'open'), 'the tool before the drag').toEqual(totalsFor(before));

    await cardOf(page, harbour.name).dragTo(columnOf(page, 'Site survey'));
    const moved = await until(() => get(harbour.id), (d) => d.stageId === stageOf(p, 'Site survey'));
    const after = { 'New lead': big, 'Site survey': big + 1_234_560_000n, 'Quote sent': 0n };
    const shownAfter = await settledTotals(page, after);
    const onBoard = (await cardsByStage(page))['Site survey'] ?? [];
    expect({ stage: moved.stageId, shown: shownAfter, tool: await toolTotals(p, 'open'), onBoard: onBoard.includes(harbour.name) }).toEqual({
      stage: stageOf(p, 'Site survey'),
      shown: totalsFor(after),
      tool: totalsFor(after),
      onBoard: true,
    });

    expect(await undoToast(page, harbour.name), 'the move offers Undo').toBe(true);
    const back = await until(() => get(harbour.id), (d) => d.stageId === stageOf(p, 'New lead'));
    expect({ stage: back.stageId, shown: await settledTotals(page, before), tool: await toolTotals(p, 'open') }).toEqual({ stage: stageOf(p, 'New lead'), shown: totalsFor(before), tool: totalsFor(before) });
  });

  it("a stage total past 2^53 that no number holds exactly settles on the tool's nearest number after a 1-micro card moves out, on both columns", async () => {
    const p = await pipeline(['New lead', 'Booked']);
    const max = BigInt(Number.MAX_SAFE_INTEGER);
    await deal(p, 'Kingsbury hospital wing', { value: { amountMicros: Number.MAX_SAFE_INTEGER } });
    const small = ['Pryce doorbell fitting', 'Weber letterbox swap', 'Chen tap washer', 'Dahl smoke alarm test'];
    for (const name of small) await deal(p, name, { value: { amountMicros: 1 } });
    const page = await open(OWNER, `opportunities?pipeline=${p.id}`);
    const before = { 'New lead': max + 4n, Booked: 0n };
    const shownBefore = await settledTotals(page, before);
    await cardMenu(page, 'Chen tap washer', 'Booked');
    await until(async () => (await listOf({ pipelineId: p.id, filter: { field: 'stageId', op: 'is', value: stageOf(p, 'Booked') } })).count, (n) => n === 1);
    const after = { 'New lead': max + 3n, Booked: 1n };
    expect({ before: shownBefore, after: await settledTotals(page, after), tool: await toolTotals(p, 'open') }).toEqual({ before: totalsFor(before), after: totalsFor(after), tool: totalsFor(after) });
  });

  it("each card menu action: move to a stage, Won, Lost with a reason, Abandoned, Reopen from each tab, and delete with Undo, every stage total exact after each", async () => {
    const p = await pipeline(['Enquiry', 'Proposal', 'Negotiation']);
    const kitchen = await deal(p, 'Elmwood family kitchen', { value: { amount: 18_750 } });
    await deal(p, 'Westgate cafe counter', { value: { amount: 4_200.5 } });
    const page = await open(OWNER, `opportunities?pipeline=${p.id}`);
    const k = 18_750_000_000n;
    const w = 4_200_500_000n;
    const check = async (status: string, expected: Record<string, bigint>, what: string) => {
      expect({ shown: await settledTotals(page, expected), tool: await toolTotals(p, status) }, what).toEqual({ shown: totalsFor(expected), tool: totalsFor(expected) });
    };
    await check('open', { Enquiry: k + w, Proposal: 0n, Negotiation: 0n }, 'at first');

    await cardMenu(page, kitchen.name, 'Negotiation');
    expect((await until(() => get(kitchen.id), (d) => d.stageId === stageOf(p, 'Negotiation'))).stageId, 'moved from the menu').toBe(stageOf(p, 'Negotiation'));
    await check('open', { Enquiry: w, Proposal: 0n, Negotiation: k }, 'after the move');

    await cardMenu(page, kitchen.name, 'Won');
    expect((await until(() => get(kitchen.id), (d) => d.status === 'won')).status, 'won from the menu').toBe('won');
    expect(await gone(cardOf(page, kitchen.name)), 'a won card leaves the Open tab').toBe(true);
    await check('open', { Enquiry: w, Proposal: 0n, Negotiation: 0n }, 'open after the win');
    await page.getByTestId('quick-won').click();
    expect(await visible(cardOf(page, kitchen.name)), 'the Won tab shows it').toBe(true);
    await check('won', { Enquiry: 0n, Proposal: 0n, Negotiation: k }, 'the Won tab');
    await cardMenu(page, kitchen.name, 'Reopen');
    expect((await until(() => get(kitchen.id), (d) => d.status === 'open')).status, 'reopened from the Won tab').toBe('open');

    await page.getByTestId('quick-open').click();
    await cardMenu(page, kitchen.name, 'Lost');
    await choose(page, page.getByTestId('lost-reason'), 'Timing');
    await page.getByTestId('lost-confirm').click();
    const lost = await until(() => get(kitchen.id), (d) => d.status === 'lost');
    expect({ status: lost.status, reason: lost.lostReason }, 'lost with a reason from the menu').toEqual({ status: 'lost', reason: 'Timing' });
    await page.getByTestId('quick-lost').click();
    await check('lost', { Enquiry: 0n, Proposal: 0n, Negotiation: k }, 'the Lost tab');
    await cardMenu(page, kitchen.name, 'Reopen');
    expect((await until(() => get(kitchen.id), (d) => d.status === 'open')).status, 'reopened from the Lost tab').toBe('open');

    await page.getByTestId('quick-open').click();
    await cardMenu(page, kitchen.name, 'Abandoned');
    expect((await until(() => get(kitchen.id), (d) => d.status === 'abandoned')).status, 'abandoned from the menu').toBe('abandoned');
    await page.getByTestId('quick-abandoned').click();
    expect(await visible(cardOf(page, kitchen.name)), 'the Abandoned tab shows it').toBe(true);
    await check('abandoned', { Enquiry: 0n, Proposal: 0n, Negotiation: k }, 'the Abandoned tab');
    await cardMenu(page, kitchen.name, 'Reopen');
    expect((await until(() => get(kitchen.id), (d) => d.status === 'open')).status, 'reopened from the Abandoned tab').toBe('open');

    await page.getByTestId('quick-open').click();
    await check('open', { Enquiry: w, Proposal: 0n, Negotiation: k }, 'open again');
    await cardMenu(page, kitchen.name, 'Move to trash');
    const trashed = await until(
      async () => code(await owner().call('opportunities.get', { id: kitchen.id })),
      (c) => c !== 'ok',
    );
    expect({ trashed, off: await gone(cardOf(page, kitchen.name)) }, 'deleted from the menu').toEqual({ trashed: 'not_found', off: true });
    await check('open', { Enquiry: w, Proposal: 0n, Negotiation: 0n }, 'after the delete');
    expect(await undoToast(page), 'the delete offers Undo').toBe(true);
    const restored = await until(() => owner().call('opportunities.get', { id: kitchen.id }), (o) => o.ok);
    expect({ back: code(restored), onBoard: await visible(cardOf(page, kitchen.name)) }, 'Undo brings it back').toEqual({ back: 'ok', onBoard: true });
    await check('open', { Enquiry: w, Proposal: 0n, Negotiation: k }, 'after the Undo');
  });

  it('the status tabs each show exactly the Opportunities of that status, with the count beside the pipeline, and All shows every one', async () => {
    const p = await pipeline(['Booked call', 'Proposal']);
    const names = { open: ['Kingsbury loft conversion', 'Oakridge garden studio'], won: ['Fairview roof repair'], lost: ['Bramley bathroom suite'], abandoned: ['Larkhill porch extension'] };
    for (const [status, list] of Object.entries(names)) {
      for (const name of list) {
        const made = await deal(p, name, { value: { amount: 2_500 } });
        if (status !== 'open') ok(await owner().call('opportunities.status.set', { id: made.id, status, ...(status === 'lost' ? { lostReason: 'Price' } : {}) }), `marking ${name} ${status}`);
      }
    }
    const page = await open(OWNER, `opportunities?pipeline=${p.id}`);
    const seen: Record<string, { cards: string[]; count: string }> = {};
    const want: Record<string, { cards: string[]; count: string }> = {};
    for (const tab of ['open', 'won', 'lost', 'abandoned', 'all'] as const) {
      await page.getByTestId(`quick-${tab}`).click();
      const expected = (tab === 'all' ? Object.values(names).flat() : names[tab]).slice().sort();
      const cards = await until(
        async () => Object.values(await cardsByStage(page)).flat().sort(),
        (shown) => JSON.stringify(shown) === JSON.stringify(expected),
      );
      const tool = await listOf({ pipelineId: p.id, ...(tab === 'all' ? {} : { filter: { field: 'status', op: 'is', value: tab } }), limit: 1 });
      const count = await until(
        async () => (await page.getByTestId('opportunities-count').innerText().catch(() => '')).trim(),
        (text) => text === countWords(tool.count),
      );
      seen[tab] = { cards, count };
      want[tab] = { cards: expected, count: countWords(expected.length) };
    }
    expect(seen).toEqual(want);
  });

  it('a smart list saved from the board filters it, shows as a tab at once, and filters it again when reopened after a reload', async () => {
    const p = await pipeline(['New lead', 'Quoted']);
    await deal(p, 'Millbrook patio and steps', { source: 'Trade show' });
    await deal(p, 'Northfield driveway resurfacing', { source: 'Trade show', stageId: stageOf(p, 'Quoted') });
    await deal(p, 'Westgate fence panels', { source: 'Website' });
    const all = ['Millbrook patio and steps', 'Northfield driveway resurfacing', 'Westgate fence panels'];
    const show = ['Millbrook patio and steps', 'Northfield driveway resurfacing'];
    const listName = `Trade show leads ${PLACES[pipelines % PLACES.length] ?? ''}`.trim();
    const page = await open(OWNER, `opportunities?pipeline=${p.id}`);

    await page.getByTestId('filter-button').click();
    const drawer = page.getByTestId('filter-drawer');
    await drawer.getByRole('searchbox', { name: 'Search fields' }).fill('Source');
    await drawer.getByTestId('filter-fields').getByRole('button', { name: 'Source', exact: true }).click();
    await drawer.getByRole('textbox', { name: 'Value' }).fill('Trade show');
    await drawer.getByTestId('filter-apply').click();
    const filtered = await until(async () => Object.values(await cardsByStage(page)).flat().sort(), (cards) => JSON.stringify(cards) === JSON.stringify(show));

    await page.getByTestId('board-smart-lists').getByTestId('smart-list-save').click();
    await page.locator('#smart-list-name').fill(listName);
    await page.getByRole('dialog').getByRole('button', { name: 'Save', exact: true }).click();
    const tab = page.getByTestId('board-smart-lists').getByRole('button', { name: listName, exact: true });
    const tabShown = await visible(tab);
    const pressed = tabShown ? await tab.getAttribute('aria-pressed') : null;
    const saved = ok<{ smartLists: { name: string; filter: unknown }[] }>(await owner().call('records.smart-lists.list', { kind: 'opportunity' }), 'reading the smart lists').smartLists.find((l) => l.name === listName);

    await page.goto(browser.path('Acme', `opportunities?pipeline=${p.id}`));
    await page.waitForLoadState('networkidle');
    const afterReload = await until(async () => Object.values(await cardsByStage(page)).flat().sort(), (cards) => JSON.stringify(cards) === JSON.stringify(all));
    await page.getByTestId('board-smart-lists').getByRole('button', { name: listName, exact: true }).click();
    const reopened = await until(async () => Object.values(await cardsByStage(page)).flat().sort(), (cards) => JSON.stringify(cards) === JSON.stringify(show));
    expect({ filtered, tabShown, pressed, savedFilter: JSON.stringify(saved?.filter ?? null).includes('Trade show'), afterReload, reopened }).toEqual({
      filtered: show,
      tabShown: true,
      pressed: 'true',
      savedFilter: true,
      afterReload: all,
      reopened: show,
    });
  });

  it("each User chooses their own card fields: the Owner's cards show the source and the open Task and note counts, Sam's cards keep the defaults", async () => {
    const p = await pipeline(['New lead', 'Proposal']);
    const job = await deal(p, 'Oakridge kitchen extension', { source: 'Referral', value: { amount: 32_000 } });
    for (const title of ['Measure the kitchen', 'Send the quote', 'Book the electrician']) ok(await owner().call('tasks.create', { title, recordIds: [job.id] }), `adding the Task ${title}`);
    const done = ok<{ id: string }>(await owner().call('tasks.create', { title: 'First call', recordIds: [job.id] }), 'a Task to finish');
    ok(await owner().call('tasks.complete', { id: done.id }), 'finishing it');
    for (const body of ['Wants an island and a pantry.', 'Budget agreed on the call.']) ok(await owner().call('records.notes.create', { recordIds: [job.id], body }), 'adding a note');
    try {
      const page = await open(OWNER, `opportunities?pipeline=${p.id}`);
      await page.getByTestId('card-fields-button').click();
      const dialog = page.getByTestId('card-fields-dialog');
      for (const key of ['source', 'taskCount', 'noteCount']) await dialog.locator(`[data-testid="card-field"][data-key="${key}"]`).click();
      await dialog.getByTestId('card-fields-save').click();
      const card = cardOf(page, job.name);
      const counts = await until(
        async () => card.getByTestId('card-count').evaluateAll((rows: El[]) => Object.fromEntries(rows.map((r) => [r.getAttribute('data-key') ?? '', (r.querySelector('dd')?.textContent ?? '').trim()]))),
        (c) => Object.keys(c).length === 2,
      );
      const ownerCard = await card.innerText();
      const ownerTool = await listOf({ pipelineId: p.id, limit: 5 });

      const sam = await open('Sam', `opportunities?pipeline=${p.id}`);
      const samCard = cardOf(sam, job.name);
      await samCard.waitFor({ state: 'visible', timeout: WAIT });
      const samCounts = await samCard.getByTestId('card-count').count();
      const samTool = await listOf({ pipelineId: p.id, limit: 5 }, rest(h, 'Sam'));
      expect({
        counts,
        showsSource: ownerCard.includes('Referral'),
        ownerFields: [...(ownerTool.cardFields ?? [])].sort(),
        samCounts,
        samShowsValue: (await samCard.innerText()).includes('$32,000.00'),
        samFields: samTool.cardFields ?? [],
      }).toEqual({
        counts: { taskCount: '3', noteCount: '2' },
        showsSource: true,
        ownerFields: ['expectedCloseDate', 'noteCount', 'source', 'tags', 'taskCount', 'value'],
        samCounts: 0,
        samShowsValue: true,
        samFields: [],
      });
    } finally {
      ok(await owner().call('opportunities.board.cards.set', { fields: ['value', 'expectedCloseDate', 'tags'] }), "putting the Owner's card fields back");
    }
  });
});

async function editField(scope: ReturnType<BrowserPage['locator']>, key: string, text: string): Promise<void> {
  const field = scope.getByTestId(`field-${key}`);
  await field.locator('button').first().click();
  await field.locator('input').fill(text);
  await field.locator('input').press('Enter');
}

describe("the board's record sheet and the full record page", () => {
  it('in the sheet over the board: name, value, stage, owner, followers, source, expected close date and tags are each saved, and the board behind shows them', async () => {
    const p = await pipeline(['New lead', 'Site survey', 'Quote sent']);
    const job = await deal(p, 'Kingsbury loft conversion', { value: { amount: 41_000 } });
    const page = await open(OWNER, `opportunities?pipeline=${p.id}`);
    await cardOf(page, job.name).getByTestId('board-card-open').click();
    const sheet = page.getByTestId('opportunity-sheet');
    await sheet.getByTestId('record-name').waitFor({ state: 'visible', timeout: WAIT });
    const renamed = 'Kingsbury loft conversion and dormer';

    await editField(sheet, 'name', renamed);
    await until(() => get(job.id), (d) => d.name === renamed);
    await editField(sheet, 'value', '48,500.25');
    await until(() => get(job.id), (d) => d.value?.amountMicros === 48_500_250_000);
    await editField(sheet, 'source', 'Neighbour referral');
    await until(() => get(job.id), (d) => d.source === 'Neighbour referral');
    await editField(sheet, 'expectedCloseDate', '2027-03-31');
    await until(() => get(job.id), (d) => d.expectedCloseDate === '2027-03-31');
    await choose(page, sheet.getByTestId('stage-move'), 'Quote sent');
    await until(() => get(job.id), (d) => d.stageId === stageOf(p, 'Quote sent'));
    const column = sheet.getByTestId('details-column');
    await pickPerson(page, column.getByTestId('owner').locator('[data-slot="combobox-trigger"]'), 'Kim');
    await until(() => get(job.id), (d) => d.ownerId === userId(h, 'Kim'));
    await column.getByTestId('followers').click();
    await pickPerson(page, page.getByRole('combobox', { name: 'Add a follower' }), 'Sam');
    await until(() => get(job.id), (d) => d.followerIds.includes(userId(h, 'Sam')));
    await page.keyboard.press('Escape');
    await column.getByTestId('tag-add').click();
    await column.getByTestId('tag-input').fill('Dormer');
    await column.getByTestId('tag-input').press('Enter');
    const saved = await until(() => get(job.id), (d) => d.tags.some((t) => t.name.toLowerCase() === 'dormer'));

    expect({
      name: saved.name,
      value: saved.value?.amountMicros,
      source: saved.source,
      close: saved.expectedCloseDate,
      stage: saved.stageId,
      owner: saved.ownerId,
      followers: saved.followerIds,
      tags: saved.tags.map((t) => t.name.toLowerCase()),
    }).toEqual({
      name: renamed,
      value: 48_500_250_000,
      source: 'Neighbour referral',
      close: '2027-03-31',
      stage: stageOf(p, 'Quote sent'),
      owner: userId(h, 'Kim'),
      followers: [userId(h, 'Sam')],
      tags: ['dormer'],
    });
    expect({ inColumn: (await cardsByStage(page))['Quote sent'], total: (await settledTotals(page, { 'New lead': 0n, 'Site survey': 0n, 'Quote sent': 48_500_250_000n }))['Quote sent'] }).toEqual({
      inColumn: [renamed],
      total: { micros: '48500250000', text: '$48,500.25' },
    });
  });

  it('on the full record page: the same edits save, Additional Contacts add and remove with Undo, the Documents card lists its document, and Book opens with the Contact and the Opportunity filled in', async () => {
    const p = await pipeline(['New lead', 'Proposal sent', 'Contract']);
    const buyer = await person('Ingrid', 'Berg');
    const partner = await person('Henrik', 'Dahl');
    const job = await deal(p, 'Berg lakeside cabin', { contactId: buyer.id, value: { amount: 96_000 } });
    const doc = ok<{ id: string; title: string }>(await owner().call('payments.documents.create', { templateId: (await template(h, { body: prose(clientTree()) })).id, recordId: job.id, contactId: buyer.id }), 'making a document about it');
    ok(await owner().call('calendars.create', { name: `Site visits ${PLACES[pipelines % PLACES.length] ?? ''}`.trim(), timeZone: 'UTC', durationMinutes: 60, slotIntervalMinutes: 60, noticeMinutes: 0, windowDays: 400, assignment: { mode: 'one', userIds: [userId(h, OWNER)], bookerPicks: false } }), 'making a Calendar');
    const page = await open(OWNER, `opportunities/${job.id}`);
    const record = page.getByTestId('record-page');
    await record.getByTestId('record-name').waitFor({ state: 'visible', timeout: WAIT });

    await editField(record, 'value', '101,250');
    await until(() => get(job.id), (d) => d.value?.amountMicros === 101_250_000_000);
    await editField(record, 'source', 'Spring home show');
    await until(() => get(job.id), (d) => d.source === 'Spring home show');
    await choose(page, record.getByTestId('stage-move'), 'Proposal sent');
    await until(() => get(job.id), (d) => d.stageId === stageOf(p, 'Proposal sent'));
    const renamed = 'Berg lakeside cabin and jetty';
    await editField(record, 'name', renamed);
    await until(() => get(job.id), (d) => d.name === renamed);
    await editField(record, 'expectedCloseDate', '2027-05-14');
    await until(() => get(job.id), (d) => d.expectedCloseDate === '2027-05-14');
    const column = record.getByTestId('details-column');
    await pickPerson(page, column.getByTestId('owner').locator('[data-slot="combobox-trigger"]'), 'Sam');
    await until(() => get(job.id), (d) => d.ownerId === userId(h, 'Sam'));
    await column.getByTestId('followers').click();
    await pickPerson(page, page.getByRole('combobox', { name: 'Add a follower' }), 'Kim');
    await until(() => get(job.id), (d) => d.followerIds.includes(userId(h, 'Kim')));
    await page.keyboard.press('Escape');
    await column.getByTestId('tag-add').click();
    await column.getByTestId('tag-input').fill('Waterfront');
    await column.getByTestId('tag-input').press('Enter');
    const edited = await until(() => get(job.id), (d) => d.tags.some((t) => t.name.toLowerCase() === 'waterfront'));

    const card = page.getByTestId('additional-contacts');
    await card.getByRole('combobox', { name: /Add a Contact/ }).click();
    await page.getByRole('combobox').last().fill('Henrik');
    await page.getByRole('option', { name: /Henrik Dahl/ }).first().click();
    const linked = async () =>
      ok<{ links: { other: { id: string } }[] }>(await owner().call('records.links.list', { recordId: job.id }), 'its links')
        .links.map((l) => l.other.id)
        .filter((id) => id === partner.id);
    const added = await until(linked, (ids) => ids.length === 1);
    const shownAdded = await visible(card.getByTestId('additional-contact').filter({ hasText: 'Henrik Dahl' }));
    await card.getByTestId('additional-contact-remove').first().click();
    const removed = await until(linked, (ids) => ids.length === 0);
    const undone = await undoToast(page, 'Henrik Dahl');
    const back = await until(linked, (ids) => ids.length === 1);
    const shownBack = await visible(card.getByTestId('additional-contact').filter({ hasText: 'Henrik Dahl' }));

    const documents = page.getByTestId('documents-card');
    const documentShown = await visible(documents.getByTestId('record-document').filter({ hasText: doc.title }));

    await page.getByTestId('appointments-card').getByRole('button', { name: 'Book' }).click();
    const dialog = page.getByTestId('book-dialog');
    await dialog.waitFor({ state: 'visible', timeout: WAIT });
    const filled = await until(
      async () => (await dialog.innerText()).replace(/\s+/g, ' '),
      (text) => text.includes(buyer.name) && text.includes(renamed),
    );

    expect({
      name: edited.name,
      value: edited.value?.amountMicros,
      source: edited.source,
      stage: edited.stageId,
      close: edited.expectedCloseDate,
      owner: edited.ownerId,
      followers: edited.followerIds,
      tags: edited.tags.map((t) => t.name.toLowerCase()),
      added: added.length,
      shownAdded,
      removed: removed.length,
      undone,
      back: back.length,
      shownBack,
      documentShown,
      contactFilled: filled.includes(buyer.name),
      opportunityFilled: filled.includes(renamed),
    }).toEqual({
      name: renamed,
      value: 101_250_000_000,
      source: 'Spring home show',
      stage: stageOf(p, 'Proposal sent'),
      close: '2027-05-14',
      owner: userId(h, 'Sam'),
      followers: [userId(h, 'Kim')],
      tags: ['waterfront'],
      added: 1,
      shownAdded: true,
      removed: 0,
      undone: true,
      back: 1,
      shownBack: true,
      documentShown: true,
      contactFilled: true,
      opportunityFilled: true,
    });
  });

  it('a booking made from Book is linked to the Opportunity and its Contact, and the Appointments card marks it as this one', async () => {
    const p = await pipeline(['New lead', 'Site visit']);
    const buyer = await person('Kwame', 'Asante');
    const job = await deal(p, 'Asante garden office', { contactId: buyer.id, value: { amount: 14_500 } });
    const calendar = `Garden visits ${PLACES[pipelines % PLACES.length] ?? ''}`.trim();
    ok(await owner().call('calendars.create', { name: calendar, timeZone: 'UTC', durationMinutes: 60, slotIntervalMinutes: 60, noticeMinutes: 0, windowDays: 400, assignment: { mode: 'one', userIds: [userId(h, OWNER)], bookerPicks: false } }), 'making a Calendar');
    const page = await open(OWNER, `opportunities/${job.id}`);
    await page.getByTestId('appointments-card').getByRole('button', { name: 'Book' }).click();
    const dialog = page.getByTestId('book-dialog');
    await dialog.waitFor({ state: 'visible', timeout: WAIT });
    await until(async () => (await dialog.innerText()).includes(job.name), (yes) => yes);
    await dialog.locator('#book-calendar').click();
    await page.getByRole('option', { name: new RegExp(calendar) }).first().click();
    const day = new Date(Date.now() + 9 * 86_400_000).toISOString().slice(0, 10);
    await dialog.getByTestId('book-mode-custom').click();
    await dialog.getByTestId('book-date').fill(day);
    await page.waitForTimeout(800);
    await dialog.getByTestId('book-time').fill('10:00');
    await dialog.getByTestId('book-submit').click();
    const booked = await until(
      async () => ok<{ bookings: { contactId: string | null; opportunityId?: string | null; start: string }[] }>(await owner().call('calendars.bookings.list', { contactId: buyer.id, filter: 'all', limit: 10 }), 'the bookings').bookings,
      (list) => list.length > 0,
    );
    const marked = await visible(page.getByTestId('appointments-card').getByTestId('contact-appointment').filter({ hasText: 'This Opportunity' }));
    expect({ bookings: booked.map((b) => ({ contact: b.contactId, opportunity: b.opportunityId ?? null, day: b.start.slice(0, 10) })), marked }).toEqual({
      bookings: [{ contact: buyer.id, opportunity: job.id, day }],
      marked: true,
    });
  });

  it("the timeline tells the stage move and the loss with its reason in words, never an id, and the changes that were undone (a rename, a move) do not show while a kept one does", async () => {
    const p = await pipeline(['New lead', 'Proposal sent', 'Contract']);
    const job = await deal(p, 'Moreau townhouse rewire', { value: { amount: 12_800 } });
    const page = await open(OWNER, `opportunities/${job.id}`);
    const record = page.getByTestId('record-page');
    await record.getByTestId('record-name').waitFor({ state: 'visible', timeout: WAIT });
    await choose(page, record.getByTestId('stage-move'), 'Proposal sent');
    await until(() => get(job.id), (d) => d.stageId === stageOf(p, 'Proposal sent'));
    await editField(record, 'name', 'Moreau townhouse rewire and alarm');
    await until(() => get(job.id), (d) => d.name === 'Moreau townhouse rewire and alarm');
    expect(await undoToast(page), 'the rename offers Undo').toBe(true);
    await until(() => get(job.id), (d) => d.name === job.name);
    await choose(page, record.getByTestId('stage-move'), 'Contract');
    await until(() => get(job.id), (d) => d.stageId === stageOf(p, 'Contract'));
    expect(await undoToast(page, 'Contract'), 'the move offers Undo').toBe(true);
    await until(() => get(job.id), (d) => d.stageId === stageOf(p, 'Proposal sent'));
    await editField(record, 'source', 'Electrician referral');
    await until(() => get(job.id), (d) => d.source === 'Electrician referral');
    await record.getByTestId('mark-lost').click();
    await choose(page, page.getByTestId('lost-reason'), 'Timing');
    await page.getByTestId('lost-confirm').click();
    await until(() => get(job.id), (d) => d.status === 'lost');

    const fresh = await open(OWNER, `opportunities/${job.id}`);
    const timeline = fresh.getByTestId('timeline');
    const entries = await until(
      async () => (await timeline.getByTestId('timeline-entry').allInnerTexts()).map((t) => t.replace(/\s+/g, ' ')),
      (list) => list.some((t) => t.includes('Timing')) && list.some((t) => t.includes('Proposal sent')) && list.some((t) => t.startsWith('Source changed')),
    );
    const uuid = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/i;
    expect({
      lossTold: entries.some((t) => t.includes('lost') && t.includes('Timing')),
      moveTold: entries.some((t) => t.includes('Proposal sent')),
      keptTold: entries.some((t) => t.startsWith('Source changed')),
      ids: entries.filter((t) => uuid.test(t)),
      undone: entries.filter((t) => t.includes('and alarm') || t.startsWith('Name changed') || t.includes('Contract')),
    }, entries.join(' | ')).toEqual({ lossTold: true, moveTold: true, keptTold: true, ids: [], undone: [] });
  });
});

describe('Add Opportunity', () => {
  it('with an existing Contact found by their email: it is added for them in the chosen stage, with its value, and shows on the board', async () => {
    const p = await pipeline(['New lead', 'Site survey']);
    const buyer = await person('Grace', 'Okafor');
    const page = await open(OWNER, `opportunities?pipeline=${p.id}`);
    await page.getByTestId('add-opportunity-button').click();
    const form = page.getByTestId('add-opportunity');
    await page.locator('#opportunity-name').fill('Okafor conservatory');
    await page.locator('#opportunity-contact').fill(buyer.email);
    await form.getByTestId('contact-results').getByRole('button', { name: buyer.name }).click();
    await form.locator('#opportunity-value').fill('12,400.50');
    await choose(page, form.locator('#opportunity-stage'), 'Site survey');
    await form.getByTestId('add-opportunity-save').click();
    const added = await until(async () => (await listOf({ pipelineId: p.id })).opportunities, (list) => list.length === 1);
    const onBoard = await until(() => cardsByStage(page), (c) => (c['Site survey'] ?? []).includes('Okafor conservatory'));
    expect({
      added: added.map((d) => ({ name: d.name, contact: d.contactId, stage: d.stageId, value: d.value?.amountMicros })),
      onBoard: onBoard['Site survey'],
      total: (await settledTotals(page, { 'New lead': 0n, 'Site survey': 12_400_500_000n }))['Site survey'],
    }).toEqual({
      added: [{ name: 'Okafor conservatory', contact: buyer.id, stage: stageOf(p, 'Site survey'), value: 12_400_500_000 }],
      onBoard: ['Okafor conservatory'],
      total: { micros: '12400500000', text: '$12,400.50' },
    });
  });

  it('with a new Contact: the name typed becomes their first and last name, and their email and phone are saved with them', async () => {
    const p = await pipeline(['New lead', 'Quoted']);
    const email = `mateo.alvarez.${run}@example.com`;
    const phone = `+1202${2_000_000 + Math.floor(Math.random() * 7_999_999)}`;
    const page = await open(OWNER, `opportunities?pipeline=${p.id}`);
    await page.getByTestId('add-opportunity-button').click();
    const form = page.getByTestId('add-opportunity');
    await page.locator('#opportunity-name').fill('Alvarez rooftop terrace');
    await page.locator('#opportunity-contact').fill('Mateo Alvarez');
    await form.getByTestId('add-new-contact').click();
    const first = await form.getByTestId('new-contact-first').inputValue();
    const last = await form.getByTestId('new-contact-last').inputValue();
    await form.getByTestId('new-contact-email').fill(email);
    await form.getByTestId('new-contact-phone').fill(phone);
    await form.getByTestId('add-opportunity-save').click();
    const added = await until(async () => (await listOf({ pipelineId: p.id })).opportunities, (list) => list.length === 1);
    const contactId = added[0]?.contactId ?? null;
    const savedContact = contactId ? ok<{ firstName: string; lastName: string | null; email: string | null; phone: string | null }>(await owner().call('contacts.get', { id: contactId }), 'their Contact') : null;
    expect({ first, last, person: savedContact ? { first: savedContact.firstName, last: savedContact.lastName, email: savedContact.email, phone: savedContact.phone } : null, onBoard: await visible(cardOf(page, 'Alvarez rooftop terrace')) }).toEqual({
      first: 'Mateo',
      last: 'Alvarez',
      person: { first: 'Mateo', last: 'Alvarez', email, phone },
      onBoard: true,
    });
  });

  it("the one-open message names the open deal only to a User who sees it: Kim (assigned to me only) gets the rule without the name, the Owner gets a link to it", async () => {
    const p = await pipeline(['New lead', 'Proposal']);
    const buyer = await person('Nadia', 'Karimi', { ownerId: userId(h, 'Kim') });
    const hidden = await deal(p, 'Karimi villa pool house', { contactId: buyer.id, value: { amount: 58_000 } });
    const tryAdd = async (page: BrowserPage, name: string) => {
      await page.getByTestId('add-opportunity-button').click();
      const form = page.getByTestId('add-opportunity');
      await page.locator('#opportunity-name').fill(name);
      await page.locator('#opportunity-contact').fill(buyer.email);
      await form.getByTestId('contact-results').getByRole('button', { name: buyer.name }).click();
      await form.getByTestId('add-opportunity-save').click();
      return form;
    };
    const kimSees = await asAssigned(h, 'Kim', async () => {
      const refused = await rest(h, 'Kim').call('opportunities.create', { name: 'Karimi garden lighting', pipelineId: p.id, stageId: p.stages[0]?.id, contactId: buyer.id });
      const page = await open('Kim', `opportunities?pipeline=${p.id}`);
      const form = await tryAdd(page, 'Karimi garden lighting');
      const notice = await visible(form.getByTestId('one-open-refusal'));
      return { code: code(refused), toolNames: said(refused).includes(hidden.name), notice, link: await form.getByTestId('one-open-link').count(), pageNames: (await words(page)).includes(hidden.name) };
    });
    const page = await open(OWNER, `opportunities?pipeline=${p.id}`);
    const form = await tryAdd(page, 'Karimi garden lighting');
    const link = form.getByTestId('one-open-link');
    const ownerSees = { notice: await visible(form.getByTestId('one-open-refusal')), link: (await visible(link)) ? await link.innerText() : '' };
    const stillOpen = (await listOf({ pipelineId: p.id })).opportunities.map((d) => d.name);
    expect({ kimSees, ownerSees, open: stillOpen }).toEqual({
      kimSees: { code: 'invalid_input', toolNames: false, notice: true, link: 0, pageNames: false },
      ownerSees: { notice: true, link: `Open ${hidden.name}` },
      open: [hidden.name],
    });
  });
});

async function filterBy(page: BrowserPage, field: string, operator: string, value: string): Promise<void> {
  await page.getByTestId('filter-button').click();
  const drawer = page.getByTestId('filter-drawer');
  await drawer.getByRole('searchbox', { name: 'Search fields' }).fill(field);
  await drawer.getByTestId('filter-fields').getByRole('button', { name: field, exact: true }).click();
  const condition = drawer.getByTestId('filter-condition').last();
  await choose(page, condition.getByRole('combobox', { name: 'Condition' }), operator);
  const input = condition.getByRole(operator === 'in the last N days' ? 'spinbutton' : 'textbox', { name: 'Value' });
  await input.fill(value);
  await drawer.getByTestId('filter-apply').click();
}

async function rowNames(page: BrowserPage): Promise<string[]> {
  return (await page.getByTestId('record-row').locator('td:nth-child(2)').allInnerTexts()).map((t) => t.trim());
}

async function listPage(p: Pipe): Promise<BrowserPage> {
  const page = await open(OWNER, `opportunities?pipeline=${p.id}&view=list`);
  await page.getByTestId('record-row').first().waitFor({ state: 'visible', timeout: WAIT });
  return page;
}

const sameSet = (a: readonly string[], b: readonly string[]) => JSON.stringify([...a].sort()) === JSON.stringify([...b].sort());

describe('the list', () => {
  it("filters by the Contact's name, as the tool filters it", async () => {
    const p = await pipeline(['New lead', 'Quoted']);
    const a = await person('Hannah', 'Lindqvist');
    const b = await person('Omar', 'Haddad');
    const c = await person('Hannah', 'Brooks');
    await deal(p, 'Lindqvist sauna build', { contactId: a.id });
    await deal(p, 'Haddad shopfront signage', { contactId: b.id });
    await deal(p, 'Brooks attic insulation', { contactId: c.id });
    const page = await listPage(p);
    await filterBy(page, 'Contact', 'contains', 'Hannah');
    const want = ['Brooks attic insulation', 'Lindqvist sauna build'];
    const shown = await until(() => rowNames(page), (rows) => sameSet(rows, want));
    const tool = await listOf({ filter: { all: [{ field: 'pipelineId', op: 'is', value: p.id }, { field: 'linked.contact.name', op: 'contains', value: 'Hannah' }] } });
    expect({ shown: [...shown].sort(), tool: tool.opportunities.map((d) => d.name).sort() }).toEqual({ shown: want, tool: want });
  });

  it('filters by Updated, Last stage change and Last status change, each as the tool filters it', async () => {
    const p = await pipeline(['New lead', 'Quoted']);
    const old = await deal(p, 'Fairview summer house');
    const mid = await deal(p, 'Bramley stair runner');
    await deal(p, 'Larkhill bay window');
    const back = async (id: string, days: number) =>
      h.pools.admin.query(
        'UPDATE opportunities SET stage_entered_at = now() - make_interval(days => $2), status_changed_at = now() - make_interval(days => $2), updated_at = now() - make_interval(days => $2) WHERE id = $1',
        [id, days],
      );
    await back(old.id, 40);
    await back(mid.id, 20);
    const day = (ago: number) => new Date(Date.now() - ago * 86_400_000).toISOString().slice(0, 10);
    const cases: { label: string; field: string; op: string; operator: string; value: string; want: string[] }[] = [
      { label: 'Updated', field: 'updatedAt', op: 'in_last_days', operator: 'in the last N days', value: '30', want: ['Bramley stair runner', 'Larkhill bay window'] },
      { label: 'Last stage change', field: 'stageEnteredAt', op: 'before', operator: 'is before', value: day(30), want: ['Fairview summer house'] },
      { label: 'Last status change', field: 'statusChangedAt', op: 'after', operator: 'is after', value: day(25), want: ['Bramley stair runner', 'Larkhill bay window'] },
    ];
    const seen: Record<string, { shown: string[]; tool: string[] }> = {};
    const want: Record<string, { shown: string[]; tool: string[] }> = {};
    for (const c of cases) {
      const page = await listPage(p);
      await filterBy(page, c.label, c.operator, c.value);
      const shown = await until(() => rowNames(page), (rows) => sameSet(rows, c.want));
      const value = c.op === 'in_last_days' ? Number(c.value) : c.value;
      const tool = await listOf({ filter: { all: [{ field: 'pipelineId', op: 'is', value: p.id }, { field: c.field, op: c.op, value }] } });
      seen[c.label] = { shown: [...shown].sort(), tool: tool.opportunities.map((d) => d.name).sort() };
      want[c.label] = { shown: [...c.want].sort(), tool: [...c.want].sort() };
    }
    expect(seen).toEqual(want);
  });

  it('sorts by a column both ways, and its columns can be added and taken away', async () => {
    const p = await pipeline(['New lead', 'Quoted']);
    await deal(p, 'Oakridge pergola', { value: { amount: 6_400 }, source: 'Instagram' });
    await deal(p, 'Elmwood granny flat', { value: { amount: 88_000 }, source: 'Google search' });
    await deal(p, 'Ashford boiler swap', { value: { amount: 3_150.75 }, source: 'Flyer' });
    const page = await listPage(p);
    const header = (name: string) => page.getByRole('columnheader', { name, exact: true });
    await header('Value').getByRole('button').click();
    const asc = await until(() => rowNames(page), (rows) => rows[0] === 'Ashford boiler swap');
    await header('Value').getByRole('button').click();
    const desc = await until(() => rowNames(page), (rows) => rows[0] === 'Elmwood granny flat');

    await page.getByTestId('columns-button').click();
    const drawer = page.getByTestId('columns-drawer');
    await drawer.getByLabel('Source', { exact: true }).check();
    await drawer.getByLabel('Tags', { exact: true }).uncheck();
    await drawer.getByTestId('columns-apply').click();
    const sourceShown = await visible(header('Source'));
    const tagsGone = await gone(header('Tags'), 5_000);
    const sources = await page.getByTestId('record-row').evaluateAll((rows: El[]) => rows.map((r) => (r.textContent ?? '').replace(/\s+/g, ' ')));
    expect({
      asc,
      desc,
      sourceShown,
      tagsGone,
      sources: ['Instagram', 'Google search', 'Flyer'].map((s) => sources.some((row) => row.includes(s))),
    }).toEqual({
      asc: ['Ashford boiler swap', 'Oakridge pergola', 'Elmwood granny flat'],
      desc: ['Elmwood granny flat', 'Oakridge pergola', 'Ashford boiler swap'],
      sourceShown: true,
      tagsGone: true,
      sources: [true, true, true],
    });
  });

  describe('bulk changes, each with Undo that puts every one back', () => {
    const names = ['Northfield shed base', 'Millbrook gutter clean', 'Westgate gate repair'];
    const values = [2_100_000_000, 450_500_000, 980_000_000];

    async function three(): Promise<{ p: Pipe; deals: Deal[]; page: BrowserPage }> {
      const p = await pipeline(['New lead', 'Quoted', 'Booked']);
      const deals: Deal[] = [];
      for (const [i, name] of names.entries()) deals.push(await deal(p, name, { value: { amountMicros: values[i] } }));
      const page = await listPage(p);
      await until(() => rowNames(page), (rows) => rows.length === 3);
      for (const name of names) await page.getByRole('checkbox', { name: `Select ${name}` }).check();
      return { p, deals, page };
    }

    async function confirmThenUndo(page: BrowserPage, holds: () => Promise<boolean>, restored: () => Promise<boolean>): Promise<{ preview: string; applied: boolean; undone: boolean; restored: boolean }> {
      const dialog = page.getByTestId('bulk-dialog');
      const preview = (await dialog.getByTestId('bulk-preview').innerText({ timeout: WAIT })).replace(/\s+/g, ' ');
      await dialog.getByTestId('bulk-confirm').click();
      await dialog.getByRole('button', { name: 'Done' }).click({ timeout: 30_000 });
      const applied = await until(holds, (yes) => yes);
      const undone = await undoToast(page, 'Changed 3 records');
      return { preview, applied, undone, restored: await until(restored, (yes) => yes) };
    }

    const all = async (ids: string[], test: (d: Deal) => boolean) => (await Promise.all(ids.map((id) => get(id)))).every(test);

    async function editField3(page: BrowserPage, field: string, pick: (dialog: ReturnType<BrowserPage['locator']>) => Promise<void>): Promise<void> {
      await page.getByTestId('bulk-more').click();
      await page.getByTestId('bulk-edit-field').click();
      const dialog = page.getByTestId('bulk-dialog');
      await choose(page, dialog.getByTestId('bulk-field'), field);
      await pick(dialog);
      await dialog.getByTestId('bulk-field-next').click();
    }

    it('change stage', async () => {
      const { p, deals, page } = await three();
      const ids = deals.map((d) => d.id);
      await editField3(page, 'Stage', (dialog) => choose(page, dialog.locator('#bulk-field-value'), `${p.name} · Quoted`));
      const out = await confirmThenUndo(page, () => all(ids, (d) => d.stageId === stageOf(p, 'Quoted')), () => all(ids, (d) => d.stageId === stageOf(p, 'New lead')));
      expect(out).toEqual({ preview: 'This changes 3 Opportunities', applied: true, undone: true, restored: true });
    });

    it('mark Won', async () => {
      const { deals, page } = await three();
      const ids = deals.map((d) => d.id);
      await editField3(page, 'Status', (dialog) => choose(page, dialog.locator('#bulk-field-value'), 'Won'));
      const out = await confirmThenUndo(page, () => all(ids, (d) => d.status === 'won'), () => all(ids, (d) => d.status === 'open'));
      expect(out).toEqual({ preview: 'This changes 3 Opportunities', applied: true, undone: true, restored: true });
    });

    it('mark Lost with the reason Timing', async () => {
      const { deals, page } = await three();
      const ids = deals.map((d) => d.id);
      await editField3(page, 'Status', async (dialog) => {
        await choose(page, dialog.locator('#bulk-field-value'), 'Lost');
        await choose(page, dialog.getByTestId('bulk-lost-reason'), 'Timing');
      });
      const out = await confirmThenUndo(page, () => all(ids, (d) => d.status === 'lost' && d.lostReason === 'Timing'), () => all(ids, (d) => d.status === 'open' && (d.lostReason ?? null) === null));
      expect(out).toEqual({ preview: 'This changes 3 Opportunities', applied: true, undone: true, restored: true });
    });

    it('set the value', async () => {
      const { deals, page } = await three();
      const ids = deals.map((d) => d.id);
      await editField3(page, 'Value', async (dialog) => {
        await dialog.locator('#bulk-field-value').fill('7,500');
        await dialog.locator('#bulk-field-value').press('Tab');
      });
      const out = await confirmThenUndo(
        page,
        () => all(ids, (d) => d.value?.amountMicros === 7_500_000_000),
        async () => (await Promise.all(ids.map((id) => get(id)))).map((d) => d.value?.amountMicros).join() === values.join(),
      );
      expect(out).toEqual({ preview: 'This changes 3 Opportunities', applied: true, undone: true, restored: true });
    });

    it('assign an owner', async () => {
      const { deals, page } = await three();
      const ids = deals.map((d) => d.id);
      await page.getByTestId('bulk-more').click();
      await page.getByTestId('bulk-assign-owner').click();
      const dialog = page.getByTestId('bulk-dialog');
      await pickPerson(page, dialog.locator('#bulk-owner'), 'Kim');
      await dialog.getByTestId('bulk-owner-next').click();
      const out = await confirmThenUndo(page, () => all(ids, (d) => d.ownerId === userId(h, 'Kim')), () => all(ids, (d) => d.ownerId === null));
      expect(out).toEqual({ preview: 'This changes 3 Opportunities', applied: true, undone: true, restored: true });
    });

    it('add a tag', async () => {
      const { deals, page } = await three();
      const ids = deals.map((d) => d.id);
      await page.getByTestId('bulk-tag-add').click();
      const dialog = page.getByTestId('bulk-dialog');
      await dialog.getByRole('textbox', { name: 'Tag name' }).fill('Spring promo');
      await dialog.getByRole('button', { name: 'Next' }).click();
      const has = (d: Deal) => d.tags.some((t) => t.name.toLowerCase() === 'spring promo');
      const out = await confirmThenUndo(page, () => all(ids, has), () => all(ids, (d) => !has(d)));
      expect(out).toEqual({ preview: 'This changes 3 Opportunities', applied: true, undone: true, restored: true });
    });
  });
});

const rowOf = (page: BrowserPage, name: string) => page.locator(`[data-testid="pipeline-card"][data-name="${name}"]`);

async function pipes(d: Driver = owner()): Promise<Pipe[]> {
  return ok<{ pipelines: Pipe[] }>(await d.call('pipelines.list', {}), 'listing the pipelines').pipelines;
}

describe('Settings › Pipelines', () => {
  it('a pipeline made there keeps its stage colour, "in reports" and a decimal win % of 33.333 exactly, and its row and editor show them', async () => {
    const name = `${PLACES[(pipelines + 3) % PLACES.length] ?? 'Elmwood'} commercial roofing`;
    pipelines++;
    const page = await open(OWNER, 'settings/pipelines');
    await page.getByTestId('new-pipeline').click();
    const dialog = page.getByTestId('pipeline-dialog');
    await dialog.locator('#pipeline-name').fill(name);
    await dialog.getByTestId('add-stage').click();
    await dialog.getByRole('textbox', { name: 'Stage 3 name' }).fill('Quote sent');
    await choose(page, dialog.getByRole('combobox', { name: 'Colour of New lead' }), 'Blue');
    await dialog.getByRole('textbox', { name: 'Win probability of Quote sent' }).fill('33.333');
    await dialog.getByRole('checkbox', { name: 'Count Won in reports' }).uncheck();
    await dialog.getByTestId('dialog-submit').click();
    const made = await until(async () => (await pipes()).find((x) => x.name === name), (x) => x !== undefined);
    const row = rowOf(page, name);
    await row.waitFor({ state: 'visible', timeout: WAIT });
    const rowText = (await row.innerText()).replace(/\s+/g, ' ');
    const notInReports = await row.locator('[data-testid="pipeline-stage"][data-in-reports="false"]').allInnerTexts();
    await row.getByTestId('edit-pipeline').click();
    const editor = page.getByTestId('pipeline-dialog');
    const shownWin = await editor.getByRole('textbox', { name: 'Win probability of Quote sent' }).inputValue();
    expect({
      stages: made?.stages.map((s) => ({ name: s.name, color: s.color, probability: s.probability, inReports: s.inReports })),
      rowShows: rowText.includes('33.333%'),
      notInReports: notInReports.map((t) => t.replace(/\s+/g, ' ').trim()),
      shownWin,
    }).toEqual({
      stages: [
        { name: 'New lead', color: 'blue', probability: null, inReports: true },
        { name: 'Won', color: null, probability: null, inReports: false },
        { name: 'Quote sent', color: null, probability: 33.333, inReports: true },
      ],
      rowShows: true,
      notInReports: ['Won'],
      shownWin: '33.333',
    });
  });

  it('a pipeline is renamed, moved down and back with Undo, duplicated with its stages, and its copied link opens its board', async () => {
    const p = await pipeline([{ name: 'Enquiry', color: 'green', probability: 10 }, { name: 'Survey', probability: 40 }, { name: 'Signed', probability: 100 }]);
    const after = await pipeline(['New lead']);
    const renamed = `${p.name} and repairs`;
    const page = await open(OWNER, 'settings/pipelines');
    await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
    await rowOf(page, p.name).getByTestId('edit-pipeline').click();
    await page.getByTestId('pipeline-dialog').locator('#pipeline-name').fill(renamed);
    await page.getByTestId('pipeline-dialog').getByTestId('dialog-submit').click();
    const named = await until(async () => (await pipes()).find((x) => x.id === p.id)?.name, (n) => n === renamed);

    const order = async () => (await pipes()).map((x) => x.id);
    const before = await order();
    await rowOf(page, renamed).getByTestId('pipeline-menu').click();
    await page.getByTestId('pipeline-move-down').click();
    const moved = await until(order, (ids) => ids.indexOf(p.id) === before.indexOf(p.id) + 1);
    const undone = await undoToast(page);
    const restored = await until(order, (ids) => JSON.stringify(ids) === JSON.stringify(before));

    await rowOf(page, renamed).getByTestId('pipeline-menu').click();
    await page.getByTestId('pipeline-duplicate').click();
    const copy = await until(async () => (await pipes()).find((x) => x.name === `${renamed} (copy)`), (x) => x !== undefined);

    await rowOf(page, renamed).getByTestId('pipeline-menu').click();
    await page.getByTestId('pipeline-copy-link').click();
    await visible(page.locator('[data-slot="toast"]').filter({ hasText: 'copied' }));
    const link = await page.evaluate(() => (globalThis as unknown as { navigator: { clipboard: { readText(): Promise<string> } } }).navigator.clipboard.readText());
    await page.goto(link);
    await page.waitForLoadState('networkidle');
    const columns = await until(async () => Object.keys(await cardsByStage(page)), (k) => k.length === 3);
    const selected = (await page.getByTestId('pipeline-select').innerText()).trim();
    void after;
    expect({
      named,
      moved: moved.indexOf(p.id) - before.indexOf(p.id),
      undone,
      restored: JSON.stringify(restored) === JSON.stringify(before),
      copy: copy?.stages.map((s) => ({ name: s.name, color: s.color, probability: s.probability, inReports: s.inReports })),
      link: new URL(link).pathname + new URL(link).search,
      columns,
      selected,
    }).toEqual({
      named: renamed,
      moved: 1,
      undone: true,
      restored: true,
      copy: [
        { name: 'Enquiry', color: 'green', probability: 10, inReports: true },
        { name: 'Survey', color: null, probability: 40, inReports: true },
        { name: 'Signed', color: null, probability: 100, inReports: true },
      ],
      link: `${browser.path('Acme', 'opportunities')}?pipeline=${p.id}`,
      columns: ['Enquiry', 'Survey', 'Signed'],
      selected: renamed,
    });
  });

  it("the forecast's Set win % opens that pipeline's editor (?edit=<its id>), not the first pipeline's", async () => {
    await pipeline([{ name: 'New lead', probability: 20 }, 'Won']);
    const p = await pipeline(['First visit', 'Quote', 'Signed']);
    const list = await pipes();
    expect(list[0]?.id, 'the pipeline is not the first').not.toBe(p.id);
    const page = await open(OWNER, `opportunities?pipeline=${p.id}&view=forecast`);
    const notice = page.getByTestId('forecast-no-probability');
    await notice.waitFor({ state: 'visible', timeout: WAIT });
    await notice.getByRole('link', { name: 'Set win %' }).click();
    const dialog = page.getByTestId('pipeline-dialog');
    await dialog.waitFor({ state: 'visible', timeout: WAIT });
    const url = new URL(page.url());
    expect({ path: url.pathname, edit: url.searchParams.get('edit'), name: await dialog.locator('#pipeline-name').inputValue(), title: (await dialog.innerText()).includes(`Edit ${p.name}`) }).toEqual({
      path: browser.path('Acme', 'opportunities/pipelines'),
      edit: p.id,
      name: p.name,
      title: true,
    });
  });

  it('a Role without manage-settings in Opportunities is refused a new pipeline by the server, and the section turns read only with nothing made', async () => {
    const existing = await pipeline(['New lead', 'Won']);
    const name = 'Kingsbury window cleaning rounds';
    const seen = await withRole('Sam', DEALS, async () => {
      const server = {
        create: code(await rest(h, 'Sam').call('pipelines.create', { name, stages: [{ name: 'New lead' }] })),
        update: code(await rest(h, 'Sam').call('pipelines.update', { id: existing.id, name: `${existing.name} renamed` })),
      };
      const page = await open('Sam', 'settings/pipelines');
      await page.getByTestId('settings-pipelines').waitFor({ state: 'visible', timeout: WAIT });
      await page.getByTestId('new-pipeline').click();
      await page.getByTestId('pipeline-dialog').locator('#pipeline-name').fill(name);
      await page.getByTestId('pipeline-dialog').getByTestId('dialog-submit').click();
      const readOnly = await visible(page.getByTestId('settings-read-only'));
      await page.keyboard.press('Escape');
      return {
        server,
        readOnly,
        newDisabled: await page.getByTestId('new-pipeline').isDisabled(),
        editDisabled: await rowOf(page, existing.name).getByTestId('edit-pipeline').isDisabled(),
      };
    });
    const all = await pipes();
    expect({ ...seen, made: all.some((x) => x.name === name), renamed: all.find((x) => x.id === existing.id)?.name }).toEqual({
      server: { create: 'forbidden', update: 'forbidden' },
      readOnly: true,
      newDisabled: true,
      editDisabled: true,
      made: false,
      renamed: existing.name,
    });
  });
});

async function statOf(page: BrowserPage, label: string): Promise<string> {
  return page.locator('[data-slot="stat"]').evaluateAll(
    (stats: El[], wanted: string) => {
      const stat = stats.find((s) => (s.querySelector('span.truncate')?.textContent ?? '').trim() === wanted);
      return (stat?.querySelector('.text-figure')?.textContent ?? '').trim();
    },
    label,
  );
}

const halfUp = (n: bigint, d: bigint) => (n * 2n + d) / (d * 2n);

function weightedByHand(items: readonly { micros: bigint; percent: string }[]): bigint {
  let micros = 0n;
  for (const item of items) {
    const [whole = '0', fraction = ''] = item.percent.split('.');
    micros += halfUp(item.micros * BigInt(whole + fraction.padEnd(3, '0')), 100_000n);
  }
  return halfUp(micros, 10_000n);
}

describe('the forecast', () => {
  it('Expected equals each value × win % (half up to the micro) summed and shown half up to the cent, worked out by hand, beside the open value, won and the count; the Timeline and Conversion tabs match the tools', async () => {
    const p = await pipeline([
      { name: 'Discovery', probability: 12.5 },
      { name: 'Proposal', probability: 33.333 },
      { name: 'Contract', probability: 66.667 },
    ]);
    const month = (ahead: number) => {
      const d = new Date();
      d.setUTCDate(15);
      d.setUTCMonth(d.getUTCMonth() + ahead);
      return d.toISOString().slice(0, 10);
    };
    const openDeals = [
      { name: 'Hughes barn conversion', stage: 'Discovery', micros: 8_400_000_000n, percent: '12.5', close: month(1) },
      { name: 'Costa beach house deck', stage: 'Proposal', micros: 12_345_670_000n, percent: '33.333', close: month(1) },
      { name: 'Weber clinic refit', stage: 'Contract', micros: 27_500_000_000n, percent: '66.667', close: month(2) },
      { name: 'Pryce chapel restoration', stage: 'Proposal', micros: 3_210_990_000n, percent: '33.333', close: null },
    ];
    for (const o of openDeals) await deal(p, o.name, { stageId: stageOf(p, o.stage), value: { amountMicros: Number(o.micros) }, ...(o.close ? { expectedCloseDate: o.close } : {}) });
    const won = await deal(p, 'Chen orchard cottage', { stageId: stageOf(p, 'Contract'), value: { amount: 21_000 } });
    ok(await owner().call('opportunities.status.set', { id: won.id, status: 'won' }), 'winning one');
    ok(await owner().call('opportunities.move', { id: (await listOf({ pipelineId: p.id })).opportunities.find((d) => d.name === 'Hughes barn conversion')?.id, stageId: stageOf(p, 'Proposal') }), 'moving one on');
    const weighed = openDeals.map((o) => (o.name === 'Hughes barn conversion' ? { ...o, percent: '33.333' } : o));
    const expected = cents(weightedByHand(weighed));
    const openValue = usd(openDeals.reduce((n, o) => n + o.micros, 0n));

    const page = await open(OWNER, `opportunities?pipeline=${p.id}&view=forecast`);
    const shownExpected = await until(() => statOf(page, 'Expected'), (v) => v !== '');
    const summary = { expected: shownExpected, open: await statOf(page, 'Open value'), won: await statOf(page, 'Won'), count: await statOf(page, 'Open Opportunities') };

    const forecast = ok<Forecast>(await owner().call('opportunities.forecast', { pipelineId: p.id }), 'the forecast');
    await page.getByRole('tab', { name: 'Timeline' }).click();
    const table = page.getByTestId('forecast-months');
    await table.waitFor({ state: 'visible', timeout: WAIT });
    const rows = await table.locator('tbody tr').evaluateAll((trs: El[]) => trs.map((tr) => Array.from(tr.querySelectorAll('td')).slice(1).map((td) => (td.textContent ?? '').trim()).filter((t) => t !== '')));
    const wantRows = [
      ...(forecast.months ?? []).map((m) => [usd(m.open.amountMicros), usd(m.weighted.amountMicros), usd(m.won.amountMicros)]),
      ...(forecast.undated && forecast.undated.open.amountMicros !== 0 ? [[usd(forecast.undated.open.amountMicros), usd(forecast.undated.weighted.amountMicros)]] : []),
    ];

    const report = ok<{ stages: { stageId: string; reached: number; movedOn: number }[] }>(await owner().call('opportunities.report', { pipelineId: p.id }), 'the report');
    await page.getByTestId('forecast-conversion-tab').click();
    const stagesShown = await until(
      async () => page.getByTestId('report-stage').evaluateAll((trs: El[]) => trs.map((tr) => Array.from(tr.querySelectorAll('td')).slice(0, 3).map((td) => (td.textContent ?? '').trim()))),
      (r) => r.length === 3,
    );
    expect({ summary, rows, stagesShown }).toEqual({
      summary: { expected, open: openValue, won: '$21,000.00', count: '4' },
      rows: wantRows,
      stagesShown: report.stages.map((s) => [p.stages.find((x) => x.id === s.stageId)?.name ?? '', String(s.reached), String(s.movedOn)]),
    });
  });

  it('Expected weighs each Opportunity by its value × the stored win %, rounded half up to the micro, and shows that in cents: $500.15 at 33.333 % is 166,715,000 micros and reads $166.72', async () => {
    const p = await pipeline([{ name: 'Proposal', probability: 33.333 }, 'Won']);
    await deal(p, 'Nowak shop awning', { value: { amount: 500.15 } });
    const forecast = ok<Forecast>(await owner().call('opportunities.forecast', { pipelineId: p.id }), 'the forecast');
    const page = await open(OWNER, `opportunities?pipeline=${p.id}&view=forecast`);
    const shown = await until(() => statOf(page, 'Expected'), (v) => v === '$166.72');
    expect({ micros: forecast.undated?.weighted.amountMicros, shown }).toEqual({ micros: 166_715_000, shown: '$166.72' });
  });

  it('a Role that hides the expected close date gets no months and no dates on the forecast, and the server leaves them out', async () => {
    const p = await pipeline([{ name: 'Proposal', probability: 50 }, 'Won']);
    await deal(p, 'Brennan pub beer garden', { value: { amount: 9_000 }, expectedCloseDate: '2027-04-20' });
    await deal(p, 'Farouk bakery oven bay', { value: { amount: 4_000 }, expectedCloseDate: '2027-06-11' });
    const seen = await withRole(
      'Sam',
      { contacts: STAFF_ACTIONS, opportunities: ['view'] },
      async () => {
        const forecast = ok<Forecast>(await rest(h, 'Sam').call('opportunities.forecast', { pipelineId: p.id }), 'Sam reading the forecast');
        const page = await open('Sam', `opportunities?pipeline=${p.id}&view=forecast`);
        const openValue = await until(() => statOf(page, 'Open value'), (v) => v !== '');
        const summary = await words(page);
        await page.getByRole('tab', { name: 'Timeline' }).click();
        await page.waitForTimeout(1_000);
        const timeline = await words(page);
        const text = `${summary} ${timeline}`;
        return {
          months: forecast.months === undefined,
          undated: forecast.undated === undefined,
          table: await page.getByTestId('forecast-months').count(),
          dates: ['2027', 'April', 'June', 'Apr 20', 'Jun 11'].filter((d) => text.includes(d)),
          open: openValue,
        };
      },
      ['expectedCloseDate'],
    );
    expect(seen).toEqual({ months: true, undated: true, table: 0, dates: [], open: '$13,000.00' });
  });

  it('regression: a Role that hides the expected close date reads Expected as value × win % worked out by hand, from the tool\'s weighted total, with "Not split by month for your Role" and no months (Opportunities › Forecast › Summary, opportunities?view=forecast)', async () => {
    const p = await pipeline([{ name: 'Proposal', probability: 50 }, { name: 'Contract', probability: 33.333 }, 'Won']);
    await deal(p, 'Rossi deli shelving', { value: { amount: 6_000 }, expectedCloseDate: '2027-05-02' });
    await deal(p, 'Nowak shop awning', { stageId: stageOf(p, 'Contract'), value: { amount: 500.15 }, expectedCloseDate: '2027-07-19' });
    const byHand = weightedByHand([
      { micros: 6_000_000_000n, percent: '50' },
      { micros: 500_150_000n, percent: '33.333' },
    ]);
    const seen = await withRole(
      'Sam',
      { contacts: STAFF_ACTIONS, opportunities: ['view'] },
      async () => {
        const forecast = ok<Forecast & { weighted?: Money }>(await rest(h, 'Sam').call('opportunities.forecast', { pipelineId: p.id }), 'Sam reading the forecast');
        const page = await open('Sam', `opportunities?pipeline=${p.id}&view=forecast`);
        const expected = await until(() => statOf(page, 'Expected'), (v) => v !== '');
        const hint = await page.locator('[data-slot="stat"]').evaluateAll((stats: El[]) => {
          const stat = stats.find((s) => (s.querySelector('span.truncate')?.textContent ?? '').trim() === 'Expected');
          const spans = stat ? Array.from(stat.querySelectorAll('span')) : [];
          return (spans[spans.length - 1]?.textContent ?? '').trim();
        });
        return { months: forecast.months === undefined, undated: forecast.undated === undefined, weighted: forecast.weighted?.amountMicros, expected, hint };
      },
      ['expectedCloseDate'],
    );
    expect({ seen, byHand: cents(byHand) }).toEqual({
      seen: { months: true, undated: true, weighted: 3_166_715_000, expected: '$3,166.72', hint: 'Not split by month for your Role' },
      byHand: '$3,166.72',
    });
  });

  it("regression: to a Role that hides the expected close date, the Timeline and Fix your data say the Role can't see close dates, never that none has one, and leave out the rows counted by date (Opportunities › Forecast › Timeline and Summary, opportunities?view=forecast)", async () => {
    const p = await pipeline([{ name: 'Proposal', probability: 50 }, 'Won']);
    await deal(p, 'Costa harbour kiosk', { value: { amount: 7_200 }, expectedCloseDate: '2027-02-12' });
    await deal(p, 'Brennan pub signage', { value: { amount: 1_850 }, expectedCloseDate: '2020-03-01' });
    const told = await withRole(
      'Sam',
      { contacts: STAFF_ACTIONS, opportunities: ['view'] },
      async () => {
        const page = await open('Sam', `opportunities?pipeline=${p.id}&view=forecast`);
        await until(() => statOf(page, 'Open value'), (v) => v !== '');
        const noDateRow = (await page.getByTestId('forecast-no-date').innerText()).replace(/\s+/g, ' ').trim();
        const overdueRows = await page.getByTestId('forecast-overdue').count();
        const summary = await words(page);
        await page.getByRole('tab', { name: 'Timeline' }).click();
        const hidden = page.getByTestId('forecast-dates-hidden');
        const timeline = (await visible(hidden)) ? (await hidden.innerText()).trim() : '';
        return {
          noDateRow,
          overdueRows,
          zeroWords: /No expected close date 0\b/.test(summary),
          timeline,
          noneWords: (await words(page)).includes('No open Opportunity has an expected close date yet'),
          months: await page.getByTestId('forecast-months').count(),
        };
      },
      ['expectedCloseDate'],
    );
    expect(told).toEqual({
      noDateRow: 'Close dates hidden for your Role',
      overdueRows: 0,
      zeroWords: false,
      timeline: "Not split by month: your Role can't see expected close dates",
      noneWords: false,
      months: 0,
    });
  });
});

describe('rights', () => {
  it('Kim on "assigned to me only" sees only her own deals on the board, the list, the forecast and every count; the server agrees', async () => {
    const p = await pipeline(['New lead', 'Proposal']);
    const kim = userId(h, 'Kim');
    await deal(p, 'Mensah studio soundproofing', { ownerId: kim, value: { amount: 5_000 } });
    await deal(p, 'Asante salon makeover', { ownerId: kim, stageId: stageOf(p, 'Proposal'), value: { amount: 2_500.5 } });
    const samDeal = await deal(p, 'Hughes garage conversion', { ownerId: userId(h, 'Sam'), value: { amount: 9_999 } });
    await deal(p, 'Weber office partition', { stageId: stageOf(p, 'Proposal'), value: { amount: 1_111 } });
    const mine = ['Asante salon makeover', 'Mensah studio soundproofing'];
    const seen = await asAssigned(h, 'Kim', async () => {
      const tool = await listOf({ pipelineId: p.id }, rest(h, 'Kim'));
      const board = await open('Kim', `opportunities?pipeline=${p.id}`);
      const cards = await until(async () => Object.values(await cardsByStage(board)).flat().sort(), (c) => c.length >= 2);
      const totals = await settledTotals(board, { 'New lead': 5_000_000_000n, Proposal: 2_500_500_000n });
      const count = await until(async () => (await board.getByTestId('opportunities-count').innerText().catch(() => '')).trim(), (t) => t !== '');
      const list = await open('Kim', `opportunities?pipeline=${p.id}&view=list`);
      const rows = await until(() => rowNames(list), (r) => r.length >= 2);
      const forecast = await open('Kim', `opportunities?pipeline=${p.id}&view=forecast`);
      const openValue = await until(() => statOf(forecast, 'Open value'), (v) => v !== '');
      const openCount = await statOf(forecast, 'Open Opportunities');
      const other = await open('Kim', `opportunities/${samDeal.id}`);
      const othersNotFound = await visible(other.getByTestId('record-not-found'), WAIT);
      return {
        tool: tool.opportunities.map((d) => d.name).sort(),
        cards,
        totals,
        count,
        rows: [...rows].sort(),
        openValue,
        openCount,
        othersNotFound,
        othersPage: (await words(other)).includes(samDeal.name),
        othersTool: code(await rest(h, 'Kim').call('opportunities.get', { id: samDeal.id })),
      };
    });
    expect(seen).toEqual({
      tool: mine,
      cards: mine,
      totals: totalsFor({ 'New lead': 5_000_000_000n, Proposal: 2_500_500_000n }),
      count: '2 Opportunities',
      rows: mine,
      openValue: '$7,500.50',
      openCount: '2',
      othersNotFound: true,
      othersPage: false,
      othersTool: 'not_found',
    });
  });

  it('a pipeline limited to other Users stays hidden from Sam everywhere: the pipeline select, its board and list by address, the forecast of every pipeline, its deal, its editor and the server', async () => {
    const hidden = await pipeline(['New lead', 'Proposal']);
    const shown = await pipeline(['New lead', 'Proposal']);
    const secret = await deal(hidden, 'Karimi penthouse refurbishment', { value: { amount: 250_000 } });
    await deal(shown, 'Dahl boathouse repairs', { value: { amount: 7_000 } });
    ok(await owner().call('pipelines.visibility.set', { id: hidden.id, userIds: [userId(h, 'Kim')] }), 'limiting the pipeline to Kim');
    const sam = rest(h, 'Sam');
    const server = {
      pipeline: code(await sam.call('pipelines.get', { id: hidden.id })),
      deal: code(await sam.call('opportunities.get', { id: secret.id })),
      list: (await pipes(sam)).some((x) => x.id === hidden.id),
    };
    const samAll = ok<Forecast>(await sam.call('opportunities.forecast', {}), 'Sam reading every pipeline');
    const ownerAll = ok<Forecast>(await owner().call('opportunities.forecast', {}), 'the Owner reading every pipeline');

    const board = await open('Sam', `opportunities?pipeline=${hidden.id}`);
    await board.getByTestId('board-column').first().waitFor({ state: 'visible', timeout: WAIT });
    await board.waitForLoadState('networkidle');
    const selected = (await board.getByTestId('pipeline-select').innerText()).trim();
    await board.getByTestId('pipeline-select').click();
    const options = await board.getByRole('option').allInnerTexts();
    await board.keyboard.press('Escape');
    const boardWords = await words(board);
    const list = await open('Sam', `opportunities?pipeline=${hidden.id}&view=list`);
    await list.getByTestId('list-range').waitFor({ state: 'visible', timeout: WAIT });
    await gone(list.getByTestId('row-loading'), WAIT);
    const forecast = await open('Sam', `opportunities?pipeline=all&view=forecast`);
    await until(() => statOf(forecast, 'Open Opportunities'), (v) => v !== '');
    const forecastCount = await statOf(forecast, 'Open Opportunities');
    const dealPage = await open('Sam', `opportunities/${secret.id}`);
    const dealNotFound = await visible(dealPage.getByTestId('record-not-found'), WAIT);
    const editor = await open('Sam', `opportunities/pipelines?edit=${hidden.id}`);
    const settingsShown = await visible(rowOf(editor, shown.name), WAIT);
    expect({
      server,
      samOpen: samAll.statuses.open.count,
      selected: selected === hidden.name,
      inOptions: options.includes(hidden.name),
      shownInOptions: options.includes(shown.name),
      onBoard: boardWords.includes(secret.name),
      inList: (await words(list)).includes(secret.name),
      forecastCount: Number(forecastCount),
      dealNotFound,
      onItsPage: (await words(dealPage)).includes(secret.name),
      settingsShown,
      editorOpen: await editor.getByTestId('pipeline-dialog').count(),
      inSettings: (await words(editor)).includes(hidden.name),
    }).toEqual({
      server: { pipeline: 'not_found', deal: 'not_found', list: false },
      samOpen: ownerAll.statuses.open.count - 1,
      selected: false,
      inOptions: false,
      shownInOptions: true,
      onBoard: false,
      inList: false,
      forecastCount: samAll.statuses.open.count,
      dealNotFound: true,
      onItsPage: false,
      settingsShown: true,
      editorOpen: 0,
      inSettings: false,
    });
  });
});
