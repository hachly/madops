// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { ADMIN, BIRCH_ADMIN, OWNER, R, approvalOf, approve, done, forbidden, open, rest, shaped, userId, withRole } from '../_support/steps.ts';
import { P } from '../_support/platform.ts';
import {
  ASSIGNED_REPORTING, KIM, M, USER, dashboard, emailOf, figureOf, mailTo, mondays, newContacts, newContactsWidget, stepTag, toMonday, withoutReporting,
} from './helpers.ts';
import { reportPage, toastSaying } from './web.ts';

export const uses: BindingFile['uses'] = {
  'reporting.report.schedule.ac2': ['dashboards.create'],
  'reporting.report.schedule.ac6': ['reports.schedules.delete', 'dashboards.create', 'approvals.get', 'approvals.decide'],
  'reporting.report.schedule.ac7': ['reports.schedules.delete', 'dashboards.create'],
  'reporting.report.schedule.ac1': ['reports.schedules.delete', 'reports.schedules.list', 'dashboards.create', 'dashboards.get', 'reports.create', 'contacts.create', 'settings.get'],
  'reporting.report.schedule.ac3': ['reports.schedules.delete', 'dashboards.create', 'reports.create', 'users.remove', 'needs-attention.list'],
  'reporting.report.schedule.ac4': ['reports.schedules.delete', 'dashboards.create', 'reports.create', 'contacts.create'],
  'reporting.report.schedule.ac5': ['reports.schedules.delete', 'dashboards.create', 'reports.create'],
};

const PDF = 'application/pdf';
const pdfOf = (mail: { attachments?: readonly { contentType: string; contentBase64: string }[] }) => mail.attachments?.find((a) => a.contentType === PDF);


async function ownSchedules(h: Harness, fn: (made: string[]) => Promise<void>): Promise<void> {
  const made: string[] = [];
  try {
    await fn(made);
  } finally {
    for (const id of made) await rest(h, ADMIN).call(M.ScheduleDelete.name, { id });
  }
}

async function salesReport(h: Harness, expect: Expect, who = USER) {
  const board = await dashboard(h, expect, 'sales', [newContactsWidget(stepTag())], who);
  return done(expect, rest(h, who), M.ReportCreate, { name: 'sales', dashboardId: board.id }, 'building a report from the dashboard sales');
}

export default {
  'reporting.report.schedule.ac2': async ({ h, expect }) => {
    const board = await dashboard(h, expect, 'sales', [newContactsWidget(stepTag())], KIM);
    await withRole(h, KIM, withoutReporting(['create']), async () => {
      const outcome = await rest(h, KIM).call(M.ScheduleCreate.name, { dashboardId: board.id, rule: mondays(), recipients: { userIds: [userId(h, KIM)] } });
      forbidden(expect, outcome, 'scheduling a report without create in Reporting');
    });
  },
  'reporting.report.schedule.ac6': async ({ h, expect }) => ownSchedules(h, async (made) => {
    const report = await salesReport(h, expect);
    const assistant = h.assistant(USER, { subAccount: 'Acme' }).driver('mcp');
    const emails = ['one@outside.example', 'two@outside.example', 'three@outside.example'];
    const input = { reportId: report.id, rule: mondays(), recipients: { userIds: [], emails } };
    const mark = h.fakes.email.sent.length;
    const approvalId = approvalOf(expect, await assistant.call(M.ScheduleCreate.name, input), 'the assistant schedules the report to three outside addresses');
    const waiting = await done(expect, assistant, R.ApprovalGet, { id: approvalId }, 'the approval');
    expect.equal([waiting.status, waiting.tool, waiting.count], ['waiting', M.ScheduleCreate.name, 3], 'a person must approve the schedule with those three addresses');
    expect.ok(!h.fakes.email.sent.slice(mark).some((m) => emails.some((e) => JSON.stringify(m).includes(e))), 'nothing is sent before');
    await approve(h, expect, approvalId);
    const schedule = shaped(expect, M.ScheduleCreate, await assistant.call(M.ScheduleCreate.name, input, { approvalId }), 'the approved schedule');
    made.push(schedule.id);
    expect.equal([...schedule.recipients.emails].sort(), [...emails].sort(), 'the schedule holds those three addresses');
  }),
  'reporting.report.schedule.ac7': async ({ h, expect }) => ownSchedules(h, async (made) => {
    const report = await salesReport(h, expect);
    const schedule = await done(expect, rest(h, USER), M.ScheduleCreate, { reportId: report.id, rule: mondays(), recipients: { userIds: [userId(h, USER)] } }, 'Sam schedules it');
    made.push(schedule.id);
    const outcome = await rest(h, BIRCH_ADMIN, 'Birch').call(M.ScheduleUpdate.name, { id: schedule.id, recipients: { userIds: [], emails: ['someone@birch.example'] } });
    expect.refused(outcome, 'not_found', "the Admin of Birch changes its recipients by id");
  }),
  'reporting.report.schedule.ac1': async ({ h, expect }) => ownSchedules(h, async (made) => {
    const tag = stepTag('sales');
    await newContacts(h, expect, 3, tag);
    const board = await dashboard(h, expect, 'sales', [newContactsWidget(tag, { period: { preset: 'last-30-days' } })]);
    const report = await done(expect, rest(h, USER), M.ReportCreate, { name: 'sales', dashboardId: board.id }, 'building a report from the dashboard sales');
    const zone = String((await done(expect, rest(h, USER), P.SettingsGet, { key: 'general.time-zone' }, "reading Acme's time zone")).value);
    const page = await reportPage(h, USER, report.id, 'Acme', 'America/New_York');
    await page.getByTestId('schedule-new').click({ timeout: 20_000 });
    for (const who of [USER, KIM]) {
      await page.locator('#schedule-add-user').click();
      await page.getByRole('option', { name: new RegExp(who) }).first().click();
    }
    await page.getByTestId('schedule-save').click();
    expect.ok((await toastSaying(page, 'scheduled')) !== null, 'scheduling it every Monday at 08:00 to Sam and Kim on the web');
    const listed = await done(expect, rest(h, USER), M.ScheduleList, { reportId: report.id }, "the report's schedules");
    made.push(...listed.schedules.map((s) => s.id));
    const schedule = listed.schedules[0];
    expect.equal(
      [listed.schedules.length, schedule?.rule.rule, schedule?.rule.startsAt, schedule?.rule.timeZone, [...(schedule?.recipients.userIds ?? [])].sort()],
      [1, 'FREQ=WEEKLY;BYDAY=MO', '08:00', zone, [userId(h, USER), userId(h, KIM)].sort()],
      "one schedule, every Monday at 08:00 on the business's clock, to Sam and Kim",
    );
    const mark = h.fakes.email.sent.length;
    await toMonday(h, zone);
    const opened = await done(expect, rest(h, USER), M.DashboardGet, { id: board.id }, 'opening the dashboard on Monday');
    const figure = String(figureOf(opened, opened.dashboard.widgets[0]?.id ?? '').result?.total.value ?? 'none');
    for (const who of [USER, KIM]) {
      const got = await mailTo(h, mark, emailOf(h, who));
      expect.equal(got.length, 1, `${who} gets one email on Monday`);
      const pdf = got[0] && pdfOf(got[0]);
      expect.ok(pdf, `${who}'s email carries a PDF`);
      const text = `${got[0]?.text ?? ''} ${got[0]?.html ?? ''} ${Buffer.from(pdf?.contentBase64 ?? '', 'base64').toString('latin1')}`;
      expect.ok(text.includes(figure), `its figures match the dashboard's (${figure})`);
    }
  }),
  'reporting.report.schedule.ac3': async ({ h, expect }) => ownSchedules(h, async (made) => {
    const board = await dashboard(h, expect, 'sales', [newContactsWidget(stepTag())], KIM);
    const report = await done(expect, rest(h, KIM), M.ReportCreate, { name: 'sales', dashboardId: board.id }, 'Kim builds a report');
    const schedule = await done(expect, rest(h, KIM), M.ScheduleCreate, { reportId: report.id, rule: mondays(), recipients: { userIds: [userId(h, KIM)], emails: ['boss@outside.example'] } }, 'Kim schedules it weekly');
    made.push(schedule.id);
    await done(expect, rest(h, OWNER, null), P.UsersRemove, { userId: userId(h, KIM) }, 'Kim is removed from Acme');
    const mark = h.fakes.email.sent.length;
    await toMonday(h);
    expect.equal((await mailTo(h, mark, 'boss@outside.example', 1, 5_000)).length + (await mailTo(h, mark, emailOf(h, KIM), 1, 1_000)).length, 0, 'nothing is sent');
    const items = (await done(expect, rest(h, ADMIN), P.NeedsAttentionList, {}, "reading Needs attention as Acme's Admin")).items;
    expect.ok(items.some((i) => i.about?.id === schedule.id || JSON.stringify(i).includes(schedule.id)), `Needs attention asks an Admin to take the schedule over: ${JSON.stringify(items.map((i) => i.title))}`);
  }),
  'reporting.report.schedule.ac4': async ({ h, expect }) => ownSchedules(h, async (made) => {
    const tag = stepTag('mine');
    await newContacts(h, expect, 2, tag, { ownerId: userId(h, USER) });
    await newContacts(h, expect, 5, tag);
    const board = await dashboard(h, expect, 'sales', [newContactsWidget(tag, { period: { preset: 'last-30-days' } })]);
    const report = await done(expect, rest(h, USER), M.ReportCreate, { name: 'sales', dashboardId: board.id }, 'Sam builds a report over all Contacts');
    made.push((await done(expect, rest(h, USER), M.ScheduleCreate, { reportId: report.id, rule: mondays(), recipients: { userIds: [userId(h, USER)] } }, 'Sam schedules it weekly')).id);
    await withRole(h, USER, ASSIGNED_REPORTING, async () => {
      const mark = h.fakes.email.sent.length;
      await toMonday(h);
      const got = await mailTo(h, mark, emailOf(h, USER));
      expect.equal(got.length, 1, 'the next run goes');
      const pdf = got[0] && pdfOf(got[0]);
      const text = `${got[0]?.text ?? ''} ${got[0]?.html ?? ''} ${Buffer.from(pdf?.contentBase64 ?? '', 'base64').toString('latin1')}`;
      expect.ok(/\b2\b/.test(text) && !/\b7\b/.test(text), 'it covers only the 2 Contacts Sam owns, not all 7');
    });
  }),
  'reporting.report.schedule.ac5': async ({ h, expect }) => ownSchedules(h, async (made) => {
    const board = await dashboard(h, expect, 'sales', [newContactsWidget(stepTag())]);
    const report = await done(expect, rest(h, USER), M.ReportCreate, { name: 'sales', dashboardId: board.id }, 'Sam builds a report');
    const outside = 'owner@acme.example';
    made.push((await done(expect, rest(h, USER), M.ScheduleCreate, { reportId: report.id, rule: mondays(), recipients: { userIds: [userId(h, USER)], emails: [outside] } }, 'a weekly report to owner@acme.example and Sam')).id);
    let mark = h.fakes.email.sent.length;
    await toMonday(h);
    const first = await mailTo(h, mark, outside);
    expect.equal(first.length, 1, 'the first run reaches the outside recipient');
    const link = /<([^>]+)>/.exec(first[0]?.headers?.['List-Unsubscribe'] ?? '')?.[1];
    expect.ok(link, 'the email carries an unsubscribe link');
    const answer = await open(h, link ?? '');
    expect.ok(answer.status < 400, `the unsubscribe page opens (${answer.status})`);
    const pressed = await h.fetch(link ?? '', { method: 'POST', headers: { 'content-type': 'application/x-www-form-urlencoded' }, body: 'choice=unsubscribe' });
    expect.ok(pressed.status < 400, `the outside recipient unsubscribes from the page (${pressed.status})`);
    mark = h.fakes.email.sent.length;
    await toMonday(h);
    expect.equal((await mailTo(h, mark, emailOf(h, USER))).length, 1, 'the later run goes to Sam');
    expect.equal((await mailTo(h, mark, outside, 1, 2_000)).length, 0, 'and not to the outside recipient');
  }),
} satisfies Bindings;
