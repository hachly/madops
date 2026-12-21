// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { KIM, TEXTED_TOOLS, USER, V, texted } from '../_support/messaging.ts';
import { ADMIN, R, call, done, forbidden, mentions, poll, refused, rest, userId } from '../_support/steps.ts';
import { TICKET_TOOLS, ticket } from './people.ts';

const DAYS = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'] as const;
const ALWAYS_OPEN = { timeZone: 'UTC', weekly: DAYS.map((day) => ({ day, windows: [{ opens: '00:00', closes: '24:00' }] })), exceptions: [] };
const WEEKDAYS = { timeZone: 'UTC', weekly: DAYS.slice(0, 5).map((day) => ({ day, windows: [{ opens: '09:00', closes: '17:00' }] })), exceptions: [] };

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

async function until(h: Harness, weekday: number, hh: number, mm: number): Promise<Date> {
  const now = h.clock.now();
  const at = new Date(now);
  at.setUTCHours(hh, mm, 0, 0);
  at.setUTCDate(at.getUTCDate() + ((weekday - at.getUTCDay() + 7) % 7));
  if (at.getTime() - now < MINUTE) at.setUTCDate(at.getUTCDate() + 7);
  await h.clock.advance(at.getTime() - now);
  return new Date(h.clock.now());
}

const read = (h: Harness, expect: Expect, id: string, who = ADMIN) => done(expect, rest(h, who), V.TicketGet, { id }, 'reading the Ticket');

const TICKET_SLA_TOOLS = [...TEXTED_TOOLS, ...TICKET_TOOLS, 'tickets.update'];

export const uses: BindingFile['uses'] = {
  'conversations.ticket.sla.ac1': [...TICKET_SLA_TOOLS, 'conversations.send'],
  'conversations.ticket.sla.ac2': TICKET_SLA_TOOLS,
  'conversations.ticket.sla.ac3': [...TICKET_SLA_TOOLS, 'conversations.send'],
  'conversations.ticket.sla.ac4': [...TICKET_SLA_TOOLS, 'conversations.comments.add', 'notifications.list'],
};

export default {
  'conversations.ticket.sla.ac1': async ({ h, expect }) => {
    await done(
      expect,
      rest(h, ADMIN),
      V.SlaSet,
      { hours: ALWAYS_OPEN, tickets: [{ priority: 'high', responseMinutes: 60, resolutionMinutes: null }] },
      'setting a first response within 1 business hour for high priority',
    );
    const { conversation, ticket: opened } = await ticket(h, expect);
    await done(expect, rest(h, USER), V.TicketUpdate, { id: opened.id, priority: 'high', assigneeId: userId(h, KIM) }, 'making the Ticket high priority, for Kim');
    await done(expect, rest(h, KIM), V.Send, { conversationId: conversation.id, channel: 'sms', body: 'We are on it, Ada.' }, 'Kim replies within the hour');
    const met = await poll(async () => {
      const t = await done(expect, rest(h, ADMIN), V.TicketGet, { id: opened.id }, 'reading the Ticket');
      return t.sla.response.state === 'met' ? t : null;
    }, 'the response target to show as met');
    expect.ok(met.sla.response.at !== null, 'the Ticket shows when the response came');
    const report = await done(expect, rest(h, ADMIN), V.SlaReport, {}, 'reading the SLA report');
    expect.ok(report.rows.some((row) => row.ticketId === opened.id && row.target === 'response' && row.state === 'met'), 'the SLA report counts it as met');
    expect.ok(report.met >= 1, 'among the met targets');
  },
  'conversations.ticket.sla.ac2': async ({ h, expect }) => {
    await done(expect, rest(h, ADMIN), V.SlaSet, { hours: WEEKDAYS, tickets: [{ priority: 'high', responseMinutes: 60, resolutionMinutes: null }] }, 'a first response within 1 business hour, 9am to 5pm on weekdays');
    const opened = await until(h, 5, 16, 50);
    const { ticket: t } = await ticket(h, expect);
    await done(expect, rest(h, USER), V.TicketUpdate, { id: t.id, priority: 'high' }, 'making it high priority as it opens');
    const monday = new Date(opened.getTime() + 3 * DAY);
    monday.setUTCHours(9, 50, 0, 0);
    const due = (await read(h, expect, t.id)).sla.response.dueAt;
    const off = due === null ? Infinity : Math.abs(new Date(due).getTime() - monday.getTime());
    expect.ok(off < MINUTE, `a high-priority Ticket opened at 4:50pm on Friday ${opened.toISOString()} has its response due at 9:50am on Monday ${monday.toISOString()}, got ${due ?? 'none'}`);
  },

  'conversations.ticket.sla.ac3': async ({ h, expect }) => {
    await done(expect, rest(h, ADMIN), V.SlaSet, { hours: ALWAYS_OPEN, tickets: [{ priority: 'high', responseMinutes: 60, resolutionMinutes: 8 * 60 }] }, 'a response in 1 hour and a resolution in 8, all hours open');
    const { conversation, contact, ticket: t } = await ticket(h, expect);
    await done(expect, rest(h, USER), V.TicketUpdate, { id: t.id, priority: 'high', assigneeId: userId(h, KIM) }, 'high priority, for Kim');
    await done(expect, rest(h, KIM), V.Send, { conversationId: conversation.id, channel: 'sms', body: 'Could you send a photo of it?' }, 'Kim asks Ada for a photo');
    await done(expect, rest(h, KIM), V.TicketUpdate, { id: t.id, status: 'waiting' }, 'the Ticket waits on Ada');
    const before = (await read(h, expect, t.id)).sla.resolution;
    expect.equal(before.state, 'paused', `the resolution timer is paused while it waits on Ada, got ${JSON.stringify(before)}`);
    const waitingSince = h.clock.now();
    await h.clock.advance(3 * HOUR);
    await texted(h, expect, contact, 'Here is the photo.');
    const after = await poll(async () => {
      const now = (await read(h, expect, t.id)).sla.resolution;
      return now.state === 'running' ? now : null;
    }, 'the resolution timer to run again once Ada replies', 15_000);
    const opened = new Date(t.createdAt).getTime();
    const expected = opened + 8 * HOUR + (h.clock.now() - waitingSince);
    const due = after.dueAt === null ? NaN : new Date(after.dueAt).getTime();
    expect.ok(Math.abs(due - expected) <= 2 * MINUTE, `the timer stayed paused for the 3 hours and resumes from the reply: due ${after.dueAt ?? 'never'}, expected about ${new Date(expected).toISOString()}`);
  },

  'conversations.ticket.sla.ac4': async ({ h, expect }) => {
    await done(expect, rest(h, ADMIN), V.SlaSet, { hours: ALWAYS_OPEN, tickets: [{ priority: 'high', responseMinutes: 20, resolutionMinutes: null }], warnMinutes: 5 }, 'a response in 20 minutes, a warning 5 minutes before a breach');
    const { conversation, ticket: t } = await ticket(h, expect);
    await done(expect, rest(h, USER), V.TicketUpdate, { id: t.id, priority: 'high', assigneeId: userId(h, KIM) }, 'high priority, assigned to Kim');
    await h.clock.advance(10 * MINUTE);
    expect.equal((await read(h, expect, t.id, KIM)).sla.response.state, 'running', 'Kim has a Ticket 10 minutes from a breach');
    await done(expect, rest(h, KIM), V.CommentAdd, { conversationId: conversation.id, body: 'Looking into it' }, 'Kim adds only an internal comment');
    const kimsAbout = async () =>
      (await done(expect, rest(h, KIM), R.NotificationList, {}, "Kim's Notifications")).notifications.filter((n) => n.recordId === t.id || n.recordId === conversation.id);
    const already = (await kimsAbout()).reduce((sum, n) => sum + n.count, 0);
    await h.clock.advance(6 * MINUTE);
    const warned = await kimsAbout();
    expect.ok(warned.reduce((sum, n) => sum + n.count, 0) > already, `Kim gets a Notification before the breach, 4 minutes before it: ${JSON.stringify(warned)}`);
    expect.equal((await read(h, expect, t.id, KIM)).sla.response.state, 'running', 'and the Ticket is not breached yet');
    await h.clock.advance(5 * MINUTE);
    const breached = await poll(async () => {
      const now = (await read(h, expect, t.id, KIM)).sla.response;
      return now.state === 'breached' ? now : null;
    }, 'the Ticket to show as breached, the internal comment not counting as a response', 10_000);
    expect.equal(breached.state, 'breached', 'the Ticket shows as breached');
  },

  'conversations.ticket.sla.ac5': async ({ h, expect }) => {
    forbidden(expect, await call(rest(h, USER), V.SlaSet, { tickets: [{ priority: 'high', responseMinutes: 60, resolutionMinutes: 480 }] }), 'a User without manage settings in Tickets sets a target');
  },
  'conversations.ticket.sla.ac6': async ({ h, expect }) => {
    const message = refused(
      expect,
      await call(rest(h, ADMIN), V.SlaSet, { tickets: [{ priority: 'normal', responseMinutes: 120, resolutionMinutes: 60 }] }),
      'invalid_input',
      'a resolution target shorter than the response target',
      'tickets.0.resolutionMinutes',
    );
    mentions(expect, message, ['response'], 'the error says resolution cannot be due before the response');
  },
} satisfies Bindings;
