// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import type { Page } from '@playwright/test';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { holdWrite } from '../src/hold.ts';
import type { Driver, Harness, Outcome } from '../src/index.ts';
import { asRole, bootRecords, ok } from './attack-records.ts';

const OWNER = 'Owner of Harbor';
const KESTREL = 'Owner of Kestrel';
const WAIT = 30_000;
const LONG = 4 * 60_000;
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
  error: string | null;
}
interface Job {
  jobId: string;
  status: string;
  results: Result[];
}

async function jobNow(jobId: string): Promise<Job> {
  const job = ok<{ jobs: Job[] }>(await owner().call('snapshots.history.get', { jobId }), 'reading the job').jobs[0];
  if (!job) throw new Error(`the job ${jobId} is not in the history`);
  return job;
}

async function jobUntil(jobId: string, done: (job: Job) => boolean, ms = WAIT): Promise<Job> {
  const end = Date.now() + ms;
  let job = await jobNow(jobId);
  while (!done(job) && Date.now() < end) {
    await sleep(250);
    job = await jobNow(jobId);
  }
  return job;
}

const stopped = (job: Job) => job.status !== 'running';
const resultIn = (job: Job, place: string): Result | undefined => job.results.find((r) => r.subAccountId === sub(place));

function copyOf(job: Job, place: string, sourceId: string): string {
  const found = resultIn(job, place)?.copied.find((c) => c.sourceId === sourceId);
  if (!found) throw new Error(`nothing copied into ${place} from ${sourceId}: ${JSON.stringify(job)}`);
  return found.newId;
}

async function customValue(place: string, name: string, value: string): Promise<string> {
  return ok<{ id: string }>(await owner(place).call('custom-values.create', { name, value }), `the custom value ${name} in ${place}`).id;
}
const setValue = async (place: string, id: string, value: string) => ok(await owner(place).call('custom-values.update', { id, value }), `changing ${place}'s custom value ${id}`);
const valueOf = async (place: string, id: string): Promise<string> => ok<{ value: string }>(await owner(place).call('custom-values.get', { id }), `${place}'s custom value ${id}`).value;

async function pipeline(place: string, name: string): Promise<string> {
  return ok<{ id: string }>(await owner(place).call('pipelines.create', { name, stages: [{ name: 'New' }, { name: 'Won' }] }), `the pipeline ${name}`).id;
}
const pipelineNames = async (place: string): Promise<string[]> => ok<{ pipelines: { name: string }[] }>(await owner(place).call('pipelines.list', {}), `${place}'s pipelines`).pipelines.map((p) => p.name);

async function snapshot(name: string, items: { kind: string; id: string }[]): Promise<string> {
  return ok<{ id: string }>(await owner().call('snapshots.create', { name, fromSubAccountId: sub('Acme'), items }), `the Snapshot ${name}`).id;
}

async function applied(id: string, places: string[]): Promise<Job> {
  const { jobId } = ok<{ jobId: string }>(await owner().call('snapshots.apply', { id, subAccountIds: places.map(sub) }), `applying to ${places.join(', ')}`);
  const job = await jobUntil(jobId, stopped, LONG / 2);
  if (job.status !== 'finished') throw new Error(`the apply did not finish: ${JSON.stringify(job)}`);
  return job;
}

async function agencyPage(who = OWNER, subAccount: string | null = null): Promise<Page> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount });
  await page.setViewportSize({ width: 1440, height: 900 });
  return page;
}

const mayAnswered = (page: Page, tool: string) =>
  page.waitForResponse((r) => r.url().includes('/api/session/get') && decodeURIComponent(r.url()).includes(tool), { timeout: WAIT });

const pathOf = (tool: string) => `/api/${tool.split('.').join('/')}`;
const answered = (page: Page, tool: string) => page.waitForResponse((r) => new URL(r.url()).pathname === pathOf(tool) && r.request().method() === 'POST', { timeout: WAIT });

async function openSnapshots(page: Page, name: string): Promise<void> {
  const may = mayAnswered(page, 'snapshots.update-applied');
  await page.goto('/agency/snapshots');
  await may;
  await page.locator(`tr[data-snapshot="${name}"]`).waitFor({ state: 'visible', timeout: WAIT });
}

async function menuOf(page: Page, name: string): Promise<void> {
  await page.getByRole('button', { name: `More for ${name}`, exact: true }).click();
  await page.getByRole('menuitem', { name: 'Versions and items' }).waitFor({ state: 'visible', timeout: WAIT });
}

async function menuItem(page: Page, name: string, item: string): Promise<void> {
  await menuOf(page, name);
  await page.getByRole('menuitem', { name: item, exact: true }).click();
}

const PUSH_LATEST = 'Push the latest version to its Sub-accounts';

async function versionCards(page: Page): Promise<{ id: string; text: string }[]> {
  const cards = page.getByTestId('snapshot-detail').locator('[data-testid^="snapshot-version-"]');
  await cards.first().waitFor({ state: 'visible', timeout: WAIT });
  const out: { id: string; text: string }[] = [];
  for (const card of await cards.all()) out.push({ id: (await card.getAttribute('data-testid')) ?? '', text: await card.innerText() });
  return out;
}

describe('Versions and items', () => {
  it('lists each version newest first with its own items by kind; v1 lacks the item v2 added; a version taken from the menu shows when the dialog opens again, under its new names', async () => {
    const name = `Front desk ${stamp}`;
    const intake = `Intake ${stamp}`;
    const hours = `Opening hours ${stamp}`;
    const parking = `Parking ${stamp}`;
    const pipe = await pipeline('Acme', intake);
    const hoursId = await customValue('Acme', hours, '9 to 17');
    const parkingId = await customValue('Acme', parking, 'Street parking');
    const id = await snapshot(name, [
      { kind: 'pipeline', id: pipe },
      { kind: 'custom-value', id: hoursId },
    ]);
    ok(
      await owner().call('snapshots.update', {
        id,
        items: [
          { kind: 'pipeline', id: pipe },
          { kind: 'custom-value', id: hoursId },
          { kind: 'custom-value', id: parkingId },
        ],
      }),
      'version 2, with Parking',
    );

    const page = await agencyPage();
    await openSnapshots(page, name);
    await page.getByTestId(`open-${name}`).click();
    const two = await versionCards(page);
    expect(two.map((c) => c.id), 'newest first').toEqual(['snapshot-version-2', 'snapshot-version-1']);
    const [v2, v1] = two;
    expect(v2?.text).toContain('Version 2');
    expect(v2?.text).toContain('from Acme');
    for (const word of ['Pipelines', intake, 'Custom values', hours, parking]) expect(v2?.text, `version 2 shows ${word}`).toContain(word);
    for (const word of ['Pipelines', intake, 'Custom values', hours]) expect(v1?.text, `version 1 shows ${word}`).toContain(word);
    expect(v1?.text, 'version 1 never held Parking').not.toContain(parking);
    await page.keyboard.press('Escape');
    await page.getByTestId('snapshot-detail').waitFor({ state: 'hidden', timeout: WAIT });

    const renamed = `Hours of business ${stamp}`;
    ok(await owner('Acme').call('custom-values.update', { id: hoursId, name: renamed }), 'renaming the opening hours in Acme');
    const taken = answered(page, 'snapshots.update');
    await menuItem(page, name, 'Take a new version');
    expect((await taken).status()).toBe(200);
    await page.locator(`tr[data-snapshot="${name}"]`).getByText('v3', { exact: true }).waitFor({ state: 'visible', timeout: WAIT });
    await openSnapshots(page, name);
    await page.getByTestId(`open-${name}`).click();
    await page.getByTestId('snapshot-version-3').waitFor({ state: 'visible', timeout: WAIT });
    const three = await versionCards(page);
    expect(three.map((c) => c.id)).toEqual(['snapshot-version-3', 'snapshot-version-2', 'snapshot-version-1']);
    expect(three[0]?.text, 'version 3 holds the new name').toContain(renamed);
    expect(three[0]?.text).toContain(parking);
    expect(three[2]?.text, 'version 1 keeps the name it was taken with').toContain(hours);
    expect(three[2]?.text).not.toContain(renamed);
  }, LONG);

  it('regression: Versions and items opened again after "Take a new version" from the same row still lists only the old versions until the page is reloaded (snapshots-page.tsx:911 refreshes snapshots.list, never the snapshots.get read the dialog keeps, :570)', async () => {
    const name = `Front desk again ${stamp}`;
    const value = await customValue('Acme', `Greeting ${stamp}`, 'Good morning');
    const id = await snapshot(name, [{ kind: 'custom-value', id: value }]);
    const page = await agencyPage();
    await openSnapshots(page, name);
    await page.getByTestId(`open-${name}`).click();
    expect((await versionCards(page)).map((c) => c.id)).toEqual(['snapshot-version-1']);
    await page.keyboard.press('Escape');
    await page.getByTestId('snapshot-detail').waitFor({ state: 'hidden', timeout: WAIT });
    const taken = answered(page, 'snapshots.update');
    await menuItem(page, name, 'Take a new version');
    expect((await taken).status()).toBe(200);
    await page.locator(`tr[data-snapshot="${name}"]`).getByText('v2', { exact: true }).waitFor({ state: 'visible', timeout: WAIT });
    expect(ok<{ latestVersion: number }>(await owner().call('snapshots.get', { id }), 'the Snapshot').latestVersion, 'version 2 exists').toBe(2);
    await page.getByTestId(`open-${name}`).click();
    await page.getByTestId('snapshot-version-2').waitFor({ state: 'visible', timeout: 10_000 }).catch(() => undefined);
    expect((await versionCards(page)).map((c) => c.id), 'the dialog lists version 2').toEqual(['snapshot-version-2', 'snapshot-version-1']);
  }, LONG);
});

describe('Push the latest version, with Replace', () => {
  it("previews each Sub-account's changes and edited items; replaces only Birch's ticked item, keeps the unticked edited ones, updates the rest; then Nothing to push", async () => {
    const name = `Clinic basics ${stamp}`;
    const hours = `Clinic hours ${stamp}`;
    const parking = `Clinic parking ${stamp}`;
    const hoursId = await customValue('Acme', hours, '9 to 17');
    const parkingId = await customValue('Acme', parking, 'Street parking');
    const id = await snapshot(name, [
      { kind: 'custom-value', id: hoursId },
      { kind: 'custom-value', id: parkingId },
    ]);
    const first = await applied(id, ['Birch', 'Cedar']);
    const birchHours = copyOf(first, 'Birch', hoursId);
    const birchParking = copyOf(first, 'Birch', parkingId);
    const cedarHours = copyOf(first, 'Cedar', hoursId);
    const cedarParking = copyOf(first, 'Cedar', parkingId);
    await setValue('Birch', birchHours, '8 to 16 at Birch');
    await setValue('Birch', birchParking, 'Car park behind Birch');
    await setValue('Cedar', cedarHours, '10 to 18 at Cedar');
    await setValue('Acme', hoursId, '9 to 18');
    await setValue('Acme', parkingId, 'Garage on Main Street');
    ok(await owner().call('snapshots.update', { id }), 'version 2');

    const page = await agencyPage();
    await openSnapshots(page, name);
    await menuItem(page, name, PUSH_LATEST);
    const dialog = page.getByTestId('snapshot-update');
    const cards = dialog.getByTestId('snapshot-update-preview');
    await cards.first().waitFor({ state: 'visible', timeout: WAIT });
    expect(await cards.count(), 'Birch and Cedar run version 1').toBe(2);
    const birch = cards.filter({ hasText: 'Birch' });
    const cedar = cards.filter({ hasText: 'Cedar' });
    const birchText = await birch.innerText();
    const cedarText = await cedar.innerText();
    expect(birchText).toContain('Runs version 1');
    expect(birchText).toContain('2 items edited there');
    expect(birchText, 'nothing in Birch changes without a Replace').not.toContain('to add or change');
    expect(cedarText).toContain('Runs version 1');
    expect(cedarText).toContain('1 item edited there');
    expect(cedarText).toContain('1 item to add or change');
    expect(cedarText).toContain(parking);

    await birch.locator('label', { hasText: hours }).getByRole('checkbox').click();
    const sent = page.waitForRequest((r) => new URL(r.url()).pathname === pathOf('snapshots.update-applied') && r.method() === 'POST', { timeout: WAIT });
    const started = answered(page, 'snapshots.update-applied');
    await dialog.getByTestId('snapshot-update-submit').click();
    const body = JSON.parse((await sent).postData() ?? '{}') as { replace?: unknown[]; subAccountIds?: string[] };
    expect(body.replace, 'the one item ticked').toEqual([{ subAccountId: sub('Birch'), kind: 'custom-value', name: hours }]);
    expect([...(body.subAccountIds ?? [])].sort()).toEqual([sub('Birch'), sub('Cedar')].sort());
    const out = (await (await started).json()) as { data?: { jobId?: string } } & { jobId?: string };
    const jobId = out.data?.jobId ?? out.jobId ?? '';
    expect(jobId, JSON.stringify(out)).not.toBe('');
    const job = await jobUntil(jobId, stopped, LONG / 2);
    expect(job.status, JSON.stringify(job)).toBe('finished');
    await dialog.getByTestId('snapshot-update-result').filter({ hasText: 'Push: Finished' }).waitFor({ state: 'visible', timeout: WAIT });

    expect(
      {
        birchHours: await valueOf('Birch', birchHours),
        birchParking: await valueOf('Birch', birchParking),
        cedarHours: await valueOf('Cedar', cedarHours),
        cedarParking: await valueOf('Cedar', cedarParking),
      },
      'only the ticked item of the ticked Sub-account replaced',
    ).toEqual({ birchHours: '9 to 18', birchParking: 'Car park behind Birch', cedarHours: '10 to 18 at Cedar', cedarParking: 'Garage on Main Street' });
    expect(ok<{ results: unknown[] }>(await owner().call('snapshots.update-applied.preview', { id, version: 2 }), 'the preview after').results).toEqual([]);

    await dialog.getByRole('button', { name: 'Done', exact: true }).click();
    await dialog.waitFor({ state: 'hidden', timeout: WAIT });
    await menuItem(page, name, PUSH_LATEST);
    await page.getByTestId('snapshot-update').getByText('Nothing to push', { exact: true }).waitFor({ state: 'visible', timeout: WAIT });
    expect(await page.getByTestId('snapshot-update-submit').count()).toBe(0);
  }, LONG);
});

describe('Pause and Resume on a running job', () => {
  it('a push to Birch then Cedar, paused from the job view as it comes to Cedar, stays paused with Cedar unchanged; Resume finishes it and Cedar gets the pipeline', async () => {
    const name = `Pause run ${stamp}`;
    const pipeName = `Referral pipeline ${stamp}`;
    const pipe = await pipeline('Acme', pipeName);
    await snapshot(name, [{ kind: 'pipeline', id: pipe }]);

    const page = await agencyPage();
    await openSnapshots(page, name);
    await page.getByTestId(`push-${name}`).click();
    const dialog = page.getByTestId('snapshot-push');
    await dialog.getByRole('checkbox', { name: 'Birch', exact: true }).click();
    await dialog.getByRole('checkbox', { name: 'Cedar', exact: true }).click();
    await dialog.getByTestId('snapshot-preview').click();
    await dialog.getByTestId('snapshot-items-next').click();
    await dialog.getByTestId('snapshot-push-submit').waitFor({ state: 'visible', timeout: WAIT });

    const held = await holdWrite(h, 'pipelines', { sub_account_id: sub('Cedar'), name: pipeName });
    let started: string | undefined;
    try {
      const applying = answered(page, 'snapshots.apply');
      await dialog.getByTestId('snapshot-push-submit').click();
      const out = (await (await applying).json()) as { data?: { jobId?: string } } & { jobId?: string };
      started = out.data?.jobId ?? out.jobId;
      expect(started, JSON.stringify(out)).toBeTruthy();
      await held.reached("the push's turn at Cedar");
      await dialog.getByTestId('snapshot-push-result').filter({ hasText: 'Push: Running' }).waitFor({ state: 'visible', timeout: WAIT });
      const paused = answered(page, 'snapshots.jobs.pause');
      await dialog.getByTestId('snapshot-job-pause').click();
      expect((await paused).status(), 'the pause').toBe(200);
    } finally {
      await held.release();
    }
    if (started === undefined) throw new Error('the push answered no job');
    const jobId = started;
    await dialog.getByTestId('snapshot-push-result').filter({ hasText: 'Push: Paused' }).waitFor({ state: 'visible', timeout: WAIT });
    await dialog.getByTestId('snapshot-job-resume').waitFor({ state: 'visible', timeout: WAIT });
    expect(await dialog.getByTestId('snapshot-job-pause').count(), 'no Pause on a paused job').toBe(0);
    await sleep(2000);
    const held2 = await jobNow(jobId);
    expect({ status: held2.status, birch: resultIn(held2, 'Birch')?.status, cedar: resultIn(held2, 'Cedar')?.status }, JSON.stringify(held2)).toEqual({ status: 'paused', birch: 'done', cedar: 'pending' });
    expect(await pipelineNames('Birch')).toContain(pipeName);
    expect(await pipelineNames('Cedar'), 'Cedar unchanged while paused').not.toContain(pipeName);

    const resumed = answered(page, 'snapshots.jobs.pause');
    await dialog.getByTestId('snapshot-job-resume').click();
    expect((await resumed).status(), 'the resume').toBe(200);
    const done = await jobUntil(jobId, (j) => j.status !== 'running' && j.status !== 'paused');
    expect({ status: done.status, cedar: resultIn(done, 'Cedar')?.status }, JSON.stringify(done)).toEqual({ status: 'finished', cedar: 'done' });
    expect(await pipelineNames('Cedar')).toContain(pipeName);
    await dialog.getByTestId('snapshot-push-result').filter({ hasText: 'Push: Finished' }).waitFor({ state: 'visible', timeout: WAIT });
    expect(await dialog.getByTestId('snapshot-job-resume').count(), 'no Resume on a finished job').toBe(0);
  }, LONG);
});

describe('Share or sell, then Revoke', () => {
  it('two links made in the dialog; the one revoked says Revoked with no Copy or Revoke, and Kestrel can no longer import it, by its tool or through the shared page; the other still imports', async () => {
    const name = `Shared basics ${stamp}`;
    const welcome = await customValue('Acme', `Welcome line ${stamp}`, 'Welcome to the clinic');
    await snapshot(name, [{ kind: 'custom-value', id: welcome }]);

    const page = await agencyPage();
    await openSnapshots(page, name);
    await menuItem(page, name, 'Share or sell');
    const dialog = page.getByTestId('snapshot-share');
    const made = answered(page, 'snapshots.share-links.create');
    await dialog.getByTestId('snapshot-share-submit').click();
    expect((await made).status()).toBe(200);
    await dialog.getByTestId('snapshot-link').waitFor({ state: 'visible', timeout: WAIT });
    const madeAgain = answered(page, 'snapshots.share-links.create');
    await dialog.getByTestId('snapshot-share-submit').click();
    expect((await madeAgain).status()).toBe(200);
    const rows = dialog.getByTestId('snapshot-links').locator('li[data-link-status]');
    await rows.nth(1).waitFor({ state: 'visible', timeout: WAIT });
    const urls = (await rows.locator('span.truncate').allInnerTexts()).map((u) => u.trim());
    expect(urls.length).toBe(2);
    const tokenOf = (url: string) => url.split('/').filter(Boolean).pop() ?? '';
    const [second, firstMade] = urls as [string, string];
    const revokedToken = tokenOf(firstMade);
    const keptToken = tokenOf(second);
    expect(revokedToken).not.toBe(keptToken);

    const target = rows.filter({ hasText: revokedToken });
    expect(await target.getAttribute('data-link-status'), 'the link is active (an active link carries no badge)').toBe('active');
    const revoked = answered(page, 'snapshots.share-links.revoke');
    await target.getByTestId('snapshot-link-revoke').click();
    expect((await revoked).status()).toBe(200);
    await dialog.locator(`li[data-link-status="revoked"]`).filter({ hasText: revokedToken }).waitFor({ state: 'visible', timeout: WAIT });
    expect(await target.getByText('Revoked', { exact: true }).count(), 'the row says Revoked').toBe(1);
    expect(await target.getByRole('button').count(), 'no Copy or Revoke on a revoked link').toBe(0);
    const other = rows.filter({ hasText: keptToken });
    expect(await other.getAttribute('data-link-status')).toBe('active');
    expect(await other.getByTestId('snapshot-link-revoke').count(), 'the other link keeps its Revoke').toBe(1);

    const kestrel = rest(KESTREL);
    const countOf = async () => ok<{ snapshots: unknown[] }>(await kestrel.call('snapshots.list', {}), "Kestrel's Snapshots").snapshots.length;
    const before = await countOf();
    const refused = await kestrel.call('snapshots.import', { token: revokedToken });
    expect(code(refused), why(refused)).toBe('invalid_input');
    expect(await countOf(), 'nothing imported from the revoked link').toBe(before);

    const kPage = await agencyPage(KESTREL);
    await kPage.goto(`/snapshots/shared/${revokedToken}`);
    await kPage.getByTestId('shared-snapshot-open').click();
    const importDialog = kPage.getByTestId('snapshot-import');
    await importDialog.waitFor({ state: 'visible', timeout: WAIT });
    expect(await importDialog.locator('#import-link').inputValue()).toBe(revokedToken);
    const tried = answered(kPage, 'snapshots.import');
    await importDialog.getByTestId('snapshot-import-submit').click();
    expect((await tried).status(), 'the import through the page is refused').not.toBe(200);
    await kPage.waitForTimeout(500);
    expect(await importDialog.isVisible(), 'the dialog stays open on the refusal').toBe(true);
    expect(await countOf(), 'nothing imported through the page').toBe(before);

    const imported = await kestrel.call('snapshots.import', { token: keptToken });
    expect(code(imported), why(imported)).toBe('ok');
    expect(await countOf()).toBe(before + 1);
  }, LONG);
});

describe('who is offered what, and the tools still refuse', () => {
  async function pausedJob(name: string): Promise<{ snapId: string; jobId: string }> {
    const pipeName = `Paused pipeline ${stamp}`;
    const pipe = await pipeline('Acme', pipeName);
    const snapId = await snapshot(name, [{ kind: 'pipeline', id: pipe }]);
    const held = await holdWrite(h, 'pipelines', { sub_account_id: sub('Cedar'), name: pipeName });
    let started: string | undefined;
    try {
      started = ok<{ jobId: string }>(await owner().call('snapshots.apply', { id: snapId, subAccountIds: [sub('Birch'), sub('Cedar')] }), 'applying to Birch and Cedar').jobId;
      await held.reached("the apply's turn at Cedar");
      ok(await owner().call('snapshots.jobs.pause', { jobId: started }), 'pausing it before Cedar');
    } finally {
      await held.release();
    }
    if (started === undefined) throw new Error('the apply answered no job');
    const jobId = started;
    const job = await jobUntil(jobId, (j) => resultIn(j, 'Birch')?.status === 'done');
    if (job.status !== 'paused') throw new Error(`the job is not paused: ${JSON.stringify(job)}`);
    return { snapId, jobId };
  }

  it('Lee, on a Role with Snapshots view only: no "Push the latest version", no Pause or Resume on a paused job, no Share or sell and making a link refused (so no link to revoke); every such tool refuses him; the Owner, by the same steps, gets them', async () => {
    const name = `Rights check ${stamp}`;
    const { snapId, jobId } = await pausedJob(name);
    const welcome = await customValue('Acme', `Rights line ${stamp}`, 'Hello');
    const linkSnap = await snapshot(`Rights link ${stamp}`, [{ kind: 'custom-value', id: welcome }]);
    const link = ok<{ id: string }>(await owner().call('snapshots.share-links.create', { id: linkSnap }), "the Owner's link");
    try {
      const control = await agencyPage();
      await openSnapshots(control, name);
      await menuOf(control, name);
      await control.getByRole('menuitem', { name: PUSH_LATEST, exact: true }).waitFor({ state: 'visible', timeout: WAIT });
      await control.getByRole('menuitem', { name: 'History', exact: true }).click();
      await control.getByTestId('snapshot-history').locator('li[data-job-status="paused"]').waitFor({ state: 'visible', timeout: WAIT });
      await control.getByTestId('snapshot-history').getByTestId('snapshot-job-resume').waitFor({ state: 'visible', timeout: WAIT });

      await asRole(h, 'Lee', { rights: { snapshots: ['view'], clients: ['view'] } }, async () => {
        const page = await agencyPage('Lee');
        await openSnapshots(page, name);
        await menuOf(page, name);
        expect(await page.getByRole('menuitem', { name: 'History', exact: true }).count(), 'the menu is open').toBe(1);
        expect(await page.getByRole('menuitem', { name: PUSH_LATEST, exact: true }).count(), 'no Push the latest version').toBe(0);
        await page.getByRole('menuitem', { name: 'History', exact: true }).click();
        const history = page.getByTestId('snapshot-history');
        await history.locator('li[data-job-status="paused"]').waitFor({ state: 'visible', timeout: WAIT });
        await page.waitForTimeout(500);
        expect(await history.getByTestId('snapshot-job-resume').count(), 'no Resume').toBe(0);
        expect(await history.getByTestId('snapshot-job-pause').count(), 'no Pause').toBe(0);
        await page.keyboard.press('Escape');
        await history.waitFor({ state: 'hidden', timeout: WAIT });

        await menuOf(page, `Rights link ${stamp}`);
        expect(await page.getByRole('menuitem', { name: 'Share or sell', exact: true }).count(), 'no Share or sell').toBe(0);
        await page.keyboard.press('Escape');
        expect(await page.getByTestId('snapshot-link-revoke').count()).toBe(0);

        const lee = rest('Lee');
        const refusals = {
          apply: code(await lee.call('snapshots.apply', { id: snapId, subAccountIds: [sub('Birch')] })),
          updateApplied: code(await lee.call('snapshots.update-applied', { id: snapId, version: 1, subAccountIds: [sub('Birch')] })),
          resume: code(await lee.call('snapshots.jobs.pause', { jobId, resume: true })),
          pause: code(await lee.call('snapshots.jobs.pause', { jobId })),
          revoke: code(await lee.call('snapshots.share-links.revoke', { id: link.id })),
          share: code(await lee.call('snapshots.share-links.create', { id: linkSnap })),
        };
        expect(refusals).toEqual({ apply: 'forbidden', updateApplied: 'forbidden', resume: 'forbidden', pause: 'forbidden', revoke: 'forbidden', share: 'forbidden' });
      });
      expect((await jobNow(jobId)).status, 'still paused after Lee').toBe('paused');
    } finally {
      ok(await owner().call('snapshots.jobs.pause', { jobId, resume: true }), 'resuming the job');
      await jobUntil(jobId, (j) => j.status === 'finished');
    }
  }, LONG);

  it('regression: Lee, on a Role with Snapshots view only, is still offered Push, Take a new version, Share or sell and Delete on each row, all of which his Role refuses (snapshots-page.tsx:887, 908-923, 929)', async () => {
    const name = `Rights rows ${stamp}`;
    const welcome = await customValue('Acme', `Rows line ${stamp}`, 'Hello again');
    await snapshot(name, [{ kind: 'custom-value', id: welcome }]);
    await asRole(h, 'Lee', { rights: { snapshots: ['view'], clients: ['view'] } }, async () => {
      const page = await agencyPage('Lee');
      await openSnapshots(page, name);
      await menuOf(page, name);
      const offered = {
        push: await page.getByTestId(`push-${name}`).count(),
        takeVersion: await page.getByRole('menuitem', { name: 'Take a new version', exact: true }).count(),
        share: await page.getByRole('menuitem', { name: 'Share or sell', exact: true }).count(),
        delete: await page.getByRole('menuitem', { name: 'Delete', exact: true }).count(),
      };
      expect(offered).toEqual({ push: 0, takeVersion: 0, share: 0, delete: 0 });
    });
  }, LONG);

  it('the Owner is offered Push, Take a new version, Share or sell and Delete on an own row; Lee, on a Role with Snapshots view and edit but not delete or export, gets Push and Take a new version but no Delete and no Share or sell', async () => {
    const name = `Rights split ${stamp}`;
    const line = await customValue('Acme', `Split line ${stamp}`, 'Hello there');
    await snapshot(name, [{ kind: 'custom-value', id: line }]);
    const offeredOn = async (page: Page) => {
      await openSnapshots(page, name);
      await page.getByTestId(`push-${name}`).waitFor({ state: 'attached', timeout: 5_000 }).catch(() => undefined);
      const push = await page.getByTestId(`push-${name}`).count();
      await menuOf(page, name);
      const offered = {
        push,
        takeVersion: await page.getByRole('menuitem', { name: 'Take a new version', exact: true }).count(),
        share: await page.getByRole('menuitem', { name: 'Share or sell', exact: true }).count(),
        delete: await page.getByRole('menuitem', { name: 'Delete', exact: true }).count(),
      };
      await page.keyboard.press('Escape');
      return offered;
    };
    expect(await offeredOn(await agencyPage()), 'the Owner').toEqual({ push: 1, takeVersion: 1, share: 1, delete: 1 });
    await asRole(h, 'Lee', { rights: { snapshots: ['view', 'edit'], clients: ['view'] } }, async () => {
      expect(await offeredOn(await agencyPage('Lee')), 'Lee with view and edit').toEqual({ push: 1, takeVersion: 1, share: 0, delete: 0 });
      const lee = rest('Lee');
      const snapId = ok<{ snapshots: { id: string; name: string }[] }>(await lee.call('snapshots.list', {}), "Lee's Snapshots").snapshots.find((s) => s.name === name)?.id;
      if (snapId === undefined) throw new Error(`Lee does not see ${name}`);
      expect(code(await lee.call('snapshots.delete', { id: snapId })), 'delete refused').toBe('forbidden');
    });
  }, LONG);

  it("Acme's own Admin never reaches the page: the agency view and the Sub-account's Snapshots say so, and the tools refuse", async () => {
    const page = await agencyPage('Acme Admin', 'Acme');
    await page.goto('/agency/snapshots');
    await page.getByText("Account scope is for the Account's own staff", { exact: true }).waitFor({ state: 'visible', timeout: WAIT });
    expect(await page.getByTestId('snapshots').count()).toBe(0);
    expect(await page.locator('tr[data-snapshot]').count()).toBe(0);
    await page.goto(`/s/${sub('Acme')}/snapshots`);
    await page.getByText('Snapshots belong to the agency', { exact: true }).waitFor({ state: 'visible', timeout: WAIT });
    expect(await page.getByTestId('snapshots').count()).toBe(0);
    for (const at of [null, 'Acme'] as const) {
      const admin = rest('Acme Admin', at);
      expect(code(await admin.call('snapshots.list', {})), `snapshots.list at ${at ?? 'Account scope'}`).not.toBe('ok');
      expect(code(await admin.call('snapshots.share-links.create', { id: newId() })), `share-links.create at ${at ?? 'Account scope'}`).not.toBe('ok');
      expect(code(await admin.call('snapshots.jobs.pause', { jobId: newId() })), `jobs.pause at ${at ?? 'Account scope'}`).not.toBe('ok');
    }
  }, LONG);
});
