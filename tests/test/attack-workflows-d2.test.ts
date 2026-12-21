// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { ROLE_ACTIONS } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Harness } from '../src/index.ts';
import { OWNER, asRole, code, entryOf, ok, rest } from './attack-records.ts';
import { key, note, tag, type Step } from './attack-workflows.ts';
import { connectNumber, phone, textIn } from './attack-conversations.ts';
import { fund, readySender } from './attack-email.ts';

let h: Harness;
let front: { id: string; number: string };
let recall: { id: string; number: string };
let senders: string[] = [];
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  await fund(h, 'Acme');
  front = await connectNumber(h, 'Acme');
  recall = await connectNumber(h, 'Acme');
  senders = [(await readySender(h, 'Acme')).address, (await readySender(h, 'Acme')).address];
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const owner = () => rest(h, OWNER);

interface Entry {
  stepId: string | null;
  outcome: string;
  reason: string | null;
  messageId?: string | null;
  output?: unknown;
}
interface Enrollment {
  id: string;
  status: string;
  waitingOn: { kind: string } | null;
  log: Entry[];
}
interface Try {
  tryId: string;
  workflowId: string;
  triggerId: string;
  triggerKind: string;
  matched: boolean;
  reason: string | null;
}

async function person(firstName: string, lastName: string, extra: Record<string, unknown> = {}): Promise<string> {
  const email = `${firstName}.${lastName}.${key('p')}@example.com`.toLowerCase();
  return ok<{ id: string }>(await owner().call('contacts.create', { firstName, lastName, email, ...extra }), `adding ${firstName} ${lastName}`).id;
}

const trigger = (word: string, extra: Record<string, unknown> = {}) => ({ id: key('t'), kind: 'tag.added', options: { tag: word }, filter: null, ...extra });
const def = (steps: Step[], settings: Record<string, unknown> = {}, triggers: Record<string, unknown>[] = []) => ({
  format: 1,
  triggers: triggers.map((t) => ({ start: steps[0]?.id, ...t })),
  steps: steps.map((s, i) => ('next' in s && s['next'] !== null) || 'branches' in s ? s : { ...s, next: steps[i + 1]?.id ?? null }),
  settings,
});

async function made(definition: Record<string, unknown>, d = owner(), name = `Front desk ${key('w')}`): Promise<string> {
  return ok<{ id: string }>(await d.call('workflows.create', { name, type: 'informational:account', from: definition }), `making ${name}`).id;
}
async function liveOne(definition: Record<string, unknown>, d = owner()): Promise<string> {
  const id = await made(definition, d);
  ok(await d.call('workflows.publish', { id }), `publishing ${id}`);
  return id;
}

async function settled(times = 4): Promise<void> {
  for (let i = 0; i < times; i++) await h.engine?.settle();
}

async function enrollmentsOf(workflowId: string, recordId: string): Promise<Enrollment[]> {
  const out = ok<{ enrollments: (Enrollment & { test?: boolean })[] }>(await owner().call('workflows.enrollments.list', { workflowId, recordId, limit: 50 }), 'listing Enrollments');
  return out.enrollments.filter((e) => e.test !== true);
}

async function enrollment(id: string): Promise<Enrollment> {
  return ok<Enrollment>(await owner().call('workflows.enrollments.get', { id }), 'reading the Enrollment');
}

async function finished(id: string): Promise<Enrollment> {
  for (let i = 0; i < 40; i++) {
    await h.engine?.settle();
    const e = await enrollment(id);
    if (e.status !== 'active') return e;
    if (e.log.at(-1)?.outcome === 'waiting') await h.clock.advance(2_000);
  }
  return enrollment(id);
}

async function enrolled(workflowId: string, recordId: string): Promise<Enrollment> {
  const out = ok<{ enrollments: { id: string }[] }>(await owner().call('workflows.enrol', { workflowId, recordIds: [recordId] }), 'enrolling');
  const id = out.enrollments[0]?.id;
  expect(id, 'guard: an Enrollment was made').toBeTruthy();
  return finished(id as string);
}

async function tagged(recordId: string, word: string): Promise<void> {
  ok(await owner().call('records.tags.add', { recordId, tags: [word] }), `tagging ${word}`);
  await settled();
}
async function untagged(recordId: string, word: string): Promise<void> {
  ok(await owner().call('records.tags.remove', { recordId, tags: [word] }), `untagging ${word}`);
  await settled();
}

async function tries(workflowId: string): Promise<Try[]> {
  const { rows } = await h.pools.admin.query<{ data: Try }>(
    "SELECT data FROM outbox_events WHERE kind = 'business' AND event_type = 'workflows.trigger.tried' AND data ->> 'workflowId' = $1 ORDER BY seq",
    [workflowId],
  );
  return rows.map((r) => r.data);
}
const shape = (t: Try) => ({ triggerId: t.triggerId, matched: t.matched, reason: t.reason });

describe("a trigger's own name", () => {
  it("an Enrollment's log says the trigger by its own name; 100 characters are taken and 101 refused at the name", async () => {
    const word = `website-enquiry-${key('v')}`.toLowerCase();
    const t = trigger(word, { name: 'Website enquiry for a cleaning' });
    const wf = await liveOne(def([tag('enquiry-answered')], {}, [t]));
    const rosa = await person('Rosa', 'Delgado');
    await tagged(rosa, word);
    const [e] = await enrollmentsOf(wf, rosa);
    expect(e, 'guard: the tag started Rosa').toBeDefined();
    const started = (await enrollment(e?.id as string)).log.find((l) => l.outcome === 'started');
    expect(started?.reason ?? '', `the log names the trigger by its name (${JSON.stringify(started)})`).toContain('Website enquiry for a cleaning');

    const long = { ...trigger(word), name: 'N'.repeat(101) };
    const refused = await owner().call('workflows.create', { name: `Front desk ${key('w')}`, type: 'informational:account', from: def([tag('x')], {}, [long]) });
    expect(code(refused), 'a 101-character name').toBe('invalid_input');
    expect(JSON.stringify(refused), 'the refusal names the trigger name').toContain('triggers.0.name');
    ok(await owner().call('workflows.create', { name: `Front desk ${key('w')}`, type: 'informational:account', from: def([tag('x')], {}, [{ ...long, name: 'N'.repeat(100) }]) }), 'a 100-character name');
  });
});

describe('workflows.trigger.tried', () => {
  it('one try per event and workflow: matched when it starts, options when the tag is another, and two triggers of a kind tell one try', async () => {
    const [cleaning, whitening, other] = ['cleaning', 'whitening', 'other'].map((w) => `${w}-${key('v')}`.toLowerCase()) as [string, string, string];
    const one = trigger(cleaning);
    const two = trigger(whitening);
    const wf = await liveOne(def([note('Booked in for a whitening')], {}, [one, two]));
    const rosa = await person('Rosa', 'Delgado');
    await tagged(rosa, whitening);
    expect((await tries(wf)).map(shape), 'one try, by the trigger that took it').toEqual([{ triggerId: two.id, matched: true, reason: null }]);
    await tagged(rosa, other);
    const all = await tries(wf);
    expect(all.length, `one more try for the other tag (${JSON.stringify(all.map(shape))})`).toBe(2);
    expect(all[1]?.matched, 'it did not match').toBe(false);
    expect(all[1]?.reason, 'because of the options').toBe('options');
    expect(all.every((t) => t.triggerKind === 'tag.added'), 'each names its kind').toBe(true);
    expect(new Set(all.map((t) => t.tryId)).size, 'each try has its own id').toBe(2);
  });

  it("filter: a Contact the trigger's filter refuses is told as filter, one it takes as matched", async () => {
    const word = `recall-${key('v')}`.toLowerCase();
    const t = trigger(word, { filter: { field: 'firstName', op: 'is', value: 'Rosa' } });
    const wf = await liveOne(def([note('Recall booked')], {}, [t]));
    const tomas = await person('Tomas', 'Okafor');
    await tagged(tomas, word);
    expect(await enrollmentsOf(wf, tomas), 'guard: the filter kept Tomas out').toEqual([]);
    const rosa = await person('Rosa', 'Delgado');
    await tagged(rosa, word);
    expect((await enrollmentsOf(wf, rosa)).length, 'guard: Rosa started').toBe(1);
    expect((await tries(wf)).map(shape), 'filter, then matched').toEqual([
      { triggerId: t.id, matched: false, reason: 'filter' },
      { triggerId: t.id, matched: true, reason: null },
    ]);
    const day = new Date(h.clock.now()).toISOString().slice(0, 10);
    const period = { from: `${day}T00:00:00.000Z`, to: new Date(Date.parse(`${day}T00:00:00Z`) + 2 * 86_400_000).toISOString() };
    const figure = async (metric: string) =>
      ok<{ total: { value: number | null } }>(await owner().call('metrics.query', { metric, period, timeZone: 'UTC', filter: { field: 'workflowId', op: 'is', value: wf } }), metric).total.value ?? 0;
    const figures = async () => ({ attempts: await figure('workflows.trigger-attempts'), matched: await figure('workflows.trigger-matched'), unmatched: await figure('workflows.trigger-unmatched') });
    let seen = await figures();
    for (let i = 0; i < 60 && seen.attempts < 2; i++) {
      await h.engine?.settle();
      await new Promise((r) => setTimeout(r, 250));
      seen = await figures();
    }
    expect(seen, 'the trigger Metrics count two tries, one matched and one not').toEqual({ attempts: 2, matched: 1, unmatched: 1 });
  });

  it('already-active and reentry-off: one event tells each of two workflows its own try', async () => {
    const word = `new-patient-${key('v')}`.toLowerCase();
    const waiting = await liveOne(def([{ id: key('wait'), kind: 'wait', for: { amount: 2, unit: 'days' } }, note('Welcome pack posted')], {}, [trigger(word)]));
    const once = await liveOne(def([note('Intake form sent')], {}, [trigger(word)]));
    const rosa = await person('Rosa', 'Delgado');
    await tagged(rosa, word);
    const [first] = await enrollmentsOf(once, rosa);
    expect(first ? (await finished(first.id)).status : null, 'guard: the one-step workflow finished with Rosa').toBe('finished');
    await untagged(rosa, word);
    await tagged(rosa, word);
    expect((await tries(waiting)).map((t) => t.reason), 'the waiting workflow: matched, then already-active').toEqual([null, 'already-active']);
    expect((await tries(once)).map((t) => t.reason), 'the finished one: matched, then reentry-off').toEqual([null, 'reentry-off']);
  });

  it('not-visible: a workflow published by a User who sees only her own Contacts tells a Contact assigned to another as not-visible', async () => {
    const word = `hygiene-${key('v')}`.toLowerCase();
    const kim = h.world.user('Kim').id;
    const rights: Record<string, readonly (typeof ROLE_ACTIONS)[number][]> = {};
    for (const m of ['contacts', 'notes', 'workflows', 'conversations', 'tasks', 'opportunities']) rights[m] = ROLE_ACTIONS;
    await asRole(h, 'Kim', { rights, onlyAssigned: true }, async () => {
      const t = trigger(word);
      const wf = await liveOne(def([note('Hygiene visit booked')], {}, [t]), rest(h, 'Kim'));
      const sam = await person('Sam', 'Whitlock', { ownerId: h.world.user('Sam').id });
      await tagged(sam, word);
      expect(await enrollmentsOf(wf, sam), "guard: Sam's Contact, assigned to another User, was not started").toEqual([]);
      const lena = await person('Lena', 'Brooks', { ownerId: kim });
      await tagged(lena, word);
      expect((await enrollmentsOf(wf, lena)).length, "guard: Kim's own Contact started").toBe(1);
      expect((await tries(wf)).map(shape), 'not-visible, then matched').toEqual([
        { triggerId: t.id, matched: false, reason: 'not-visible' },
        { triggerId: t.id, matched: true, reason: null },
      ]);
    });
  });

  it('loop-guard: a workflow with re-entry that adds back its own trigger tag is stopped, and that try says loop-guard', async () => {
    const word = `reminder-${key('v')}`.toLowerCase();
    const off: Step = { id: key('off'), kind: 'tags', action: 'remove', tags: [word], next: null };
    const on: Step = { id: key('on'), kind: 'tags', action: 'add', tags: [word], next: null };
    const wf = await liveOne(def([off, on], { reentry: true }, [trigger(word)]));
    const rosa = await person('Rosa', 'Delgado');
    await tagged(rosa, word);
    let status = '';
    for (let i = 0; i < 30 && status !== 'paused'; i++) {
      await h.engine?.settle();
      status = ok<{ status: string }>(await owner().call('workflows.get', { id: wf }), 'reading the workflow').status;
    }
    expect(status, 'guard: the loop paused the workflow').toBe('paused');
    const told = await tries(wf);
    expect(told.filter((t) => t.reason === 'loop-guard').length, `the stopped try says loop-guard (${JSON.stringify(told.map(shape))})`).toBe(1);
    expect(told.filter((t) => t.matched).length, 'each start before it was matched').toBe((await enrollmentsOf(wf, rosa)).length);
  });

  it('a replayed event tells no second try, whatever it finds the second time', async () => {
    const word = `consult-${key('v')}`.toLowerCase();
    const waiting = await liveOne(def([{ id: key('wait'), kind: 'wait', for: { amount: 2, unit: 'days' } }, note('Consult held')], {}, [trigger(word)]));
    const once = await liveOne(def([note('Consult booked')], {}, [trigger(word)]));
    const rosa = await person('Rosa', 'Delgado');
    const engine = h.engine;
    if (!engine) throw new Error('the harness runs no engine');
    const { rows: seqs } = await h.pools.admin.query<{ seq: string }>('SELECT coalesce(max(seq), 0)::text AS seq FROM outbox_events');
    const mark = await engine.relay.mark();
    await tagged(rosa, word);
    const { rows: changes } = await h.pools.admin.query<{ event_id: string }>(
      "SELECT event_id::text FROM outbox_events WHERE seq > $1::bigint AND data::text LIKE '%' || $2 || '%' ORDER BY seq",
      [seqs[0]?.seq ?? '0', rosa],
    );
    expect(changes.length, 'guard: the events about Rosa are in the outbox').toBeGreaterThan(0);
    const [first] = await enrollmentsOf(once, rosa);
    expect(first ? (await finished(first.id)).status : null, 'guard: the one-step workflow finished').toBe('finished');
    expect([(await tries(waiting)).length, (await tries(once)).length], 'guard: one try each').toEqual([1, 1]);
    await engine.relay.rewind(mark);
    await settled();
    expect(Math.max(...changes.map((c) => engine.relay.deliveries(c.event_id))), 'guard: the rewind handed the events about Rosa to the engine again').toBe(2);
    expect((await enrollmentsOf(once, rosa)).length, 'guard: the replay started nobody again').toBe(1);
    expect((await tries(waiting)).map(shape).length, `the waiting workflow told one try only (${JSON.stringify((await tries(waiting)).map(shape))})`).toBe(1);
    expect((await tries(once)).map(shape).length, `the finished one told one try only (${JSON.stringify((await tries(once)).map(shape))})`).toBe(1);
  });
});

describe("a workflow's default senders", () => {
  const mailTo = (to: string, subject: string) => h.fakes.email.sent.filter((m) => m.subject === subject && m.to.some((t) => t.toLowerCase() === to.toLowerCase()));

  it('an email step naming no sender takes the From address and From name, merge fields filled; a step naming its own keeps it', async () => {
    const rosa = await person('Rosa', 'Delgado');
    const to = ok<{ email: string }>(await owner().call('contacts.get', { id: rosa }), 'reading Rosa').email;
    const plain = `Your cleaning is booked ${key('m')}`;
    await enrolled(await liveOne(def([{ id: key('mail'), kind: 'send', channel: 'email', subject: plain, body: 'See you on Friday.' }])), rosa);
    const usual = mailTo(to, plain)[0];
    expect(usual, 'guard: the email with no sender went').toBeDefined();
    const chosen = senders.find((s) => s !== usual?.from) as string;
    const other = senders.find((s) => s !== chosen) as string;
    expect([chosen, other].every(Boolean), 'guard: a sender other than the one the Sub-account picks, and a second one').toBe(true);

    const own = `Bring your insurance card ${key('m')}`;
    const fallback = `Your hygienist visit ${key('m')}`;
    const steps: Step[] = [
      { id: key('mail'), kind: 'send', channel: 'email', subject: fallback, body: 'See you soon.' },
      { id: key('mail'), kind: 'send', channel: 'email', subject: own, body: 'Bring your card.', from: other, fromName: 'Front desk' },
    ];
    const e = await enrolled(await liveOne(def(steps, { senders: { email: chosen, fromName: 'Bayside Dental for {{contact.first_name}}' } })), rosa);
    for (let i = 0; i < 10 && mailTo(to, own).length === 0; i++) {
      await h.clock.advance(60_000);
      await settled();
    }
    const log = JSON.stringify((await enrollment(e.id)).log.map((l) => [l.outcome, l.reason]));
    const defaulted = mailTo(to, fallback)[0];
    expect([defaulted?.from, defaulted?.fromName], `the step with no sender: the workflow From address and From name, filled (${log})`).toEqual([chosen, 'Bayside Dental for Rosa']);
    const named = mailTo(to, own)[0];
    expect([named?.from, named?.fromName], `the step with its own sender keeps it (${log})`).toEqual([other, 'Front desk']);
  });

  it('a text step naming no number goes from the workflow default number, not the one the Contact wrote to', async () => {
    const number = phone();
    const rosa = await person('Rosa', 'Delgado', { phone: number });
    expect(await textIn(h, number, front.number, 'Is there parking at the practice?'), 'guard: Rosa texts the front desk').toBeLessThan(300);
    await settled();
    const body = `Yes, behind the building ${key('m')}`;
    const e = await enrolled(await liveOne(def([{ id: key('sms'), kind: 'send', channel: 'sms', body }], { senders: { channelAccountIds: { sms: recall.id } } })), rosa);
    expect(e.status, `guard: the text went (${JSON.stringify(e.log.map((l) => [l.outcome, l.reason]))})`).toBe('finished');
    const sent = h.fakes.sms.sent.filter((m) => m.to === number && m.body.includes(body));
    expect(sent.map((m) => m.from), "from the workflow's number").toEqual([recall.number]);
  });
});

describe('mark as read', () => {
  const unread = async (contactId: string) => {
    const { rows } = await h.pools.admin.query<{ n: number }>('SELECT coalesce(sum(unread_count), 0)::int AS n FROM conversations WHERE contact_id = $1', [contactId]);
    return rows[0]?.n ?? 0;
  };
  const writesIn = async (first: string, last: string, words: string) => {
    const number = phone();
    const id = await person(first, last, { phone: number });
    expect(await textIn(h, number, front.number, words), `guard: ${first} texts in`).toBeLessThan(300);
    await settled();
    expect(await unread(id), `guard: ${first}'s conversation is unread`).toBeGreaterThan(0);
    return id;
  };
  const answer = (settings: Record<string, unknown>) => liveOne(def([{ id: key('sms'), kind: 'send', channel: 'sms', channelAccountId: front.id, body: 'Thanks, we will call you back today.' }], settings));

  it('a workflow set to mark as read leaves the conversation it texted in read; one not set leaves it unread', async () => {
    const rosa = await writesIn('Rosa', 'Delgado', 'Can I move my cleaning to Friday?');
    const e = await enrolled(await answer({ markAsRead: true }), rosa);
    expect(e.status, `guard: the text went (${JSON.stringify(e.log.map((l) => [l.outcome, l.reason]))})`).toBe('finished');
    expect(await unread(rosa), "Rosa's conversation is read").toBe(0);

    const tomas = await writesIn('Tomas', 'Okafor', 'Do you take walk-ins?');
    const kept = await enrolled(await answer({}), tomas);
    expect(kept.status, 'guard: the text went').toBe('finished');
    expect(await unread(tomas), "Tomas's conversation stays unread").toBeGreaterThan(0);
  });

  it('an email from a workflow set to mark as read leaves the conversation it went out in read', async () => {
    const rosa = await writesIn('Rosa', 'Delgado', 'Please email me the new patient forms.');
    const { rows: unreadOnes } = await h.pools.admin.query<{ id: string }>('SELECT id::text FROM conversations WHERE contact_id = $1 AND unread_count > 0', [rosa]);
    expect(unreadOnes.length, 'guard: one unread conversation, her text').toBe(1);
    const subject = `New patient forms ${key('m')}`;
    const e = await enrolled(await liveOne(def([{ id: key('mail'), kind: 'send', channel: 'email', subject, body: 'Here are your forms.' }], { markAsRead: true })), rosa);
    expect(e.status, `guard: the email went (${JSON.stringify(e.log.map((l) => [l.outcome, l.reason]))})`).toBe('finished');
    const sent = e.log.find((l) => typeof l.messageId === 'string')?.messageId ?? null;
    const { rows } = await h.pools.admin.query<{ id: string; unread_count: number }>('SELECT c.id::text, c.unread_count FROM messages m JOIN conversations c ON c.id = m.conversation_id WHERE m.id = $1', [sent]);
    expect(rows[0]?.id, 'guard: the email went out in the conversation that held her unread text').toBe(unreadOnes[0]?.id);
    expect(rows[0]?.unread_count, 'the conversation the email went out in is read').toBe(0);
  });

  it('a text that did not go (she texted STOP) leaves the conversation unread, and the step says it did not send', async () => {
    const vera = await writesIn('Vera', 'Lindqvist', 'STOP');
    const e = await enrolled(await answer({ markAsRead: true }), vera);
    const step = e.log.filter((l) => l.stepId !== null).at(-1);
    expect(step?.outcome, `guard: the text did not go (${JSON.stringify(e.log.map((l) => [l.outcome, l.reason]))})`).not.toBe('done');
    expect(await unread(vera), "Vera's conversation stays unread").toBeGreaterThan(0);
  });
});

describe('several Opportunities', () => {
  it("regression: with allowMultipleOpportunities an Opportunity step adds a second open one in the pipeline; without it, it keeps one (actionCall in tools/running.ts maps it to opportunities.create, which refuseSecondOpen in opportunities/src/opportunity.ts refuses unless the Sub-account allows several open)", async () => {
    const pipeline = ok<{ id: string; stages: { id: string }[] }>(await owner().call('pipelines.create', { name: `Implants ${key('p')}`, stages: [{ name: 'Consult' }, { name: 'Booked' }] }), 'a pipeline');
    const open = async (contactId: string) => {
      const { rows } = await h.pools.admin.query<{ n: number }>("SELECT count(*)::int AS n FROM opportunities WHERE contact_id = $1 AND pipeline_id = $2 AND status = 'open'", [contactId, pipeline.id]);
      return rows[0]?.n ?? 0;
    };
    const deal: Step = { id: key('deal'), kind: 'opportunity', pipelineId: pipeline.id, stageId: pipeline.stages[0]?.id, next: null };
    const rosa = await person('Rosa', 'Delgado');
    ok(await owner().call('opportunities.create', { name: 'Rosa Delgado implant', pipelineId: pipeline.id, stageId: pipeline.stages[0]?.id, contactId: rosa }), "Rosa's first Opportunity");
    expect(await open(rosa), 'guard: one open').toBe(1);
    const single = await enrolled(await liveOne(def([deal])), rosa);
    expect(single.status, `guard: the step ran (${JSON.stringify(single.log.map((l) => [l.outcome, l.reason]))})`).toBe('finished');
    expect(await open(rosa), 'without the setting: still one').toBe(1);
    const several = await enrolled(await liveOne(def([{ ...deal, id: key('deal') }], { allowMultipleOpportunities: true })), rosa);
    expect(several.status, 'guard: the Enrollment finished').toBe('finished');
    expect(await open(rosa), `with the setting: a second open one (${JSON.stringify(several.log.map((l) => [l.outcome, l.reason]))})`).toBe(2);
  });
});

describe('a workflow made live inside a running scheduled pause', () => {
  const pauses = async () => ok<{ pauses: { id: string; active: boolean; pausedWorkflowIds: string[] }[] }>(await owner().call('workflows.scheduled-pauses.list', {}), 'listing the pauses').pauses;
  const statusOf = async (id: string) => ok<{ status: string }>(await owner().call('workflows.get', { id }), 'reading the workflow').status;
  async function passTo(at: string): Promise<void> {
    const ms = Date.parse(at) - h.clock.now();
    expect(ms, `guard: the clock is before ${at}`).toBeGreaterThan(0);
    await h.clock.advance(ms);
    await settled();
  }

  it('one published, one resumed by hand and one whose pause is undone inside the range all stay paused until it ends, then go on', async () => {
    const word = `holiday-${key('v')}`.toLowerCase();
    const later = await made(def([tag('after-holiday')], {}, [trigger(word)]));
    const running = await liveOne(def([tag('after-holiday')], {}, [trigger(word)]));
    const byHand = await liveOne(def([tag('after-holiday')], {}, [trigger(word)]));
    ok(await owner().call('workflows.pause', { id: byHand }), 'pausing one by hand before the range');
    const pausedByHand = await entryOf(h, 'workflows.pause', byHand);
    await passTo('2027-12-01T12:00:00Z');
    ok(
      await owner().call('workflows.scheduled-pauses.update', { pauses: [{ name: 'Practice closed', from: '2027-12-01T11:00:00.000Z', to: '2027-12-01T13:00:00.000Z', workflowIds: [later, running, byHand] }] }),
      'a pause running now',
    );
    await settled();
    expect(await statusOf(running), 'guard: the running pause paused the live one').toBe('paused');

    ok(await owner().call('workflows.publish', { id: later }), 'publishing inside the range');
    ok(await owner().call('workflows.resume', { id: running }), 'resuming inside the range');
    ok(await owner().call('activity-log.undo', { entryId: pausedByHand }), 'undoing the pause made by hand before the range');
    await settled();
    expect([await statusOf(later), await statusOf(running), await statusOf(byHand)], 'all three are held by the range').toEqual(['paused', 'paused', 'paused']);
    expect((await pauses())[0]?.pausedWorkflowIds.slice().sort(), 'the range names the three it holds').toEqual([later, running, byHand].sort());
    const rosa = await person('Rosa', 'Delgado');
    await tagged(rosa, word);
    for (const id of [later, running, byHand]) expect(await enrollmentsOf(id, rosa), 'the trigger starts nothing while held').toEqual([]);

    await passTo('2027-12-01T13:01:00Z');
    expect([await statusOf(later), await statusOf(running), await statusOf(byHand)], 'at its end all three resume').toEqual(['published', 'published', 'published']);
  });

  it("a schedule resumed at a pause's end plans its next start in the Sub-account's zone", async () => {
    const acme = owner();
    const before = ok<{ value: unknown }>(await acme.call('settings.get', { key: 'general.time-zone' }), "reading Acme's time zone").value;
    ok(await acme.call('settings.general.set', { key: 'general.time-zone', value: 'America/New_York' }), 'putting Acme on New York time');
    try {
      await passTo('2027-12-02T12:00:00Z');
      const list = ok<{ id: string }>(await acme.call('records.smart-lists.save', { name: `Recall due ${key('l')}`, kind: 'contact', filter: { field: 'tags', op: 'is', value: 'recall-due' } }), "saving 'Recall due'").id;
      const step = tag('recall-reminded');
      const t = { id: key('t'), kind: 'schedule', options: { every: 'daily', at: '09:00', smartListId: list }, filter: null, start: step.id };
      const wf = await liveOne({ format: 1, triggers: [t], steps: [step], settings: { timeZone: 'sub-account' } });
      ok(await acme.call('workflows.scheduled-pauses.update', { pauses: [{ name: 'Staff training', from: '2027-12-02T11:30:00.000Z', to: '2027-12-02T12:30:00.000Z', workflowIds: [wf] }] }), 'a pause running now');
      await settled();
      expect(await statusOf(wf), 'guard: paused by the range').toBe('paused');
      await passTo('2027-12-02T12:31:00Z');
      expect(await statusOf(wf), 'guard: resumed at its end').toBe('published');
      const { rows } = await h.pools.migrator.query<{ at: string | null }>("SELECT data ->> 'at' AS at FROM engine.scheduled_event WHERE key = $1", [`workflows.timed:${wf}:${t.id}`]);
      expect(rows[0]?.at ? new Date(Date.parse(rows[0].at)).toISOString() : null, "the next start is 09:00 in Acme's zone").toBe('2027-12-02T14:00:00.000Z');
    } finally {
      ok(await acme.call('settings.general.set', { key: 'general.time-zone', value: typeof before === 'string' ? before : 'UTC' }), "putting Acme's time zone back");
    }
  });
});
