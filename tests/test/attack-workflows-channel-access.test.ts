// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import pg from 'pg';
import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import type { Outcome } from '../src/drivers.ts';
import { boot, type Harness } from '../src/index.ts';
import { deadlocksAtStart, settledDeadlocks } from './attack-deadlocks.ts';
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
  if (h) h.currentStep = `attack-workflows-channel-access.${++tests}`;
});

const owner = () => rest(h, OWNER);
const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

async function calm(): Promise<void> {
  for (let i = 0; i < 2; i++) {
    await h.engine?.settle();
    await h.dispatch?.settle();
    await h.engine?.settle();
    await pause(1_000);
  }
}

interface Channel {
  id: string;
  communityId: string;
  name: string;
  kind: string;
  memberIds: string[];
}

interface LogLine {
  stepId: string | null;
  outcome: string;
  reason: string | null;
  input: unknown;
  output: unknown;
}

interface Run {
  id: string;
  status: string;
  waitingOn: unknown;
  log: LogLine[];
}

const names = new Map<string, string>();
let met = 0;

async function contact(firstName: string): Promise<string> {
  const email = `${firstName}.${TAG}${++met}@baysidedental.example`.toLowerCase();
  const id = ok<{ id: string }>(await owner().call('contacts.create', { firstName, lastName: 'Okafor', email }), `adding ${firstName}`).id;
  names.set(id, firstName);
  return id;
}

async function portalMember(firstName: string): Promise<string> {
  const id = await contact(firstName);
  ok(await owner().call('memberships.members.invite', { contactIds: [id] }), `inviting ${firstName} to the portal`);
  return id;
}

async function groupMember(firstName: string): Promise<string> {
  const id = await contact(firstName);
  ok(await owner().call('memberships.members.invite', { contactIds: [id], offerIds: [studioPass] }), `inviting ${firstName} with the Studio pass`);
  return id;
}

async function channel(communityId: string, name: string, kind: 'open' | 'private' | 'announcement' = 'private', memberIds?: string[]): Promise<Channel> {
  return ok<Channel>(await owner().call('memberships.channels.create', { communityId, name: `${name} ${TAG}-${key('c')}`, kind, ...(memberIds ? { memberIds } : {}) }), `making the ${kind} channel '${name}'`);
}

async function channelNow(communityId: string, id: string): Promise<Channel | undefined> {
  const group = ok<{ channels: Channel[] }>(await owner().call('memberships.communities.get', { id: communityId }), 'reading the group');
  return group.channels.find((c) => c.id === id);
}

async function listed(communityId: string, id: string): Promise<string[]> {
  return ((await channelNow(communityId, id))?.memberIds ?? ['the channel is gone']).map((m) => names.get(m) ?? m).sort();
}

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

interface Entry {
  id: string;
  action: string;
  principal: { kind: string; id: string };
  undoOf: string | null;
  lines: { recordKind: string; recordId: string }[];
}

async function entriesOf(channelId: string): Promise<Entry[]> {
  return ok<{ entries: Entry[] }>(await owner().call('activity-log.list', { recordId: channelId, limit: 200 }), "listing the channel's Activity log").entries;
}

async function stepEntries(channelId: string): Promise<{ id: string; action: string; by: string; lines: string[] }[]> {
  return (await entriesOf(channelId))
    .filter((e) => e.principal.kind === 'workflow' && e.undoOf === null)
    .map((e) => ({ id: e.id, action: e.action, by: e.principal.kind, lines: e.lines.map((l) => l.recordKind) }));
}

function entryOf(outcome: Outcome, what: string): string {
  if (!outcome.ok) throw new Error(`${what}: ${JSON.stringify(outcome.error)}`);
  const id = (outcome.operation as { entryId?: string } | null)?.entryId;
  if (!id) throw new Error(`${what}: the write names no Activity log entry`);
  return id;
}

const where = (c: Channel, g: { name: string }) => `"${c.name}" in the group "${g.name}"`;
const canSee = (c: Channel, g: { name: string }) => `The Contact can now see the private channel ${where(c, g)}.`;
const wasIn = (c: Channel, g: { name: string }) => `The Contact was in the private channel ${where(c, g)} already; nothing changed.`;
const noLonger = (c: Channel, g: { name: string }) => `The Contact no longer sees the private channel ${where(c, g)}.`;
const wasNotIn = (c: Channel, g: { name: string }) => `The Contact was not in the private channel ${where(c, g)}; nothing changed.`;
const notInGroup = (c: Channel, g: { name: string }) => `The Contact is not a Member of the group "${g.name}", so they cannot be given its private channel "${c.name}". Add them to the group first.`;
const nothingToTake = (c: Channel, g: { name: string }) => `The Contact is not a Member of the group "${g.name}", and its private channel "${c.name}" does not name them; there is no access to take away.`;
const notHere = (stepId: string) => `A private channel named at definition.steps.${stepId}.channelId is not in this Sub-account, or was deleted; choose another.`;

interface Flow {
  id: string;
  stepId: string;
  tagId: string;
}

async function accessFlow(action: 'grant' | 'revoke', channelId: string, name: string, draft = false): Promise<Flow> {
  const stepId = key('chan');
  const tagId = key('tag');
  const steps = [
    { id: stepId, kind: 'channel-access', action, channelId, next: tagId },
    { id: tagId, kind: 'tags', action: 'add', tags: [`channel access ${TAG}`], next: null },
  ];
  const made = ok<{ id: string }>(await owner().call('workflows.create', { name: `${name} ${TAG}-${key('w')}`, type: 'marketing', from: { format: 1, triggers: [], steps, settings: { reentry: true } } }), `making '${name}'`);
  if (!draft) ok(await owner().call('workflows.publish', { id: made.id }), `publishing '${name}'`);
  return { id: made.id, stepId, tagId };
}

const readRun = async (id: string): Promise<Run> => ok<Run>(await owner().call('workflows.enrollments.get', { id }), 'reading the run');

async function over(id: string): Promise<Run> {
  for (let i = 0; i < 60; i++) {
    await h.engine?.settle();
    const run = await readRun(id);
    if (run.status !== 'active') return run;
    await pause(250);
  }
  return readRun(id);
}

async function through(flow: Flow, contactId: string): Promise<Run> {
  const out = ok<{ enrollments: { id: string }[]; skipped: { reason: string }[] }>(await owner().call('workflows.enrol', { workflowId: flow.id, recordIds: [contactId] }), `enrolling ${names.get(contactId) ?? contactId}`);
  const run = out.enrollments[0];
  if (!run) throw new Error(`${names.get(contactId) ?? contactId} was not enrolled: ${JSON.stringify(out.skipped)}`);
  return over(run.id);
}

const said = (run: Run, stepId: string) => run.log.filter((l) => l.stepId === stepId).map((l) => [l.outcome, l.reason]);

const ran = (run: Run, flow: Flow) => ({ status: run.status, step: said(run, flow.stepId), then: said(run, flow.tagId).map(([outcome]) => outcome) });

async function listener(kind: 'channel.access-granted' | 'channel.access-revoked', name: string, options: Record<string, unknown>): Promise<string> {
  const step = { id: key('tag'), kind: 'tags', action: 'add', tags: [`private channel ${TAG}`], next: null };
  const from = { format: 1, triggers: [{ id: key('t'), kind, options, filter: null, start: step.id }], steps: [step], settings: { reentry: true } };
  const made = ok<{ id: string }>(await owner().call('workflows.create', { name: `${name} ${TAG}-${key('w')}`, type: 'marketing', from }), `making '${name}'`);
  ok(await owner().call('workflows.publish', { id: made.id }), `publishing '${name}'`);
  return made.id;
}

async function handed(workflowId: string, contactId: string): Promise<{ channelId: unknown; groupId: unknown }[]> {
  const list = ok<{ enrollments: { id: string; test: boolean }[] }>(await owner().call('workflows.enrollments.list', { workflowId, recordId: contactId, limit: 200 }), 'listing her runs');
  const out: { channelId: unknown; groupId: unknown }[] = [];
  for (const e of list.enrollments.filter((x) => !x.test).reverse()) {
    const input = ((await readRun(e.id)).log.find((l) => l.stepId === null && l.outcome === 'started')?.input ?? null) as Record<string, unknown> | null;
    out.push({ channelId: input?.['channelId'] ?? null, groupId: input?.['groupId'] ?? null });
  }
  return out;
}

async function handedAfter(workflowId: string, contactId: string, n = 1, ms = 30_000): Promise<{ channelId: unknown; groupId: unknown }[]> {
  const until = Date.now() + ms;
  while ((await handed(workflowId, contactId)).length < n && Date.now() < until) {
    await h.engine?.settle();
    await pause(250);
  }
  await calm();
  return handed(workflowId, contactId);
}

let studio = { id: '', name: '' };
let lounge = { id: '', name: '' };
let studioPass = '';
let general = '';
let loungeInner: Channel = { id: '', communityId: '', name: '', kind: '', memberIds: [] };
let birchSecret: Channel = { ...loungeInner };
beforeAll(async () => {
  ok(await owner().call('memberships.portal.update', { enabled: true, parts: { courses: true, communities: true } }), "opening Acme's portal");
  ok(await owner().call('memberships.portal.publish', {}), "publishing Acme's portal");
  const group = async (name: string) => ok<{ id: string; name: string; channels: Channel[] }>(await owner().call('memberships.communities.create', { name: `${name} ${TAG}` }), `the group '${name}'`);
  const s = await group('Studio');
  const l = await group('Lounge');
  studio = { id: s.id, name: s.name };
  lounge = { id: l.id, name: l.name };
  general = s.channels.find((c) => c.kind === 'open')?.id ?? '';
  const pass = ok<{ id: string }>(await owner().call('memberships.offers.create', { name: `Studio pass ${TAG}`, items: [{ kind: 'community', id: studio.id }] }), "the Offer 'Studio pass'");
  ok(await owner().call('memberships.offers.publish', { id: pass.id }), "publishing 'Studio pass'");
  studioPass = pass.id;
  loungeInner = await channel(lounge.id, 'Inner circle');
  const birch = rest(h, BIRCH_ADMIN, 'Birch');
  const birchGroup = ok<{ id: string }>(await birch.call('memberships.communities.create', { name: `Birch circle ${TAG}` }), "Birch's group");
  birchSecret = ok<Channel>(await birch.call('memberships.channels.create', { communityId: birchGroup.id, name: `Birch secret ${TAG}`, kind: 'private' }), "Birch's private channel");
}, 10 * 60_000);

describe('a grant step gives a Member of the group the private channel, once', () => {
  it("a Member of the group enrolled in a grant step is named by the channel once, the step done in Memberships' words, one access-granted naming her, the channel and its group, and its workflows.steps.run entry holds the channel's line alone; enrolled again (re-entry) the step is kept: nothing changed, no event, no entry", async () => {
    const coaches = await channel(studio.id, 'Coaches');
    const ada = await groupMember('Ada');
    const told = watch(coaches.id);
    await told();
    const flow = await accessFlow('grant', coaches.id, 'Coaches access');
    const first = await through(flow, ada);
    const afterFirst = { run: ran(first, flow), listed: await listed(studio.id, coaches.id), told: await told(), entries: (await stepEntries(coaches.id)).map((e) => ({ ...e, id: '' })) };
    const data = (await eventsOf(coaches.id)).map((e) => ({ type: e.type, contactId: e.data['contactId'], channelId: e.data['channelId'], groupId: e.data['groupId'] }));
    const output = first.log.find((l) => l.stepId === flow.stepId)?.output as Record<string, unknown> | undefined;
    const again = await through(flow, ada);
    const afterAgain = { run: ran(again, flow), listed: await listed(studio.id, coaches.id), told: await told(), entries: (await stepEntries(coaches.id)).length };
    expect({ afterFirst, data, hasAccess: output?.['hasAccess'] ?? null, afterAgain }).toEqual({
      afterFirst: {
        run: { status: 'finished', step: [['done', canSee(coaches, studio)]], then: ['done'] },
        listed: ['Ada'],
        told: ['granted Ada'],
        entries: [{ id: '', action: 'workflows.steps.run', by: 'workflow', lines: ['membership-channel'] }],
      },
      data: [{ type: GRANTED, contactId: ada, channelId: coaches.id, groupId: studio.id }],
      hasAccess: true,
      afterAgain: { run: { status: 'finished', step: [['done', wasIn(coaches, studio)]], then: ['done'] }, listed: ['Ada'], told: [], entries: 1 },
    });
  }, SLOW);

  it('memberships.channels.access.grant and .revoke sent twice under one operation id act once each: one event, one entry, the saved answer replayed; undoing the revoke puts her back, raising nothing', async () => {
    const mentors = await channel(studio.id, 'Mentors');
    const bob = await groupMember('Bob');
    const told = watch(mentors.id);
    await told();
    const answer = (o: Outcome) => (o.ok ? { data: o.data, replayed: o.operation?.replayed === true } : { error: o.error, replayed: false });
    const grantId = newId();
    const g1 = await owner().call('memberships.channels.access.grant', { channelId: mentors.id, contactId: bob }, { operationId: grantId });
    const g2 = await owner().call('memberships.channels.access.grant', { channelId: mentors.id, contactId: bob }, { operationId: grantId });
    const granted = { first: answer(g1).replayed, again: answer(g2), listed: await listed(studio.id, mentors.id), told: await told() };
    const revokeId = newId();
    const r1 = await owner().call('memberships.channels.access.revoke', { channelId: mentors.id, contactId: bob }, { operationId: revokeId });
    const r2 = await owner().call('memberships.channels.access.revoke', { channelId: mentors.id, contactId: bob }, { operationId: revokeId });
    const revoked = { first: answer(r1).replayed, again: answer(r2), listed: await listed(studio.id, mentors.id), told: await told() };
    const actions = (await entriesOf(mentors.id)).filter((e) => e.undoOf === null).map((e) => e.action).sort();
    ok(await owner().call('activity-log.undo', { entryId: entryOf(r1, 'revoking Bob') }), "undoing Bob's revoke");
    const undone = { listed: await listed(studio.id, mentors.id), told: await told() };
    const base = { channelId: mentors.id, groupId: studio.id, contactId: bob };
    expect({ granted, revoked, actions, undone }, `grant ${JSON.stringify(g1).slice(0, 300)} | revoke ${JSON.stringify(r1).slice(0, 300)}`).toEqual({
      granted: { first: false, again: { data: { ...base, hasAccess: true, message: canSee(mentors, studio) }, replayed: true }, listed: ['Bob'], told: ['granted Bob'] },
      revoked: { first: false, again: { data: { ...base, hasAccess: false, message: noLonger(mentors, studio) }, replayed: true }, listed: [], told: ['revoked Bob'] },
      actions: ['memberships.channels.access.grant', 'memberships.channels.access.revoke', 'memberships.channels.create'],
      undone: { listed: ['Bob'], told: [] },
    });
  }, SLOW);

  it("a dry test run of a grant step and of a revoke step lists the action's own tool for the Contact tested on ({channelId, contactId}) and changes nobody's access: no event, the channel as it was", async () => {
    const dee = await groupMember('Dee');
    const eve = await groupMember('Eve');
    const pacers = await channel(studio.id, 'Pace leaders', 'private', [dee]);
    const told = watch(pacers.id);
    await told();
    const grant = await accessFlow('grant', pacers.id, 'Pace leaders welcome', true);
    const revoke = await accessFlow('revoke', pacers.id, 'Pace leaders farewell', true);
    type Tested = { real: boolean; status: string; steps: { stepId: string; changes: { tool: string; input: unknown }[] }[] };
    const tested = async (flow: Flow, recordId: string) => {
      const out = ok<Tested>(await owner().call('workflows.test.start', { workflowId: flow.id, recordId }), 'testing the workflow');
      return { real: out.real, status: out.status, changes: out.steps.find((s) => s.stepId === flow.stepId)?.changes ?? [] };
    };
    const onEve = await tested(grant, eve);
    const onDee = await tested(revoke, dee);
    await calm();
    expect({ onEve, onDee, listed: await listed(studio.id, pacers.id), told: await told(), entries: (await entriesOf(pacers.id)).map((e) => e.action) }).toEqual({
      onEve: { real: false, status: 'finished', changes: [{ tool: 'memberships.channels.access.grant', input: { channelId: pacers.id, contactId: eve } }] },
      onDee: { real: false, status: 'finished', changes: [{ tool: 'memberships.channels.access.revoke', input: { channelId: pacers.id, contactId: dee } }] },
      listed: ['Dee'],
      told: [],
      entries: ['memberships.channels.create'],
    });
  }, SLOW);
});

describe('a revoke step takes the Contact out of the private channel', () => {
  it("a Contact the channel names is taken out once (access-revoked once) and through it again is kept; a Member who has left the group is still taken out, and a grant step then skips her as no Member of the group", async () => {
    const fay = await groupMember('Fay');
    const gus = await groupMember('Gus');
    const crew = await channel(studio.id, 'Morning crew', 'private', [fay, gus]);
    const told = watch(crew.id);
    await told();
    const revoke = await accessFlow('revoke', crew.id, 'Morning crew farewell');
    const grant = await accessFlow('grant', crew.id, 'Morning crew welcome');
    const out: Record<string, unknown> = {};
    out['fay'] = ran(await through(revoke, fay), revoke);
    out['afterFay'] = { listed: await listed(studio.id, crew.id), told: await told() };
    out['fayAgain'] = ran(await through(revoke, fay), revoke);
    out['afterFayAgain'] = { listed: await listed(studio.id, crew.id), told: await told() };
    const left = ok<{ status: string }>(await h.member('Acme', gus).driver('internal').call('memberships.communities.leave', { id: studio.id }), "Gus leaving 'Studio'");
    out['left'] = left.status;
    out['gus'] = ran(await through(revoke, gus), revoke);
    out['afterGus'] = { listed: await listed(studio.id, crew.id), told: await told() };
    out['gusGranted'] = ran(await through(grant, gus), grant);
    out['afterGusGranted'] = { listed: await listed(studio.id, crew.id), told: await told() };
    expect(out).toEqual({
      fay: { status: 'finished', step: [['done', noLonger(crew, studio)]], then: ['done'] },
      afterFay: { listed: ['Gus'], told: ['revoked Fay'] },
      fayAgain: { status: 'finished', step: [['done', wasNotIn(crew, studio)]], then: ['done'] },
      afterFayAgain: { listed: ['Gus'], told: [] },
      left: 'left',
      gus: { status: 'finished', step: [['done', noLonger(crew, studio)]], then: ['done'] },
      afterGus: { listed: [], told: ['revoked Gus'] },
      gusGranted: { status: 'finished', step: [['skipped', notInGroup(crew, studio)]], then: ['done'] },
      afterGusGranted: { listed: [], told: [] },
    });
  }, SLOW);
});

describe('a Contact who is not a Member of the group is skipped, saying why', () => {
  it("a grant step skips a portal Member outside the group and a Contact who is no Member, in plain words, and the run goes on; a revoke step skips such a Contact the channel does not name; the same grant gives a Member of the group the channel", async () => {
    const cy = await portalMember('Cy');
    const hal = await contact('Hal');
    const ivy = await groupMember('Ivy');
    const desk = await channel(studio.id, 'Front desk');
    const told = watch(desk.id);
    await told();
    const grant = await accessFlow('grant', desk.id, 'Front desk welcome');
    const revoke = await accessFlow('revoke', desk.id, 'Front desk farewell');
    const out = {
      cy: ran(await through(grant, cy), grant),
      hal: ran(await through(grant, hal), grant),
      cyRevoked: ran(await through(revoke, cy), revoke),
      ivy: ran(await through(grant, ivy), grant),
      listed: await listed(studio.id, desk.id),
      told: await told(),
    };
    expect(out).toEqual({
      cy: { status: 'finished', step: [['skipped', notInGroup(desk, studio)]], then: ['done'] },
      hal: { status: 'finished', step: [['skipped', notInGroup(desk, studio)]], then: ['done'] },
      cyRevoked: { status: 'finished', step: [['skipped', nothingToTake(desk, studio)]], then: ['done'] },
      ivy: { status: 'finished', step: [['done', canSee(desk, studio)]], then: ['done'] },
      listed: ['Ivy'],
      told: ['granted Ivy'],
    });
  }, SLOW);
});

describe('the private channel triggers start on what the steps do', () => {
  it('a workflow on access granted to the channel starts on the Contact a grant step gave it, and one on access removed on the Contact a revoke step took out, each handed channelId and groupId, once', async () => {
    const studioRegulars = await channel(studio.id, 'Regulars');
    const granted = await listener('channel.access-granted', 'Regulars granted', { channelId: studioRegulars.id });
    const revoked = await listener('channel.access-revoked', 'Regulars removed', { channelId: studioRegulars.id });
    const jo = await groupMember('Jo');
    const grant = await accessFlow('grant', studioRegulars.id, 'Regulars welcome');
    const revoke = await accessFlow('revoke', studioRegulars.id, 'Regulars farewell');
    const out: Record<string, unknown> = {};
    out['grant'] = ran(await through(grant, jo), grant).step.map(([outcome]) => outcome);
    out['grantedRuns'] = await handedAfter(granted, jo);
    out['revokedBefore'] = await handed(revoked, jo);
    out['revoke'] = ran(await through(revoke, jo), revoke).step.map(([outcome]) => outcome);
    out['revokedRuns'] = await handedAfter(revoked, jo);
    out['grantedAfter'] = await handed(granted, jo);
    const handedOver = { channelId: studioRegulars.id, groupId: studio.id };
    expect(out).toEqual({ grant: ['done'], grantedRuns: [handedOver], revokedBefore: [], revoke: ['done'], revokedRuns: [handedOver], grantedAfter: [handedOver] });
  }, SLOW);
});

describe('an undo through the Activity log puts the channel back', () => {
  it("undoing a grant step's entry takes her out again and undoing a revoke step's entry puts him back, each raising nothing and leaving its run finished as it was", async () => {
    const kai = await groupMember('Kai');
    const lee = await groupMember('Lee');
    const yoga = await channel(studio.id, 'Yoga circle', 'private', [kai]);
    const told = watch(yoga.id);
    await told();
    const grant = await accessFlow('grant', yoga.id, 'Yoga circle welcome');
    const revoke = await accessFlow('revoke', yoga.id, 'Yoga circle farewell');
    const out: Record<string, unknown> = {};
    const leeRun = await through(grant, lee);
    out['granted'] = { run: ran(leeRun, grant), listed: await listed(studio.id, yoga.id), told: await told() };
    const grantEntry = (await stepEntries(yoga.id))[0];
    out['grantEntry'] = grantEntry ? { action: grantEntry.action, lines: grantEntry.lines } : null;
    ok(await owner().call('activity-log.undo', { entryId: grantEntry?.id ?? 'none' }), "undoing the grant step's entry");
    out['grantUndone'] = { listed: await listed(studio.id, yoga.id), told: await told(), run: (await readRun(leeRun.id)).log.length === leeRun.log.length && (await readRun(leeRun.id)).status };
    const kaiRun = await through(revoke, kai);
    out['revoked'] = { run: ran(kaiRun, revoke), listed: await listed(studio.id, yoga.id), told: await told() };
    const revokeEntry = (await stepEntries(yoga.id))[0];
    ok(await owner().call('activity-log.undo', { entryId: revokeEntry?.id ?? 'none' }), "undoing the revoke step's entry");
    out['revokeUndone'] = { listed: await listed(studio.id, yoga.id), told: await told(), run: (await readRun(kaiRun.id)).log.length === kaiRun.log.length && (await readRun(kaiRun.id)).status };
    expect(out).toEqual({
      granted: { run: { status: 'finished', step: [['done', canSee(yoga, studio)]], then: ['done'] }, listed: ['Kai', 'Lee'], told: ['granted Lee'] },
      grantEntry: { action: 'workflows.steps.run', lines: ['membership-channel'] },
      grantUndone: { listed: ['Kai'], told: [], run: 'finished' },
      revoked: { run: { status: 'finished', step: [['done', noLonger(yoga, studio)]], then: ['done'] }, listed: [], told: ['revoked Kai'] },
      revokeUndone: { listed: ['Kai'], told: [], run: 'finished' },
    });
  }, SLOW);
});

describe("publish checks the step's channelId", () => {
  it("a grant or revoke step naming Acme's own private channel publishes; one naming Studio's open channel, Birch's private channel or a deleted private channel is refused as invalid_input in words naming the step's channelId, and makes no version", async () => {
    const gone = await channel(studio.id, 'Old coaches');
    ok(await owner().call('memberships.channels.delete', { id: gone.id }), 'deleting the channel');
    const own = await channel(studio.id, 'Leads');
    const attempt = async (action: 'grant' | 'revoke', channelId: string, name: string) => {
      const flow = await accessFlow(action, channelId, name, true);
      const out = await owner().call('workflows.publish', { id: flow.id });
      const now = ok<{ liveVersion: unknown }>(await owner().call('workflows.get', { id: flow.id }), `reading '${name}'`);
      const text = out.ok ? '' : JSON.stringify(out.error);
      return { published: out.ok, code: out.ok ? null : out.error.code, words: out.ok ? null : text.includes(notHere(flow.stepId)), version: now.liveVersion !== null, said: text.slice(0, 400) };
    };
    const results = {
      grantOwn: await attempt('grant', own.id, 'Leads welcome'),
      revokeOwn: await attempt('revoke', own.id, 'Leads farewell'),
      grantOpen: await attempt('grant', general, 'General welcome'),
      revokeOpen: await attempt('revoke', general, 'General farewell'),
      grantBirch: await attempt('grant', birchSecret.id, 'Birch welcome'),
      revokeBirch: await attempt('revoke', birchSecret.id, 'Birch farewell'),
      grantDeleted: await attempt('grant', gone.id, 'Old coaches welcome'),
    };
    const said = Object.entries(results).map(([k, r]) => `${k}: ${r.said}`).join(' | ');
    const plain = Object.fromEntries(Object.entries(results).map(([k, r]) => [k, { ...r, said: '' }]));
    const published = { published: true, code: null, words: null, version: true, said: '' };
    const refused = { published: false, code: 'invalid_input', words: true, version: false, said: '' };
    expect(plain, said).toEqual({ grantOwn: published, revokeOwn: published, grantOpen: refused, revokeOpen: refused, grantBirch: refused, revokeBirch: refused, grantDeleted: refused });
  }, SLOW);
});

async function refuseWrites(table: string, when: string) {
  const name = `e2e_channel_access_${TAG}_${key('x').toLowerCase()}`;
  await h.pools.admin.query(`CREATE SEQUENCE public.${name}_fired`);
  await h.pools.admin.query(`CREATE FUNCTION public.${name}() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = public AS $$
    BEGIN
      IF ${when} THEN
        PERFORM nextval('public.${name}_fired');
        RAISE EXCEPTION 'e2e: the write was refused part-way on purpose';
      END IF;
      RETURN NEW;
    END $$`);
  await h.pools.admin.query(`CREATE TRIGGER ${name} BEFORE UPDATE ON public.${table} FOR EACH ROW EXECUTE FUNCTION public.${name}()`);
  let dropped = false;
  return {
    fired: async () => {
      const { rows } = await h.pools.admin.query<{ n: string; called: boolean }>(`SELECT last_value::text AS n, is_called AS called FROM public.${name}_fired`);
      return rows[0]?.called ? Number(rows[0].n) : 0;
    },
    drop: async () => {
      if (dropped) return;
      dropped = true;
      await h.pools.admin.query(`DROP TRIGGER IF EXISTS ${name} ON public.${table}`);
      await h.pools.admin.query(`DROP FUNCTION IF EXISTS public.${name}()`);
      await h.pools.admin.query(`DROP SEQUENCE IF EXISTS public.${name}_fired`);
    },
  };
}

async function atLeast(read: () => Promise<number>, n: number, ms: number): Promise<number> {
  const until = Date.now() + ms;
  let now = await read();
  while (now < n && Date.now() < until) {
    await pause(25);
    now = await read();
  }
  return now;
}

async function onUntilOver(id: string): Promise<Run> {
  for (let i = 0; i < 10; i++) {
    const run = await readRun(id);
    if (run.status !== 'active') return run;
    await h.clock.advance(60_000);
    await h.engine?.settle();
  }
  return over(id);
}

describe('a grant step refused part-way leaves nothing half done', () => {
  it("the step's own transaction refused after its grant (the Enrollment's save refused once the channel names her in it): no grant, event or line while it is refused, the run still at the step; let go, the step runs again and grants once: one entry done, one event, one line", async () => {
    const mia = await groupMember('Mia');
    const lockers = await channel(studio.id, 'Lockers');
    const told = watch(lockers.id);
    await told();
    const flow = await accessFlow('grant', lockers.id, 'Lockers welcome');
    const refusal = await refuseWrites(
      'workflow_enrollments',
      `NEW.workflow_id = '${flow.id}'::uuid AND NEW.record_id = '${mia}'::uuid
        AND EXISTS (SELECT 1 FROM public.membership_objects o WHERE o.id = '${lockers.id}'::uuid AND o.data->'memberIds' ? '${mia}')`,
    );
    const out: Record<string, unknown> = {};
    const runId = await (async () => {
      try {
        const enrolled = ok<{ enrollments: { id: string }[] }>(await owner().call('workflows.enrol', { workflowId: flow.id, recordIds: [mia] }), 'enrolling Mia');
        const id = enrolled.enrollments[0]?.id ?? '';
        const fired = await atLeast(refusal.fired, 1, 60_000);
        const run = await readRun(id);
        out['refused'] = {
          fired: fired >= 1,
          status: run.status,
          step: said(run, flow.stepId),
          listed: await listed(studio.id, lockers.id),
          told: await told(),
          entries: (await stepEntries(lockers.id)).length,
        };
        return id;
      } finally {
        await refusal.drop();
      }
    })();
    const done = await onUntilOver(runId);
    out['after'] = { run: ran(done, flow), listed: await listed(studio.id, lockers.id), told: await told(), entries: (await stepEntries(lockers.id)).map((e) => e.lines) };
    expect(out).toEqual({
      refused: { fired: true, status: 'active', step: [], listed: [], told: [], entries: 0 },
      after: { run: { status: 'finished', step: [['done', canSee(lockers, studio)]], then: ['done'] }, listed: ['Mia'], told: ['granted Mia'], entries: [['membership-channel']] },
    });
  }, SLOW);

  it("the grant itself refused inside the step (the channel row's write refused): nothing granted or raised while it is refused, the run still at the step; let go, the step runs again and grants once", async () => {
    const ned = await groupMember('Ned');
    const sauna = await channel(studio.id, 'Sauna');
    const told = watch(sauna.id);
    await told();
    const flow = await accessFlow('grant', sauna.id, 'Sauna welcome');
    const refusal = await refuseWrites('membership_objects', `NEW.id = '${sauna.id}'::uuid`);
    const out: Record<string, unknown> = {};
    const runId = await (async () => {
      try {
        const enrolled = ok<{ enrollments: { id: string }[] }>(await owner().call('workflows.enrol', { workflowId: flow.id, recordIds: [ned] }), 'enrolling Ned');
        const id = enrolled.enrollments[0]?.id ?? '';
        const fired = await atLeast(refusal.fired, 1, 60_000);
        const run = await readRun(id);
        out['refused'] = { fired: fired >= 1, status: run.status, step: said(run, flow.stepId), listed: await listed(studio.id, sauna.id), told: await told() };
        return id;
      } finally {
        await refusal.drop();
      }
    })();
    const done = await onUntilOver(runId);
    out['after'] = { run: ran(done, flow), listed: await listed(studio.id, sauna.id), told: await told() };
    expect(out).toEqual({
      refused: { fired: true, status: 'active', step: [], listed: [], told: [] },
      after: { run: { status: 'finished', step: [['done', canSee(sauna, studio)]], then: ['done'] }, listed: ['Ned'], told: ['granted Ned'] },
    });
  }, SLOW);
});

async function holdChannel(channelId: string) {
  const admin = new pg.Client({ connectionString: h.database.admin, application_name: 'e2e-channel-access-hold' });
  admin.on('error', () => undefined);
  await admin.connect();
  await admin.query('BEGIN');
  await admin.query('SELECT id FROM public.membership_objects WHERE id = $1 FOR UPDATE', [channelId]);
  return {
    waiting: async () => Number((await h.pools.admin.query<{ n: string }>("SELECT count(*)::text AS n FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'")).rows[0]?.n ?? 0),
    release: async () => {
      await admin.query('COMMIT').catch(() => undefined);
      await admin.end().catch(() => undefined);
    },
  };
}

describe("grant steps racing staff's edits of the channel", () => {
  it("in each of three rounds three grant steps wait on the channel with staff's edits (adding the first step's Contact, renaming it, removing another Member): every call and step lands, each Contact named once with one access-granted, the one removed revoked once, and no deadlock is broken", async () => {
    const before = await deadlocksAtStart(h);
    const lane = await channel(studio.id, 'Fast lane');
    const flow = await accessFlow('grant', lane.id, 'Fast lane welcome');
    const rounds: Record<string, unknown>[] = [];
    const expected: Record<string, unknown>[] = [];
    const everyone: string[] = [];
    for (let r = 1; r <= 3; r++) {
      const extra = await groupMember(`Pia${r}`);
      ok(await owner().call('memberships.channels.update', { id: lane.id, addMemberIds: [extra] }), `adding Pia${r}`);
      const steps = [await groupMember(`Quinn${r}`), await groupMember(`Rae${r}`), await groupMember(`Sol${r}`)];
      const [first] = steps;
      if (!first) throw new Error('no Contact for the round');
      await calm();
      const told = watch(lane.id);
      await told();
      const hold = await holdChannel(lane.id);
      const { staff, stepsWaiting, allWaiting } = await (async () => {
        try {
          ok(await owner().call('workflows.enrol', { workflowId: flow.id, recordIds: steps }), `enrolling round ${r}`);
          const stepsNow = await atLeast(hold.waiting, 1, 30_000);
          const sent: Promise<Outcome>[] = [
            owner().call('memberships.channels.update', { id: lane.id, addMemberIds: [first] }),
            owner().call('memberships.channels.update', { id: lane.id, name: `Fast lane ${TAG} round ${r}` }),
            owner().call('memberships.channels.update', { id: lane.id, removeMemberIds: [extra] }),
          ];
          return { staff: sent, stepsWaiting: stepsNow, allWaiting: await atLeast(hold.waiting, stepsNow + 3, 10_000) };
        } finally {
          await hold.release();
        }
      })();
      const calls = (await Promise.all(staff)).map((o) => (o.ok ? 'ok' : o.error.code));
      await calm();
      const outcomes: string[] = [];
      for (const contactId of steps) {
        const list = ok<{ enrollments: { id: string }[] }>(await owner().call('workflows.enrollments.list', { workflowId: flow.id, recordId: contactId, limit: 10 }), 'listing the runs');
        const run = list.enrollments[0] ? await over(list.enrollments[0].id) : null;
        outcomes.push(run ? `${run.status} ${said(run, flow.stepId).map(([o]) => o).join(',')}` : 'not enrolled');
      }
      everyone.push(...steps);
      rounds.push({ stepWaited: stepsWaiting >= 1, staffWaited: allWaiting > stepsWaiting, calls, outcomes, told: await told() });
      expected.push({
        stepWaited: true,
        staffWaited: true,
        calls: ['ok', 'ok', 'ok'],
        outcomes: ['finished done', 'finished done', 'finished done'],
        told: steps.map((c) => `granted ${names.get(c) ?? c}`).concat([`revoked Pia${r}`]).sort(),
      });
    }
    await calm();
    const after = await settledDeadlocks(h);
    expect({ rounds, listed: await listed(studio.id, lane.id), deadlocks: after - before }).toEqual({
      rounds: expected,
      listed: everyone.map((c) => names.get(c) ?? c).sort(),
      deadlocks: 0,
    });
  }, 10 * 60_000);
});

type Win = { document: { documentElement: { classList: { contains(name: string): boolean } } } };

const HINT = "Only a Member of the channel's group can be given it; the step says so and skips anyone else.";

describe('the Add action panel and the step panel', () => {
  for (const [theme, entryId, action, other] of [
    ['light', 'grant-channel', 'grant', 'revoke'],
    ['dark', 'revoke-channel', 'revoke', 'grant'],
  ] as const) {
    it(`"Grant private channel access" and "Revoke private channel access" are entries of the Add action panel's Courses and memberships group; choosing one adds a ${action} channel-access step whose panel says what it does, offers Acme's private channels after their group's name (never an open channel or Birch's), shows its hint on a grant only, saves the channel and the action picked, and publishes (${theme})`, async () => {
      const coaches = await channel(studio.id, 'Head coaches');
      const step = { id: key('note'), kind: 'note', body: 'New member onboarding started', next: null };
      const made = ok<{ id: string }>(await owner().call('workflows.create', { name: `Channel onboarding ${theme} ${TAG}-${key('w')}`, type: 'marketing', from: { format: 1, triggers: [], steps: [step], settings: {} } }), 'drafting a workflow');
      type Draft = { draft: { steps: Record<string, unknown>[] } };
      const access = async () => ok<Draft>(await owner().call('workflows.get', { id: made.id }), 'reading the draft').draft.steps.filter((s) => s['kind'] === 'channel-access').map((s) => ({ action: s['action'], channelId: s['channelId'] }));
      const browser = await h.browser();
      let page: BrowserPage | undefined;
      const seen: Record<string, unknown> = {};
      try {
        page = await browser.page({ as: 'Sam', subAccount: 'Acme' });
        await page.setViewportSize({ width: 1440, height: 960 });
        await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: '${theme}' }))` });
        await page.goto(browser.path('Acme', `automation/workflows/${made.id}`));
        await page.getByTestId('workflow-editor').waitFor({ state: 'visible', timeout: WAIT });
        seen['dark'] = await page.evaluate(() => (globalThis as unknown as Win).document.documentElement.classList.contains('dark'));
        await page.getByTestId('add-step-end').first().click({ timeout: WAIT });
        await page.getByTestId('add-step-search').fill('private channel');
        const entries: Record<string, { text: string; group: string | null }> = {};
        for (const id of ['grant-channel', 'revoke-channel']) {
          const entry = page.getByTestId(`add-step-${id}`);
          await entry.waitFor({ state: 'visible', timeout: 10_000 });
          entries[id] = { text: (await entry.innerText()).trim(), group: await entry.locator('xpath=ancestor::*[@role="listbox"][1]').getAttribute('aria-label') };
        }
        seen['entries'] = entries;
        await page.getByTestId(`add-step-${entryId}`).click({ timeout: WAIT });
        const panel = page.getByTestId('step-panel');
        await panel.waitFor({ state: 'visible', timeout: WAIT });
        const actionBox = panel.getByRole('combobox', { name: 'Action', exact: true });
        const channelBox = panel.getByRole('combobox', { name: 'Private channel', exact: true });
        await channelBox.waitFor({ state: 'visible', timeout: WAIT });
        const text = async () => (await panel.innerText()).replace(/\s+/g, ' ');
        seen['about'] = (await text()).includes('Gives the Contact a private channel of a community group, or takes them out of it.');
        seen['action'] = (await actionBox.innerText()).trim();
        seen['hint'] = (await text()).includes(HINT);
        await channelBox.click({ timeout: WAIT });
        await page.getByRole('option').first().waitFor({ state: 'visible', timeout: WAIT });
        await page.waitForLoadState('networkidle');
        const offered = (await page.getByRole('option').allInnerTexts()).map((t) => t.trim());
        seen['offered'] = {
          coaches: offered.includes(`${studio.name}: ${coaches.name}`),
          inner: offered.includes(`${lounge.name}: ${loungeInner.name}`),
          general: offered.some((t) => t.endsWith(': General')),
          birch: offered.some((t) => t.includes(birchSecret.name)),
        };
        seen['offeredText'] = offered;
        await page.getByRole('option', { name: `${studio.name}: ${coaches.name}`, exact: true }).click({ timeout: WAIT });
        for (let i = 0; i < 60 && (await access())[0]?.channelId !== coaches.id; i++) await pause(250);
        seen['saved'] = await access();
        await actionBox.click({ timeout: WAIT });
        const options = page.getByRole('option');
        await options.first().waitFor({ state: 'visible', timeout: WAIT });
        seen['actions'] = (await options.allInnerTexts()).map((t) => t.trim());
        await page.getByRole('option', { name: other === 'grant' ? 'Give access' : 'Take access away', exact: true }).click({ timeout: WAIT });
        for (let i = 0; i < 60 && (await access())[0]?.action !== other; i++) await pause(250);
        seen['switched'] = { saved: await access(), action: (await actionBox.innerText()).trim(), hint: (await text()).includes(HINT) };
      } finally {
        await page?.context().close().catch(() => undefined);
      }
      const published = await owner().call('workflows.publish', { id: made.id });
      const words = (a: 'grant' | 'revoke') => (a === 'grant' ? 'Give access' : 'Take access away');
      expect({ ...seen, offeredText: undefined, published: published.ok }, `offered ${JSON.stringify(seen['offeredText'])}; publish ${JSON.stringify(published).slice(0, 300)}`).toEqual({
        dark: theme === 'dark',
        entries: {
          'grant-channel': { text: 'Grant private channel access', group: 'Courses and memberships' },
          'revoke-channel': { text: 'Revoke private channel access', group: 'Courses and memberships' },
        },
        about: true,
        action: words(action),
        hint: action === 'grant',
        offered: { coaches: true, inner: true, general: false, birch: false },
        offeredText: undefined,
        saved: [{ action, channelId: coaches.id }],
        actions: ['Give access', 'Take access away'],
        switched: { saved: [{ action: other, channelId: coaches.id }], action: words(other), hint: other === 'grant' },
        published: true,
      });
    }, SLOW);
  }
});
