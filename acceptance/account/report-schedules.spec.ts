// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { Driver } from '../../tests/src/drivers.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { A, lastAction, subId } from '../_support/account.ts';
import { AI, byAgent, mark, script, sent } from '../_support/ai-gateway.ts';
import { release } from '../_support/calendars.ts';
import { funded } from '../_support/email.ts';
import { OWNER, accountScope, withoutRight } from '../_support/money.ts';
import { P } from '../_support/platform.ts';
import { MISSING, R, call, clock, done, forbidden, passTo, poll, userId } from '../_support/steps.ts';
import * as M from '../contracts/reporting.ts';
import type { In, Out } from '../contracts/shared.ts';
import { emailOf, mailTo, mondays, toMonday } from '../reporting/helpers.ts';
import { BOOKED_LATELY, bookings } from './helpers-reports.ts';

async function rollup(h: Harness, expect: Expect, who = OWNER) {
  return done(expect, accountScope(h, who), M.ReportCreate, { name: `Booked appointments ${Date.now()}`, sections: BOOKED_LATELY }, 'a rollup of booked appointments');
}

async function schedules(h: Harness): Promise<number> {
  const { rows } = await h.pools.migrator.query<{ n: string }>('SELECT count(*) AS n FROM report_schedules');
  return Number(rows[0]?.n ?? 0);
}

async function withSchedule(expect: Expect, d: Driver, input: In<typeof M.ScheduleCreate>, what: string, fn: (made: Out<typeof M.ScheduleCreate>) => Promise<void>): Promise<void> {
  const made = await done(expect, d, M.ScheduleCreate, input, what);
  try {
    await fn(made);
  } finally {
    await call(d, M.ScheduleDelete, { id: made.id });
  }
}

function booked(run: Out<typeof M.ReportRun>, clientId?: string): number {
  const sections = clientId === undefined ? run.sections : (run.clients.find((c) => c.clientId === clientId)?.sections ?? []);
  return sections[0]?.result?.total.value ?? 0;
}

function figuresIn(text: string, names: readonly string[]): { total: string | null; byName: Record<string, string | null> } {
  const lines = text.split('\n').map((l) => l.trim());
  const isFigure = (l: string) => l.startsWith('Booked appointments:');
  const figureAfter = (from: number) => lines.slice(from).find(isFigure) ?? null;
  const at = (name: string) => lines.findIndex((l) => l === name);
  const firstName = Math.min(...names.map(at).filter((i) => i >= 0), lines.length);
  const total = lines.slice(0, firstName).find(isFigure) ?? null;
  return { total, byName: Object.fromEntries(names.map((n) => [n, at(n) >= 0 ? figureAfter(at(n) + 1) : null])) };
}

const holds = (line: string | null, n: number) => line !== null && new RegExp(`\\b${n}\\b`).test(line);

const FRIDAY_ZONE = 'America/New_York';

function fridays(h: Harness): In<typeof AI.RoutineCreate>['schedule'] {
  return { rule: 'FREQ=WEEKLY;BYDAY=FR', timeZone: FRIDAY_ZONE, startsOn: new Date(clock(h)).toISOString().slice(0, 10), startsAt: '08:00' };
}

function inNewYork(at: number): string {
  const parts = new Intl.DateTimeFormat('en-US', { timeZone: FRIDAY_ZONE, weekday: 'short', hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }).formatToParts(new Date(at));
  const part = (type: string) => parts.find((p) => p.type === type)?.value ?? '';
  return `${part('weekday')} ${part('hour')}:${part('minute')}`;
}

const CALENDAR_TOOLS = ['calendars.create', 'calendars.schedules.set', 'contacts.create', 'calendars.bookings.create', 'calendars.bookings.cancel'];

export const uses: BindingFile['uses'] = {
  'account.report.schedule.ac1': [...CALENDAR_TOOLS, 'reports.create', 'reports.run'],
  'account.report.schedule.ac2': ['reports.create', 'users.reach.set'],
  'account.report.schedule.ac3': ['reports.create'],
  'account.report.schedule.ac4': ['reports.create'],
  'account.report.schedule.ac5': ['reports.create', 'reports.run', 'routines.create', 'routines.get', 'routines.delete', 'clients.list', 'wallet.topups.create'],
  'account.report.schedule.ac6': ['reports.create', 'activity-log.undo'],
};

export default {
  'account.report.schedule.ac1': async ({ h, expect }) => {
    const owner = accountScope(h, OWNER);
    const clientIds = [subId(h, 'Acme'), subId(h, 'Birch')];
    try {
      await bookings(h, expect, 'Acme', 2);
      await bookings(h, expect, 'Birch', 1);
      const report = await rollup(h, expect);
      const input = { reportId: report.id, rule: mondays(), recipients: { userIds: [userId(h, 'Sam')], emails: [] }, clientIds };
      await withSchedule(expect, owner, input, 'scheduling the rollup across Acme and Birch weekly on Monday at 08:00 for Sam', async (made) => {
        expect.equal([...(made.clientIds ?? [])].sort(), [...clientIds].sort(), 'the schedule names Acme and Birch');
        const mark = h.fakes.email.sent.length;
        await toMonday(h);
        const run = await done(expect, owner, M.ReportRun, { id: report.id, clientIds }, 'the rollup run on Monday');
        const got = await mailTo(h, mark, emailOf(h, 'Sam'));
        expect.equal(got.length, 1, 'Sam gets one email on Monday');
        const text = got[0]?.text ?? '';
        expect.ok(got[0]?.attachments?.some((a) => a.contentType === 'application/pdf'), 'it carries the report as a PDF');
        const found = figuresIn(text, ['Acme', 'Birch']);
        expect.ok(holds(found.total, booked(run)), `the email's total is the run's ${booked(run)}: ${JSON.stringify(text)}`);
        expect.ok(holds(found.byName['Acme'] ?? null, booked(run, clientIds[0])), `Acme's figure is the run's ${booked(run, clientIds[0])}: ${JSON.stringify(text)}`);
        expect.ok(holds(found.byName['Birch'] ?? null, booked(run, clientIds[1])), `Birch's figure is the run's ${booked(run, clientIds[1])}: ${JSON.stringify(text)}`);
        expect.ok(booked(run, clientIds[0]) >= 2 && booked(run, clientIds[1]) >= 1, `the bookings count in the run: ${JSON.stringify(run.clients.map((c) => [c.clientId, c.sections[0]?.result?.total.value]))}`);
      });
    } finally {
      await release(h, ['Acme', 'Birch']);
    }
  },
  'account.report.schedule.ac2': async ({ h, expect }) => {
    const owner = accountScope(h, OWNER);
    const lee = accountScope(h, 'Lee');
    const [birch, cedar] = [subId(h, 'Birch'), subId(h, 'Cedar')];
    const report = await rollup(h, expect, 'Lee');
    const input = { reportId: report.id, rule: mondays(), recipients: { userIds: [userId(h, 'Lee')], emails: [] }, clientIds: [birch, cedar] };
    await withSchedule(expect, lee, input, 'Lee schedules a weekly rollup across Birch and Cedar', async () => {
      await done(expect, owner, P.UsersReachSet, { userId: userId(h, 'Lee'), reach: { subAccountIds: [birch] } }, 'Lee loses reach to Cedar before Monday');
      try {
        const mark = h.fakes.email.sent.length;
        await toMonday(h);
        const got = await mailTo(h, mark, emailOf(h, 'Lee'));
        expect.equal(got.length, 1, 'Lee gets one email on Monday');
        const text = got[0]?.text ?? '';
        const names = text.split('\n').map((l) => l.trim());
        expect.ok(names.includes('Birch'), `it covers Birch: ${JSON.stringify(text)}`);
        expect.ok(!text.includes('Cedar'), `and not Cedar: ${JSON.stringify(text)}`);
      } finally {
        await done(expect, owner, P.UsersReachSet, { userId: userId(h, 'Lee'), reach: { subAccountIds: [birch, cedar] } }, 'giving Lee back his reach');
      }
    });
  },
  'account.report.schedule.ac3': async ({ h, expect }) => {
    const report = await rollup(h, expect, 'Sam');
    const before = await schedules(h);
    await withoutRight(h, 'reporting', 'view', async () => {
      forbidden(
        expect,
        await call(accountScope(h, 'Sam'), M.ScheduleCreate, { reportId: report.id, rule: mondays(), recipients: { userIds: [userId(h, 'Sam')], emails: [] }, clients: [{ clientId: subId(h, 'Acme'), recipients: { userIds: [userId(h, 'Sam')], emails: [] } }] }),
        'scheduling it weekly across Acme without view in reporting',
      );
    });
    expect.equal(await schedules(h), before, 'nothing is saved');
  },
  'account.report.schedule.ac4': async ({ h, expect }) => {
    const report = await rollup(h, expect);
    const before = await schedules(h);
    const outcome = await call(accountScope(h, OWNER), M.ScheduleCreate, { reportId: report.id, rule: mondays(), clients: [{ clientId: MISSING, recipients: { userIds: [], emails: ['sam@example.com'] } }] });
    expect.refused(outcome, 'not_found', 'scheduling it across a Sub-account id that does not exist');
    expect.equal(await schedules(h), before, 'nothing is saved');
  },
  'account.report.schedule.ac5': async ({ h, expect }) => {
    const owner = accountScope(h, OWNER);
    const ownerId = userId(h, OWNER);
    await funded(h, expect);
    const report = await rollup(h, expect);
    const clientIds = (await done(expect, owner, A.ClientsList, { limit: 200 }, "listing Harbor's clients")).clients.map((c) => c.id);
    expect.ok([subId(h, 'Acme'), subId(h, 'Birch')].every((id) => clientIds.includes(id)), `every client takes in Acme and Birch: ${JSON.stringify(clientIds)}`);
    const name = `Friday rollup ${Date.now().toString(36)}`;
    const routine = await done(
      expect,
      owner,
      AI.RoutineCreate,
      { name, task: `Run the rollup of booked appointments across every client and report its figures (${name}).`, schedule: fridays(h), grant: { tools: [M.ReportRun.name] } },
      'the Owner asking for the weekly rollup across every client each Friday',
    );
    try {
      expect.equal(routine.sponsorId, ownerId, 'the Routine works for the Owner');
      expect.ok(routine.grant.tools.includes(M.ReportRun.name), `its Grant names ${M.ReportRun.name}: ${JSON.stringify(routine.grant.tools)}`);
      const due = Date.parse(routine.nextRunAt ?? '');
      expect.equal(inNewYork(due), 'Fri 08:00', `its next run is the coming Friday at 08:00: ${routine.nextRunAt ?? 'none'}`);
      const words = `The weekly rollup ${name} covers ${clientIds.length} clients.`;
      const m = mark(h);
      const mail = h.fakes.email.sent.length;
      script(h, [{ tool: M.ReportRun.name, input: { id: report.id, clientIds } }, { text: words }]);
      await passTo(h, due + 60_000);
      await h.engine?.settle();
      const run = await poll(
        async () => (await done(expect, owner, AI.RoutineGet, { id: routine.id }, 'opening the Routine')).runs.find((r) => r.status !== 'running') ?? null,
        "Friday's run ending",
        30_000,
      );
      expect.equal([run.status, run.cause.kind, run.reason], ['done', 'schedule', null], `it ran on its schedule: ${JSON.stringify(run).slice(0, 600)}`);
      expect.ok(Math.abs(Date.parse(run.startedAt) - due) < 5 * 60_000, `on Friday at 08:00: ${run.startedAt}`);
      expect.equal(run.toolCalls.map((c) => [c.tool, c.ok]), [[M.ReportRun.name, true]], 'it ran the rollup, on its Grant');
      const reported = sent(h, m).filter((c) => c.prompt.includes(name)).at(-1)?.prompt ?? '';
      for (const id of clientIds) expect.ok(reported.includes(id), `the rollup the Routine read covers client ${id}: ${reported.slice(0, 600)}`);
      const got = (await mailTo(h, mail, emailOf(h, OWNER))).filter((e) => e.subject.includes(name));
      expect.equal(got.length, 1, `the Owner receives one email about it: ${JSON.stringify(got.map((e) => e.subject))}`);
      expect.equal(got[0]?.subject, `Routine '${name}' finished`, 'its subject names the Routine and says it finished');
      expect.ok((got[0]?.text ?? '').includes(words), `it carries the Routine's report: ${JSON.stringify(got[0]?.text ?? '')}`);
      const entries = (await byAgent(h, 'routine', ownerId)).filter((e) => e.principalId === routine.grant.id);
      expect.ok(entries.length > 0, `the Activity log has the Routine's work, done for the Owner: ${JSON.stringify((await byAgent(h, 'routine', ownerId)).map((e) => [e.action, e.principalId]))}`);
    } finally {
      await call(owner, AI.RoutineDelete, { id: routine.id });
    }
  },
  'account.report.schedule.ac6': async ({ h, expect }) => {
    const report = await rollup(h, expect);
    const owner = accountScope(h, OWNER);
    const made = await done(expect, owner, M.ScheduleCreate, { reportId: report.id, rule: mondays(), recipients: { userIds: [userId(h, 'Sam')], emails: [] } }, 'a weekly schedule');
    await done(expect, owner, M.ScheduleDelete, { id: made.id }, 'deleting it');
    const entry = await lastAction(h, M.ScheduleDelete.name);
    await done(expect, owner, R.ActivityUndo, { entryId: entry.id }, 'undoing');
    const { rows } = await h.pools.migrator.query<{ id: string; deleted: boolean; recipients: unknown; next_run_at: Date | null }>(
      'SELECT id, deleted_at IS NOT NULL AS deleted, recipients, next_run_at FROM report_schedules WHERE id = $1',
      [made.id],
    );
    const back = rows[0];
    expect.ok(back && !back.deleted, 'the schedule is back');
    expect.equal(JSON.stringify(back?.recipients ?? null).includes(userId(h, 'Sam')), true, 'with the same recipients');
    expect.equal(back?.next_run_at ? new Date(back.next_run_at).toISOString() : null, made.nextRunAt, 'and the same next run');
  },
} satisfies Bindings;
