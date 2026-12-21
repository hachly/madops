// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { Driver } from '../../tests/src/drivers.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import { OWNER, R, T, call, clock, day, done, entries, rest, type Project, type Task } from '../_support/crm.ts';

export { clock, passTo } from '../_support/crm.ts';
import type { Filter, In } from '../contracts/shared.ts';

export function at(offset: number, hhmm = '10:00'): string {
  return `${day(offset)}T${hhmm}:00.000Z`;
}

export function instant(value: string | null | undefined): number | null {
  return value === null || value === undefined ? null : Date.parse(value);
}

export function untilNext(weekday: number, from = new Date()): number {
  const diff = (weekday - from.getUTCDay() + 7) % 7;
  return diff === 0 ? 7 : diff;
}

export function sinceMonday(from = new Date()): number {
  return (from.getUTCDay() + 6) % 7;
}

export async function getTask(expect: Expect, d: Driver, id: string, what = 'reading the Task'): Promise<Task> {
  return done(expect, d, T.TaskGet, { id }, what);
}

export async function getProject(expect: Expect, d: Driver, id: string, what = 'reading the Project'): Promise<Project> {
  return done(expect, d, T.ProjectGet, { id }, what);
}

export async function taskHidden(expect: Expect, d: Driver, id: string, what: string): Promise<void> {
  expect.refused(await call(d, T.TaskGet, { id }), 'not_found', what);
}

export async function projectHidden(expect: Expect, d: Driver, id: string, what: string): Promise<void> {
  expect.refused(await call(d, T.ProjectGet, { id }), 'not_found', what);
}

export async function tasksWhere(h: Harness, expect: Expect, filter: Filter, options: { who?: string; trash?: boolean; extra?: Partial<In<typeof T.TaskList>> } = {}): Promise<Task[]> {
  const out: Task[] = [];
  let cursor: string | undefined;
  for (;;) {
    const page = await done(
      expect,
      rest(h, options.who ?? OWNER),
      T.TaskList,
      { filter, limit: 500, ...(options.trash ? { trash: true } : {}), ...(options.extra ?? {}), ...(cursor ? { cursor } : {}) },
      'listing Tasks',
    );
    out.push(...page.tasks);
    if (!page.cursor) return out;
    cursor = page.cursor;
  }
}

export async function countTitled(h: Harness, expect: Expect, title: string): Promise<number> {
  return (await done(expect, rest(h, OWNER), T.TaskList, { filter: { field: 'title', op: 'is', value: title }, limit: 1 }, `counting the Tasks ${title}`)).count;
}

export async function countNamed(h: Harness, expect: Expect, name: string): Promise<number> {
  return (await done(expect, rest(h, OWNER), T.ProjectList, {}, 'listing Projects')).projects.filter((p) => p.name === name).length;
}

export async function notices(h: Harness, expect: Expect, who: string, recordId: string): Promise<number> {
  const list = await done(expect, rest(h, who), R.NotificationList, {}, `reading ${who}'s Notifications`);
  return list.notifications.filter((n) => n.recordId === recordId).reduce((sum, n) => sum + n.count, 0);
}

export async function beforeAfter(h: Harness, expect: Expect, recordId: string, before: string, after: string, what: string): Promise<void> {
  const last = (await entries(h, recordId)).at(-1);
  const line = last?.lines.find((l) => l.recordId === recordId);
  expect.ok(
    line !== undefined && JSON.stringify(line.before).includes(before) && JSON.stringify(line.after).includes(after),
    `${what}: the Activity log has the before (${before}) and after (${after}) values: ${JSON.stringify(line)}`,
  );
}

const HOUR = 3_600_000;

export function onDay(h: Harness, days: number, hhmm: string): number {
  const now = new Date(clock(h));
  return Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate() + days) + Number(hhmm.slice(0, 2)) * HOUR + Number(hhmm.slice(3, 5)) * 60_000;
}

export function daysToNext(h: Harness, weekday: number): number {
  return untilNext(weekday, new Date(clock(h)));
}

export function dateOf(ms: number): string {
  return new Date(ms).toISOString().slice(0, 10);
}
