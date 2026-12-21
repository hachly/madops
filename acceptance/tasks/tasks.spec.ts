// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import type { BindingFile, Bindings } from '../../tests/src/acceptance/types.ts';
import { ASSIGNED_CRM,
  ADMIN, BIRCH_ADMIN, MISSING, day, OWNER, R, T, ada, call, done, forbidden, lastEntry, loggedBy, loggedByAssistant, mentions, only, refused, rest, sameRefusal,
  O, opportunity, pipeline, poll, shaped, stage, surfaces, task, undoLast, userId, withRole, without,
} from '../_support/crm.ts';
import { W, chain, enrollment, enrollmentsOf, key, live, trigger, type Step } from '../_support/workflows.ts';
import { at, beforeAfter, instant, countTitled, getTask, notices, taskHidden, tasksWhere, untilNext } from './helpers.ts';
import { ASK_TOOLS, askFor, callsOf, loggedByInApp } from '../_support/ai-gateway.ts';
import { funded } from '../_support/email.ts';

export const uses: BindingFile['uses'] = {
  'tasks.complete.ac2': ['contacts.create', 'pipelines.create', 'opportunities.create', 'opportunities.get', 'workflows.create', 'workflows.publish', 'tasks.complete'],
  'tasks.create.ac1': ['contacts.create', 'tasks.list', 'notifications.list', 'records.timeline.list'],
  'tasks.create.ac2': ['tasks.list'],
  'tasks.create.ac3': ['tasks.list'],
  'tasks.create.ac4': ['tasks.list'],
  'tasks.create.ac5': ['tasks.get'],
  'tasks.create.ac6': ['tasks.list'],
  'tasks.create.ac8': ['tasks.get', 'tasks.list', 'activity-log.undo'],
  'tasks.update.ac1': ['tasks.create', 'tasks.list', 'notifications.list'],
  'tasks.update.ac2': ['tasks.create', 'tasks.get'],
  'tasks.update.ac3': ['tasks.create', 'tasks.get'],
  'tasks.update.ac4': ['tasks.create', 'tasks.get'],
  'tasks.update.ac5': ['tasks.create', 'tasks.get'],
  'tasks.update.ac6': ['tasks.create', 'tasks.get', 'activity-log.undo'],
  'tasks.complete.ac1': ['tasks.create', 'tasks.list'],
  'tasks.complete.ac3': ['tasks.create', 'tasks.get'],
  'tasks.complete.ac4': ['tasks.create', 'tasks.get'],
  'tasks.complete.ac5': ['tasks.create', 'tasks.get', 'tasks.list', 'activity-log.undo'],
  'tasks.complete.ac6': ['tasks.create'],
  'tasks.create.ac7': [...ASK_TOOLS, 'contacts.create', 'tasks.create', 'tasks.get'],
};


export default {
  'tasks.complete.ac2': async ({ h, expect }) => {
    const p = await pipeline(h, expect, 'Sales');
    const a = await ada(h, expect);
    const deal = await opportunity(h, expect, p, 'New', { name: 'Ada website', contactId: a.id });
    const toProposal = { id: key('opp'), kind: 'opportunity', pipelineId: p.id, stageId: stage(p, 'Proposal') } as Step;
    const wf = await live(h, expect, 'Quote sent', chain([trigger(W.TRIGGERS.taskCompleted)], [toProposal]));
    const t = await task(h, expect, 'Send quote', { recordIds: [a.id], assigneeIds: [userId(h, 'Sam')] });
    await done(expect, rest(h, 'Sam'), T.TaskComplete, { id: t.id }, "completing 'Send quote'");
    const moved = await poll(async () => {
      const now = await done(expect, rest(h, OWNER), O.OpportunityGet, { id: deal.id }, "reading 'Ada website'");
      return now.stageId === stage(p, 'Proposal') ? now : null;
    }, "'Ada website' to move to Proposal", 30_000).then(() => true, () => false);
    const runs = await Promise.all((await enrollmentsOf(h, expect, wf.id, a.id)).map(async (e) => (await enrollment(h, expect, e.id)).log.map((l) => [l.outcome, l.reason])));
    expect.ok(moved, `'Ada website' moves to Proposal (Ada's Enrollments: ${JSON.stringify(runs)})`);
  },
  'tasks.create.ac1': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const [sam, kim] = [userId(h, 'Sam'), userId(h, 'Kim')];
    for (const d of surfaces(h, 'Sam')) {
      const made = await done(expect, d, T.TaskCreate, { title: 'Call back', dueAt: at(1), assigneeIds: [sam, kim], recordIds: [a.id] }, `creating Call back over ${d.surface}`);
      expect.equal([made.title, instant(made.dueAt), [...made.assigneeIds].sort(), made.recordIds], ['Call back', instant(at(1)), [sam, kim].sort(), [a.id]], 'due tomorrow at 10:00, for Sam and Kim, linked to Ada');
      for (const who of ['Kim', 'Sam']) {
        const theirs = await done(expect, rest(h, who), T.TaskList, { assigneeId: userId(h, who), limit: 500 }, `${who}'s Tasks`);
        expect.ok(theirs.tasks.some((t) => t.id === made.id), `${who} sees it in their Tasks`);
      }
      expect.ok((await notices(h, expect, 'Kim', made.id)) >= 1, 'Kim gets a Notification');
      expect.equal(await notices(h, expect, 'Sam', made.id), 0, 'Sam, who made it, gets none');
      const timeline = await done(expect, rest(h, 'Sam'), R.TimelineList, { recordId: a.id, types: ['task'] }, "Ada's timeline");
      expect.ok(timeline.entries.some((e) => e.refId === made.id), "it shows on Ada's timeline");
      await loggedBy(h, expect, made.id, 'Sam', 'creating Call back');
      expect.equal((await lastEntry(h, made.id)).lines.filter((l) => l.recordId === made.id).length, 1, 'in one Activity log entry');
    }
  },
  'tasks.create.ac2': async ({ h, expect }) => {
    const before = await countTitled(h, expect, 'Call back');
    await withRole(h, 'Kim', without('tasks', ['create']), async () => {
      for (const d of surfaces(h, 'Kim')) forbidden(expect, await call(d, T.TaskCreate, { title: 'Call back' }), `creating Call back over ${d.surface}`);
    });
    expect.equal(await countTitled(h, expect, 'Call back'), before, 'nothing is written');
  },
  'tasks.create.ac3': async ({ h, expect }) => {
    const before = (await done(expect, rest(h, OWNER), T.TaskList, { limit: 1 }, 'counting Tasks')).count;
    for (const d of surfaces(h, 'Sam')) refused(expect, await call(d, T.TaskCreate, { title: '' }), 'invalid_input', `a Task with no title over ${d.surface}`, 'title');
    expect.equal((await done(expect, rest(h, OWNER), T.TaskList, { limit: 1 }, 'counting Tasks')).count, before, 'nothing is written');
  },
  'tasks.create.ac4': async ({ h, expect }) => {
    const before = await countTitled(h, expect, 'Call back');
    const message = refused(expect, await call(rest(h, 'Sam'), T.TaskCreate, { title: 'Call back', assigneeIds: [userId(h, 'Lee')] }), 'invalid_input', 'assigning Lee', 'assigneeIds');
    mentions(expect, message, ['Lee'], 'the error names Lee');
    expect.equal(await countTitled(h, expect, 'Call back'), before, 'nothing is written');
  },
  'tasks.create.ac5': async ({ h, expect }) => {
    const made = await task(h, expect, 'Call back');
    const birch = rest(h, BIRCH_ADMIN, 'Birch');
    sameRefusal(expect, await call(birch, T.TaskGet, { id: made.id }), await call(birch, T.TaskGet, { id: MISSING }), 'the Admin of Birch fetches Call back');
  },
  'tasks.create.ac6': async ({ h, expect }) => {
    const assistant = h.assistant('Sam', { subAccount: 'Acme' });
    const before = await countTitled(h, expect, 'Call back');
    const outcome = await call(assistant.driver('mcp'), T.TaskCreate, { title: 'Call back' }, { operationId: randomUUID(), loseFirstReply: true });
    const made = shaped(expect, T.TaskCreate, outcome, 'the retry with the same operation id');
    expect.ok(outcome.ok && outcome.operation?.replayed === true, 'the retry returns the saved result');
    expect.equal(await countTitled(h, expect, 'Call back'), before + 1, 'one Task exists');
    await loggedByAssistant(h, expect, made.id, assistant.grant.id, 'Sam', 'the create');
  },
  'tasks.create.ac8': async ({ h, expect }) => {
    const sam = rest(h, 'Sam');
    const made = await done(expect, sam, T.TaskCreate, { title: 'Call back' }, 'creating Call back');
    await undoLast(h, expect, sam, made.id, 'undoing');
    await taskHidden(expect, sam, made.id, 'it leaves the live Tasks');
    const trash = await tasksWhere(h, expect, { field: 'title', op: 'is', value: 'Call back' }, { who: 'Sam', trash: true });
    expect.ok(trash.some((t) => t.id === made.id), 'it moves to the trash');
  },
  'tasks.update.ac1': async ({ h, expect }) => {
    const [sam, kim] = [userId(h, 'Sam'), userId(h, 'Kim')];
    const made = await task(h, expect, 'Call back', { assigneeIds: [sam], dueAt: at(1) });
    const friday = at(untilNext(5));
    const before = await notices(h, expect, 'Kim', made.id);
    const saved = await done(expect, rest(h, 'Sam'), T.TaskUpdate, { id: made.id, assigneeIds: [sam, kim], dueAt: friday }, 'adding Kim and moving it to Friday');
    expect.equal([[...saved.assigneeIds].sort(), instant(saved.dueAt)], [[sam, kim].sort(), instant(friday)], 'both are saved');
    expect.ok((await notices(h, expect, 'Kim', made.id)) > before, 'Kim gets a Notification');
    const hers = await done(expect, rest(h, 'Kim'), T.TaskList, { assigneeId: kim, limit: 500 }, "Kim's Tasks");
    expect.ok(hers.tasks.some((t) => t.id === made.id), 'Kim sees it in her Tasks');
    await beforeAfter(h, expect, made.id, day(1), day(untilNext(5)), 'the change');
    await beforeAfter(h, expect, made.id, sam, kim, 'the change');
  },
  'tasks.update.ac2': async ({ h, expect }) => {
    const [sam, kim] = [userId(h, 'Sam'), userId(h, 'Kim')];
    const made = await task(h, expect, 'Call back', { assigneeIds: [kim, sam] });
    await withRole(h, 'Kim', ASSIGNED_CRM, async () => {
      const kimRest = rest(h, 'Kim');
      await getTask(expect, kimRest, made.id, 'Kim has it open');
      await done(expect, rest(h, ADMIN), T.TaskUpdate, { id: made.id, assigneeIds: [sam] }, 'an Admin removes Kim');
      sameRefusal(expect, await call(kimRest, T.TaskGet, { id: made.id }), await call(kimRest, T.TaskGet, { id: MISSING }), "Kim's next read of Call back");
    });
  },
  'tasks.update.ac3': async ({ h, expect }) => {
    const made = await task(h, expect, 'Call back', { dueAt: at(1) });
    await withRole(h, 'Kim', only('tasks', ['view']), async () => {
      for (const d of surfaces(h, 'Kim')) forbidden(expect, await call(d, T.TaskUpdate, { id: made.id, dueAt: at(3) }), `changing the due date over ${d.surface}`);
    });
    expect.equal(instant((await getTask(expect, rest(h, OWNER), made.id)).dueAt), instant(at(1)), 'nothing changes');
  },
  'tasks.update.ac4': async ({ h, expect }) => {
    const made = await task(h, expect, 'Call back');
    const opened = await getTask(expect, rest(h, 'Sam'), made.id, 'Sam opens it');
    await done(expect, rest(h, 'Kim'), T.TaskUpdate, { id: made.id, version: opened.version, title: 'Call back about pricing' }, 'Kim saves a change');
    const message = refused(expect, await call(rest(h, 'Sam'), T.TaskUpdate, { id: made.id, version: opened.version, title: 'Call back today' }), 'invalid_input', 'Sam saves his own change', 'version');
    mentions(expect, message, ['Call back about pricing'], "the conflict shows Kim's change");
    expect.equal((await getTask(expect, rest(h, OWNER), made.id)).title, 'Call back about pricing', 'nothing is overwritten');
  },
  'tasks.update.ac5': async ({ h, expect }) => {
    const made = await task(h, expect, 'Call back', { dueAt: at(1) });
    for (const d of surfaces(h, 'Sam')) {
      refused(expect, await d.call(T.TaskUpdate.name, { id: made.id, dueAt: 'next-ish' }), 'invalid_input', `due 'next-ish' over ${d.surface}`, 'dueAt');
    }
    expect.equal(instant((await getTask(expect, rest(h, OWNER), made.id)).dueAt), instant(at(1)), 'nothing changes');
  },
  'tasks.update.ac6': async ({ h, expect }) => {
    const [sam, kim] = [userId(h, 'Sam'), userId(h, 'Kim')];
    const made = await task(h, expect, 'Call back', { assigneeIds: [sam] });
    const d = rest(h, 'Sam');
    await done(expect, d, T.TaskUpdate, { id: made.id, assigneeIds: [kim] }, 'reassigning it to Kim');
    await undoLast(h, expect, d, made.id, 'undoing');
    expect.equal((await getTask(expect, d, made.id)).assigneeIds, [sam], 'Sam is the only assignee again');
  },
  'tasks.complete.ac1': async ({ h, expect }) => {
    const kim = userId(h, 'Kim');
    for (const d of surfaces(h, 'Kim')) {
      const made = await task(h, expect, 'Call back', { assigneeIds: [kim] });
      const started = Date.now();
      const doneTask = await done(expect, d, T.TaskComplete, { id: made.id }, `Kim marks it done over ${d.surface}`);
      expect.equal([doneTask.done, doneTask.completedBy], [true, kim], 'it shows as done with Kim');
      expect.ok(doneTask.completedAt !== null && Math.abs(Date.parse(doneTask.completedAt) - started) < 60_000, 'and the time');
      const open = await done(expect, rest(h, 'Kim'), T.TaskList, { assigneeId: kim, filter: { field: 'done', op: 'is', value: false }, limit: 500 }, "Kim's open Tasks");
      expect.ok(!open.tasks.some((t) => t.id === made.id), 'it leaves her open Tasks');
      await loggedBy(h, expect, made.id, 'Kim', 'completing');
    }
  },
  'tasks.complete.ac3': async ({ h, expect }) => {
    const parent = await task(h, expect, 'Onboard client');
    await task(h, expect, 'Send contract', { parentId: parent.id });
    await task(h, expect, 'Book kickoff', { parentId: parent.id });
    await done(expect, rest(h, 'Sam'), T.TaskComplete, { id: parent.id }, 'completing it without completeSubtasks');
    const after = await getTask(expect, rest(h, OWNER), parent.id);
    expect.equal([after.done, after.subtasks], [true, { total: 2, done: 0 }], 'it is done and the subtasks stay open');
  },
  'tasks.complete.ac4': async ({ h, expect }) => {
    const made = await task(h, expect, 'Call back', { assigneeIds: [userId(h, 'Sam')] });
    await withRole(h, 'Kim', only('tasks', ['view']), async () => {
      for (const d of surfaces(h, 'Kim')) forbidden(expect, await call(d, T.TaskComplete, { id: made.id }), `marking it done over ${d.surface}`);
    });
    expect.equal((await getTask(expect, rest(h, OWNER), made.id)).done, false, 'nothing changes');
  },
  'tasks.complete.ac5': async ({ h, expect }) => {
    const kim = userId(h, 'Kim');
    const made = await task(h, expect, 'Call back', { assigneeIds: [kim] });
    const d = rest(h, 'Sam');
    await done(expect, d, T.TaskComplete, { id: made.id }, 'marking it done');
    await undoLast(h, expect, d, made.id, 'undoing');
    const after = await getTask(expect, d, made.id);
    expect.equal([after.done, after.completedAt], [false, null], 'it is open again');
    const open = await done(expect, rest(h, 'Kim'), T.TaskList, { assigneeId: kim, filter: { field: 'done', op: 'is', value: false }, limit: 500 }, "Kim's open Tasks");
    expect.ok(open.tasks.some((t) => t.id === made.id), "and back in its assignees' open Tasks");
  },
  'tasks.complete.ac6': async ({ h, expect }) => {
    const made = await task(h, expect, 'Call back');
    const assistant = h.assistant('Sam', { subAccount: 'Acme' });
    const doneTask = await done(expect, assistant.driver('mcp'), T.TaskComplete, { id: made.id }, 'the assistant marks it done');
    expect.equal(doneTask.done, true, 'it is done');
    await loggedByAssistant(h, expect, made.id, assistant.grant.id, 'Sam', 'completing');
  },
  'tasks.create.ac7': async ({ h, expect }) => {
    await funded(h, expect);
    const a = await ada(h, expect);
    const now = new Date(h.clock.now());
    const friday = new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate() + (((5 - now.getUTCDay() + 7) % 7) || 7), 9)).toISOString();
    const title = `Call Ada ${Date.now().toString(36)}`;
    const asked = await askFor(h, expect, 'Sam', 'Remind Kim to call Ada on Friday', [{ tool: 'tasks.create', input: { title, recordIds: [a.id], assigneeIds: [userId(h, 'Kim')], dueAt: friday } }], { context: { recordId: a.id } });
    const made = callsOf(asked, 'tasks.create')[0];
    expect.equal(made?.ok, true, `the Task is made: ${JSON.stringify(asked.message.toolCalls)}`);
    const id = (made?.result as { id?: string } | null | undefined)?.id ?? '';
    const t = await getTask(expect, rest(h, 'Sam'), id, 'reading the Task');
    expect.equal({ assignees: t.assigneeIds, due: t.dueAt, linked: t.recordIds.includes(a.id) }, { assignees: [userId(h, 'Kim')], due: friday, linked: true }, 'a Task for Kim due Friday is linked to Ada');
    await loggedByInApp(h, expect, id, 'Sam', 'making the Task');
  },
} satisfies Bindings;
