// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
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
const AWARDED = 'memberships.badge.awarded';
const BIRCH_ADMIN = 'Birch Admin';

interface Kit {
  settle(): Promise<void>;
  openPortal(): Promise<void>;
  member(name: string): Promise<{ contactId: string; d: Driver }>;
  undoLatest(id: string): Promise<void>;
}

let h: Harness;
let Ms: Kit;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  Ms = await attackCheck<Kit>('workflows-badge-awarded.ts', 'the portal kit', { h, expect: acceptanceExpect });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});
let tests = 0;
beforeEach(() => {
  if (h) h.currentStep = `attack-workflows-badge-awarded.${++tests}`;
});

const owner = () => rest(h, OWNER);
const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

async function calm(): Promise<void> {
  await Ms.settle();
  await pause(1_500);
  await Ms.settle();
}

interface Told {
  badgeId: unknown;
  awardId: unknown;
  source: unknown;
}
const told = (data: Record<string, unknown> | null | undefined): Told => ({ badgeId: data?.['badgeId'] ?? null, awardId: data?.['awardId'] ?? null, source: data?.['source'] ?? null });

async function events(contactId: string): Promise<Told[]> {
  const { rows } = await h.pools.admin.query<{ data: Record<string, unknown> }>(
    "SELECT data FROM outbox_events WHERE event_type = $1 AND data->>'contactId' = $2 ORDER BY created_at, event_id",
    [AWARDED, contactId],
  );
  return rows.map((r) => told(r.data));
}

async function runs(workflowId: string, contactId: string): Promise<Told[]> {
  const list = ok<{ enrollments: { id: string; test: boolean }[] }>(await owner().call('workflows.enrollments.list', { workflowId, recordId: contactId, limit: 200 }), 'listing her runs');
  const out: Told[] = [];
  for (const e of list.enrollments.filter((x) => !x.test).reverse()) {
    const read = ok<{ log: { stepId: string | null; outcome: string; input: unknown }[] }>(await owner().call('workflows.enrollments.get', { id: e.id }), 'reading her run');
    const entry = read.log.find((l) => l.stepId === null && l.outcome === 'started');
    out.push(told((entry?.input ?? null) as Record<string, unknown> | null));
  }
  return out;
}

async function runsAfter(workflowId: string, contactId: string, n = 1, ms = 30_000): Promise<Told[]> {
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

async function badge(name: string, extra: Record<string, unknown> = {}, d: Driver = owner()): Promise<{ id: string; name: string }> {
  return ok<{ id: string; name: string }>(await d.call('memberships.badges.create', { name: `${name} ${TAG}`, ...extra }), `the badge '${name}'`);
}

async function award(badgeId: string, contactIds: string[], what: string) {
  return ok<{ awards: { id: string; badgeId: string; contactId: string; source: string }[]; alreadyHeld: string[] }>(await owner().call('memberships.badges.award', { badgeId, contactIds }), what);
}

async function held(badgeId: string, contactId: string): Promise<{ id: string; source: string }[]> {
  const read = ok<{ awards: { id: string; badgeId: string; contactId: string; source: string }[] }>(await owner().call('memberships.badges.list', { contactIds: [contactId] }), 'reading her badges');
  return read.awards.filter((a) => a.badgeId === badgeId && a.contactId === contactId).map((a) => ({ id: a.id, source: a.source }));
}

async function listener(name: string, options: Record<string, unknown> = {}): Promise<string> {
  const step = { id: key('tag'), kind: 'tags', action: 'add', tags: [`badge awarded ${TAG}`], next: null };
  const from = { format: 1, triggers: [{ id: key('t'), kind: 'badge.awarded', options, filter: null, start: step.id }], steps: [step], settings: { reentry: true } };
  const made = ok<{ id: string }>(await owner().call('workflows.create', { name: `${name} ${TAG}-${key('w')}`, type: 'marketing', from }), `making '${name}'`);
  ok(await owner().call('workflows.publish', { id: made.id }), `publishing '${name}'`);
  return made.id;
}

let helper = { id: '', name: '' };
let mentor = { id: '', name: '' };
beforeAll(async () => {
  await Ms.openPortal();
  helper = await badge('Helper');
  mentor = await badge('Mentor');
}, 10 * 60_000);
let anyMade: Promise<string> | undefined;
const anyListener = (): Promise<string> => (anyMade ??= listener('Any badge awarded'));

describe('memberships.badge.awarded, once per award made, by who made it', () => {
  it("a badge awarded by hand raises it once, source hand, and starts badge.awarded on the Member's Contact handed the badge, that award and hand; awarding it to her again (alreadyHeld) raises none and starts nothing", async () => {
    const anyBadge = await anyListener();
    const bob = await Ms.member('Bob');
    const first = await award(helper.id, [bob.contactId], "awarding 'Helper' to Bob");
    const given = first.awards[0];
    const afterFirst = await runsAfter(anyBadge, bob.contactId);
    const again = await award(helper.id, [bob.contactId], "awarding 'Helper' to Bob again");
    await calm();
    await pause(1_500);
    const expected = { badgeId: helper.id, awardId: given?.id, source: 'hand' };
    expect({
      first: first.awards.map((a) => [a.contactId, a.source]),
      afterFirst,
      again: { awards: again.awards.length, alreadyHeld: again.alreadyHeld },
      events: await events(bob.contactId),
      runs: await runs(anyBadge, bob.contactId),
    }).toEqual({ first: [[bob.contactId, 'hand']], afterFirst: [expected], again: { awards: 0, alreadyHeld: [bob.contactId] }, events: [expected], runs: [expected] });
  }, SLOW);

  it('a badge awarded by hand to two Members at once, one holding it already: only the new holder is told and started; the holder keeps her one event and one run', async () => {
    const anyBadge = await anyListener();
    const cy = await Ms.member('Cy');
    const bob = await Ms.member('Bob');
    const first = await award(mentor.id, [cy.contactId], "awarding 'Mentor' to Cy");
    await runsAfter(anyBadge, cy.contactId);
    const both = await award(mentor.id, [cy.contactId, bob.contactId], "awarding 'Mentor' to Cy and Bob");
    const bobRuns = await runsAfter(anyBadge, bob.contactId);
    const bobAward = both.awards.find((a) => a.contactId === bob.contactId);
    expect({
      both: { awarded: both.awards.map((a) => a.contactId), alreadyHeld: both.alreadyHeld },
      cy: { events: await events(cy.contactId), runs: await runs(anyBadge, cy.contactId) },
      bob: { events: await events(bob.contactId), runs: bobRuns },
    }).toEqual({
      both: { awarded: [bob.contactId], alreadyHeld: [cy.contactId] },
      cy: { events: [{ badgeId: mentor.id, awardId: first.awards[0]?.id, source: 'hand' }], runs: [{ badgeId: mentor.id, awardId: first.awards[0]?.id, source: 'hand' }] },
      bob: { events: [{ badgeId: mentor.id, awardId: bobAward?.id, source: 'hand' }], runs: [{ badgeId: mentor.id, awardId: bobAward?.id, source: 'hand' }] },
    });
  }, SLOW);

  it("a badge a workflow's badge step awards raises it once, source workflow, and starts badge.awarded handed the badge, that award and workflow", async () => {
    const anyBadge = await anyListener();
    const tag = `helps out ${TAG}-${key('g')}`;
    const step = { id: key('badge'), kind: 'badge', action: 'award', badgeId: helper.id, next: null };
    const from = { format: 1, triggers: [{ id: key('t'), kind: 'tag.added', options: { tag }, filter: null, start: step.id }], steps: [step], settings: {} };
    const giver = ok<{ id: string }>(await owner().call('workflows.create', { name: `Helper badge ${TAG}-${key('w')}`, type: 'marketing', from }), "making 'Helper badge'");
    ok(await owner().call('workflows.publish', { id: giver.id }), "publishing 'Helper badge'");
    const ada = await Ms.member('Ada Lovelace');
    ok(await owner().call('records.tags.add', { recordId: ada.contactId, tags: [tag] }), `tagging Ada '${tag}'`);
    const started = await runsAfter(anyBadge, ada.contactId);
    const holds = await held(helper.id, ada.contactId);
    const expected = { badgeId: helper.id, awardId: holds[0]?.id, source: 'workflow' };
    expect({ holds: holds.map((a) => a.source), events: await events(ada.contactId), started }).toEqual({ holds: ['workflow'], events: [expected], started: [expected] });
  }, SLOW);

  it("a badge its rule awards (one group joined) raises it once, source rule, and starts badge.awarded handed the badge, that award and rule; leaving the group and joining again awards nothing and starts nothing", async () => {
    const anyBadge = await anyListener();
    const lounge = ok<{ id: string }>(await owner().call('memberships.communities.create', { name: `Lounge ${TAG}-${key('c')}`, joinPolicy: 'open' }), "the group 'Lounge'");
    const regular = await badge(`Lounge regular ${key('b')}`, { rule: { on: 'group-joined', communityId: lounge.id } });
    const bob = await Ms.member('Bob');
    ok(await bob.d.call('memberships.communities.join', { id: lounge.id }), "Bob joining 'Lounge'");
    const started = await runsAfter(anyBadge, bob.contactId);
    const holds = await held(regular.id, bob.contactId);
    ok(await bob.d.call('memberships.communities.leave', { id: lounge.id }), "Bob leaving 'Lounge'");
    ok(await bob.d.call('memberships.communities.join', { id: lounge.id }), "Bob joining 'Lounge' again");
    await calm();
    await pause(1_500);
    const expected = { badgeId: regular.id, awardId: holds[0]?.id, source: 'rule' };
    expect({ holds: holds.map((a) => a.source), started, events: await events(bob.contactId), runs: await runs(anyBadge, bob.contactId), still: (await held(regular.id, bob.contactId)).map((a) => a.id) }).toEqual({
      holds: ['rule'],
      started: [expected],
      events: [expected],
      runs: [expected],
      still: [holds[0]?.id],
    });
  }, SLOW);

  it('an undo that gives a revoked badge back raises none and starts nothing; awarding it again after a second revoke is a new award, raised once more and started again', async () => {
    const anyBadge = await anyListener();
    const cy = await Ms.member('Cy');
    const first = (await award(helper.id, [cy.contactId], "awarding 'Helper' to Cy")).awards[0];
    if (!first) throw new Error("Cy was not awarded 'Helper'");
    await runsAfter(anyBadge, cy.contactId);
    ok(await owner().call('memberships.badges.revoke', { badgeId: helper.id, contactId: cy.contactId }), "revoking Cy's 'Helper'");
    const revoked = await held(helper.id, cy.contactId);
    await h.clock.advance(60_000);
    await Ms.undoLatest(first.id);
    await calm();
    await pause(1_500);
    const back = await held(helper.id, cy.contactId);
    const afterUndo = { events: await events(cy.contactId), runs: await runs(anyBadge, cy.contactId) };
    ok(await owner().call('memberships.badges.revoke', { badgeId: helper.id, contactId: cy.contactId }), "revoking Cy's 'Helper' again");
    const second = (await award(helper.id, [cy.contactId], "awarding 'Helper' to Cy once more")).awards[0];
    const afterAgain = await runsAfter(anyBadge, cy.contactId, 2);
    const one = { badgeId: helper.id, awardId: first.id, source: 'hand' };
    const two = { badgeId: helper.id, awardId: second?.id, source: 'hand' };
    expect({ revoked, back: back.map((a) => a.id), afterUndo, newAward: second !== undefined && second.id !== first.id, events: await events(cy.contactId), afterAgain }).toEqual({
      revoked: [],
      back: [first.id],
      afterUndo: { events: [one], runs: [one] },
      newAward: true,
      events: [one, two],
      afterAgain: [one, two],
    });
  }, SLOW);
});

describe("badge.awarded's badgeId option takes only that badge's awards", () => {
  it("a workflow on 'Helper' is not started by 'Mentor' awarded (the any-badge workflow is), and is started by 'Helper', handed its id", async () => {
    const anyBadge = await anyListener();
    const onlyHelper = await listener('Helper awarded', { badgeId: helper.id });
    const ada = await Ms.member('Ada Lovelace');
    const mentored = (await award(mentor.id, [ada.contactId], "awarding 'Mentor' to Ada")).awards[0];
    const anyAfterMentor = await runsAfter(anyBadge, ada.contactId);
    const helperAfterMentor = await runs(onlyHelper, ada.contactId);
    const triesAfterMentor = await tries(onlyHelper);
    const helped = (await award(helper.id, [ada.contactId], "awarding 'Helper' to Ada")).awards[0];
    const helperAfterHelper = await runsAfter(onlyHelper, ada.contactId);
    const m = { badgeId: mentor.id, awardId: mentored?.id, source: 'hand' };
    const hp = { badgeId: helper.id, awardId: helped?.id, source: 'hand' };
    expect({ anyAfterMentor, helperAfterMentor, triesAfterMentor, helperAfterHelper, tries: await tries(onlyHelper), any: await runs(anyBadge, ada.contactId) }).toEqual({
      anyAfterMentor: [m],
      helperAfterMentor: [],
      triesAfterMentor: ['not matched: options'],
      helperAfterHelper: [hp],
      tries: ['not matched: options', 'matched'],
      any: [m, hp],
    });
  }, SLOW);
});

describe("publish checks badge.awarded's badgeId", () => {
  it("naming Birch's badge, or a badge that never existed, is refused as invalid_input naming badgeId and makes no version; naming Acme's own publishes", async () => {
    const lobby = await badge('Lobby greeter', {}, rest(h, BIRCH_ADMIN, 'Birch'));
    const attempt = async (name: string, badgeId: string) => {
      const step = { id: key('tag'), kind: 'tags', action: 'add', tags: [`badge awarded ${TAG}`], next: null };
      const from = { format: 1, triggers: [{ id: key('t'), kind: 'badge.awarded', options: { badgeId }, filter: null, start: step.id }], steps: [step], settings: {} };
      const made = ok<{ id: string }>(await owner().call('workflows.create', { name: `${name} ${TAG}-${key('w')}`, type: 'marketing', from }), `drafting '${name}'`);
      const out = await owner().call('workflows.publish', { id: made.id });
      const now = ok<{ liveVersion: unknown }>(await owner().call('workflows.get', { id: made.id }), `reading '${name}'`);
      return { published: out.ok, code: out.ok ? null : out.error.code, namesBadgeId: out.ok ? null : JSON.stringify(out.error).includes('badgeId'), version: now.liveVersion !== null, said: out.ok ? '' : JSON.stringify(out.error).slice(0, 400) };
    };
    const own = await attempt('Helper awarded (ours)', helper.id);
    const theirs = await attempt("Birch's badge awarded", lobby.id);
    const none = await attempt('No such badge awarded', randomUUID());
    expect({ own: { ...own, said: '' }, theirs: { ...theirs, said: '' }, none: { ...none, said: '' } }, `${theirs.said} | ${none.said} | ${own.said}`).toEqual({
      own: { published: true, code: null, namesBadgeId: null, version: true, said: '' },
      theirs: { published: false, code: 'invalid_input', namesBadgeId: true, version: false, said: '' },
      none: { published: false, code: 'invalid_input', namesBadgeId: true, version: false, said: '' },
    });
  }, SLOW);
});

type Win = { document: { documentElement: { classList: { contains(name: string): boolean } } } };

describe('the trigger picker', () => {
  for (const theme of ['light', 'dark'] as const) {
    it(`"Badge awarded" is an entry of the Add trigger panel's Courses and memberships group: choosing it saves badge.awarded, its Badge option lists Acme's badges by name and never Birch's, a badge picked is saved as its badgeId and the draft publishes (${theme})`, async () => {
      const birchBadge = await badge(`Birch only ${key('b')}`, {}, rest(h, BIRCH_ADMIN, 'Birch'));
      const step = { id: key('tag'), kind: 'tags', action: 'add', tags: [`badge awarded ${TAG}`], next: null };
      const made = ok<{ id: string }>(await owner().call('workflows.create', { name: `Badge welcome ${theme} ${TAG}-${key('w')}`, type: 'marketing', from: { format: 1, triggers: [], steps: [step], settings: {} } }), 'drafting a workflow');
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
        await page.getByTestId('trigger-picker-search').fill('Badge awarded');
        const entry = page.getByTestId('trigger-choice-badge-awarded');
        await entry.waitFor({ state: 'visible', timeout: 10_000 });
        listed = (await entry.innerText()).trim();
        group = await entry.locator('xpath=ancestor::*[@role="listbox"][1]').getAttribute('aria-label');
        await entry.click();
        for (let i = 0; i < 60 && (await draftOf()).length === 0; i++) await pause(250);
        chosen = await draftOf();
        const option = page.getByRole('combobox', { name: 'Badge', exact: true });
        await option.click({ timeout: WAIT });
        await page.getByRole('option').first().waitFor({ state: 'visible', timeout: WAIT });
        await page.waitForLoadState('networkidle');
        offered = (await page.getByRole('option').allInnerTexts()).map((t) => t.trim());
        await page.getByRole('option', { name: helper.name, exact: true }).click({ timeout: WAIT });
        for (let i = 0; i < 60 && (await draftOf())[0]?.options['badgeId'] !== helper.id; i++) await pause(250);
      } finally {
        await page?.context().close().catch(() => undefined);
      }
      const saved = await draftOf();
      const published = await owner().call('workflows.publish', { id: made.id });
      expect({
        dark,
        listed,
        group,
        chosen: (chosen ?? []).map((t) => t.kind),
        offers: { helper: (offered ?? []).includes(helper.name), mentor: (offered ?? []).includes(mentor.name), birch: (offered ?? []).includes(birchBadge.name) },
        saved: saved.map((t) => ({ kind: t.kind, badgeId: t.options['badgeId'] })),
        published: published.ok,
      }, `offered ${JSON.stringify(offered)}; publish ${JSON.stringify(published).slice(0, 300)}`).toEqual({
        dark: theme === 'dark',
        listed: 'Badge awarded',
        group: 'Courses and memberships',
        chosen: ['badge.awarded'],
        offers: { helper: true, mentor: true, birch: false },
        saved: [{ kind: 'badge.awarded', badgeId: helper.id }],
        published: true,
      });
    }, SLOW);
  }
});
