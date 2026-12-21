// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import type { Page } from '@playwright/test';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { Driver, Harness, Outcome } from '../src/index.ts';
import { deliver } from './attack-payments.ts';
import { asRole, bootRecords, ok } from './attack-records.ts';

const OWNER = 'Owner of Harbor';
const KESTREL = 'Owner of Kestrel';
const WAIT = 30_000;
const LONG = 5 * 60_000;
const stamp = newId().slice(-6);

let h: Harness;
beforeAll(async () => {
  h = await bootRecords({ template: await acceptanceTemplate(), engine: true });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const sub = (name: string): string => h.world.subAccount(name).id;
const rest = (who: string, subAccount: string | null = null): Driver => h.as(who, { subAccount }).driver('rest');
const owner = (subAccount: string | null = null): Driver => rest(OWNER, subAccount);
const code = (outcome: Outcome): string => (outcome.ok ? 'ok' : outcome.error.code);
const why = (outcome: Outcome): string => (outcome.ok ? `ok ${JSON.stringify(outcome.data).slice(0, 300)}` : `${outcome.error.code}: ${outcome.error.message}`);
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const usd = (dollars: number) => ({ amountMicros: dollars * 1_000_000, currency: 'USD' });
const tokenOf = (url: string) => url.split('/').filter(Boolean).pop() ?? '';
async function untilPast(at: number): Promise<void> {
  while (h.clock.now() <= at + 500) await sleep(250);
}

interface Copied {
  kind: string;
  sourceId: string;
  newId: string;
  name: string;
}
interface Result {
  subAccountId: string;
  status: string;
  copied: Copied[];
  kept: { kind: string; name: string }[];
  warnings: string[];
  error: string | null;
}
interface Job {
  jobId: string;
  status: string;
  results: Result[];
}
interface Listed {
  id: string;
  snapshotId: string;
  version: number | null;
  url: string | null;
  token: string | null;
  expiresAt: string | null;
  protected: boolean;
  price: { amountMicros: number; currency: string } | null;
  status: string;
  createdAt: string;
}
interface Made {
  id: string;
  url: string;
  token: string;
  status: string;
}
interface Item {
  kind: string;
  name: string;
}
interface PreviewResult {
  subAccountId: string;
  from: number;
  changed: Item[];
  added: Item[];
  editedLocally: Item[];
  warnings: string[];
}

async function jobNow(jobId: string): Promise<Job> {
  const job = ok<{ jobs: Job[] }>(await owner().call('snapshots.history.get', { jobId }), 'reading the job').jobs[0];
  if (!job) throw new Error(`the job ${jobId} is not in the history`);
  return job;
}

async function jobUntil(jobId: string, done: (job: Job) => boolean, ms = LONG / 2): Promise<Job> {
  const end = Date.now() + ms;
  let job = await jobNow(jobId);
  while (!done(job) && Date.now() < end) {
    await sleep(250);
    job = await jobNow(jobId);
  }
  return job;
}
const stopped = (job: Job) => job.status !== 'running';

function copyOf(job: Job, subAccountId: string, sourceId: string): string {
  const found = job.results.find((r) => r.subAccountId === subAccountId)?.copied.find((c) => c.sourceId === sourceId);
  if (!found) throw new Error(`nothing copied into ${subAccountId} from ${sourceId}: ${JSON.stringify(job)}`);
  return found.newId;
}

async function customValue(place: string, name: string, value: string): Promise<string> {
  return ok<{ id: string }>(await owner(place).call('custom-values.create', { name, value }), `the custom value ${name} in ${place}`).id;
}
const setValue = async (place: string | null, id: string, value: string, as: Driver = owner(place)) => ok(await as.call('custom-values.update', { id, value }), `changing the custom value ${id}`);

async function snapshot(name: string, items: { kind: string; id: string }[]): Promise<string> {
  return ok<{ id: string }>(await owner().call('snapshots.create', { name, fromSubAccountId: sub('Acme'), items }), `the Snapshot ${name}`).id;
}

const listOf = async (id: string, who: Driver = owner()): Promise<Listed[]> => ok<{ links: Listed[] }>(await who.call('snapshots.share-links.list', { id }), `the links of ${id}`).links;
const makeLink = async (id: string, input: Record<string, unknown> = {}): Promise<Made> => ok<Made>(await owner().call('snapshots.share-links.create', { id, ...input }), `a link of ${id}`);

let selling: Promise<void> | null = null;
function harborSells(): Promise<void> {
  selling ??= (async () => {
    const { account } = ok<{ account: { id: string } }>(await owner().call('payments.accounts.connect', { provider: 'fake' }), "connecting Harbor's Account-level Payment account");
    ok(await deliver(h, account.id, { type: 'account.updated', data: { ready: true, requirements: [], lossesCarriedBy: 'provider' } }), 'the ready event');
  })();
  return selling;
}

async function agencyPage(who = OWNER): Promise<Page> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: null });
  await page.setViewportSize({ width: 1440, height: 900 });
  return page;
}

const mayAnswered = (page: Page, tool: string) =>
  page.waitForResponse((r) => r.url().includes('/api/session/get') && decodeURIComponent(r.url()).includes(tool), { timeout: WAIT });
const pathOf = (tool: string) => `/api/${tool.split('.').join('/')}`;
const answered = (page: Page, tool: string) => page.waitForResponse((r) => new URL(r.url()).pathname === pathOf(tool), { timeout: WAIT });

async function openSnapshots(page: Page, name: string): Promise<void> {
  const may = mayAnswered(page, 'snapshots.update-applied');
  await page.goto('/agency/snapshots');
  await may;
  await page.locator(`tr[data-snapshot="${name}"]`).waitFor({ state: 'visible', timeout: WAIT });
}

async function menuItem(page: Page, name: string, item: string): Promise<void> {
  await page.getByRole('button', { name: `More for ${name}`, exact: true }).click();
  await page.getByRole('menuitem', { name: 'Versions and items' }).waitFor({ state: 'visible', timeout: WAIT });
  await page.getByRole('menuitem', { name: item, exact: true }).click();
}

async function shareDialog(page: Page, name: string) {
  const listed = answered(page, 'snapshots.share-links.list');
  await menuItem(page, name, 'Share or sell');
  expect((await listed).status(), 'the links read').toBe(200);
  const dialog = page.getByTestId('snapshot-share');
  await dialog.waitFor({ state: 'visible', timeout: WAIT });
  return dialog;
}

const PUSH_LATEST = 'Push the latest version to its Sub-accounts';

describe('snapshots.share-links.list, over REST', () => {
  it("lists only this Snapshot's links, newest first, with version, price, protection, status and when made; a revoked one leaves the list; an expired one says expired", async () => {
    await harborSells();
    const line = await customValue('Acme', `List line ${stamp}`, 'Hello');
    const x = await snapshot(`Listed ${stamp}`, [{ kind: 'custom-value', id: line }]);
    const y = await snapshot(`Other listed ${stamp}`, [{ kind: 'custom-value', id: line }]);
    const free = await makeLink(x);
    const priced = await makeLink(x, { price: usd(49), protected: true });
    const expiresAt = h.clock.now() + 15_000;
    const expiring = await makeLink(x, { expiresAt: new Date(expiresAt).toISOString() });
    const gone = await makeLink(x);
    const elsewhere = await makeLink(y);
    ok(await owner().call('snapshots.share-links.revoke', { id: gone.id }), 'revoking one');
    await untilPast(expiresAt);

    const links = await listOf(x);
    expect(links.map((l) => l.id), 'newest first, the revoked and the other Snapshot\'s left out').toEqual([expiring.id, priced.id, free.id]);
    const by = new Map(links.map((l) => [l.id, l]));
    expect(
      links.map((l) => ({ snapshotId: l.snapshotId, version: l.version, made: Number.isFinite(Date.parse(l.createdAt)) })),
      'each of this Snapshot, version 1, with when it was made',
    ).toEqual(links.map(() => ({ snapshotId: x, version: 1, made: true })));
    expect({
      free: [by.get(free.id)?.price, by.get(free.id)?.protected, by.get(free.id)?.status, by.get(free.id)?.token],
      priced: [by.get(priced.id)?.price, by.get(priced.id)?.protected, by.get(priced.id)?.status, by.get(priced.id)?.url],
      expiring: [by.get(expiring.id)?.status, by.get(expiring.id)?.expiresAt !== null],
    }).toEqual({
      free: [null, false, 'active', free.token],
      priced: [usd(49), true, 'active', priced.url],
      expiring: ['expired', true],
    });
    expect((await listOf(y)).map((l) => l.id)).toEqual([elsewhere.id]);
  }, LONG);

  it("never another Account's: Kestrel naming Harbor's Snapshot is not found, and Kestrel's copy imported from Harbor's link lists none of Harbor's links", async () => {
    const line = await customValue('Acme', `Reach line ${stamp}`, 'Hello');
    const x = await snapshot(`Reach ${stamp}`, [{ kind: 'custom-value', id: line }]);
    const link = await makeLink(x);
    await makeLink(x, { protected: true });
    const kestrel = rest(KESTREL);
    const theirs = await kestrel.call('snapshots.share-links.list', { id: x });
    expect(code(theirs), why(theirs)).toBe('not_found');
    const imported = ok<{ id: string }>(await kestrel.call('snapshots.import', { token: link.token }), 'Kestrel imports the free link');
    expect(await listOf(imported.id, kestrel), "Kestrel's copy has no links").toEqual([]);
    expect(code(await owner().call('snapshots.share-links.list', { id: imported.id }))).toBe('not_found');
  }, LONG);

  it('only to callers with the export right: Lee with view and edit is refused, with view and export he is listed the links, without their tokens, as he does not reach Acme where it was made', async () => {
    const line = await customValue('Acme', `Rights list ${stamp}`, 'Hello');
    const x = await snapshot(`Rights list ${stamp}`, [{ kind: 'custom-value', id: line }]);
    const link = await makeLink(x);
    const without = await asRole(h, 'Lee', { rights: { snapshots: ['view', 'edit'], clients: ['view'] } }, async () => rest('Lee').call('snapshots.share-links.list', { id: x }));
    expect(code(without), why(without)).toBe('forbidden');
    const withExport = await asRole(h, 'Lee', { rights: { snapshots: ['view', 'export'], clients: ['view'] } }, async () => listOf(x, rest('Lee')));
    expect(withExport.map((l) => [l.id, l.token, l.url])).toEqual([[link.id, null, null]]);
    expect(code(await rest('Acme Admin', 'Acme').call('snapshots.share-links.list', { id: x }))).not.toBe('ok');
  }, LONG);
});

describe('the Share dialog lists links made before the visit', () => {
  it('a fresh page lists the links made over REST with price, Protected, status and Made; Revoke from one says Revoked in place, Kestrel can no longer import it, and after a reload it is gone while the others stay', async () => {
    await harborSells();
    const name = `Earlier visit ${stamp}`;
    const other = `Earlier other ${stamp}`;
    const line = await customValue('Acme', `Earlier line ${stamp}`, 'Welcome');
    const x = await snapshot(name, [{ kind: 'custom-value', id: line }]);
    const y = await snapshot(other, [{ kind: 'custom-value', id: line }]);
    const free = await makeLink(x);
    const priced = await makeLink(x, { price: usd(49), protected: true });
    const expiresAt = h.clock.now() + 15_000;
    const expired = await makeLink(x, { expiresAt: new Date(expiresAt).toISOString() });
    const notMine = await makeLink(y);
    await untilPast(expiresAt);

    const page = await agencyPage();
    await openSnapshots(page, name);
    const dialog = await shareDialog(page, name);
    const rows = dialog.getByTestId('snapshot-links').locator('li[data-link-status]');
    await rows.first().waitFor({ state: 'visible', timeout: WAIT });
    const urls = (await rows.locator('span.truncate').allInnerTexts()).map((u) => tokenOf(u.trim()));
    expect(urls, "this Snapshot's three links, newest first, not the other's").toEqual([expired.token, priced.token, free.token]);
    expect(urls).not.toContain(notMine.token);

    const row = (token: string) => rows.filter({ hasText: token });
    const freeText = await row(free.token).innerText();
    const pricedText = await row(priced.token).innerText();
    const expiredText = await row(expired.token).innerText();
    expect({
      free: [freeText.includes('Free'), freeText.includes('Protected'), await row(free.token).getAttribute('data-link-status'), freeText.includes('Made ')],
      priced: [pricedText.includes('49'), pricedText.includes('Protected'), await row(priced.token).getAttribute('data-link-status'), pricedText.includes('Made ')],
      expired: [await row(expired.token).getAttribute('data-link-status'), expiredText.includes('Expired'), await row(expired.token).getByRole('button').count()],
    }).toEqual({
      free: [true, false, 'active', true],
      priced: [true, true, 'active', true],
      expired: ['expired', true, 0],
    });
    expect(await row(priced.token).getByTestId('snapshot-link-revoke').count(), 'a link made before the visit offers Revoke').toBe(1);

    const revoked = answered(page, 'snapshots.share-links.revoke');
    await row(priced.token).getByTestId('snapshot-link-revoke').click();
    expect((await revoked).status()).toBe(200);
    await dialog.locator('li[data-link-status="revoked"]').filter({ hasText: priced.token }).waitFor({ state: 'visible', timeout: WAIT });
    expect(await row(priced.token).getByText('Revoked', { exact: true }).count(), 'the row says Revoked').toBe(1);
    expect(await row(priced.token).getByRole('button').count(), 'no Copy or Revoke on it').toBe(0);
    expect((await rows.locator('span.truncate').allInnerTexts()).map((u) => tokenOf(u.trim())), 'it keeps its place').toEqual([expired.token, priced.token, free.token]);

    const shared = ok<{ status: string }>(await rest(KESTREL).call('snapshots.shared.get', { token: priced.token }), 'Kestrel reads the revoked link');
    expect(shared.status).toBe('revoked');
    expect(code(await rest(KESTREL).call('snapshots.import', { token: priced.token })), 'Kestrel cannot import it').toBe('invalid_input');
    expect((await listOf(x)).map((l) => l.id), 'the tool no longer lists it').toEqual([expired.id, free.id]);

    await page.reload();
    await openSnapshots(page, name);
    const again = await shareDialog(page, name);
    const rowsAgain = again.getByTestId('snapshot-links').locator('li[data-link-status]');
    await rowsAgain.first().waitFor({ state: 'visible', timeout: WAIT });
    expect((await rowsAgain.locator('span.truncate').allInnerTexts()).map((u) => tokenOf(u.trim())), 'after a reload the revoked link is gone').toEqual([expired.token, free.token]);
  }, LONG);

  let carried: { protected: boolean; price: unknown } | null = null;

  it("Protected ticked in one Snapshot's dialog, closed, then a link made from another Snapshot's dialog", async () => {
    const one = `Carry one ${stamp}`;
    const two = `Carry two ${stamp}`;
    const line = await customValue('Acme', `Carry line ${stamp}`, 'Hi');
    await snapshot(one, [{ kind: 'custom-value', id: line }]);
    const twoId = await snapshot(two, [{ kind: 'custom-value', id: line }]);
    const page = await agencyPage();
    await openSnapshots(page, one);
    const first = await shareDialog(page, one);
    await first.getByRole('checkbox').first().click();
    expect(await first.getByRole('checkbox').first().getAttribute('data-state')).toBe('checked');
    await page.keyboard.press('Escape');
    await first.waitFor({ state: 'hidden', timeout: WAIT });
    const second = await shareDialog(page, two);
    const made = answered(page, 'snapshots.share-links.create');
    await second.getByTestId('snapshot-share-submit').click();
    expect((await made).status()).toBe(200);
    const links = await listOf(twoId);
    expect(links.length).toBe(1);
    carried = links[0] ? { protected: links[0].protected, price: links[0].price } : null;
  }, LONG);

  it("regression: Protected ticked in one Snapshot's Share dialog carries over to another Snapshot's dialog, whose link is then made protected (snapshots-page.tsx:653-654, :679)", () => {
    expect(carried, "the second Snapshot's link is made as its own dialog shows").toEqual({ protected: false, price: null });
  });

  it('thirty links made before: the tool lists all thirty and the dialog shows all thirty', async () => {
    const name = `Many links ${stamp}`;
    const line = await customValue('Acme', `Many line ${stamp}`, 'Hi');
    const x = await snapshot(name, [{ kind: 'custom-value', id: line }]);
    const made: string[] = [];
    for (let i = 0; i < 30; i++) made.push((await makeLink(x)).token);
    const listed = await listOf(x);
    expect(listed.length).toBe(30);
    expect(new Set(listed.map((l) => l.token))).toEqual(new Set(made));
    const page = await agencyPage();
    await openSnapshots(page, name);
    const dialog = await shareDialog(page, name);
    const rows = dialog.getByTestId('snapshot-links').locator('li[data-link-status]');
    await rows.nth(29).waitFor({ state: 'attached', timeout: WAIT });
    expect(await rows.count()).toBe(30);
  }, LONG);
});

describe('the Update dialog: added, changed, edited there and warnings, against what the job reports', () => {
  const name = `Front office ${stamp}`;
  const names = {
    hours: `Office hours ${stamp}`,
    parking: `Office parking ${stamp}`,
    reminder: `Visit reminder ${stamp}`,
    welcome: `Welcome email ${stamp}`,
    texting: `Text reminder ${stamp}`,
    product: `Care plan ${stamp}`,
  };
  const DOC = [{ type: 'text', props: { text: 'See you soon.' } }];
  let snapId = '';
  let dune = '';
  let elm = '';
  let hoursId = '';
  let elmHours = '';
  let preview: PreviewResult[] = [];
  const cards: Record<string, { added: string; changed: string; warnings: string[]; text: string; replace: number }> = {};
  let job: Job | null = null;
  const resultText: Record<string, string> = {};
  let offeredAfter: string[] = [];
  let offeredFresh: string[] = [];
  let previewReadOnReopen = false;
  let duneDirect: { exported: string; updated: string } = { exported: '', updated: '' };
  let reminderId = '';
  let duneReminder = '';
  const inElm = async (): Promise<Driver> => (await h.signedIn(h.world.user(OWNER).email, { subAccountId: elm })).driver('rest');

  beforeAll(async () => {
    const acme = owner('Acme');
    dune = ok<{ id: string }>(await owner().call('clients.create', { name: `Dune Dental ${stamp}`, timeZone: 'UTC' }), 'Dune').id;
    elm = ok<{ id: string }>(await owner().call('clients.create', { name: `Elm Physio ${stamp}`, timeZone: 'UTC' }), 'Elm').id;
    hoursId = await customValue('Acme', names.hours, '9 to 17');
    const parkingId = await customValue('Acme', names.parking, 'Street parking');
    reminderId = ok<{ id: string }>(await acme.call('email-templates.create', { name: names.reminder, subject: 'See you soon', document: DOC }), 'the reminder template').id;
    snapId = await snapshot(name, [
      { kind: 'custom-value', id: hoursId },
      { kind: 'custom-value', id: parkingId },
      { kind: 'email-template', id: reminderId },
    ]);
    const started = ok<{ jobId: string }>(await owner().call('snapshots.apply', { id: snapId, subAccountIds: [dune, elm] }), 'version 1 into Dune and Elm');
    const first = await jobUntil(started.jobId, stopped);
    if (first.status !== 'finished') throw new Error(`version 1 did not finish: ${JSON.stringify(first)}`);
    elmHours = copyOf(first, elm, hoursId);
    duneReminder = copyOf(first, dune, reminderId);

    ok(await owner().call('clients.features.set', { target: { subAccountId: dune }, features: { email: false } }), 'Email off in Dune');
    await setValue(null, elmHours, '8 to 16 at Elm', await inElm());
    await setValue('Acme', hoursId, '9 to 18');
    ok(await acme.call('email-templates.update', { id: reminderId, subject: 'See you tomorrow' }), 'the reminder changed');
    const welcomeId = ok<{ id: string }>(await acme.call('email-templates.create', { name: names.welcome, subject: 'Welcome', document: DOC }), 'the welcome template').id;
    const textingId = ok<{ id: string }>(
      await acme.call('workflows.create', {
        name: names.texting,
        type: 'marketing',
        from: { format: 1, triggers: [], steps: [{ id: 'remind', kind: 'send', channel: 'sms', body: 'See you tomorrow', next: null }], settings: {} },
      }),
      'the texting workflow',
    ).id;
    const productId = ok<{ id: string }>(await acme.call('payments.products.create', { name: names.product, prices: [{ amount: usd(50) }] }), 'the product').id;
    ok(
      await owner().call('snapshots.update', {
        id: snapId,
        items: [
          { kind: 'custom-value', id: hoursId },
          { kind: 'custom-value', id: parkingId },
          { kind: 'email-template', id: reminderId },
          { kind: 'email-template', id: welcomeId },
          { kind: 'workflow', id: textingId },
          { kind: 'product', id: productId },
        ],
      }),
      'version 2',
    );
    preview = ok<{ results: PreviewResult[] }>(await owner().call('snapshots.update-applied.preview', { id: snapId, version: 2, subAccountIds: [dune, elm] }), 'the preview').results;

    const page = await agencyPage();
    await openSnapshots(page, name);
    await menuItem(page, name, PUSH_LATEST);
    const dialog = page.getByTestId('snapshot-update');
    const shown = dialog.getByTestId('snapshot-update-preview');
    await shown.first().waitFor({ state: 'visible', timeout: WAIT });
    for (const [key, place] of [
      ['dune', `Dune Dental ${stamp}`],
      ['elm', `Elm Physio ${stamp}`],
    ] as const) {
      const card = shown.filter({ hasText: place });
      const textOf = async (id: string) => ((await card.getByTestId(id).count()) ? await card.getByTestId(id).innerText() : '');
      cards[key] = {
        added: await textOf('snapshot-update-added'),
        changed: await textOf('snapshot-update-changed'),
        warnings: (await card.getByTestId('snapshot-update-warnings').count()) ? (await card.getByTestId('snapshot-update-warnings').locator('li').allInnerTexts()).map((w) => w.trim()) : [],
        text: await card.innerText(),
        replace: await card.locator('label', { hasText: names.hours }).getByRole('checkbox').count(),
      };
    }
    await shown.filter({ hasText: `Elm Physio ${stamp}` }).locator('label', { hasText: names.hours }).getByRole('checkbox').click();
    const started2 = answered(page, 'snapshots.update-applied');
    await dialog.getByTestId('snapshot-update-submit').click();
    const out = (await (await started2).json()) as { data?: { jobId?: string } } & { jobId?: string };
    const jobId = out.data?.jobId ?? out.jobId ?? '';
    job = await jobUntil(jobId, stopped);
    const result = dialog.getByTestId('snapshot-update-result').filter({ hasText: /Push: (Finished|Failed)/ });
    await result.waitFor({ state: 'visible', timeout: WAIT }).catch(async () => {
      throw new Error(`the job view never settled: ${await dialog.innerText()} / ${JSON.stringify(job)}`);
    });
    const items = dialog.locator('li').filter({ hasText: /copied, \d+ kept/ });
    for (const [key, place] of [
      ['dune', `Dune Dental ${stamp}`],
      ['elm', `Elm Physio ${stamp}`],
    ] as const)
      resultText[key] = await items.filter({ hasText: place }).innerText();
    await dialog.getByRole('button', { name: 'Done', exact: true }).click();
    await dialog.waitFor({ state: 'hidden', timeout: WAIT });
    const readAgain = answered(page, 'snapshots.update-applied.preview').then(() => true, () => false);
    await menuItem(page, name, PUSH_LATEST);
    const reopened = page.getByTestId('snapshot-update');
    await reopened.getByText('Nothing to push', { exact: true }).or(reopened.getByTestId('snapshot-update-preview').first()).waitFor({ state: 'visible', timeout: WAIT });
    await reopened
      .getByTestId('snapshot-update-preview')
      .filter({ hasText: `Elm Physio ${stamp}` })
      .waitFor({ state: 'detached', timeout: 10_000 })
      .catch(() => undefined);
    offeredAfter = await reopened.getByTestId('snapshot-update-preview').allInnerTexts();
    previewReadOnReopen = await readAgain;
    const inDune = (await h.signedIn(h.world.user(OWNER).email, { subAccountId: dune })).driver('rest');
    duneDirect = {
      exported: why(await inDune.call('email-templates.export', { id: duneReminder })),
      updated: why(await inDune.call('email-templates.update', { id: duneReminder, subject: 'Changed in Dune' })),
    };
    const fresh = await agencyPage();
    await openSnapshots(fresh, name);
    await menuItem(fresh, name, PUSH_LATEST);
    const freshDialog = fresh.getByTestId('snapshot-update');
    await freshDialog.getByText('Nothing to push', { exact: true }).or(freshDialog.getByTestId('snapshot-update-preview').first()).waitFor({ state: 'visible', timeout: WAIT });
    offeredFresh = await freshDialog.getByTestId('snapshot-update-preview').allInnerTexts();
  }, 10 * 60_000);

  const of = (id: string) => preview.find((r) => r.subAccountId === id);
  const namesOf = (items: Item[] | undefined) => (items ?? []).map((i) => i.name).sort();
  const jobWarnings = (id: string) => job?.results.find((r) => r.subAccountId === id)?.warnings ?? [];
  const asJob = (w: string) => w.replace('would be left out', 'was left out');

  it('the preview answers added and changed apart: the three new items are added in both, the changed ones are changed, and only Elm has its hours edited there', () => {
    expect({
      duneAdded: namesOf(of(dune)?.added),
      elmAdded: namesOf(of(elm)?.added),
      duneChanged: namesOf(of(dune)?.changed),
      elmChanged: namesOf(of(elm)?.changed),
      duneEdited: namesOf(of(dune)?.editedLocally),
      elmEdited: namesOf(of(elm)?.editedLocally),
    }).toEqual({
      duneAdded: [names.product, names.texting, names.welcome].sort(),
      elmAdded: [names.product, names.texting, names.welcome].sort(),
      duneChanged: [names.hours, names.product, names.reminder, names.texting, names.welcome].sort(),
      elmChanged: [names.hours, names.product, names.reminder, names.texting, names.welcome].sort(),
      duneEdited: [],
      elmEdited: [names.hours],
    });
  });

  it("the dialog shows each card's added items and changed items apart, the edited item with Replace, and the tool's warnings", () => {
    const has = (text: string, list: string[]) => list.every((n) => text.includes(n));
    expect({
      duneAdded: has(cards['dune']?.added ?? '', [names.welcome, names.texting, names.product]),
      duneAddedOnly: !(cards['dune']?.added ?? '').includes(names.hours),
      duneChanged: has(cards['dune']?.changed ?? '', [names.hours, names.reminder]),
      duneChangedOnly: !(cards['dune']?.changed ?? '').includes(names.welcome),
      elmChanged: has(cards['elm']?.changed ?? '', [names.reminder]),
      elmChangedNotEdited: !(cards['elm']?.changed ?? '').includes(names.hours),
      elmReplace: cards['elm']?.replace,
      elmEditedWord: (cards['elm']?.text ?? '').includes('edited there'),
      duneWarnings: cards['dune']?.warnings,
      elmWarnings: cards['elm']?.warnings,
    }).toEqual({
      duneAdded: true,
      duneAddedOnly: true,
      duneChanged: true,
      duneChangedOnly: true,
      elmChanged: true,
      elmChangedNotEdited: true,
      elmReplace: 1,
      elmEditedWord: true,
      duneWarnings: of(dune)?.warnings,
      elmWarnings: of(elm)?.warnings,
    });
  });

  it('Dune, with Email switched off, is warned before the push that the welcome email and the changed reminder would be left out', () => {
    const w = of(dune)?.warnings ?? [];
    expect({ welcome: w.some((x) => x.startsWith(`${names.welcome}:`) && x.includes('would be left out')), reminder: w.some((x) => x.startsWith(`${names.reminder}:`) && x.includes('would be left out')) }, JSON.stringify(w)).toEqual({
      welcome: true,
      reminder: true,
    });
  });

  it("Elm's push is done: the ticked hours replaced, the welcome email, texting workflow and product added, and Elm is due nothing more", async () => {
    const elmResult = job?.results.find((r) => r.subAccountId === elm);
    expect({ status: elmResult?.status, copied: (elmResult?.copied ?? []).map((c) => c.name).sort() }, JSON.stringify(elmResult)).toEqual({
      status: 'done',
      copied: [names.hours, names.product, names.reminder, names.texting, names.welcome].sort(),
    });
    const elmValue = ok<{ value: string }>(await (await inElm()).call('custom-values.get', { id: elmHours }), "Elm's hours").value;
    expect(elmValue, 'the ticked hours replaced').toBe('9 to 18');
    const due = ok<{ results: PreviewResult[] }>(await owner().call('snapshots.update-applied.preview', { id: snapId, version: 2, subAccountIds: [elm] }), 'the preview after').results;
    expect(due).toEqual([]);
    expect(offeredFresh.some((t) => t.includes(`Elm Physio ${stamp}`)), 'the Update dialog on a fresh page no longer offers Elm').toBe(false);
  });

  it('opened again in the same page after Done, the Update dialog no longer offers Elm, brought up to date', () => {
    expect(offeredAfter.filter((t) => t.includes(`Elm Physio ${stamp}`)), JSON.stringify({ offeredAfter, previewReadOnReopen })).toEqual([]);
  });

  it('Dune, with Email off: the hours, product and texting workflow land and no email template is copied', () => {
    const duneCopied = (job?.results.find((r) => r.subAccountId === dune)?.copied ?? []).map((c) => c.name).sort();
    expect(duneCopied, JSON.stringify(job?.results)).toEqual([names.hours, names.product, names.texting].sort());
  });

  it("the welcome email Dune was warned of is left out by the job in the job's own words, and the job view shows it", () => {
    const warned = (of(dune)?.warnings ?? []).filter((w) => w.startsWith(`${names.welcome}:`)).map(asJob);
    expect(warned.length).toBe(1);
    expect(warned.filter((w) => !jobWarnings(dune).includes(w)), JSON.stringify(jobWarnings(dune))).toEqual([]);
    expect(warned.filter((w) => !(resultText['dune'] ?? '').includes(w)), resultText['dune']).toEqual([]);
  });

  it("Dune's own Email tools, called directly on its copy while Email is off, refuse as switched off", () => {
    expect(
      { exported: duneDirect.exported.startsWith('forbidden') && duneDirect.exported.includes('switched off'), updated: duneDirect.updated.startsWith('forbidden') && duneDirect.updated.includes('switched off') },
      JSON.stringify(duneDirect),
    ).toEqual({ exported: true, updated: true });
  });

  it('regression: updating Dune, whose Email is switched off, fails it on the changed email template with "Something went wrong on our side" instead of leaving it out as the preview warned (snapshot.ts:537-543, :565)', () => {
    expect(job?.results.find((r) => r.subAccountId === dune)?.status, JSON.stringify(job?.results.find((r) => r.subAccountId === dune))).toBe('done');
  });

  it("regression: the job's warning that the Care plan product sells nowhere without a ready Payment account is not in the preview, which says only that it uses payment-account (snapshot.ts:787-789 vs :506)", () => {
    const said = jobWarnings(elm).find((w) => w.startsWith(`${names.product}:`)) ?? `(no job warning for ${names.product})`;
    expect((of(elm)?.warnings ?? []).map(asJob), JSON.stringify({ job: jobWarnings(elm) })).toContain(said);
  });

  it('regression: the preview warns that the Text reminder workflow uses a sending number, but the job reports nothing of it (snapshot.ts:789)', () => {
    const inJob = jobWarnings(elm).some((w) => w.startsWith(`${names.texting}:`));
    const previewed = (of(elm)?.warnings ?? []).some((w) => w.startsWith(`${names.texting}:`));
    expect({ job: inJob }, JSON.stringify({ preview: of(elm)?.warnings, job: jobWarnings(elm) })).toEqual({ job: previewed });
  });

  it('regression: the preview warning shows binding identifiers such as sending-number and payment-account to the User instead of words (snapshot.ts:788-789)', () => {
    const all = preview.flatMap((r) => r.warnings);
    expect(all.filter((w) => /sending-number|payment-account|user-to-book|calendar-connection/.test(w))).toEqual([]);
  });

  it('once Email is on again in Dune and Dune is updated, a fresh page says Nothing to push', async () => {
    ok(await owner().call('clients.features.set', { target: { subAccountId: dune }, features: { email: true } }), 'Email on in Dune');
    const started = ok<{ jobId: string }>(await owner().call('snapshots.update-applied', { id: snapId, version: 2, subAccountIds: [dune] }), 'updating Dune');
    const done = await jobUntil(started.jobId, stopped);
    expect(done.status, JSON.stringify(done)).toBe('finished');
    const page = await agencyPage();
    await openSnapshots(page, name);
    await menuItem(page, name, PUSH_LATEST);
    await page.getByTestId('snapshot-update').getByText('Nothing to push', { exact: true }).waitFor({ state: 'visible', timeout: WAIT });
    expect(await page.getByTestId('snapshot-update-submit').count()).toBe(0);
  }, LONG);
});
