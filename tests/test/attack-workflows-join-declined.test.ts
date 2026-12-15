// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import { boot, type Harness } from '../src/index.ts';
import { attackCheck } from '../src/acceptance/attacks.ts';
import type { Driver } from '../src/drivers.ts';
import { acceptanceExpect } from './attack-acceptance.ts';
import { OWNER, ok, rest } from './attack-records.ts';
import { key } from './attack-workflows.ts';

const SLOW = 6 * 60_000;
const WAIT = 20_000;
const TAG = newId().slice(-5).toLowerCase();
const DECLINED = 'memberships.join-request.declined';
const BIRCH_ADMIN = 'Birch Admin';

interface Kit {
  settle(): Promise<void>;
  openPortal(): Promise<void>;
  member(name: string): Promise<{ contactId: string; d: Driver }>;
}

let h: Harness;
let Ms: Kit;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  Ms = await attackCheck<Kit>('workflows-join-declined.ts', 'the portal kit', { h, expect: acceptanceExpect });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});
let tests = 0;
beforeEach(() => {
  if (h) h.currentStep = `attack-workflows-join-declined.${++tests}`;
});

const owner = () => rest(h, OWNER);
const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

async function calm(): Promise<void> {
  await Ms.settle();
  await pause(1_500);
  await Ms.settle();
}

async function events(contactId: string): Promise<unknown[]> {
  const { rows } = await h.pools.admin.query<{ data: Record<string, unknown> }>(
    "SELECT data FROM outbox_events WHERE event_type = $1 AND data->>'contactId' = $2 ORDER BY created_at, event_id",
    [DECLINED, contactId],
  );
  return rows.map((r) => r.data['groupId'] ?? `no groupId in ${JSON.stringify(r.data).slice(0, 200)}`);
}

async function runs(workflowId: string, contactId: string): Promise<unknown[]> {
  const list = ok<{ enrollments: { id: string; test: boolean }[] }>(await owner().call('workflows.enrollments.list', { workflowId, recordId: contactId, limit: 200 }), 'listing her runs');
  const out: unknown[] = [];
  for (const e of list.enrollments.filter((x) => !x.test).reverse()) {
    const read = ok<{ log: { stepId: string | null; outcome: string; input: unknown }[] }>(await owner().call('workflows.enrollments.get', { id: e.id }), 'reading her run');
    const input = (read.log.find((l) => l.stepId === null && l.outcome === 'started')?.input ?? null) as Record<string, unknown> | null;
    out.push(input?.['groupId'] ?? `no groupId in ${JSON.stringify(input).slice(0, 200)}`);
  }
  return out;
}

async function runsAfter(workflowId: string, contactId: string, n = 1, ms = 30_000): Promise<unknown[]> {
  const until = Date.now() + ms;
  while ((await runs(workflowId, contactId)).length < n && Date.now() < until) {
    await h.engine?.settle();
    await pause(250);
  }
  await calm();
  await pause(1_000);
  await calm();
  return runs(workflowId, contactId);
}

async function tries(workflowId: string): Promise<string[]> {
  const { rows } = await h.pools.admin.query<{ matched: string | null; reason: string | null }>(
    "SELECT data->>'matched' AS matched, data->>'reason' AS reason FROM outbox_events WHERE event_type = 'workflows.trigger.tried' AND data->>'workflowId' = $1 ORDER BY created_at, event_id",
    [workflowId],
  );
  return rows.map((r) => (r.matched === 'true' ? 'matched' : `not matched: ${r.reason ?? ''}`));
}

async function askable(name: string, d: Driver = owner()): Promise<{ id: string; name: string }> {
  const made = ok<{ id: string; name: string }>(await d.call('memberships.communities.create', { name: `${name} ${TAG}`, joinPolicy: 'request' }), `the group '${name}'`);
  ok(await d.call('memberships.communities.update', { id: made.id, listed: true }), `listing '${name}' in the portal`);
  return made;
}

async function ask(m: { d: Driver }, groupId: string, what: string): Promise<string> {
  return ok<{ status: string }>(await m.d.call('memberships.communities.join', { id: groupId }), what).status;
}

async function decide(groupId: string, contactId: string, approve: boolean, what: string): Promise<string> {
  return ok<{ status: string }>(await owner().call('memberships.join-requests.decide', { communityId: groupId, contactId, approve }), what).status;
}

async function listener(name: string, options: Record<string, unknown> = {}): Promise<string> {
  const step = { id: key('tag'), kind: 'tags', action: 'add', tags: [`join declined ${TAG}`], next: null };
  const from = { format: 1, triggers: [{ id: key('t'), kind: 'group.join-declined', options, filter: null, start: step.id }], steps: [step], settings: { reentry: true } };
  const made = ok<{ id: string }>(await owner().call('workflows.create', { name: `${name} ${TAG}-${key('w')}`, type: 'marketing', from }), `making '${name}'`);
  ok(await owner().call('workflows.publish', { id: made.id }), `publishing '${name}'`);
  return made.id;
}

let studio = { id: '', name: '' };
let lounge = { id: '', name: '' };
beforeAll(async () => {
  await Ms.openPortal();
  studio = await askable('Studio');
  lounge = await askable('Lounge');
}, 10 * 60_000);
let anyMade: Promise<string> | undefined;
const anyListener = (): Promise<string> => (anyMade ??= listener('Any request declined'));

describe('memberships.join-request.declined, once per request declined', () => {
  it("staff declining a Member's request raises it once, naming her and the group, and starts group.join-declined on her Contact handed groupId; declining it again is kept, raises none and starts nothing", async () => {
    const anyDeclined = await anyListener();
    const bob = await Ms.member('Bob');
    const asked = await ask(bob, studio.id, "Bob asking to join 'Studio'");
    const first = await decide(studio.id, bob.contactId, false, "declining Bob's request");
    const afterFirst = await runsAfter(anyDeclined, bob.contactId);
    const again = await decide(studio.id, bob.contactId, false, "declining Bob's request again");
    await calm();
    await pause(1_500);
    expect({ asked, first, afterFirst, again, events: await events(bob.contactId), runs: await runs(anyDeclined, bob.contactId) }).toEqual({
      asked: 'requested',
      first: 'declined',
      afterFirst: [studio.id],
      again: 'declined',
      events: [studio.id],
      runs: [studio.id],
    });
  }, SLOW);

  it('approving one Member\'s request raises none of it and starts nothing, while the other Member\'s request declined beside it does', async () => {
    const anyDeclined = await anyListener();
    const cy = await Ms.member('Cy');
    const bob = await Ms.member('Bob');
    await ask(cy, lounge.id, "Cy asking to join 'Lounge'");
    await ask(bob, lounge.id, "Bob asking to join 'Lounge'");
    const approved = await decide(lounge.id, cy.contactId, true, "approving Cy's request");
    const declined = await decide(lounge.id, bob.contactId, false, "declining Bob's request");
    const bobRuns = await runsAfter(anyDeclined, bob.contactId);
    expect({ approved, declined, cy: { events: await events(cy.contactId), runs: await runs(anyDeclined, cy.contactId) }, bob: { events: await events(bob.contactId), runs: bobRuns } }).toEqual({
      approved: 'active',
      declined: 'declined',
      cy: { events: [], runs: [] },
      bob: { events: [lounge.id], runs: [lounge.id] },
    });
  }, SLOW);

  it('a request asked again after a decline and declined again is a new decline: raised once more and started again', async () => {
    const anyDeclined = await anyListener();
    const ada = await Ms.member('Ada Lovelace');
    await ask(ada, studio.id, "Ada asking to join 'Studio'");
    await decide(studio.id, ada.contactId, false, "declining Ada's request");
    await runsAfter(anyDeclined, ada.contactId);
    const askedAgain = await ask(ada, studio.id, "Ada asking to join 'Studio' again");
    const declinedAgain = await decide(studio.id, ada.contactId, false, "declining Ada's second request");
    const after = await runsAfter(anyDeclined, ada.contactId, 2);
    expect({ askedAgain, declinedAgain, events: await events(ada.contactId), runs: after }).toEqual({ askedAgain: 'requested', declinedAgain: 'declined', events: [studio.id, studio.id], runs: [studio.id, studio.id] });
  }, SLOW);
});

describe("group.join-declined's groupId option takes only that group's declines", () => {
  it("a workflow on 'Studio' is not started by a request declined in 'Lounge' (the any-group workflow is), and is started by one declined in 'Studio', handed its id", async () => {
    const anyDeclined = await anyListener();
    const onlyStudio = await listener('Studio request declined', { groupId: studio.id });
    const cy = await Ms.member('Cy');
    await ask(cy, lounge.id, "Cy asking to join 'Lounge'");
    await ask(cy, studio.id, "Cy asking to join 'Studio'");
    await decide(lounge.id, cy.contactId, false, "declining Cy's request to join 'Lounge'");
    const anyAfterLounge = await runsAfter(anyDeclined, cy.contactId);
    const studioAfterLounge = await runs(onlyStudio, cy.contactId);
    const triesAfterLounge = await tries(onlyStudio);
    await decide(studio.id, cy.contactId, false, "declining Cy's request to join 'Studio'");
    const studioAfterStudio = await runsAfter(onlyStudio, cy.contactId);
    expect({ anyAfterLounge, studioAfterLounge, triesAfterLounge, studioAfterStudio, tries: await tries(onlyStudio), any: await runs(anyDeclined, cy.contactId) }).toEqual({
      anyAfterLounge: [lounge.id],
      studioAfterLounge: [],
      triesAfterLounge: ['not matched: options'],
      studioAfterStudio: [studio.id],
      tries: ['not matched: options', 'matched'],
      any: [lounge.id, studio.id],
    });
  }, SLOW);
});

describe("publish checks group.join-declined's groupId", () => {
  it("naming Birch's group is refused as invalid_input naming groupId and makes no version; naming Acme's own publishes", async () => {
    const birch = await askable('Birch circle', rest(h, BIRCH_ADMIN, 'Birch'));
    const attempt = async (name: string, groupId: string) => {
      const step = { id: key('tag'), kind: 'tags', action: 'add', tags: [`join declined ${TAG}`], next: null };
      const from = { format: 1, triggers: [{ id: key('t'), kind: 'group.join-declined', options: { groupId }, filter: null, start: step.id }], steps: [step], settings: {} };
      const made = ok<{ id: string }>(await owner().call('workflows.create', { name: `${name} ${TAG}-${key('w')}`, type: 'marketing', from }), `drafting '${name}'`);
      const out = await owner().call('workflows.publish', { id: made.id });
      const now = ok<{ liveVersion: unknown }>(await owner().call('workflows.get', { id: made.id }), `reading '${name}'`);
      return { published: out.ok, code: out.ok ? null : out.error.code, namesGroupId: out.ok ? null : JSON.stringify(out.error).includes('groupId'), version: now.liveVersion !== null, said: out.ok ? '' : JSON.stringify(out.error).slice(0, 400) };
    };
    const own = await attempt('Studio request declined (ours)', studio.id);
    const theirs = await attempt("Birch's group request declined", birch.id);
    expect({ own: { ...own, said: '' }, theirs: { ...theirs, said: '' } }, `${theirs.said} | ${own.said}`).toEqual({
      own: { published: true, code: null, namesGroupId: null, version: true, said: '' },
      theirs: { published: false, code: 'invalid_input', namesGroupId: true, version: false, said: '' },
    });
  }, SLOW);
});

type Win = { document: { documentElement: { classList: { contains(name: string): boolean } } } };

describe('the trigger picker', () => {
  for (const theme of ['light', 'dark'] as const) {
    it(`"Request to join a group declined" is an entry of the Add trigger panel's Communities group: choosing it saves group.join-declined, its group option lists Acme's groups by name and never Birch's, a group picked is saved as its groupId and the draft publishes (${theme})`, async () => {
      const birch = ok<{ id: string; name: string }>(await rest(h, BIRCH_ADMIN, 'Birch').call('memberships.communities.create', { name: `Birch only ${TAG}-${key('c')}` }), "Birch's group");
      const step = { id: key('tag'), kind: 'tags', action: 'add', tags: [`join declined ${TAG}`], next: null };
      const made = ok<{ id: string }>(await owner().call('workflows.create', { name: `Declined follow-up ${theme} ${TAG}-${key('w')}`, type: 'marketing', from: { format: 1, triggers: [], steps: [step], settings: {} } }), 'drafting a workflow');
      type Draft = { draft: { triggers: { kind: string; options: Record<string, unknown> }[] } };
      const draftOf = async () => ok<Draft>(await owner().call('workflows.get', { id: made.id }), 'reading the draft').draft.triggers;
      const browser = await h.browser();
      let page: BrowserPage | undefined;
      let listed: string | undefined;
      let group: string | null | undefined;
      let dark: boolean | undefined;
      let offered: string[] | undefined;
      let chosen: { kind: string; options: Record<string, unknown> }[] | undefined;
      try {
        page = await browser.page({ as: 'Sam', subAccount: 'Acme' });
        await page.setViewportSize({ width: 1440, height: 960 });
        await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: '${theme}' }))` });
        await page.goto(browser.path('Acme', `automation/workflows/${made.id}`));
        await page.getByTestId('workflow-editor').waitFor({ state: 'visible', timeout: WAIT });
        dark = await page.evaluate(() => (globalThis as unknown as Win).document.documentElement.classList.contains('dark'));
        await page.getByTestId('add-trigger').click({ timeout: WAIT });
        await page.getByTestId('trigger-picker-search').fill('Request to join');
        const entry = page.getByTestId('trigger-choice-group-join-declined');
        await entry.waitFor({ state: 'visible', timeout: 10_000 });
        listed = (await entry.innerText()).trim();
        group = await entry.locator('xpath=ancestor::*[@role="listbox"][1]').getAttribute('aria-label');
        await entry.click();
        for (let i = 0; i < 60 && (await draftOf()).length === 0; i++) await pause(250);
        chosen = await draftOf();
        const option = page.getByRole('combobox', { name: 'Community group', exact: true });
        await option.click({ timeout: WAIT });
        await page.getByRole('option').first().waitFor({ state: 'visible', timeout: WAIT });
        await page.waitForLoadState('networkidle');
        offered = (await page.getByRole('option').allInnerTexts()).map((t) => t.trim());
        await page.getByRole('option', { name: studio.name, exact: true }).click({ timeout: WAIT });
        for (let i = 0; i < 60 && (await draftOf())[0]?.options['groupId'] !== studio.id; i++) await pause(250);
      } finally {
        await page?.context().close().catch(() => undefined);
      }
      const saved = await draftOf();
      const published = await owner().call('workflows.publish', { id: made.id });
      expect(
        {
          dark,
          listed,
          group,
          chosen: (chosen ?? []).map((t) => t.kind),
          offers: { studio: (offered ?? []).includes(studio.name), lounge: (offered ?? []).includes(lounge.name), birch: (offered ?? []).includes(birch.name) },
          saved: saved.map((t) => ({ kind: t.kind, groupId: t.options['groupId'] })),
          published: published.ok,
        },
        `offered ${JSON.stringify(offered)}; publish ${JSON.stringify(published).slice(0, 300)}`,
      ).toEqual({
        dark: theme === 'dark',
        listed: 'Request to join a group declined',
        group: 'Communities',
        chosen: ['group.join-declined'],
        offers: { studio: true, lounge: true, birch: false },
        saved: [{ kind: 'group.join-declined', groupId: studio.id }],
        published: true,
      });
    }, SLOW);
  }
});
