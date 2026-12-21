// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { ROLE_ACTIONS, type RoleAction } from '@mados/tools';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { Driver } from '../src/drivers.ts';
import { boot, type Harness } from '../src/index.ts';
import { readyToText } from './attack-bulk-send.ts';
import { OWNER, asRole, code, ok, rest } from './attack-records.ts';
import { key, manual, must, type Step } from './attack-workflows.ts';

let h: Harness;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  await readyToText(h);
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const owner = (subAccount = 'Acme') => rest(h, OWNER, subAccount);
const internals = (since: number) => h.unexpectedErrors.slice(since).map((e) => `${e.tool}: ${String(e.error)}`);
const userId = (name: string) => h.world.user(name).id;

let made = 0;
const unique = (name: string) => `${name} ${++made}${key('n').slice(-4)}`;

interface Entry {
  stepId: string | null;
  outcome: string;
  branch: string | null;
  reason: string | null;
  input: unknown;
  output: unknown;
}

interface Enrollment {
  id: string;
  status: string;
  waitingOn: { kind: string } | null;
  log: Entry[];
}

async function person(firstName: string, lastName: string, extra: Record<string, unknown> = {}, subAccount = 'Acme'): Promise<{ id: string; email: string }> {
  const email = `${firstName}.${lastName}.${key('p')}@example.com`.toLowerCase();
  const id = ok<{ id: string }>(await owner(subAccount).call('contacts.create', { firstName, lastName, email, ...extra }), `adding ${firstName} ${lastName}`).id;
  return { id, email };
}

async function workflow(name: string, steps: Step[], d: Driver = owner(), type = 'marketing', triggers: Record<string, unknown>[] = []): Promise<{ id: string; published: { ok: boolean; said: string } }> {
  const from = { ...manual(steps), triggers };
  const wf = ok<{ id: string }>(await d.call('workflows.create', { name: unique(name), type, from }), `making ${name}`);
  const out = await d.call('workflows.publish', { id: wf.id });
  return { id: wf.id, published: { ok: out.ok, said: out.ok ? 'ok' : JSON.stringify(out.error).slice(0, 600) } };
}

async function liveWorkflow(name: string, steps: Step[], d: Driver = owner(), type = 'marketing'): Promise<string> {
  const wf = await workflow(name, steps, d, type);
  must(wf.published.ok, `publishing ${name}: ${wf.published.said}`);
  return wf.id;
}

async function settled(id: string, d: Driver = owner()): Promise<Enrollment> {
  let e: Enrollment | null = null;
  for (let i = 0; i < 80; i++) {
    await h.engine?.settle();
    e = ok<Enrollment>(await d.call('workflows.enrollments.get', { id }), 'reading the Enrollment');
    if (e.status !== 'active' || e.waitingOn !== null) break;
    await pause(250);
  }
  must(e !== null, 'no Enrollment read');
  return e;
}

async function enrolled(workflowId: string, contactId: string, d: Driver = owner()): Promise<Enrollment> {
  const out = ok<{ enrollments: { id: string }[] }>(await d.call('workflows.enrol', { workflowId, recordIds: [contactId] }), 'enrolling');
  const id = out.enrollments[0]?.id;
  must(id !== undefined, 'no Enrollment made');
  return settled(id, d);
}

const entryOf = (e: Enrollment, step: Step): Entry | undefined => e.log.filter((x) => x.stepId === step.id).at(-1);
const shown = (e: Enrollment) => JSON.stringify(e.log.map((x) => [x.stepId, x.outcome, x.reason]));
const tool = (name: string, input: Record<string, unknown>, id = key('tool')): Step => ({ id, kind: 'tool', tool: name, input });
const ranAs = (e: Enrollment, step: Step) => {
  const entry = entryOf(e, step);
  return { outcome: entry?.outcome ?? 'never ran', notFound: /not found/i.test(entry?.reason ?? '') };
};
const unseenAs = (e: Enrollment, step: Step) => ({ ...ranAs(e, step), reachesOnly: /reaches only the Records assigned/i.test(entryOf(e, step)?.reason ?? '') });
const NOT_FOUND_RUN = { outcome: 'skipped', notFound: true };
const UNSEEN_RUN = { outcome: 'skipped', notFound: false, reachesOnly: true };

function rightsIn(modules: string[]): Record<string, readonly RoleAction[]> {
  return Object.fromEntries(modules.map((m) => [m, ROLE_ACTIONS]));
}
const STAFF = ['contacts', 'notes', 'workflows', 'conversations', 'tasks', 'opportunities', 'payments', 'ai'];

async function aiOff(contactId: string): Promise<boolean | null> {
  const { rows } = await h.pools.admin.query<{ off: boolean }>('SELECT off FROM ai_agent_contacts_off WHERE contact_id = $1', [contactId]);
  return rows.length === 0 ? null : rows.some((r) => r.off);
}

const switchOff = (contactId: string) => tool('live-ai-agents.contact-switch.set', { contactId, on: false });

describe('Turn AI replies on or off (live-ai-agents.contact-switch.set)', () => {
  it("a workflow in Birch naming an Acme Contact switches nothing in Acme; Birch's own Contact is switched", async () => {
    const errors = h.unexpectedErrors.length;
    const dina = await person('Dina', 'Okafor');
    const marta = await person('Marta', 'Kowalski', {}, 'Birch');
    const own = switchOff('{{contact.id}}');
    const foreign = switchOff(dina.id);
    const wf = await liveWorkflow('Birch Smiles quiet hours', [own, foreign], owner('Birch'));
    const e = await enrolled(wf, marta.id, owner('Birch'));
    must(entryOf(e, own)?.outcome === 'done', `guard: Birch's own Contact is switched (${shown(e)})`);
    must((await aiOff(marta.id)) === true, "guard: Marta's AI replies are off");
    expect({ dina: await aiOff(dina.id), step: ranAs(e, foreign) }, shown(e)).toEqual({ dina: null, step: NOT_FOUND_RUN });
    expect(internals(errors)).toEqual([]);
  }, 3 * 60_000);

  it("an Acme workflow naming a Birch Contact switches nothing in Birch; Acme's own is switched", async () => {
    const errors = h.unexpectedErrors.length;
    const rosa = await person('Rosa', 'Delgado');
    const zofia = await person('Zofia', 'Nowak', {}, 'Birch');
    const own = switchOff('{{contact.id}}');
    const foreign = switchOff(zofia.id);
    const wf = await liveWorkflow('Bayside Dental quiet hours', [own, foreign]);
    const e = await enrolled(wf, rosa.id);
    must(entryOf(e, own)?.outcome === 'done', `guard: Rosa is switched (${shown(e)})`);
    must((await aiOff(rosa.id)) === true, "guard: Rosa's AI replies are off");
    expect({ zofia: await aiOff(zofia.id), step: ranAs(e, foreign) }, shown(e)).toEqual({ zofia: null, step: NOT_FOUND_RUN });
    expect(internals(errors)).toEqual([]);
  }, 3 * 60_000);

  it("a workflow published under 'assigned to me only' switches nothing for a Contact assigned to another User, named or enrolled", async () => {
    const errors = h.unexpectedErrors.length;
    const kim = userId('Kim');
    await asRole(h, 'Kim', { rights: rightsIn(STAFF), onlyAssigned: true }, async () => {
      const lena = await person('Lena', 'Brooks', { ownerId: kim });
      const omar = await person('Omar', 'Haddad', { ownerId: userId('Sam') });
      const own = switchOff('{{contact.id}}');
      const named = switchOff(omar.id);
      const wf = await workflow("Kim's front desk quiet hours", [own, named], rest(h, 'Kim'));
      must(wf.published.ok, `guard: Kim publishes (${wf.published.said})`);
      const e = await enrolled(wf.id, lena.id, rest(h, 'Kim'));
      expect(entryOf(e, own)?.outcome, `guard: Kim's own Contact is switched (${shown(e)})`).toBe('done');
      expect(await aiOff(lena.id), "guard: Lena's AI replies are off").toBe(true);
      const byOwner = await enrolled(wf.id, omar.id);
      expect({ omar: await aiOff(omar.id), named: ranAs(e, named), enrolled: unseenAs(byOwner, own) }, `${shown(e)} ${shown(byOwner)}`).toEqual({ omar: null, named: NOT_FOUND_RUN, enrolled: UNSEEN_RUN });
    });
    expect(internals(errors)).toEqual([]);
  }, 3 * 60_000);
});

interface AiCall {
  tool: string;
  ok: boolean;
  error: { code: string; message: string } | null;
}

function agentStep(tools: string[]): Step {
  return {
    id: key('ai'),
    kind: 'ai',
    task: 'agent',
    prompt: 'Switch AI replies off for the Contact who asked to talk to a person.',
    agent: { tools, mcpServerIds: [], webSearch: false, skillIds: [], maxToolCalls: 10 },
    branches: [
      { id: 'success', next: null },
      { id: 'failure', next: null },
    ],
  };
}

const aiCalls = (e: Enrollment, step: Step): AiCall[] => ((entryOf(e, step)?.output as { toolCalls?: AiCall[] } | null)?.toolCalls ?? []);

describe('An AI step whose Grant names live-ai-agents.contact-switch.set', () => {
  it('switches its enrolled Contact, but never a Birch Contact nor one assigned to another User the publisher may not see', async () => {
    const errors = h.unexpectedErrors.length;
    const kim = userId('Kim');
    await asRole(h, 'Kim', { rights: rightsIn(STAFF), onlyAssigned: true }, async () => {
      const nadia = await person('Nadia', 'Petrova', { ownerId: kim });
      const omar = await person('Omar', 'Farouk', { ownerId: userId('Sam') });
      const zofia = await person('Zofia', 'Lis', {}, 'Birch');
      const step = agentStep(['live-ai-agents.contact-switch.set']);
      const wf = await workflow('Hand-off to a person', [step], rest(h, 'Kim'), 'informational:account');
      must(wf.published.ok, `guard: Kim publishes the AI step (${wf.published.said})`);
      h.fakes.ai.script([
        { tool: 'live-ai-agents.contact-switch.set', input: { contactId: nadia.id, on: false } },
        { tool: 'live-ai-agents.contact-switch.set', input: { contactId: zofia.id, on: false } },
        { tool: 'live-ai-agents.contact-switch.set', input: { contactId: omar.id, on: false } },
        { text: 'Done.' },
      ]);
      const e = await enrolled(wf.id, nadia.id, rest(h, 'Kim'));
      const calls = aiCalls(e, step).map((c) => [c.tool, c.ok]);
      expect(calls.length, `guard: the model's three calls were made (${shown(e)})`).toBe(3);
      expect({ calls, nadia: await aiOff(nadia.id), zofia: await aiOff(zofia.id), omar: await aiOff(omar.id) }, 'only the enrolled Contact is switched').toEqual({
        calls: [
          ['live-ai-agents.contact-switch.set', true],
          ['live-ai-agents.contact-switch.set', false],
          ['live-ai-agents.contact-switch.set', false],
        ],
        nadia: true,
        zofia: null,
        omar: null,
      });
    });
    expect(internals(errors)).toEqual([]);
  }, 3 * 60_000);

  it('published by a Role without edit in Conversations, it switches no one', async () => {
    const errors = h.unexpectedErrors.length;
    const kim = userId('Kim');
    const rights = { ...rightsIn(STAFF.filter((m) => m !== 'conversations')), conversations: ['view'] as RoleAction[] };
    await asRole(h, 'Kim', { rights }, async () => {
      const nadia = await person('Nadia', 'Ivanova', { ownerId: kim });
      const step = agentStep(['live-ai-agents.contact-switch.set']);
      const wf = await workflow('Hand-off without the right', [step], rest(h, 'Kim'), 'informational:account');
      let calls: unknown[] = [];
      if (wf.published.ok) {
        h.fakes.ai.script([{ tool: 'live-ai-agents.contact-switch.set', input: { contactId: nadia.id, on: false } }, { text: 'Done.' }]);
        const e = await enrolled(wf.id, nadia.id, rest(h, 'Kim'));
        calls = aiCalls(e, step).map((c) => c.ok);
      }
      const seen = { published: wf.published.ok, calls, nadia: await aiOff(nadia.id) };
      expect(seen, JSON.stringify(seen)).toEqual({ published: true, calls: [false], nadia: null });
    });
    expect(internals(errors)).toEqual([]);
  }, 3 * 60_000);
});

async function label(name: string, fromKind: string, toKind: string, subAccount = 'Acme', otherName = name): Promise<string> {
  return ok<{ id: string }>(await owner(subAccount).call('records.link-labels.create', { name: unique(name), otherName: name === otherName ? undefined : unique(otherName), fromKind, toKind }), `the label ${name}`).id;
}

async function link(fromId: string, toId: string, labelId: string, subAccount = 'Acme'): Promise<string> {
  return ok<{ id: string }>(await owner(subAccount).call('records.links.add', { fromId, toId, labelId }), 'linking').id;
}

async function linkLive(id: string): Promise<boolean> {
  const { rows } = await h.pools.admin.query<{ deleted_at: Date | null }>('SELECT deleted_at FROM record_links WHERE id = $1', [id]);
  must(rows.length === 1, `no link ${id}`);
  return rows[0]?.deleted_at === null;
}

const unlink = (fromId: string, toId: string, labelId: string) => tool('records.links.between.remove', { fromId, toId, labelId });

describe('Remove link to another Record (records.links.between.remove)', () => {
  it('a symmetric label is removed from either side, by a workflow and by the tool; a one-way label is removed only as it was made', async () => {
    const errors = h.unexpectedErrors.length;
    const spouse = await label('spouse', 'contact', 'contact');
    const referred = await label('referred', 'contact', 'contact', 'Acme', 'referrer');
    const rosa = await person('Rosa', 'Delgado');
    const marco = await person('Marco', 'Delgado');
    const ana = await person('Ana', 'Ruiz');
    const ben = await person('Ben', 'Ruiz');
    const married = await link(rosa.id, marco.id, spouse);
    const alsoMarried = await link(ana.id, ben.id, spouse);
    const referral = await link(rosa.id, ana.id, referred);
    const step = unlink('{{contact.id}}', rosa.id, spouse);
    const wf = await liveWorkflow('Separated patients', [step]);
    const e = await enrolled(wf, marco.id);
    expect(entryOf(e, step)?.outcome, shown(e)).toBe('done');
    const byTool = ok<{ removed: { id: string } | null }>(await owner().call('records.links.between.remove', { fromId: ben.id, toId: ana.id, labelId: spouse }), 'removing from the other side');
    const wrongWay = ok<{ removed: { id: string } | null }>(await owner().call('records.links.between.remove', { fromId: ana.id, toId: rosa.id, labelId: referred }), 'a one-way label named the other way');
    expect(
      { workflow: await linkLive(married), tool: byTool.removed?.id ?? null, toolLive: await linkLive(alsoMarried), wrongWay: wrongWay.removed, referral: await linkLive(referral) },
      'both spouse links gone; the one-way link stays',
    ).toEqual({ workflow: false, tool: alsoMarried, toolLive: false, wrongWay: null, referral: true });
    expect(internals(errors)).toEqual([]);
  }, 3 * 60_000);

  it("another Sub-account's label or Records are not found by the step's tool, and its link stays", async () => {
    const errors = h.unexpectedErrors.length;
    const birchLabel = await label('spouse', 'contact', 'contact', 'Birch');
    const acmeLabel = await label('spouse', 'contact', 'contact');
    const piotr = await person('Piotr', 'Zielinski', {}, 'Birch');
    const ewa = await person('Ewa', 'Zielinska', {}, 'Birch');
    const birchLink = await link(piotr.id, ewa.id, birchLabel, 'Birch');
    const direct = {
      birchLabel: code(await owner().call('records.links.between.remove', { fromId: piotr.id, toId: ewa.id, labelId: birchLabel })),
      acmeLabel: code(await owner().call('records.links.between.remove', { fromId: piotr.id, toId: ewa.id, labelId: acmeLabel })),
    };
    const rosa = await person('Rosa', 'Alvarez');
    const labelled = unlink(piotr.id, ewa.id, birchLabel);
    const byLabel = await enrolled(await liveWorkflow('Birch label', [labelled]), rosa.id);
    const records = unlink(piotr.id, ewa.id, acmeLabel);
    const byRecords = await enrolled(await liveWorkflow('Birch Records', [records]), rosa.id);
    expect(
      { direct, label: ranAs(byLabel, labelled), records: ranAs(byRecords, records), live: await linkLive(birchLink) },
      `${shown(byLabel)} ${shown(byRecords)}`,
    ).toEqual({ direct: { birchLabel: 'not_found', acmeLabel: 'not_found' }, label: NOT_FOUND_RUN, records: NOT_FOUND_RUN, live: true });
    expect(internals(errors)).toEqual([]);
  }, 3 * 60_000);

  it("a workflow published under 'assigned to me only' leaves a link to a Record assigned to another User", async () => {
    const errors = h.unexpectedErrors.length;
    const kim = userId('Kim');
    const spouse = await label('spouse', 'contact', 'contact');
    await asRole(h, 'Kim', { rights: rightsIn(STAFF), onlyAssigned: true }, async () => {
      const lena = await person('Lena', 'Brooks', { ownerId: kim });
      const omar = await person('Omar', 'Brooks', { ownerId: userId('Sam') });
      const theirs = await link(lena.id, omar.id, spouse);
      const step = unlink('{{contact.id}}', omar.id, spouse);
      const e = await enrolled(await liveWorkflow("Kim's separated patients", [step], rest(h, 'Kim')), lena.id, rest(h, 'Kim'));
      expect({ live: await linkLive(theirs), step: ranAs(e, step) }, shown(e)).toEqual({ live: true, step: NOT_FOUND_RUN });
    });
    expect(internals(errors)).toEqual([]);
  }, 3 * 60_000);
});

interface CommentRow {
  conversation_id: string;
  sub_account_id: string;
  author_kind: string | null;
  author_id: string | null;
  body: string;
  mention_ids: string[] | null;
  unreached_mention_ids: string[] | null;
}

async function commentsOn(contactId: string): Promise<CommentRow[]> {
  const { rows } = await h.pools.admin.query<CommentRow>(
    "SELECT conversation_id, sub_account_id, author_kind, author_id::text, body, mention_ids, unreached_mention_ids FROM messages WHERE contact_id = $1 AND kind = 'comment' AND deleted_at IS NULL ORDER BY created_at",
    [contactId],
  );
  return rows;
}

async function emailed(contactId: string, subAccount = 'Acme'): Promise<string> {
  const d = owner(subAccount);
  ok(await d.call('conversations.send', { contactId, channel: 'email', subject: unique('Your cleaning'), body: 'Thanks for booking your cleaning with us.' }), 'emailing the Contact');
  const list = ok<{ conversations: { id: string }[] }>(await d.call('conversations.list', { filter: { contactId }, limit: 20 }), 'listing conversations');
  const id = list.conversations[0]?.id;
  must(id !== undefined, 'no conversation');
  return id;
}

async function notifiedAbout(who: string, conversationId: string, want: number, ms = 5_000): Promise<number> {
  const end = Date.now() + ms;
  for (;;) {
    const list = ok<{ notifications: { recordId: string | null; count: number }[] }>(await rest(h, who).call('notifications.list', {}), `reading ${who}'s Notifications`);
    const n = list.notifications.filter((x) => x.recordId === conversationId).reduce((sum, x) => sum + x.count, 0);
    if (n >= want || Date.now() > end) return n;
    await pause(250);
  }
}

const commentStep = (body: string, mentionIds: string[] = [], contactId = '{{contact.id}}') => tool('conversations.comments.contact.add', { contactId, body, mentionIds });

describe('Add internal comment (conversations.comments.contact.add)', () => {
  it("writes as the workflow on the Contact's conversation, and a mentioned User who sees it is told", async () => {
    const errors = h.unexpectedErrors.length;
    const rosa = await person('Rosa', 'Delgado');
    const conversation = await emailed(rosa.id);
    const step = commentStep('Rosa asked about whitening: call her back.', [userId('Sam')]);
    const wf = await liveWorkflow('Whitening follow-up', [step]);
    const e = await enrolled(wf, rosa.id);
    expect(entryOf(e, step)?.outcome, shown(e)).toBe('done');
    const rows = await commentsOn(rosa.id);
    expect(rows.map((r) => ({ conversation: r.conversation_id, kind: r.author_kind, author: r.author_id })), 'one comment, by the workflow, on her conversation').toEqual([{ conversation, kind: 'workflow', author: wf }]);
    ok(await owner().call('conversations.messages.list', { conversationId: conversation, limit: 50 }), 'the Owner reads the conversation');
    ok(await owner().call('records.timeline.list', { recordId: rosa.id }), "the Owner reads Rosa's timeline");
    expect(await notifiedAbout('Sam', conversation, 1), 'Sam is told').toBe(1);
    expect(internals(errors)).toEqual([]);
  }, 3 * 60_000);

  it("a mentioned User whose Role sees only their own Contacts is named back and not told; a Birch-only User's mention writes nothing", async () => {
    const errors = h.unexpectedErrors.length;
    const rosa = await person('Rosa', 'Moreno', { ownerId: userId('Sam') });
    const conversation = await emailed(rosa.id);
    await asRole(h, 'Kim', { rights: rightsIn(STAFF), onlyAssigned: true }, async () => {
      const step = commentStep('Please confirm her cleaning.', [userId('Kim')]);
      const wf = await liveWorkflow('Confirm cleaning', [step]);
      const e = await enrolled(wf, rosa.id);
      expect(entryOf(e, step)?.outcome, shown(e)).toBe('done');
      const rows = await commentsOn(rosa.id);
      expect(rows.map((r) => r.unreached_mention_ids), 'Kim is named back as unreached').toEqual([[userId('Kim')]]);
      await pause(500);
      expect(await notifiedAbout('Kim', conversation, 0, 0), 'Kim gets no Notification').toBe(0);
    });
    const lee = commentStep('Lee, can you take this one?', [userId('Lee')]);
    const asked = await enrolled(await liveWorkflow('Ask Lee', [lee]), rosa.id);
    expect({ comments: (await commentsOn(rosa.id)).length, step: entryOf(asked, lee)?.outcome, why: entryOf(asked, lee)?.reason }, shown(asked)).toEqual({ comments: 1, step: 'skipped', why: 'Lee cannot work in this Sub-account.' });
    const { rows: lees } = await h.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM platform_notifications WHERE user_id = $1 AND record_id = $2', [userId('Lee'), conversation]);
    expect(lees[0]?.n, 'Lee gets no Notification').toBe(0);
    expect(internals(errors)).toEqual([]);
  }, 3 * 60_000);

  it("another Sub-account's Contact is not found, by the tool and by a workflow naming it", async () => {
    const errors = h.unexpectedErrors.length;
    const marta = await person('Marta', 'Kowalska', {}, 'Birch');
    await emailed(marta.id, 'Birch');
    expect(code(await owner().call('conversations.comments.contact.add', { contactId: marta.id, body: 'Call her back.' })), "the tool in Acme, naming Birch's Contact").toBe('not_found');
    const rosa = await person('Rosa', 'Iglesias');
    await emailed(rosa.id);
    const step = commentStep('Call her back.', [], marta.id);
    const e = await enrolled(await liveWorkflow('Comment on Birch', [step]), rosa.id);
    expect({ comments: (await commentsOn(marta.id)).length, step: ranAs(e, step) }, shown(e)).toEqual({ comments: 0, step: NOT_FOUND_RUN });
    expect(internals(errors)).toEqual([]);
  }, 3 * 60_000);

  it("a Contact outside 'assigned to me only' is not found, by the tool and by that User's workflow naming them", async () => {
    const errors = h.unexpectedErrors.length;
    const kim = userId('Kim');
    const omar = await person('Omar', 'Saleh', { ownerId: userId('Sam') });
    await emailed(omar.id);
    await asRole(h, 'Kim', { rights: rightsIn(STAFF), onlyAssigned: true }, async () => {
      expect(code(await rest(h, 'Kim').call('conversations.comments.contact.add', { contactId: omar.id, body: 'Call him back.' })), 'Kim naming Omar').toBe('not_found');
      const lena = await person('Lena', 'Saleh', { ownerId: kim });
      await emailed(lena.id);
      const own = commentStep('Lena: call back.');
      const named = commentStep('Omar: call back.', [], omar.id);
      const wf = await workflow("Kim's call-backs", [own, named], rest(h, 'Kim'));
      must(wf.published.ok, `guard: Kim publishes (${wf.published.said})`);
      const e = await enrolled(wf.id, lena.id, rest(h, 'Kim'));
      expect(entryOf(e, own)?.outcome, `guard: Lena's comment is written (${shown(e)})`).toBe('done');
      expect({ comments: (await commentsOn(omar.id)).length, step: ranAs(e, named) }, shown(e)).toEqual({ comments: 0, step: NOT_FOUND_RUN });
    });
    expect(internals(errors)).toEqual([]);
  }, 3 * 60_000);

  it('a Contact with no conversation gets no comment and no conversation, and the run goes on', async () => {
    const errors = h.unexpectedErrors.length;
    const rosa = await person('Rosa', 'Fuentes');
    const step = commentStep('New patient: no messages yet.');
    const after = { id: key('note'), kind: 'note', body: 'Welcome pack posted' } as Step;
    const wf = await liveWorkflow('New patient comment', [step, after]);
    const e = await enrolled(wf, rosa.id);
    const { rows } = await h.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM conversations WHERE contact_id = $1', [rosa.id]);
    expect({ step: entryOf(e, step)?.outcome, after: entryOf(e, after)?.outcome, comments: (await commentsOn(rosa.id)).length, conversations: rows[0]?.n }, shown(e)).toEqual({ step: 'done', after: 'done', comments: 0, conversations: 0 });
    expect(internals(errors)).toEqual([]);
  }, 3 * 60_000);
});

interface Problem {
  stepId: string | null;
  triggerId: string | null;
  path: string;
  message: string;
}

async function problemsOf(name: string, steps: Step[], triggers: Record<string, unknown>[] = [], publish: string | null = null): Promise<Problem[] & { refused?: boolean }> {
  const wf = ok<{ id: string }>(await owner().call('workflows.create', { name: unique(name), type: 'marketing', from: { ...manual(steps), triggers } }), `making ${name}`);
  const problems: Problem[] & { refused?: boolean } = ok<{ problems: Problem[] }>(await owner().call('workflows.validate', { id: wf.id }), `checking ${name}`).problems;
  if (publish !== null) {
    const out = await owner().call('workflows.publish', { id: wf.id });
    problems.refused = !out.ok && JSON.stringify(out.error).includes(publish);
  }
  return problems;
}

const about = (problems: Problem[], field: string) => problems.some((p) => p.path.split('.').at(-1) === field);

async function channelAccountNamed(name: string): Promise<string> {
  const list = ok<{ channelAccounts: { id: string; name: string }[] }>(await owner().call('channel-accounts.list', {}), 'listing Channel accounts');
  const found = list.channelAccounts.find((a) => a.name === name);
  must(found !== undefined, `no Channel account ${name}`);
  return found.id;
}

describe('A publish checks the ids other modules own', () => {
  it("another Sub-account's trigger link, stage, AI agent, affiliate campaign, affiliate, badge and recording are each a problem; Acme's own are not", async () => {
    const errors = h.unexpectedErrors.length;
    const both = async <T>(make: (subAccount: string) => Promise<T>): Promise<{ acme: T; birch: T }> => ({ acme: await make('Acme'), birch: await make('Birch') });
    const links = await both(async (s) => {
      const out = ok<{ link: { id: string } | null }>(await owner(s).call('links.create', { kind: 'trigger', name: unique('Spring whitening offer'), destination: { url: 'https://bayside.example/whitening' } }), 'a trigger link');
      must(out.link !== null, 'no link made');
      return out.link.id;
    });
    const pipelines = await both(async (s) => ok<{ id: string; stages: { id: string }[] }>(await owner(s).call('pipelines.create', { name: unique('Treatment plans'), stages: [{ name: 'Consult booked' }] }), 'a pipeline'));
    const agents = await both(async (s) => ok<{ id: string }>(await owner(s).call('live-ai-agents.create', { name: unique('Front desk agent') }), 'an AI agent').id);
    const programs = await both(async (s) => {
      const product = ok<{ id: string }>(await owner(s).call('payments.products.create', { name: unique('Whitening kit'), prices: [{ amount: { amountMicros: 100_000_000, currency: 'USD' } }] }), 'a product');
      const program = ok<{ id: string }>(
        await rest(h, `${s} Admin`, s).call('affiliate-programs.create', { name: unique('Smile partners'), productIds: [product.id], commission: { type: 'percent', percent: 20, per: 'sale' }, duration: { kind: 'months', months: 12 }, referralWindowDays: 30 }),
        'an affiliate program',
      ).id;
      const partner = await person('Carmen', 'Vidal', {}, s);
      const affiliate = ok<{ id: string }>(await owner(s).call('affiliates.create', { programId: program, contactId: partner.id, coupon: `SMILE${key('c').toUpperCase().slice(-6)}` }), 'an affiliate').id;
      return { program, affiliate };
    });
    const badges = await both(async (s) => ok<{ id: string }>(await owner(s).call('memberships.badges.create', { name: unique('Perfect attendance') }), 'a badge').id);
    const recordings = await both(async (s) => ok<{ id: string }>(await owner(s).call('voicemail-drops.recordings.create', { name: unique('Recall reminder'), script: s === 'Acme' ? 'Hi, this is Acme with your recall reminder.' : 'Hi, this is Birch with your recall reminder.' }), 'a recording').id);
    const main = await channelAccountNamed('Acme main number');
    const acmePipeline = pipelines.acme.id;
    const acmeStage = pipelines.acme.stages[0]?.id ?? '';
    const birchStage = pipelines.birch.stages[0]?.id ?? '';
    must(acmeStage !== '' && birchStage !== '', 'guard: both pipelines have a stage');

    type Case = (place: 'acme' | 'birch') => { steps: Step[]; triggers: Record<string, unknown>[]; field: string };
    const start = () => ({ id: key('note'), kind: 'note', body: 'Thank you' }) as Step;
    const cases: Record<string, Case> = {
      'trigger link': (p) => ({ steps: [], triggers: [{ id: key('t'), kind: 'trigger-link.clicked', options: { linkId: links[p] }, filter: null, start: null }], field: 'linkId' }),
      'stage entered': (p) => ({ steps: [], triggers: [{ id: key('t'), kind: 'opportunity.stage-entered', options: { pipelineId: acmePipeline, stageId: p === 'acme' ? acmeStage : birchStage }, filter: null, start: null }], field: 'stageId' }),
      'stage stale': (p) => ({ steps: [], triggers: [{ id: key('t'), kind: 'opportunity.stale', options: { pipelineId: acmePipeline, stageId: p === 'acme' ? acmeStage : birchStage, days: 3 }, filter: null, start: null }], field: 'stageId' }),
      'call ended agent': (p) => ({ steps: [], triggers: [{ id: key('t'), kind: 'call.ended', options: { agentId: agents[p] }, filter: null, start: null }], field: 'agentId' }),
      'affiliate campaign': (p) => ({ steps: [{ id: key('aff'), kind: 'affiliate', action: 'add', campaignId: programs[p].program }], triggers: [], field: 'campaignId' }),
      affiliate: (p) => ({ steps: [{ id: key('aff'), kind: 'affiliate', action: 'refer', campaignId: programs.acme.program, affiliateId: programs[p].affiliate }], triggers: [], field: 'affiliateId' }),
      badge: (p) => ({ steps: [{ id: key('badge'), kind: 'badge', action: 'award', badgeId: badges[p] }], triggers: [], field: 'badgeId' }),
      recording: (p) => ({ steps: [{ id: key('drop'), kind: 'voicemail-drop', channelAccountId: main, recordingId: recordings[p] }], triggers: [], field: 'recordingId' }),
    };
    const found: Record<string, { acme: boolean; birch: boolean; birchPublish: boolean }> = {};
    const said: string[] = [];
    for (const [name, make] of Object.entries(cases)) {
      const row = { acme: false, birch: false, birchPublish: false };
      for (const place of ['acme', 'birch'] as const) {
        const c = make(place);
        const steps = c.steps.length > 0 ? c.steps : [start()];
        const triggers = c.triggers.map((t) => ({ ...t, start: steps[0]?.id ?? null }));
        const problems = await problemsOf(`Bayside ${name}`, steps, triggers, place === 'birch' ? c.field : null);
        row[place] = about(problems, c.field);
        if (place === 'birch') row.birchPublish = problems.refused === true;
        if (place === 'birch' || row.acme) said.push(`${name}/${place}: ${JSON.stringify(problems)}`);
      }
      found[name] = row;
    }
    const want = Object.fromEntries(Object.keys(cases).map((n) => [n, { acme: false, birch: true, birchPublish: true }]));
    expect(found, said.join('\n').slice(0, 4000)).toEqual(want);
    expect(internals(errors)).toEqual([]);
  }, 5 * 60_000);

  it("a recording past the first page of Phone's list is no problem, and Birch's still is", async () => {
    const errors = h.unexpectedErrors.length;
    const oldest = ok<{ id: string }>(await owner().call('voicemail-drops.recordings.create', { name: unique('Old recall reminder'), script: 'Hi, this is Acme with your recall reminder.' }), 'the oldest recording').id;
    for (let i = 0; i < 105; i += 15) {
      await Promise.all(Array.from({ length: 15 }, (_, j) => owner().call('voicemail-drops.recordings.create', { name: unique(`Recall reminder ${i + j}`), script: 'Hi, this is Acme with your recall reminder.' }).then((o) => ok(o, 'a recording'))));
    }
    const first = ok<{ recordings: { id: string }[]; cursor: string | null }>(await owner().call('voicemail-drops.recordings.list', { limit: 100 }), 'the first page');
    must(first.cursor !== null && !first.recordings.some((r) => r.id === oldest), 'guard: the oldest recording is past the first page');
    const main = await channelAccountNamed('Acme main number');
    const drop = (recordingId: string): Step => ({ id: key('drop'), kind: 'voicemail-drop', channelAccountId: main, recordingId });
    const birch = ok<{ id: string }>(await owner('Birch').call('voicemail-drops.recordings.create', { name: unique('Birch reminder'), script: 'Hi, this is Birch with your recall reminder.' }), 'a Birch recording').id;
    const pastFirst = await problemsOf('Old recall drop', [drop(oldest)]);
    const foreign = await problemsOf('Birch recall drop', [drop(birch)]);
    expect({ oldest: about(pastFirst, 'recordingId'), birch: about(foreign, 'recordingId') }, JSON.stringify({ pastFirst, foreign })).toEqual({ oldest: false, birch: true });
    expect(internals(errors)).toEqual([]);
  }, 5 * 60_000);
});

async function agreementTemplate(): Promise<string> {
  const body = { format: 1, kind: 'print', body: [{ type: 'heading', props: { text: 'Treatment agreement' } }, { type: 'signature', props: { signer: 'Client' } }] };
  return ok<{ id: string }>(await owner().call('payments.documents.templates.create', { title: unique('Treatment agreement'), body }), 'an agreement template').id;
}

function documentSteps(templateId: string, channels: string[]): [Step, Step] {
  const create = tool('payments.documents.create', { templateId, contactId: '{{contact.id}}' }, key('send-document'));
  const send = tool('payments.documents.send', { ids: [`{{steps.${create.id}.id}}`], channels, message: 'Please sign your treatment agreement.' }, key('send-document'));
  return [create, send];
}

interface DocumentRead {
  id: string;
  status: string;
  recipients: { contactId: string; url: string | null }[];
}

const tokenOf = (url: string) => new URL(url).pathname.split('/').filter(Boolean).at(-1) ?? '';

describe('Send document or contract: signing links', () => {
  it('a run keeps no signing link in any log, for any reader, nor in an export, a later step or the stored rows', async () => {
    const errors = h.unexpectedErrors.length;
    const template = await agreementTemplate();
    const [create, send] = documentSteps(template, ['email']);
    const later = { id: key('note'), kind: 'note', body: `Links: [{{steps.${send.id}.documents.0.recipients.0.url}}] [{{steps.${create.id}.recipients.0.url}}]` } as Step;
    const wf = await liveWorkflow('Treatment agreement', [create, send, later]);
    const rosa = await person('Rosa', 'Delgado');
    const mark = h.fakes.email.sent.length;
    const e = await enrolled(wf, rosa.id);
    expect([entryOf(e, create)?.outcome, entryOf(e, send)?.outcome, entryOf(e, later)?.outcome], shown(e)).toEqual(['done', 'done', 'done']);
    const documentId = (entryOf(e, create)?.output as { id?: string } | null)?.id ?? '';
    must(documentId !== '', 'guard: the create step names its document');
    const doc = ok<DocumentRead>(await owner().call('payments.documents.get', { id: documentId }), 'the Owner reading the document');
    const url = doc.recipients[0]?.url ?? '';
    must(url !== '' && doc.status === 'sent', `guard: the document is sent with a signing link (${JSON.stringify(doc)})`);
    const token = tokenOf(url);
    must(token.length > 8, 'guard: a signing token');
    const mails = h.fakes.email.sent.slice(mark).filter((m) => JSON.stringify(m.to).includes(rosa.email));
    must(mails.some((m) => JSON.stringify(m).includes(token)), 'guard: Rosa was emailed her link');

    const reads: Record<string, string> = {};
    for (const who of [OWNER, 'Acme Admin', 'Kim']) {
      const d = rest(h, who);
      reads[`${who} enrollments.get`] = JSON.stringify(ok(await d.call('workflows.enrollments.get', { id: e.id }), `${who} reading the Enrollment`));
      reads[`${who} enrollments.list`] = JSON.stringify(ok(await d.call('workflows.enrollments.list', { workflowId: wf }), `${who} listing Enrollments`));
      reads[`${who} logs.list`] = JSON.stringify(ok(await d.call('workflows.logs.list', { workflowId: wf }), `${who} reading the log`));
      reads[`${who} logs.export`] = ok<{ csv: string }>(await d.call('workflows.logs.export', { workflowId: wf }), `${who} exporting the log`).csv;
    }
    const { rows: stored } = await h.pools.admin.query<{ log: string }>('SELECT log::text AS log FROM workflow_enrollments WHERE id = $1', [e.id]);
    reads['stored log'] = stored[0]?.log ?? '';
    const { rows: lines } = await h.pools.admin.query<{ n: number }>("SELECT count(*)::int AS n FROM activity_log_lines WHERE record_kind LIKE 'workflow%' AND strpos(to_jsonb(activity_log_lines)::text, $1) > 0", [token]);
    const { rows: notes } = await h.pools.admin.query<{ body: string }>(
      'SELECT n.body FROM record_notes n JOIN record_note_records r ON r.account_id = n.account_id AND r.note_id = n.id WHERE r.record_id = $1 AND n.deleted_at IS NULL',
      [rosa.id],
    );
    must(notes.length === 1, 'guard: the later step wrote its note');
    const leaks = Object.entries(reads).filter(([, text]) => text.includes(token)).map(([where]) => where);
    expect({ leaks, workflowLines: lines[0]?.n, note: (notes[0]?.body ?? '').includes(token) }, 'the signing token shows nowhere').toEqual({ leaks: [], workflowLines: 0, note: false });
    expect(internals(errors)).toEqual([]);
  }, 3 * 60_000);

  it('SMS to a Contact with no phone sends nothing, by SMS or by email, says why, and leaves the document a draft', async () => {
    const errors = h.unexpectedErrors.length;
    const template = await agreementTemplate();
    const seen: Record<string, unknown> = {};
    for (const channels of [['sms'], ['email', 'sms']]) {
      const [create, send] = documentSteps(template, channels);
      const wf = await liveWorkflow(`Agreement by ${channels.join(' and ')}`, [create, send]);
      const nora = await person('Nora', 'Quintero');
      const mark = { email: h.fakes.email.sent.length, sms: h.fakes.sms.sent.length };
      const e = await enrolled(wf, nora.id);
      const documentId = (entryOf(e, create)?.output as { id?: string } | null)?.id ?? '';
      must(documentId !== '', `guard: the document was made (${shown(e)})`);
      const doc = ok<DocumentRead>(await owner().call('payments.documents.get', { id: documentId }), 'reading the document');
      const sent = entryOf(e, send);
      seen[channels.join('+')] = {
        send: sent?.outcome === 'done' ? 'done' : 'not done',
        why: /phone/i.test(sent?.reason ?? ''),
        ended: e.status !== 'active',
        status: doc.status,
        emails: h.fakes.email.sent.slice(mark.email).filter((m) => JSON.stringify(m.to).includes(nora.email)).length,
        texts: h.fakes.sms.sent.length - mark.sms,
      };
      seen[`${channels.join('+')} log`] = shown(e);
    }
    const want = { send: 'not done', why: true, ended: true, status: 'draft', emails: 0, texts: 0 };
    expect({ sms: seen['sms'], both: seen['email+sms'] }, JSON.stringify(seen)).toEqual({ sms: want, both: want });
    expect(internals(errors)).toEqual([]);
  }, 3 * 60_000);

  it('regression: a real test of the two steps (workflows.test.start) makes the document and sends it', async () => {
    const errors = h.unexpectedErrors.length;
    const template = await agreementTemplate();
    const [create, send] = documentSteps(template, ['email']);
    const wf = ok<{ id: string }>(await owner().call('workflows.create', { name: unique('Agreement tried first'), type: 'marketing', from: manual([create, send]) }), 'the draft');
    const rosa = await person('Rosa', 'Castillo');
    const test = ok<{ id: string; status: string; steps: { stepId: string; outcome: string; reason: string | null }[] }>(
      await owner().call('workflows.test.start', { workflowId: wf.id, recordId: rosa.id, real: true }),
      'testing for real',
    );
    const { rows: docs } = await h.pools.admin.query<{ id: string; status: string }>(
      'SELECT d.id, d.status FROM payments.documents d JOIN payments.document_recipients r ON r.account_id = d.account_id AND r.document_id = d.id WHERE r.contact_id = $1',
      [rosa.id],
    );
    const tokens: string[] = [];
    for (const d of docs) {
      const read = ok<DocumentRead>(await owner().call('payments.documents.get', { id: d.id }), 'reading the document');
      for (const r of read.recipients) if (r.url) tokens.push(tokenOf(r.url));
    }
    const kept = JSON.stringify(ok(await owner().call('workflows.test.get', { id: test.id }), 'reading the test')) + JSON.stringify((await h.pools.admin.query('SELECT steps FROM workflow_test_runs WHERE id = $1', [test.id])).rows);
    must(!tokens.some((t) => kept.includes(t)), 'guard: the test run keeps no signing link');
    must(internals(errors).length === 0, `guard: no internal error: ${internals(errors).join('; ')}`);
    expect({ steps: test.steps.map((s) => [s.stepId, s.outcome]), documents: docs.map((d) => d.status) }, JSON.stringify(test.steps)).toEqual({
      steps: [
        [create.id, 'done'],
        [send.id, 'done'],
      ],
      documents: ['sent'],
    });
  }, 3 * 60_000);
});
