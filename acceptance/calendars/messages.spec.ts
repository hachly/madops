// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Bindings } from '../../tests/src/acceptance/types.ts';
import {
  K, NO_SETTINGS, WEEKDAYS, ada, asStaffReads, calendar, call, done, forbidden, getBooking, hours, mentions, notified, oneUser, refused, release, rest, same, sameAt, track, visitor, withRole, workHours,
} from '../_support/calendars.ts';
import { sender, SENDER_TOOLS } from '../_support/email.ts';
import { ACCOUNT_TOOLS, READ_TOOLS, TEXTED_TOOLS, channelAccount, texted, waitFor } from '../_support/messaging.ts';
import { ADA, CONSENT_TOOLS, mailsTo, optOut, sleep, textsTo } from './helpers-booking.ts';
import { ident, poll } from '../_support/steps.ts';
import * as C from '../contracts/contacts.ts';
import { TEMPLATE_TOOLS, castAccount, consented, template, unique, writeIn } from '../_support/channels.ts';
import { fake } from '../_support/fakes.ts';
import { about, attention } from '../_support/platform.ts';
import { withEmptyWallet } from '../_support/wallet.ts';

const LONDON = 'Europe/London';
const LA = 'America/Los_Angeles';
const BASE = ['calendars.create', 'calendars.schedules.set', 'calendars.bookings.create', 'calendars.bookings.cancel', 'contacts.create'] as const;

export const uses = {
  'calendars.confirmation.send.ac1': [...BASE, ...SENDER_TOOLS, 'notifications.list', 'channel-accounts.list', 'phone-numbers.buy', 'phone-numbers.emergency-address.set', 'a2p-campaigns.get', 'a2p-brands.create', 'a2p-brands.get', 'a2p-brands.update', 'a2p-campaigns.create', 'phone-numbers.link-campaign'],
  'calendars.confirmation.send.ac2': [...BASE, ...ACCOUNT_TOOLS, ...CONSENT_TOOLS, 'email-domains.get', 'email-domains.create', 'email-domains.verify', 'email-senders.create'],
  'calendars.confirmation.send.ac3': [...BASE, ...ACCOUNT_TOOLS, ...SENDER_TOOLS, ...CONSENT_TOOLS, ...READ_TOOLS],
  'calendars.confirmation.send.ac4': [...BASE],
  'calendars.confirmation.send.ac5': [...BASE],
  'calendars.reminder.schedule.ac1': [...BASE, ...ACCOUNT_TOOLS],
  'calendars.reminder.schedule.ac2': [...BASE, ...ACCOUNT_TOOLS, 'calendars.bookings.reschedule'],
  'calendars.reminder.schedule.ac5': [...BASE, ...ACCOUNT_TOOLS],
  'calendars.reminder.schedule.ac6': [...BASE],
  'calendars.confirmation.send.ac6': [...BASE, ...ACCOUNT_TOOLS, ...READ_TOOLS, 'needs-attention.list'],
  'calendars.reminder.schedule.ac3': [...BASE, ...ACCOUNT_TOOLS, 'calendars.bookings.reschedule'],
  'calendars.reminder.schedule.ac4': [...BASE, ...ACCOUNT_TOOLS, 'contacts.update', 'calendars.bookings.get'],
  'calendars.reminder.schedule.ac7': [...BASE, ...ACCOUNT_TOOLS, ...SENDER_TOOLS, ...TEXTED_TOOLS],
  'calendars.reminder.schedule.ac8': [...BASE, ...TEMPLATE_TOOLS, 'consent.record'],
};

type H = Parameters<typeof workHours>[0];
type E = Parameters<typeof workHours>[1];

async function introCall(h: H, expect: E) {
  await workHours(h, expect, 'Sam', hours(LONDON, WEEKDAYS, [['09:00', '17:00']]));
  return calendar(h, expect, 'Intro call', { timeZone: LONDON, assignment: oneUser(h, 'Sam') });
}

async function confirmBy(h: H, expect: E, calendarId: string, channels: ('sms' | 'email')[]) {
  const confirmations: { channel: 'sms' | 'email'; channelAccountId?: string; from?: string; subject?: string; body: string }[] = [];
  for (const channel of channels) {
    if (channel === 'sms') confirmations.push({ channel, channelAccountId: (await channelAccount(h, expect, 'Acme main number')).id, body: 'Booked: {{booking.start}}' });
    else confirmations.push({ channel, from: (await sender(h, expect)).address, subject: 'Your booking', body: 'See you on {{booking.start}}' });
  }
  await done(expect, rest(h, 'Acme Admin'), K.NotificationsUpdate, { calendarId, confirmations, notifyStaff: true }, `confirming by ${channels.join(' and ')}`);
}

async function visitorBooks(h: H, expect: E, calendarId: string, date = '2027-06-15', time = '14:00') {
  return asStaffReads(h, expect, track(await done(expect, visitor(h), K.BookingCreate, { calendarId, person: { ...ADA(h), phone: ident(h, '+12025550143') }, local: { date, time }, timeZone: LONDON }, 'Ada books')));
}

async function consultation(h: H, expect: E) {
  await workHours(h, expect, 'Sam', hours(LA, WEEKDAYS, [['07:00', '18:00']]));
  const cal = await calendar(h, expect, 'Consultation', { timeZone: LA, durationMinutes: 60, slotIntervalMinutes: 30, assignment: oneUser(h, 'Sam') });
  const number = await channelAccount(h, expect, 'Acme main number');
  await done(
    expect,
    rest(h, 'Acme Admin'),
    K.RemindersSet,
    {
      calendarId: cal.id,
      reminders: [
        { minutesBefore: 24 * 60, channel: 'sms', channelAccountId: number.id, body: 'Reminder: {{booking.start}}' },
        { minutesBefore: 120, channel: 'sms', channelAccountId: number.id, body: 'Soon: {{booking.start}}' },
      ],
      window: { opens: '08:00', closes: '20:00' },
    },
    'texts 24 hours and 2 hours before, in a window of 08:00 to 20:00',
  );
  return cal;
}

async function until(h: H, at: string): Promise<void> {
  const ms = Date.parse(at) - h.clock.now();
  if (ms <= 0) throw new Error(`the harness clock is already past ${at} (${h.clock.date().toISOString()})`);
  await h.clock.advance(ms);
}

async function remindingConsultation(h: H, expect: E, reminders: { minutesBefore: number; channel: 'sms' | 'email' | 'whatsapp'; channelAccountId?: string; body: string }[]) {
  await workHours(h, expect, 'Sam', hours(LA, WEEKDAYS, [['07:00', '18:00']]));
  const cal = await calendar(h, expect, 'Consultation', { timeZone: LA, durationMinutes: 60, slotIntervalMinutes: 30, assignment: oneUser(h, 'Sam') });
  await done(expect, rest(h, 'Acme Admin'), K.RemindersSet, { calendarId: cal.id, reminders, window: { opens: '08:00', closes: '20:00' } }, `reminding by ${reminders.map((r) => r.channel).join(' and ')}`);
  return cal;
}

function whatsappTo(h: H, mark: number, phone: string) {
  return fake(h, 'whatsapp').sent.slice(mark).filter((m) => m.to === phone);
}

export default {
  'calendars.confirmation.send.ac1': async ({ h, expect }) => {
    try {
      const cal = await introCall(h, expect);
      await confirmBy(h, expect, cal.id, ['email']);
      const mark = h.fakes.email.sent.length;
      const booking = await visitorBooks(h, expect, cal.id);
      const email = ident(h, 'ada@example.com');
      const mails = await poll(async () => {
        const delivered = mailsTo(h, mark, email);
        return delivered.length > 0 ? delivered : null;
      }, 'the booking confirmation reaches the guest’s mailbox', 20_000);
      expect.ok(mails.some((m) => `${m.subject} ${m.text ?? ''} ${m.html ?? ''}`.includes('Tuesday 15 June 2027, 2:00 PM BST')), `the email says 'Tuesday 15 June 2027, 2:00 PM BST', got ${JSON.stringify(mails)}`);
      await poll(async () => (await notified(h, expect, 'Sam', booking.id)) >= 1 ? true : null, 'Sam gets a Notification for the booking', 20_000);
    } finally {
      await release(h);
    }
  },

  'calendars.confirmation.send.ac2': async ({ h, expect }) => {
    try {
      const cal = await introCall(h, expect);
      await confirmBy(h, expect, cal.id, ['sms']);
      const contact = await ada(h, expect);
      await optOut(h, expect, contact.id, 'sms', 'marketing');
      const mark = h.fakes.sms.sent.length;
      await visitorBooks(h, expect, cal.id);
      const phone = ident(h, '+12025550143');
      await poll(async () => textsTo(h, mark, phone).length > 0 ? true : null, 'the booking confirmation reaches the SMS carrier', 20_000);
      await h.engine?.settle();
      expect.equal(textsTo(h, mark, phone).length, 1, 'the SMS confirmation still goes, as an informational message');
    } finally {
      await release(h);
    }
  },

  'calendars.confirmation.send.ac3': async ({ h, expect }) => {
    try {
      const cal = await introCall(h, expect);
      await confirmBy(h, expect, cal.id, ['sms', 'email']);
      const contact = await ada(h, expect);
      await optOut(h, expect, contact.id, 'sms', 'informational:bookings');
      const sms = h.fakes.sms.sent.length;
      const email = h.fakes.email.sent.length;
      const booking = await visitorBooks(h, expect, cal.id);
      await waitFor(h, expect, booking.contactId, (m) => m.channel === 'sms' && m.status === 'blocked', 'the SMS confirmation blocked with the consent reason');
      expect.equal(textsTo(h, sms, ident(h, '+12025550143')).length, 0, 'no SMS reaches the provider');
      expect.ok(mailsTo(h, email, ident(h, 'ada@example.com')).length >= 1, 'the email confirmation goes');
    } finally {
      await release(h);
    }
  },

  'calendars.confirmation.send.ac4': async ({ h, expect }) => {
    const cal = await introCall(h, expect);
    await withRole(h, 'Sam', NO_SETTINGS, async () => {
      forbidden(
        expect,
        await call(rest(h, 'Sam'), K.NotificationsUpdate, { calendarId: cal.id, confirmations: [{ channel: 'email', subject: 'Changed', body: 'Changed text' }], notifyStaff: true }),
        'changing the confirmation template',
      );
    });
  },

  'calendars.confirmation.send.ac5': async ({ h, expect }) => {
    const cal = await introCall(h, expect);
    await done(expect, rest(h, 'Acme Admin'), K.NotificationsUpdate, { calendarId: cal.id, confirmations: [{ channel: 'email', subject: 'Booked', body: 'Wear {{booking.colour_of_hat}}' }], notifyStaff: true }, 'saving an unknown field');
  },

  'calendars.reminder.schedule.ac1': async ({ h, expect }) => {
    try {
      const cal = await consultation(h, expect);
      const contact = await ada(h, expect);
      const booking = track(await done(expect, rest(h, 'Sam'), K.BookingCreate, { calendarId: cal.id, contactId: contact.id, local: { date: '2027-08-10', time: '09:00' }, timeZone: LA }, 'booking Ada on Tuesday 10 August 2027 at 09:00 PDT'));
      sameAt(expect, booking.start, '2027-08-10T16:00:00Z', 'the booking');
      const queued = booking.reminders.filter((r) => r.status === 'queued');
      expect.equal(queued.length, 2, 'two reminders are queued');
      const r24 = queued.find((r) => r.offsetMinutes === 24 * 60);
      const r2 = queued.find((r) => r.offsetMinutes === 120);
      sameAt(expect, r24?.dueAt, '2027-08-09T16:00:00Z', 'the 24-hour reminder is due Monday at 09:00 PDT');
      sameAt(expect, r24?.runsAt, '2027-08-09T16:00:00Z', 'and runs then, inside the window');
      sameAt(expect, r2?.dueAt, '2027-08-10T14:00:00Z', 'the 2-hour reminder is due at 07:00 PDT');
      sameAt(expect, r2?.runsAt, '2027-08-10T15:00:00Z', 'and moves to 08:00 PDT, when the window opens');
    } finally {
      await release(h);
    }
  },

  'calendars.reminder.schedule.ac2': async ({ h, expect }) => {
    try {
      const cal = await consultation(h, expect);
      const contact = await ada(h, expect);
      const booking = track(await done(expect, rest(h, 'Sam'), K.BookingCreate, { calendarId: cal.id, contactId: contact.id, local: { date: '2027-08-10', time: '09:00' }, timeZone: LA }, 'booking Ada'));
      const old = booking.reminders.map((r) => r.id);
      const moved = await done(expect, rest(h, 'Sam'), K.BookingReschedule, { id: booking.id, local: { date: '2027-08-11', time: '07:30' }, timeZone: LA }, 'moving Ada to Wednesday 11 August at 07:30 PDT');
      for (const id of old) {
        const r = moved.reminders.find((x) => x.id === id);
        expect.ok(!r || r.status === 'removed', `the old reminder ${id} is removed unsent, got ${JSON.stringify(r)}`);
      }
      const fresh = moved.reminders.filter((r) => !old.includes(r.id));
      const r24 = fresh.find((r) => r.offsetMinutes === 24 * 60);
      const r2 = fresh.find((r) => r.offsetMinutes === 120);
      expect.equal(r24?.status, 'queued', 'the new 24-hour reminder is queued');
      sameAt(expect, r24?.dueAt, '2027-08-10T14:30:00Z', 'it is due at 07:30 PDT on 10 August');
      sameAt(expect, r24?.runsAt, '2027-08-10T15:00:00Z', 'it runs at 08:00 PDT on 10 August');
      expect.ok((r24?.text ?? '').includes('Wednesday 11 August, 7:30 AM PDT'), `it reads 'Wednesday 11 August, 7:30 AM PDT', got ${r24?.text}`);
      expect.equal(r2?.status, 'dropped', 'the new 2-hour reminder is dropped');
      expect.ok(r2 !== undefined && r2.runsAt === null && same(r2.dueAt, '2027-08-11T12:30:00Z'), `it was due at 05:30 PDT and never runs: ${JSON.stringify(r2)}`);
      mentions(expect, r2?.detail ?? '', ['start'], 'its detail says the window opens after the start');
    } finally {
      await release(h);
    }
  },

  'calendars.reminder.schedule.ac5': async ({ h, expect }) => {
    const cal = await consultation(h, expect);
    const number = await channelAccount(h, expect, 'Acme main number');
    await withRole(h, 'Sam', NO_SETTINGS, async () => {
      forbidden(
        expect,
        await call(rest(h, 'Sam'), K.RemindersSet, {
          calendarId: cal.id,
          reminders: [
            { minutesBefore: 24 * 60, channel: 'sms', channelAccountId: number.id, body: 'Reminder' },
            { minutesBefore: 120, channel: 'sms', channelAccountId: number.id, body: 'Soon' },
            { minutesBefore: 30, channel: 'sms', channelAccountId: number.id, body: 'Very soon' },
          ],
          window: { opens: '08:00', closes: '20:00' },
        }),
        'adding a third reminder',
      );
    });
  },

  'calendars.reminder.schedule.ac6': async ({ h, expect }) => {
    await workHours(h, expect, 'Sam', hours(LA, WEEKDAYS, [['07:00', '18:00']]));
    const cal = await calendar(h, expect, 'Consultation', { timeZone: LA, durationMinutes: 60, assignment: oneUser(h, 'Sam') });
    const text = refused(
      expect,
      await call(rest(h, 'Acme Admin'), K.RemindersSet, { calendarId: cal.id, reminders: [{ minutesBefore: -30, channel: 'sms', body: 'After' }], window: null }),
      'invalid_input',
      'a reminder 30 minutes after the start',
      'reminders.0.minutesBefore',
    );
    mentions(expect, text, ['before the start'], 'the error says a reminder must come before the start');
  },

  'calendars.confirmation.send.ac6': async ({ h, expect }) => {
    try {
      const cal = await introCall(h, expect);
      await confirmBy(h, expect, cal.id, ['sms']);
      const phone = ident(h, '+12025550143');
      await withEmptyWallet(h, async () => {
        const mark = h.fakes.sms.sent.length;
        const booking = await visitorBooks(h, expect, cal.id);
        expect.ok(booking.status !== 'cancelled', `the booking is made, got ${JSON.stringify(booking.status)}`);
        const { message } = await waitFor(
          h,
          expect,
          booking.contactId,
          (m) => m.channel === 'sms' && m.direction === 'outbound' && m.status !== 'sent' && m.status !== 'delivered',
          'the SMS confirmation held back, in the conversation',
        );
        mentions(expect, message.statusDetail ?? '', ['wallet'], 'its detail says the Wallet is empty');
        await sleep(1_000);
        expect.equal(textsTo(h, mark, phone).length, 0, 'the SMS is not sent');
        const items = about(await attention(h, expect, 'Acme Admin'), ['wallet']);
        expect.ok(items.length > 0, `Needs attention offers a way to fund the Wallet, got ${JSON.stringify((await attention(h, expect, 'Acme Admin')).map((i) => i.title))}`);
      });
    } finally {
      await release(h);
    }
  },

  'calendars.reminder.schedule.ac3': async ({ h, expect }) => {
    try {
      const cal = await consultation(h, expect);
      const contact = await ada(h, expect, { timeZone: 'America/New_York' });
      const booking = track(await done(expect, rest(h, 'Sam'), K.BookingCreate, { calendarId: cal.id, contactId: contact.id, local: { date: '2027-08-10', time: '09:00' }, timeZone: LA }, 'booking Ada on Tuesday 10 August 2027 at 09:00 PDT'));
      const moved = await done(expect, rest(h, 'Sam'), K.BookingReschedule, { id: booking.id, local: { date: '2027-08-11', time: '07:30' }, timeZone: LA }, 'moving Ada to Wednesday 11 August at 07:30 PDT');
      const r24 = moved.reminders.find((r) => r.offsetMinutes === 24 * 60 && r.status === 'queued');
      sameAt(expect, r24?.runsAt, '2027-08-10T14:30:00Z', "the 24-hour reminder runs at 10:30 EDT, inside Ada's window");
      const phone = contact.phone ?? '';
      const mark = h.fakes.sms.sent.length;
      await until(h, '2027-08-10T14:29:00Z');
      expect.equal(textsTo(h, mark, phone).length, 0, 'nothing goes before 10:30 EDT');
      await until(h, '2027-08-10T14:31:00Z');
      const texts = await poll(async () => (textsTo(h, mark, phone).length ? textsTo(h, mark, phone) : null), 'the 24-hour reminder to go at 10:30 EDT (nothing sends a queued reminder when it comes due)', 10_000);
      expect.ok(texts.some((t) => t.body.includes('Wednesday 11 August, 10:30 AM EDT')), `staff booked it, so it reads in Ada's own zone: 'Wednesday 11 August, 10:30 AM EDT', got ${JSON.stringify(texts.map((t) => t.body))}`);
    } finally {
      await release(h);
    }
  },

  'calendars.reminder.schedule.ac4': async ({ h, expect }) => {
    try {
      const cal = await consultation(h, expect);
      const contact = await ada(h, expect, { timeZone: LA });
      const booking = track(await done(expect, rest(h, 'Sam'), K.BookingCreate, { calendarId: cal.id, contactId: contact.id, local: { date: '2027-09-14', time: '09:00' }, timeZone: LA }, 'booking Ada on Tuesday 14 September 2027 at 09:00 PDT'));
      const r24 = booking.reminders.find((r) => r.offsetMinutes === 24 * 60 && r.status === 'queued');
      sameAt(expect, r24?.runsAt, '2027-09-13T16:00:00Z', "a reminder is queued for 09:00 in Ada's zone");
      await done(expect, rest(h, 'Sam'), C.ContactUpdate, { id: contact.id, timeZone: 'Asia/Tokyo' }, "Ada's zone changing to 'Asia/Tokyo'");
      const phone = contact.phone ?? '';
      const mark = h.fakes.sms.sent.length;
      await until(h, '2027-09-13T16:01:00Z');
      await sleep(1_000);
      expect.equal(textsTo(h, mark, phone).length, 0, 'nothing arrives at 01:00 in Tokyo');
      const now = (await getBooking(h, expect, booking.id)).reminders.find((r) => r.id === r24?.id);
      const movedOn = now?.status === 'queued' && now.runsAt !== null && same(now.runsAt, '2027-09-13T23:00:00Z');
      expect.ok(movedOn || now?.status === 'dropped', `at dispatch the window is checked in Tokyo: the reminder moves to 08:00 JST (23:00Z) or drops, got ${JSON.stringify(now)}`);
      if (movedOn) {
        await until(h, '2027-09-13T23:01:00Z');
        await poll(async () => (textsTo(h, mark, phone).length ? true : null), 'the moved reminder to go at 08:00 in Tokyo', 10_000);
      } else {
        mentions(expect, now?.detail ?? '', ['window'], 'its delivery detail says why it dropped');
      }
    } finally {
      await release(h);
    }
  },

  'calendars.reminder.schedule.ac7': async ({ h, expect }) => {
    try {
      const number = await channelAccount(h, expect, 'Acme main number');
      await sender(h, expect);
      const cal = await remindingConsultation(h, expect, [
        { minutesBefore: 24 * 60, channel: 'sms', channelAccountId: number.id, body: 'Reminder: {{booking.start}}' },
        { minutesBefore: 24 * 60, channel: 'email', body: 'Reminder: {{booking.start}}' },
      ]);
      const contact = await ada(h, expect);
      const phone = contact.phone ?? '';
      const email = contact.email ?? '';
      await texted(h, expect, contact, 'STOP');
      const booking = track(await done(expect, rest(h, 'Sam'), K.BookingCreate, { calendarId: cal.id, contactId: contact.id, local: { date: '2027-10-12', time: '09:00' }, timeZone: LA }, 'booking Ada on Tuesday 12 October 2027 at 09:00 PDT'));
      const sms = h.fakes.sms.sent.length;
      const mails = h.fakes.email.sent.length;
      await until(h, '2027-10-11T16:01:00Z');
      const { message } = await waitFor(h, expect, booking.contactId ?? contact.id, (m) => m.channel === 'sms' && m.direction === 'outbound' && m.status === 'blocked', 'the SMS reminder blocked with the consent reason (nothing sends a queued reminder when it comes due)');
      expect.ok((message.statusDetail ?? '').length > 0, 'its detail gives the consent reason');
      expect.equal(textsTo(h, sms, phone).length, 0, 'no SMS reaches the provider');
      await poll(async () => (mailsTo(h, mails, email).length ? true : null), 'the email reminder to go', 10_000);
    } finally {
      await release(h);
    }
  },

  'calendars.reminder.schedule.ac8': async ({ h, expect }) => {
    try {
      const wa = await castAccount(h, expect, 'Acme WhatsApp');
      const approved = await template(h, expect, 'booking_reminder');
      const cal = await remindingConsultation(h, expect, [{ minutesBefore: 24 * 60, channel: 'whatsapp', channelAccountId: wa.id, body: 'Reminder: {{booking.start}}' }]);
      const contact = await ada(h, expect);
      const phone = contact.phone ?? '';
      await writeIn(h, expect, 'whatsapp', { account: 'Acme WhatsApp', from: phone, body: unique('hello on WhatsApp'), at: new Date(h.clock.now() - 48 * 3_600_000).toISOString() });
      await consented(h, expect, contact.id, phone, 'informational:bookings');
      track(await done(expect, rest(h, 'Sam'), K.BookingCreate, { calendarId: cal.id, contactId: contact.id, local: { date: '2027-11-02', time: '09:00' }, timeZone: LA }, 'booking Ada on Tuesday 2 November 2027 at 09:00 PDT'));
      const mark = fake(h, 'whatsapp').sent.length;
      await until(h, '2027-11-01T16:01:00Z');
      const sent = await poll(async () => whatsappTo(h, mark, phone)[0] ?? null, 'the WhatsApp reminder to go when it comes due inside the window (nothing sends a queued reminder)', 10_000);
      expect.ok(sent.template !== undefined, `it goes as an approved template message, got ${JSON.stringify(sent)}`);
      expect.equal(sent.template?.name, approved.name, "the template is Acme WhatsApp's approved one");
    } finally {
      await release(h);
    }
  },
} satisfies Bindings;
