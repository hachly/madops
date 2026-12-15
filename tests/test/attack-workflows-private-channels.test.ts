// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import type { Outcome } from '../src/drivers.ts';
import { boot, type Harness } from '../src/index.ts';
import { OWNER, ok, rest } from './attack-records.ts';
import { key } from './attack-workflows.ts';

const SLOW = 6 * 60_000;
const WAIT = 20_000;
const TAG = newId().slice(-5).toLowerCase();
const GRANTED = 'memberships.channel.access-granted';
const REVOKED = 'memberships.channel.access-revoked';
const BIRCH_ADMIN = 'Birch Admin';

let h: Harness;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});
let tests = 0;
beforeEach(() => {
  if (h) h.currentStep = `attack-workflows-private-channels.${++tests}`;
});

const owner = () => rest(h, OWNER);
const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

async function calm(): Promise<void> {
  for (let i = 0; i < 2; i++) {
    await h.engine?.settle();
    await h.dispatch?.settle();
    await h.engine?.settle();
    await pause(1_500);
  }
}

interface Channel {
  id: string;
  communityId: string;
  name: string;
  kind: string;
  memberIds: string[];
}

function entryOf(outcome: Outcome, what: string): string {
  if (!outcome.ok) throw new Error(`${what}: ${JSON.stringify(outcome.error)}`);
  const id = (outcome.operation as { entryId?: string } | null)?.entryId;
  if (!id) throw new Error(`${what}: the write names no Activity log entry`);
  return id;
}

const names = new Map<string, string>();
let met = 0;

async function contact(firstName: string): Promise<string> {
  const email = `${firstName}.${TAG}${++met}@baysidedental.example`.toLowerCase();
  const id = ok<{ id: string }>(await owner().call('contacts.create', { firstName, lastName: 'Rivera', email }), `adding ${firstName}`).id;
  names.set(id, firstName);
  return id;
}

async function member(firstName: string): Promise<string> {
  const id = await contact(firstName);
  ok(await owner().call('memberships.members.invite', { contactIds: [id] }), `inviting ${firstName} to the portal`);
  return id;
}

async function channel(communityId: string, name: string, kind: 'open' | 'private' | 'announcement', memberIds?: string[]): Promise<Channel> {
  return ok<Channel>(await owner().call('memberships.channels.create', { communityId, name: `${name} ${TAG}-${key('c')}`, kind, ...(memberIds ? { memberIds } : {}) }), `making the ${kind} channel '${name}'`);
}

async function change(id: string, patch: Record<string, unknown>, what: string): Promise<Channel> {
  return ok<Channel>(await owner().call('memberships.channels.update', { id, ...patch }), what);
}

async function channelNow(communityId: string, id: string): Promise<Channel | undefined> {
  const group = ok<{ channels: Channel[] }>(await owner().call('memberships.communities.get', { id: communityId }), 'reading the group');
  return group.channels.find((c) => c.id === id);
}

const named = (ids: readonly string[]) => ids.map((id) => names.get(id) ?? id).sort();

async function eventsOf(channelId: string): Promise<{ type: string; data: Record<string, unknown> }[]> {
  const { rows } = await h.pools.admin.query<{ type: string; data: Record<string, unknown> }>(
    "SELECT event_type AS type, data FROM outbox_events WHERE event_type = ANY ($1::text[]) AND data->>'channelId' = $2 ORDER BY seq",
    [[GRANTED, REVOKED], channelId],
  );
  return rows;
}

function watch(channelId: string): () => Promise<string[]> {
  let seen = 0;
  return async () => {
    const all = await eventsOf(channelId);
    const fresh = all.slice(seen).map((e) => `${e.type === GRANTED ? 'granted' : e.type === REVOKED ? 'revoked' : e.type} ${names.get(String(e.data['contactId'])) ?? String(e.data['contactId'])}`);
    seen = all.length;
    return fresh.sort();
  };
}

async function runs(workflowId: string, contactId: string): Promise<{ channelId: unknown; groupId: unknown }[]> {
  const list = ok<{ enrollments: { id: string; test: boolean }[] }>(await owner().call('workflows.enrollments.list', { workflowId, recordId: contactId, limit: 200 }), 'listing her runs');
  const out: { channelId: unknown; groupId: unknown }[] = [];
  for (const e of list.enrollments.filter((x) => !x.test).reverse()) {
    const read = ok<{ log: { stepId: string | null; outcome: string; input: unknown }[] }>(await owner().call('workflows.enrollments.get', { id: e.id }), 'reading her run');
    const input = (read.log.find((l) => l.stepId === null && l.outcome === 'started')?.input ?? null) as Record<string, unknown> | null;
    out.push({ channelId: input?.['channelId'] ?? `none in ${JSON.stringify(input).slice(0, 200)}`, groupId: input?.['groupId'] ?? null });
  }
  return out;
}

async function tries(workflowId: string): Promise<string[]> {
  const { rows } = await h.pools.admin.query<{ matched: string | null; reason: string | null }>(
    "SELECT data->>'matched' AS matched, data->>'reason' AS reason FROM outbox_events WHERE event_type = 'workflows.trigger.tried' AND data->>'workflowId' = $1 ORDER BY seq",
    [workflowId],
  );
  return rows.map((r) => (r.matched === 'true' ? 'matched' : `not matched: ${r.reason ?? ''}`));
}

async function triedAfter(workflowId: string, n: number, ms = 30_000): Promise<string[]> {
  const until = Date.now() + ms;
  while ((await tries(workflowId)).length < n && Date.now() < until) {
    await h.engine?.settle();
    await pause(250);
  }
  await calm();
  return tries(workflowId);
}

async function runsAfter(workflowId: string, contactId: string, n = 1, ms = 30_000): Promise<{ channelId: unknown; groupId: unknown }[]> {
  const until = Date.now() + ms;
  while ((await runs(workflowId, contactId)).length < n && Date.now() < until) {
    await h.engine?.settle();
    await pause(250);
  }
  await calm();
  return runs(workflowId, contactId);
}

type Kind = 'channel.access-granted' | 'channel.access-revoked';

async function listener(kind: Kind, name: string, options: Record<string, unknown> = {}): Promise<string> {
  const step = { id: key('tag'), kind: 'tags', action: 'add', tags: [`private channel ${TAG}`], next: null };
  const from = { format: 1, triggers: [{ id: key('t'), kind, options, filter: null, start: step.id }], steps: [step], settings: { reentry: true } };
  const made = ok<{ id: string }>(await owner().call('workflows.create', { name: `${name} ${TAG}-${key('w')}`, type: 'marketing', from }), `making '${name}'`);
  ok(await owner().call('workflows.publish', { id: made.id }), `publishing '${name}'`);
  return made.id;
}

let studio = { id: '', name: '' };
let lounge = { id: '', name: '' };
let coaches: Channel = { id: '', communityId: '', name: '', kind: '', memberIds: [] };
let inner: Channel = { ...coaches };
let general = '';
beforeAll(async () => {
  ok(await owner().call('memberships.portal.update', { enabled: true, parts: { courses: true, communities: true } }), "opening Acme's portal");
  ok(await owner().call('memberships.portal.publish', {}), "publishing Acme's portal");
  const group = async (name: string) => ok<{ id: string; name: string; channels: Channel[] }>(await owner().call('memberships.communities.create', { name: `${name} ${TAG}` }), `the group '${name}'`);
  const s = await group('Studio');
  const l = await group('Lounge');
  studio = { id: s.id, name: s.name };
  lounge = { id: l.id, name: l.name };
  general = s.channels.find((c) => c.kind === 'open')?.id ?? '';
  coaches = await channel(studio.id, 'Coaches', 'private');
  inner = await channel(lounge.id, 'Inner circle', 'private');
}, 10 * 60_000);

type Win = { document: { documentElement: { classList: { contains(name: string): boolean } } } };

describe('the trigger picker', () => {
  for (const [theme, entryId, kind] of [
    ['light', 'channel-access-granted', 'channel.access-granted'],
    ['dark', 'channel-access-revoked', 'channel.access-revoked'],
  ] as const) {
    it(`"Private channel access granted" and "Private channel access removed" are entries of the Add trigger panel's Communities group; choosing one saves ${kind}, its Private channel option lists Acme's private channels after their group's name (never an open channel or Birch's), only the chosen group's once a Community group is picked, and the channel picked is saved as its channelId and publishes (${theme})`, async () => {
      const birchGroup = ok<{ id: string; name: string }>(await rest(h, BIRCH_ADMIN, 'Birch').call('memberships.communities.create', { name: `Birch only ${TAG}-${key('c')}` }), "Birch's group");
      const birchPrivate = ok<Channel>(await rest(h, BIRCH_ADMIN, 'Birch').call('memberships.channels.create', { communityId: birchGroup.id, name: `Birch secret ${TAG}`, kind: 'private' }), "Birch's private channel");
      const step = { id: key('tag'), kind: 'tags', action: 'add', tags: [`private channel ${TAG}`], next: null };
      const made = ok<{ id: string }>(await owner().call('workflows.create', { name: `Channel follow-up ${theme} ${TAG}-${key('w')}`, type: 'marketing', from: { format: 1, triggers: [], steps: [step], settings: {} } }), 'drafting a workflow');
      type Draft = { draft: { triggers: { kind: string; options: Record<string, unknown> }[] } };
      const draftOf = async () => ok<Draft>(await owner().call('workflows.get', { id: made.id }), 'reading the draft').draft.triggers;
      const browser = await h.browser();
      let page: BrowserPage | undefined;
      const listed: Record<string, { text: string; group: string | null }> = {};
      let dark: boolean | undefined;
      let chosen: { kind: string; options: Record<string, unknown> }[] | undefined;
      let offeredAll: string[] | undefined;
      let offeredLounge: string[] | undefined;
      try {
        page = await browser.page({ as: 'Sam', subAccount: 'Acme' });
        await page.setViewportSize({ width: 1440, height: 960 });
        await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: '${theme}' }))` });
        await page.goto(browser.path('Acme', `automation/workflows/${made.id}`));
        await page.getByTestId('workflow-editor').waitFor({ state: 'visible', timeout: WAIT });
        dark = await page.evaluate(() => (globalThis as unknown as Win).document.documentElement.classList.contains('dark'));
        await page.getByTestId('add-trigger').click({ timeout: WAIT });
        await page.getByTestId('trigger-picker-search').fill('Private channel');
        for (const id of ['channel-access-granted', 'channel-access-revoked']) {
          const entry = page.getByTestId(`trigger-choice-${id}`);
          await entry.waitFor({ state: 'visible', timeout: 10_000 });
          listed[id] = { text: (await entry.innerText()).trim(), group: await entry.locator('xpath=ancestor::*[@role="listbox"][1]').getAttribute('aria-label') };
        }
        await page.getByTestId(`trigger-choice-${entryId}`).click();
        for (let i = 0; i < 60 && (await draftOf()).length === 0; i++) await pause(250);
        chosen = await draftOf();
        const offers = async (label: string): Promise<string[]> => {
          const box = page?.getByRole('combobox', { name: label, exact: true });
          if (!box || !page) return [];
          await box.click({ timeout: WAIT });
          await page.getByRole('option').first().waitFor({ state: 'visible', timeout: WAIT });
          await page.waitForLoadState('networkidle');
          return (await page.getByRole('option').allInnerTexts()).map((t) => t.trim());
        };
        offeredAll = await offers('Private channel');
        await page.keyboard.press('Escape');
        await page.getByRole('option').first().waitFor({ state: 'hidden', timeout: WAIT });
        await offers('Community group');
        await page.getByRole('option', { name: lounge.name, exact: true }).click({ timeout: WAIT });
        for (let i = 0; i < 60 && (await draftOf())[0]?.options['groupId'] !== lounge.id; i++) await pause(250);
        offeredLounge = await offers('Private channel');
        await page.getByRole('option', { name: `${lounge.name}: ${inner.name}`, exact: true }).click({ timeout: WAIT });
        for (let i = 0; i < 60 && (await draftOf())[0]?.options['channelId'] !== inner.id; i++) await pause(250);
      } finally {
        await page?.context().close().catch(() => undefined);
      }
      const saved = await draftOf();
      const published = await owner().call('workflows.publish', { id: made.id });
      const studioGeneral = `${studio.name}: General`;
      const shows = (list: string[] | undefined) => ({
        coaches: (list ?? []).includes(`${studio.name}: ${coaches.name}`),
        inner: (list ?? []).includes(`${lounge.name}: ${inner.name}`),
        general: (list ?? []).some((t) => t === studioGeneral || t.endsWith(': General')),
        birch: (list ?? []).some((t) => t.includes(birchPrivate.name)),
      });
      expect(
        {
          dark,
          listed,
          chosen: (chosen ?? []).map((t) => t.kind),
          offeredAll: shows(offeredAll),
          offeredLounge: shows(offeredLounge),
          saved: saved.map((t) => ({ kind: t.kind, groupId: t.options['groupId'], channelId: t.options['channelId'] })),
          published: published.ok,
        },
        `all ${JSON.stringify(offeredAll)}; lounge ${JSON.stringify(offeredLounge)}; publish ${JSON.stringify(published).slice(0, 300)}`,
      ).toEqual({
        dark: theme === 'dark',
        listed: {
          'channel-access-granted': { text: 'Private channel access granted', group: 'Communities' },
          'channel-access-revoked': { text: 'Private channel access removed', group: 'Communities' },
        },
        chosen: [kind],
        offeredAll: { coaches: true, inner: true, general: false, birch: false },
        offeredLounge: { coaches: false, inner: true, general: false, birch: false },
        saved: [{ kind, groupId: lounge.id, channelId: inner.id }],
        published: true,
      });
    }, SLOW);
  }
});

describe('memberships.channel.access-granted and .access-revoked, one per Contact', () => {
  it('a channel made private naming Ada and Bob (Ada twice) raises access-granted twice, once for each, naming the channel and its group, and nothing revoked; an open and an announcements channel made naming them raise nothing', async () => {
    const ada = await member('Ada');
    const bob = await member('Bob');
    const made = await channel(studio.id, 'Morning crew', 'private', [ada, ada, bob]);
    const open = await channel(studio.id, 'Open floor', 'open', [ada, bob]);
    const news = await channel(studio.id, 'Notices', 'announcement', [ada, bob]);
    const data = (await eventsOf(made.id))
      .map((e) => ({ type: e.type, who: names.get(String(e.data['contactId'])), contactId: e.data['contactId'], channelId: e.data['channelId'], groupId: e.data['groupId'] }))
      .sort((a, b) => String(a.who).localeCompare(String(b.who)));
    expect({ memberIds: named(made.memberIds), data, open: { kind: open.kind, told: await watch(open.id)() }, news: { kind: news.kind, told: await watch(news.id)() } }).toEqual({
      memberIds: ['Ada', 'Bob'],
      data: [
        { type: GRANTED, who: 'Ada', contactId: ada, channelId: made.id, groupId: studio.id },
        { type: GRANTED, who: 'Bob', contactId: bob, channelId: made.id, groupId: studio.id },
      ],
      open: { kind: 'open', told: [] },
      news: { kind: 'announcement', told: [] },
    });
  }, SLOW);

  it('in a private channel a Member added is granted and one removed is revoked, each alone; an undo of either raises nothing (the list back as it was), adding her again after the undo grants her once more, and a kept update (adding one already in) and a rename raise nothing', async () => {
    const ada = await member('Ada');
    const bob = await member('Bob');
    const cy = await member('Cy');
    const made = await channel(lounge.id, 'Evening crew', 'private', [ada, bob]);
    const told = watch(made.id);
    const out: Record<string, unknown> = { made: await told() };
    const add = await owner().call('memberships.channels.update', { id: made.id, addMemberIds: [cy] });
    out['added'] = await told();
    ok(await owner().call('activity-log.undo', { entryId: entryOf(add, 'adding Cy') }), 'undoing the add of Cy');
    out['addUndone'] = { memberIds: named((await channelNow(lounge.id, made.id))?.memberIds ?? []), told: await told() };
    await change(made.id, { addMemberIds: [cy] }, 'adding Cy again');
    out['addedAgain'] = await told();
    const kept = await owner().call('memberships.channels.update', { id: made.id, addMemberIds: [ada] });
    out['kept'] = { ok: kept.ok, entry: kept.ok ? ((kept.operation as { entryId?: string } | null)?.entryId ?? null) : 'refused', told: await told() };
    const renamed = await change(made.id, { name: `Late crew ${TAG}-${key('c')}` }, 'renaming the channel');
    out['renamed'] = { memberIds: named(renamed.memberIds), told: await told() };
    const remove = await owner().call('memberships.channels.update', { id: made.id, removeMemberIds: [bob] });
    out['removed'] = await told();
    ok(await owner().call('activity-log.undo', { entryId: entryOf(remove, 'removing Bob') }), 'undoing the removal of Bob');
    out['removeUndone'] = { memberIds: named((await channelNow(lounge.id, made.id))?.memberIds ?? []), told: await told() };
    expect(out).toEqual({
      made: ['granted Ada', 'granted Bob'],
      added: ['granted Cy'],
      addUndone: { memberIds: ['Ada', 'Bob'], told: [] },
      addedAgain: ['granted Cy'],
      kept: { ok: true, entry: null, told: [] },
      renamed: { memberIds: ['Ada', 'Bob', 'Cy'], told: [] },
      removed: ['revoked Bob'],
      removeUndone: { memberIds: ['Ada', 'Bob', 'Cy'], told: [] },
    });
  }, SLOW);

  it('a private channel set open raises nothing (no one revoked), a Member added while it is open raises nothing, and set private again grants everyone it names, her among them; set to announcements and private again the same', async () => {
    const ada = await member('Ada');
    const bob = await member('Bob');
    const cy = await member('Cy');
    const made = await channel(studio.id, 'Weekend crew', 'private', [ada, bob]);
    const told = watch(made.id);
    const out: Record<string, unknown> = { made: await told() };
    const opened = await change(made.id, { kind: 'open' }, 'setting it open');
    out['opened'] = { kind: opened.kind, memberIds: named(opened.memberIds), told: await told() };
    const addedOpen = await change(made.id, { addMemberIds: [cy] }, 'adding Cy while it is open');
    out['addedWhileOpen'] = { kind: addedOpen.kind, memberIds: named(addedOpen.memberIds), told: await told() };
    const closed = await change(made.id, { kind: 'private' }, 'setting it private again');
    out['privateAgain'] = { kind: closed.kind, told: await told() };
    const news = await change(made.id, { kind: 'announcement' }, 'setting it to announcements');
    out['announcements'] = { kind: news.kind, told: await told() };
    await change(made.id, { kind: 'private' }, 'setting it private once more');
    out['privateOnceMore'] = await told();
    expect(out).toEqual({
      made: ['granted Ada', 'granted Bob'],
      opened: { kind: 'open', memberIds: ['Ada', 'Bob'], told: [] },
      addedWhileOpen: { kind: 'open', memberIds: ['Ada', 'Bob', 'Cy'], told: [] },
      privateAgain: { kind: 'private', told: ['granted Ada', 'granted Bob', 'granted Cy'] },
      announcements: { kind: 'announcement', told: [] },
      privateOnceMore: ['granted Ada', 'granted Bob', 'granted Cy'],
    });
  }, SLOW);

  it('deleting a private channel raises nothing, nor does undoing the delete; a Member removed from it once it is back is revoked', async () => {
    const ada = await member('Ada');
    const bob = await member('Bob');
    const made = await channel(lounge.id, 'Mentors', 'private', [ada, bob]);
    const told = watch(made.id);
    const out: Record<string, unknown> = { made: await told() };
    const deleted = await owner().call('memberships.channels.delete', { id: made.id });
    out['deleted'] = { gone: (await channelNow(lounge.id, made.id)) === undefined, told: await told() };
    ok(await owner().call('activity-log.undo', { entryId: entryOf(deleted, 'deleting the channel') }), 'undoing the delete');
    const back = await channelNow(lounge.id, made.id);
    out['restored'] = { kind: back?.kind, memberIds: named(back?.memberIds ?? []), told: await told() };
    await change(made.id, { removeMemberIds: [ada] }, 'removing Ada');
    out['removed'] = await told();
    expect(out).toEqual({
      made: ['granted Ada', 'granted Bob'],
      deleted: { gone: true, told: [] },
      restored: { kind: 'private', memberIds: ['Ada', 'Bob'], told: [] },
      removed: ['revoked Ada'],
    });
  }, SLOW);

  it("a merge of a Contact a private channel names puts the kept Contact in her place and raises nothing for either; the kept Contact removed afterwards is revoked", async () => {
    const ada = await member('Ada');
    const xavi = await contact('Xavi');
    const yara = await contact('Yara');
    const made = await channel(studio.id, 'Referrals', 'private', [ada, xavi]);
    const told = watch(made.id);
    const out: Record<string, unknown> = { made: await told() };
    ok(await owner().call('contacts.merge.apply', { keepId: yara, mergeId: xavi }), 'merging Xavi into Yara');
    out['merged'] = { memberIds: named((await channelNow(studio.id, made.id))?.memberIds ?? []), told: await told() };
    await change(made.id, { removeMemberIds: [yara] }, 'removing Yara');
    out['removed'] = await told();
    expect(out).toEqual({
      made: ['granted Ada', 'granted Xavi'],
      merged: { memberIds: ['Ada', 'Yara'], told: [] },
      removed: ['revoked Yara'],
    });
  }, SLOW);
});

describe('channel.access-granted and channel.access-revoked start on the Contact, handed channelId', () => {
  it('a workflow on any private channel access granted starts on each Contact a channel is made private with, handed channelId and groupId; one on access removed starts on the Contact removed alone, and neither starts on the other kind', async () => {
    await calm();
    const anyGranted = await listener('channel.access-granted', 'Any private channel granted');
    const anyRevoked = await listener('channel.access-revoked', 'Any private channel removed');
    const ada = await member('Ada');
    const bob = await member('Bob');
    const made = await channel(lounge.id, 'Partners', 'private', [ada, bob]);
    await change(made.id, { removeMemberIds: [bob] }, 'removing Bob');
    const handed = { channelId: made.id, groupId: lounge.id };
    const grantedAda = await runsAfter(anyGranted, ada);
    const grantedBob = await runsAfter(anyGranted, bob);
    const revokedBob = await runsAfter(anyRevoked, bob);
    expect({ grantedAda, grantedBob, revokedBob, revokedAda: await runs(anyRevoked, ada), revokedTries: await tries(anyRevoked) }).toEqual({
      grantedAda: [handed],
      grantedBob: [handed],
      revokedBob: [handed],
      revokedAda: [],
      revokedTries: ['matched'],
    });
  }, SLOW);

  it("the channelId option takes only its channel's events, for access granted and removed alike (the other channel's tries say options), and the groupId option only its group's", async () => {
    await calm();
    const inLounge = await channel(lounge.id, 'Lounge regulars', 'private');
    const inStudio = await channel(studio.id, 'Studio regulars', 'private');
    const loungeGranted = await listener('channel.access-granted', 'Lounge regulars granted', { channelId: inLounge.id });
    const loungeRevoked = await listener('channel.access-revoked', 'Lounge regulars removed', { channelId: inLounge.id });
    const studioGranted = await listener('channel.access-granted', 'Studio group granted', { groupId: studio.id });
    const cy = await member('Cy');
    const out: Record<string, unknown> = {};
    await change(inStudio.id, { addMemberIds: [cy] }, 'adding Cy to the Studio channel');
    out['studioAfterStudio'] = await runsAfter(studioGranted, cy);
    out['triesAfterStudio'] = await triedAfter(loungeGranted, 1);
    out['loungeAfterStudio'] = await runs(loungeGranted, cy);
    await change(inLounge.id, { addMemberIds: [cy] }, 'adding Cy to the Lounge channel');
    out['loungeAfterLounge'] = await runsAfter(loungeGranted, cy);
    out['studioTries'] = await triedAfter(studioGranted, 2);
    await change(inStudio.id, { removeMemberIds: [cy] }, 'removing Cy from the Studio channel');
    out['revokedTriesAfterStudio'] = await triedAfter(loungeRevoked, 1);
    out['revokedAfterStudio'] = await runs(loungeRevoked, cy);
    await change(inLounge.id, { removeMemberIds: [cy] }, 'removing Cy from the Lounge channel');
    out['revokedAfterLounge'] = await runsAfter(loungeRevoked, cy);
    expect({ ...out, grantedTries: await tries(loungeGranted), revokedTries: await tries(loungeRevoked), studio: await runs(studioGranted, cy) }).toEqual({
      studioAfterStudio: [{ channelId: inStudio.id, groupId: studio.id }],
      triesAfterStudio: ['not matched: options'],
      loungeAfterStudio: [],
      loungeAfterLounge: [{ channelId: inLounge.id, groupId: lounge.id }],
      studioTries: ['matched', 'not matched: options'],
      revokedTriesAfterStudio: ['not matched: options'],
      revokedAfterStudio: [],
      revokedAfterLounge: [{ channelId: inLounge.id, groupId: lounge.id }],
      grantedTries: ['not matched: options', 'matched'],
      revokedTries: ['not matched: options', 'matched'],
      studio: [{ channelId: inStudio.id, groupId: studio.id }],
    });
  }, SLOW);
});

describe('publish checks the channelId option', () => {
  it("for access granted and removed alike: Acme's own private channel publishes; an open channel of Acme's own group and Birch's private channel are refused as invalid_input naming channelId and make no version", async () => {
    const birchGroup = ok<{ id: string }>(await rest(h, BIRCH_ADMIN, 'Birch').call('memberships.communities.create', { name: `Birch circle ${TAG}-${key('c')}` }), "Birch's group");
    const birch = ok<Channel>(await rest(h, BIRCH_ADMIN, 'Birch').call('memberships.channels.create', { communityId: birchGroup.id, name: `Birch inner ${TAG}`, kind: 'private' }), "Birch's private channel");
    const attempt = async (kind: Kind, name: string, channelId: string) => {
      const step = { id: key('tag'), kind: 'tags', action: 'add', tags: [`private channel ${TAG}`], next: null };
      const from = { format: 1, triggers: [{ id: key('t'), kind, options: { channelId }, filter: null, start: step.id }], steps: [step], settings: {} };
      const made = ok<{ id: string }>(await owner().call('workflows.create', { name: `${name} ${TAG}-${key('w')}`, type: 'marketing', from }), `drafting '${name}'`);
      const out = await owner().call('workflows.publish', { id: made.id });
      const now = ok<{ liveVersion: unknown }>(await owner().call('workflows.get', { id: made.id }), `reading '${name}'`);
      return { published: out.ok, code: out.ok ? null : out.error.code, namesChannelId: out.ok ? null : JSON.stringify(out.error).includes('channelId'), version: now.liveVersion !== null, said: out.ok ? '' : JSON.stringify(out.error).slice(0, 300) };
    };
    const results: Record<string, Awaited<ReturnType<typeof attempt>>> = {};
    for (const kind of ['channel.access-granted', 'channel.access-revoked'] as const) {
      results[`${kind} own private`] = await attempt(kind, `Coaches ${kind}`, coaches.id);
      results[`${kind} own open`] = await attempt(kind, `General ${kind}`, general);
      results[`${kind} Birch private`] = await attempt(kind, `Birch ${kind}`, birch.id);
    }
    const said = Object.entries(results).map(([k, r]) => `${k}: ${r.said}`).join(' | ');
    const plain = Object.fromEntries(Object.entries(results).map(([k, r]) => [k, { ...r, said: '' }]));
    const ownOk = { published: true, code: null, namesChannelId: null, version: true, said: '' };
    const refused = { published: false, code: 'invalid_input', namesChannelId: true, version: false, said: '' };
    expect(plain, said).toEqual({
      'channel.access-granted own private': ownOk,
      'channel.access-granted own open': refused,
      'channel.access-granted Birch private': refused,
      'channel.access-revoked own private': ownOk,
      'channel.access-revoked own open': refused,
      'channel.access-revoked Birch private': refused,
    });
  }, SLOW);
});
