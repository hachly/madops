// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, expect, it } from 'vitest';
import { boot, type Harness } from '../src/index.ts';
import { entryOf, ok, OWNER, rest } from './attack-account.ts';

const minute = 60_000;
const reminderAt = Date.parse('2027-04-15T09:00:00Z');
let appTime = reminderAt - 5 * minute;
let h: Harness;

beforeAll(async () => {
  h = await boot({ now: () => appTime, engine: true });
}, 300_000);
afterAll(async () => { await h?.close(); });

type Notice = { recordId: string; title: string; kind: string; count: number };

it('delivers a waiting reminder exactly once with the current title, retaining edits and Undo while honoring completion and removal', async () => {
  const owner = rest(h, OWNER, 'Acme');
  const kim = rest(h, 'Kim', 'Acme');
  const titles = ['Unchanged', 'Edited', 'Restored', 'High priority', 'Completed', 'Cleared'] as const;
  const ids = new Map<string, string>();
  for (const title of titles) {
    const task = ok<{ id: string }>(await owner.call('tasks.create', {
      title, assigneeIds: [h.world.user('Kim').id], dueAt: new Date(reminderAt + 60 * minute).toISOString(),
    }), 'assign the task');
    ok(await owner.call('tasks.reminders.set', { id: task.id, reminders: [{ minutesBefore: 60 }] }), 'set the due notification');
    ids.set(title, task.id);
  }
  const taskId = (name: typeof titles[number]) => ids.get(name)!;
  const undo = entryOf(await owner.call('tasks.update', { id: taskId('Restored'), title: 'Temporary title' }), 'change a title before the reminder');
  const notifications = async (reader: typeof owner) => {
    const result = ok<{ notifications: Notice[] }>(await reader.call('notifications.list', {}), 'read personal notifications');
    return result.notifications.filter(n => n.kind === 'task.due' && [...ids.values()].includes(n.recordId)).flatMap(n => Array.from({ length: n.count }, () => n));
  };
  expect(await notifications(kim)).toEqual([]);

  appTime = reminderAt + minute;
  ok(await owner.call('tasks.update', { id: taskId('Edited'), title: 'Call the designer' }), 'rename a due task');
  ok(await owner.call('activity-log.undo', { entryId: undo }), 'restore the previous title');
  const job = ok<{ id: string }>(await owner.call('records.bulk.start', {
    kind: 'task', selection: { ids: [taskId('High priority')] }, action: { type: 'update', field: 'priority', value: 'urgent' },
  }), 'raise priority');
  await expect.poll(async () => ok<{ done: number }>(await owner.call('records.bulk.get', { id: job.id }), 'read priority job').done).toBe(1);
  ok(await owner.call('tasks.complete', { id: taskId('Completed') }), 'complete before delivery');
  ok(await owner.call('tasks.reminders.set', { id: taskId('Cleared'), reminders: [] }), 'clear the alert before delivery');

  await h.clock.advance(6 * minute);
  await h.clock.advance(0);
  const expected = [taskId('Unchanged'), taskId('Edited'), taskId('Restored'), taskId('High priority')].sort();
  const delivered = await notifications(kim);
  expect(delivered.map(n => n.recordId).sort()).toEqual(expected);
  expect(delivered.find(n => n.recordId === taskId('Edited'))?.title).toContain('Call the designer');
  expect(delivered.find(n => n.recordId === taskId('Restored'))?.title).toContain('Restored');
  expect(await notifications(owner)).toEqual([]);
  await h.clock.advance(minute);
  expect((await notifications(kim)).map(n => n.recordId).sort()).toEqual(expected);
}, 120_000);
