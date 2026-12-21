// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { HarnessBrowser } from '../src/browser.ts';
import type { EmailMessage } from '../src/fakes.ts';
import { boot, type Harness } from '../src/index.ts';
import { ADMIN, BRAND, allDay, contact, daily, entryOf, freshDay, instant, must, ok, rest, roomCalendar, said, type BookingOut, type CalendarOut } from './attack-calendars.ts';
import { fund } from './attack-email.ts';

let h: Harness;
let browser: HarnessBrowser | undefined;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  await fund(h);
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const WAIT = 20_000;
const HOUR = 3_600_000;
const TAG = newId().slice(-6);
const admin = () => rest(h, ADMIN);
const host = () => h.world.brands.find((brand) => brand.name === BRAND)?.host ?? '';
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const usd = (dollars: number) => ({ amountMicros: dollars * 1_000_000, currency: 'USD' });
const utc = (date: string, time: string) => instant(date, time, 'UTC');

let counter = 0;
const address = (first: string, last: string) => `${first}.${last}.${TAG}.${++counter}@baysidedental.example`.toLowerCase();

async function settle(): Promise<void> {
  for (let i = 0; i < 2; i++) {
    await h.engine?.settle();
    await h.dispatch?.settle();
    await sleep(500);
  }
}

const recipients = (m: EmailMessage) => [...m.to, ...(m.cc ?? []), ...(m.bcc ?? [])].map((a) => a.toLowerCase());
const mailsTo = (mark: number, to: string) => h.fakes.email.sent.slice(mark).filter((m) => recipients(m).includes(to.toLowerCase()));
function mailOf(mark: number, to: string, subject: string): EmailMessage {
  const found = mailsTo(mark, to).filter((m) => m.subject.startsWith(subject));
  must(found.length === 1, `${found.length} mails "${subject}" to ${to}; all to them: ${JSON.stringify(mailsTo(mark, to).map((m) => m.subject))}`);
  const [m] = found;
  if (!m) throw new Error('no mail');
  return m;
}
const paragraphs = (html: string | undefined) => [...(html ?? '').matchAll(/<p\b[^>]*>([\s\S]*?)<\/p>/g)].map((x) => x[1] ?? '');
const blocks = (text: string | undefined) =>
  (text ?? '')
    .replace(/\r\n?/g, '\n')
    .split(/\n[ \t]*\n/)
    .map((b) => b.trim())
    .filter((b) => b !== '');

async function chair(name: string, extra: Record<string, unknown> = {}): Promise<CalendarOut> {
  return (await roomCalendar(h, { name, timeZone: 'UTC', durationMinutes: 60, slotIntervalMinutes: 60, hours: allDay('UTC'), ...extra }, 'UTC')).cal;
}

async function person(first: string, last: string, firstName = first): Promise<{ id: string; email: string }> {
  const email = address(first, last);
  return { id: await contact(h, { firstName, lastName: last, email }), email };
}

interface Series {
  id: string;
  occurrences: { originalDate: string; start: string }[];
}

async function weekly(calendarId: string, contactId: string, day: string, count: number | null): Promise<Series> {
  const recurrence = { rule: 'FREQ=WEEKLY', timeZone: 'UTC', startsOn: day, ...(count === null ? {} : { count }) };
  return ok<Series>(await admin().call('calendars.bookings.create', { calendarId, contactId, start: utc(day, '10:00'), durationMinutes: 60, recurrence }), `booking a weekly series of ${count ?? 'no end'}`);
}

function listOf(text: string | undefined): { dates: string[]; tail: string | null; block: number } | null {
  const all = blocks(text);
  const block = all.findIndex((b) => b.startsWith('Your appointments: '));
  const line = all[block];
  if (line === undefined) return null;
  const items = line.slice('Your appointments: '.length).replace(/\.$/, '').split('; ');
  return { dates: items.filter((i) => !i.startsWith('and ')), tail: items.find((i) => i.startsWith('and ')) ?? null, block };
}

describe('D3. Calendars emails set their blocks as paragraphs, line breaks as <br>, text escaped', () => {
  it('a visit\'s Booked email has the Calendar\'s words with the link in one paragraph and "Your visit: ..." in its own; a series\' Booked email has "Your appointments: ..." in its own; no paragraph keeps a raw line break', async () => {
    const base = { timeZone: 'UTC', hours: daily('UTC', '09:00', '15:00'), slotIntervalMinutes: 15 };
    const clean = (await roomCalendar(h, { ...base, name: 'Bayside Dental cleaning', durationMinutes: 30 }, 'UTC')).cal;
    const xray = (await roomCalendar(h, { ...base, name: 'Bayside Dental x-ray', durationMinutes: 15 }, 'UTC')).cal;
    ok(
      await admin().call('calendars.menus.update', { categories: [{ name: 'Dental care', services: [{ calendarId: clean.id, price: usd(80), addOns: [] }, { calendarId: xray.id, price: usd(40), addOns: [] }] }] }),
      'setting the service menu',
    );
    const rosa = await person('Rosa', 'Delgado');
    const mark = h.fakes.email.sent.length;
    ok(
      await admin().call('calendars.bookings.create', { calendarId: clean.id, contactId: rosa.id, start: utc(freshDay(1), '10:00'), services: [{ calendarId: clean.id, addOnIds: [] }, { calendarId: xray.id, addOnIds: [] }] }),
      'the front desk books Rosa a cleaning and an x-ray',
    );
    const hygiene = await chair('Bayside Dental hygiene');
    const marcus = await person('Marcus', 'Bell');
    await weekly(hygiene.id, marcus.id, freshDay(2), 3);
    await settle();
    const visit = mailOf(mark, rosa.email, 'Booked:');
    const series = mailOf(mark, marcus.email, 'Booked:');
    const shape = (m: EmailMessage, list: string) => {
      const ps = paragraphs(m.html);
      const link = ps.findIndex((p) => p.includes('/book/manage/'));
      const listed = ps.findIndex((p) => p.startsWith(list));
      return {
        linkParagraphStartsWithWords: (ps[link] ?? '').startsWith('You are booked for '),
        listInItsOwnParagraph: listed !== -1 && listed !== link && !(ps[link] ?? '').includes(list),
        listAfterLink: listed > link,
        rawLineBreakInAParagraph: ps.some((p) => /[\r\n]/.test(p)),
        textKeepsBlankLine: (m.text ?? '').includes(`\n\n${list}`),
      };
    };
    const want = { linkParagraphStartsWithWords: true, listInItsOwnParagraph: true, listAfterLink: true, rawLineBreakInAParagraph: false, textKeepsBlankLine: true };
    expect({ visit: shape(visit, 'Your visit: '), series: shape(series, 'Your appointments: ') }, JSON.stringify({ visit: visit.html, series: series.html })).toEqual({ visit: want, series: want });
  }, 180_000);

  it("the Calendar's own words with single line breaks (LF and CRLF) and blank lines (one holding a space) become <br>s and paragraphs; a Calendar and Contact name with <b> and & show as typed in the Contact's, the further address's and the guest's emails, escaped once", async () => {
    const cal = await chair('Cleaning & <b>polish</b>');
    const desk = address('front', 'desk');
    ok(
      await admin().call('calendars.notifications.update', {
        calendarId: cal.id,
        confirmations: [{ channel: 'email', subject: 'Booked: {{booking.calendar}}', body: 'Hi {{contact.firstName}},\nthank you for booking {{booking.calendar}}.\r\nSee you on {{booking.start}}.\n \nTo change or cancel: {{booking.manageLink}}\r\n\r\nBayside Dental' }],
        notifyEmails: [desk],
      }),
      "setting the Calendar's own words and the front desk's address",
    );
    const rosa = await person('Rosa', 'Lee', 'Rosa & <b>Lee</b>');
    const guest = address('marcus', 'bell');
    const mark = h.fakes.email.sent.length;
    ok(
      await admin().call('calendars.bookings.create', { calendarId: cal.id, contactId: rosa.id, start: utc(freshDay(3), '10:00'), guests: [{ name: 'Marcus <b>Bell</b> & partner', email: guest }] }),
      'the front desk books Rosa with a guest',
    );
    await settle();
    const own = mailOf(mark, rosa.email, 'Booked:');
    const staff = mailOf(mark, desk, 'New Appointment');
    const invited = mailOf(mark, guest, 'You are invited');
    const ps = paragraphs(own.html);
    browser ??= await h.browser();
    const mailPage = await browser.page();
    let secondParagraph: string;
    try {
      await mailPage.setContent(own.html ?? '');
      secondParagraph = await mailPage.locator('p').nth(1).innerText();
    } finally {
      await mailPage.context().close();
    }
    const escapedOnce = (html: string | undefined) => !/<b>|&amp;amp;|&amp;lt;|&amp;#/.test(html ?? '') && (html ?? '').includes('&lt;b&gt;') && (html ?? '').includes('&amp;');
    expect(
      {
        contact: {
          paragraphs: ps.length,
          first: { starts: (ps[0] ?? '').startsWith('Hi Rosa &amp; &lt;b&gt;Lee&lt;/b&gt;,<br>thank you for booking Cleaning &amp; &lt;b&gt;polish&lt;/b&gt;.<br>See you on '), brs: (ps[0] ?? '').split('<br>').length - 1 },
          second: secondParagraph.startsWith('To change or cancel: https://') && secondParagraph === blocks(own.text)[1] && !(ps[1] ?? '').includes('<br>'),
          third: ps[2] ?? null,
          noCarriageReturn: !(own.html ?? '').includes('\r'),
          escapedOnce: escapedOnce(own.html),
          textLiteral: (own.text ?? '').includes('Hi Rosa & <b>Lee</b>,') && (own.text ?? '').includes('Cleaning & <b>polish</b>'),
        },
        staff: {
          paragraphs: paragraphs(staff.html).length,
          escapedOnce: escapedOnce(staff.html),
          names: (staff.html ?? '').includes('&lt;b&gt;Lee&lt;/b&gt;') && (staff.html ?? '').includes('Cleaning &amp; &lt;b&gt;polish&lt;/b&gt;'),
          textLiteral: (staff.text ?? '').includes('<b>Lee</b>') && (staff.text ?? '').includes('Cleaning & <b>polish</b>'),
        },
        guest: {
          paragraphs: paragraphs(invited.html).length,
          escapedOnce: escapedOnce(invited.html),
          names: (invited.html ?? '').includes('Cleaning &amp; &lt;b&gt;polish&lt;/b&gt;'),
          textLiteral: (invited.text ?? '').includes('Cleaning & <b>polish</b>'),
        },
      },
      JSON.stringify({ contact: own.html, staff: staff.html, guest: invited.html }),
    ).toEqual({
      contact: { paragraphs: 3, first: { starts: true, brs: 2 }, second: true, third: 'Bayside Dental', noCarriageReturn: true, escapedOnce: true, textLiteral: true },
      staff: { paragraphs: 1, escapedOnce: true, names: true, textLiteral: true },
      guest: { paragraphs: 1, escapedOnce: true, names: true, textLiteral: true },
    });
  }, 180_000);

  it("a reminder's email sets its words the same way: a line break is a <br>, a blank line a new paragraph, a Contact's name with <b> and & escaped once", async () => {
    const cal = await chair('Bayside Dental check-up');
    ok(
      await admin().call('calendars.reminders.set', {
        calendarId: cal.id,
        reminders: [{ minutesBefore: 2880, channel: 'email', body: 'Hi {{contact.firstName}},\nsee you soon at Bayside Dental.\n\nTo change or cancel: {{booking.manageLink}}' }],
        window: null,
      }),
      'setting a reminder',
    );
    const owen = await person('Owen', 'Hart', 'Owen & <b>Hart</b>');
    const start = new Date(Math.ceil((h.clock.now() + 72 * HOUR) / HOUR) * HOUR).toISOString();
    const mark = h.fakes.email.sent.length;
    const made = ok<BookingOut>(await admin().call('calendars.bookings.create', { calendarId: cal.id, contactId: owen.id, start }), "booking Owen's check-up");
    await h.clock.advance(Date.parse(start) - 24 * HOUR - h.clock.now());
    await settle();
    const found = mailsTo(mark, owen.email).filter((m) => m.subject.startsWith('Reminder:'));
    const reminders = ok<{ reminders: unknown }>(await admin().call('calendars.bookings.get', { id: made.id }), 'reading the booking').reminders;
    const m = found[0];
    const ps = paragraphs(m?.html);
    expect(
      {
        reminders: found.length,
        paragraphs: ps.length,
        first: ps[0] ?? null,
        second: (ps[1] ?? '').startsWith('To change or cancel: https://'),
        raw: /<b>|&amp;amp;|[\r\n]/.test(ps.join('')),
      },
      JSON.stringify({ html: m?.html, subjects: mailsTo(mark, owen.email).map((x) => x.subject), reminders }),
    ).toEqual({ reminders: 1, paragraphs: 2, first: 'Hi Owen &amp; &lt;b&gt;Hart&lt;/b&gt;,<br>see you soon at Bayside Dental.', second: true, raw: false });
  }, 180_000);
});

const cancels = (mark: number, to: string, cal: string) =>
  mailsTo(mark, to)
    .filter((m) => m.subject === `Cancelled: ${cal}`)
    .map((m) => (m.text ?? '').split('\n\n--\n')[0] ?? '');
const cancelOf = (id: string, input: Record<string, unknown> = {}) => admin().call('calendars.bookings.cancel', { id, ...input });

describe('D4. a whole series cancel notice follows the number of dates it lists', () => {
  it('a series of three with two dates cancelled one by one, then cancelled whole, says "your appointment for <Calendar> on <the date left> is cancelled."', async () => {
    const name = 'Bayside Dental hygiene';
    const cal = await chair(name);
    const rosa = await person('Rosa', 'Delgado');
    const s = await weekly(cal.id, rosa.id, freshDay(1), 3);
    const before = h.fakes.email.sent.length;
    ok(await cancelOf(s.id, { occurrenceDate: s.occurrences[0]?.originalDate, scope: 'this' }), 'cancelling the first date');
    await settle();
    ok(await cancelOf(s.id, { occurrenceDate: s.occurrences[1]?.originalDate, scope: 'this' }), 'cancelling the second date');
    await settle();
    const ones = cancels(before, rosa.email, name);
    const mark = h.fakes.email.sent.length;
    ok(await cancelOf(s.id, { scope: 'all' }), 'cancelling the whole series');
    await settle();
    const whole = cancels(mark, rosa.email, name);
    const dateIn = (text: string) => /^Your appointment for Bayside Dental hygiene on (.+) is cancelled\.$/.exec(text)?.[1] ?? null;
    const left = whole[0] === undefined ? null : dateIn(whole[0]);
    const earlier = ones.map(dateIn);
    expect(
      { earlier: earlier.length, whole: whole.length, oneAppointment: left !== null, aNewDate: left !== null && !earlier.includes(left) && !left.includes(';') },
      JSON.stringify({ ones, whole }),
    ).toEqual({ earlier: 2, whole: 1, oneAppointment: true, aNewDate: true });
  }, 180_000);

  it('a series of four with one date cancelled, then cancelled whole, says "your appointments for <Calendar> on <three dates> are cancelled."', async () => {
    const name = 'Bayside Dental orthodontic review';
    const cal = await chair(name);
    const marcus = await person('Marcus', 'Bell');
    const s = await weekly(cal.id, marcus.id, freshDay(2), 4);
    ok(await cancelOf(s.id, { occurrenceDate: s.occurrences[0]?.originalDate, scope: 'this' }), 'cancelling the first date');
    await settle();
    const mark = h.fakes.email.sent.length;
    ok(await cancelOf(s.id, { scope: 'all' }), 'cancelling the whole series');
    await settle();
    const whole = cancels(mark, marcus.email, name);
    const m = /^Your appointments for Bayside Dental orthodontic review on (.+) are cancelled\.$/.exec(whole[0] ?? '');
    expect({ whole: whole.length, dates: m?.[1]?.split('; ').length ?? 0 }, JSON.stringify(whole)).toEqual({ whole: 1, dates: 3 });
  }, 180_000);

  it('regression: a weekly series with no end cancelled whole says "your repeating appointment for <Calendar> is cancelled."', async () => {
    const name = 'Bayside Dental aligner check';
    const cal = await chair(name);
    const elena = await person('Elena', 'Sokolova');
    const s = await weekly(cal.id, elena.id, freshDay(3), null);
    await settle();
    const mark = h.fakes.email.sent.length;
    ok(await cancelOf(s.id, { scope: 'all' }), 'cancelling the whole series');
    await settle();
    expect(cancels(mark, elena.email, name)).toEqual([`Your repeating appointment for ${name} is cancelled.`]);
  }, 180_000);
});

describe("D5. a series' Booked confirmation lists its dates after the Calendar's own words", () => {
  it('the Calendar\'s own words first, then "Your appointments:" with every date of 2 and of 8, the first 8 of 9 then "; and 1 more", the first 8 of a series with no end then "; and so on, with no end date"; a series of one adds nothing', async () => {
    const own = 'Thank you for booking with Bayside Dental. Your first visit is on {{booking.start}}.';
    const cases: [string, number | null][] = [
      ['one', 1],
      ['two', 2],
      ['eight', 8],
      ['nine', 9],
      ['endless', null],
    ];
    const seen: Record<string, unknown> = {};
    const texts: Record<string, string> = {};
    for (const [label, count] of cases) {
      const cal = await chair('Bayside Dental hygiene');
      ok(await admin().call('calendars.notifications.update', { calendarId: cal.id, confirmations: [{ channel: 'email', subject: 'Booked: {{booking.calendar}}', body: own }] }), "setting the Calendar's own words");
      const who = await person('Rosa', 'Delgado');
      const mark = h.fakes.email.sent.length;
      await weekly(cal.id, who.id, freshDay(1), count);
      await settle();
      const m = mailOf(mark, who.email, 'Booked:');
      texts[label] = m.text ?? '';
      const list = listOf(m.text);
      seen[label] = {
        ownWordsFirst: (blocks(m.text)[0] ?? '').startsWith('Thank you for booking with Bayside Dental. Your first visit is on '),
        list: list === null ? null : { block: list.block, dates: list.dates.length, tail: list.tail },
      };
    }
    expect(seen, JSON.stringify(texts)).toEqual({
      one: { ownWordsFirst: true, list: null },
      two: { ownWordsFirst: true, list: { block: 1, dates: 2, tail: null } },
      eight: { ownWordsFirst: true, list: { block: 1, dates: 8, tail: null } },
      nine: { ownWordsFirst: true, list: { block: 1, dates: 8, tail: 'and 1 more' } },
      endless: { ownWordsFirst: true, list: { block: 1, dates: 8, tail: 'and so on, with no end date' } },
    });
  }, 6 * 60_000);

  it('an undo of a whole cancel that brings back one date (a series of three, two cancelled one by one first) confirms it with no list; one that brings back nine of ten lists 8 then "; and 1 more", the date cancelled alone left out', async () => {
    const seen: Record<string, unknown> = {};
    const texts: Record<string, string> = {};
    for (const [label, count, alone] of [
      ['one back', 3, 2],
      ['nine back', 10, 1],
    ] as const) {
      const cal = await chair('Bayside Dental hygiene');
      const who = await person('Marcus', 'Bell');
      const s = await weekly(cal.id, who.id, freshDay(4), count);
      await settle();
      for (let i = 0; i < alone; i++) {
        ok(await cancelOf(s.id, { occurrenceDate: s.occurrences[i]?.originalDate, scope: 'this' }), 'cancelling one date');
        await settle();
      }
      ok(await cancelOf(s.id, { scope: 'all' }), 'cancelling the whole series');
      await settle();
      const mark = h.fakes.email.sent.length;
      const undone = await admin().call('activity-log.undo', { entryId: await entryOf(h, 'calendars.bookings.cancel', s.id) });
      await settle();
      const m = mailsTo(mark, who.email).find((x) => x.subject.startsWith('Booked:'));
      texts[label] = `${said(undone)} :: ${m?.text ?? 'no confirmation'}`;
      const list = listOf(m?.text);
      seen[label] = { undone: undone.ok, confirmed: m !== undefined, list: list === null ? null : { dates: list.dates.length, tail: list.tail } };
    }
    expect(seen, JSON.stringify(texts)).toEqual({
      'one back': { undone: true, confirmed: true, list: null },
      'nine back': { undone: true, confirmed: true, list: { dates: 8, tail: 'and 1 more' } },
    });
  }, 4 * 60_000);

  it('an undo bringing a whole cancelled series back sends the Calendar\'s confirmation again with the same list: 8 of 10 then "; and 2 more"; 8 of a series with no end then "; and so on, with no end date"', async () => {
    const seen: Record<string, unknown> = {};
    const texts: Record<string, string> = {};
    for (const [label, count] of [
      ['ten', 10],
      ['endless', null],
    ] as const) {
      const cal = await chair('Bayside Dental periodontal care');
      const who = await person('Elena', 'Sokolova');
      const s = await weekly(cal.id, who.id, freshDay(0), count);
      await settle();
      ok(await cancelOf(s.id, { scope: 'all' }), 'cancelling the whole series');
      await settle();
      const mark = h.fakes.email.sent.length;
      const undone = await admin().call('activity-log.undo', { entryId: await entryOf(h, 'calendars.bookings.cancel', s.id) });
      await settle();
      const m = mailsTo(mark, who.email).find((x) => x.subject.startsWith('Booked:'));
      texts[label] = `${said(undone)} :: ${m?.text ?? 'no confirmation'}`;
      const list = listOf(m?.text);
      seen[label] = {
        undone: undone.ok,
        wordsFirst: (blocks(m?.text)[0] ?? '').startsWith('You are booked for Bayside Dental periodontal care on '),
        list: list === null ? null : { block: list.block, dates: list.dates.length, tail: list.tail },
      };
    }
    expect(seen, JSON.stringify(texts)).toEqual({
      ten: { undone: true, wordsFirst: true, list: { block: 1, dates: 8, tail: 'and 2 more' } },
      endless: { undone: true, wordsFirst: true, list: { block: 1, dates: 8, tail: 'and so on, with no end date' } },
    });
  }, 4 * 60_000);
});

type Page = Awaited<ReturnType<HarnessBrowser['page']>>;

interface Box {
  id: string;
  name: string | null;
  label: string | null;
}

async function boxes(page: Page): Promise<Box[]> {
  const all = page.getByRole('checkbox');
  const out: Box[] = [];
  const n = await all.count();
  for (let i = 0; i < n; i++) {
    const box = all.nth(i);
    const id = (await box.getAttribute('id')) ?? '';
    const snapshot = (await box.ariaSnapshot()).trim();
    const name = /^- checkbox "((?:[^"\\]|\\.)*)"/.exec(snapshot)?.[1]?.replace(/\\"/g, '"') ?? null;
    const label =
      id === ''
        ? null
        : await page
            .locator(`label[for="${id}"]`)
            .first()
            .innerText({ timeout: 2_000 })
            .catch(() => null);
    out.push({ id, name, label });
  }
  return out;
}

const repeatedIds = (page: Page) =>
  page.evaluate(() => {
    const seen = new Map<string, number>();
    const doc = (globalThis as unknown as { document: { querySelectorAll(selector: string): ArrayLike<{ id: string }> } }).document;
    for (const el of Array.from(doc.querySelectorAll('[id]'))) seen.set(el.id, (seen.get(el.id) ?? 0) + 1);
    return [...seen].filter(([, n]) => n > 1).map(([id]) => id);
  });

const squash = (s: string | null) => (s ?? '').replace(/\s+/g, '');
async function named(page: Page, list: readonly Box[]) {
  const byRole: number[] = [];
  for (const b of list) byRole.push(b.name === null ? 0 : await page.getByRole('checkbox', { name: b.name, exact: true }).count());
  return {
    boxes: list.length,
    unnamed: list.filter((b) => b.name === null || b.name.trim() === '').length,
    nameIsLabel: list.every((b) => b.label !== null && squash(b.name) === squash(b.label)),
    findableByName: list.every((b, i) => (byRole[i] ?? 0) === list.filter((x) => x.name === b.name).length),
  };
}

describe('D6. booking pages name each checkbox by its visible label, with no repeated id', () => {
  it('the service menu page with two services sharing one add-on: once both are ticked, every service and add-on checkbox is named by its label, the shared add-on under each service too, and no id repeats', async () => {
    const base = { timeZone: 'UTC', hours: daily('UTC', '09:00', '15:00'), slotIntervalMinutes: 15 };
    const clean = (await roomCalendar(h, { ...base, name: 'Bayside Dental cleaning', durationMinutes: 30 }, 'UTC')).cal;
    const white = (await roomCalendar(h, { ...base, name: 'Bayside Dental whitening', durationMinutes: 60 }, 'UTC')).cal;
    for (const cal of [clean, white]) ok(await admin().call('calendars.pages.update', { calendarId: cal.id, published: true }), 'publishing the page');
    const fluoride = { id: newId(), name: 'Fluoride varnish', price: usd(15), extraMinutes: 15 };
    const menu = ok<{ link: string; categories: { services: { calendarId: string; addOns: { id: string }[] }[] }[] }>(
      await admin().call('calendars.menus.update', {
        categories: [
          {
            name: 'Dental care',
            services: [
              { calendarId: clean.id, price: usd(80), addOns: [fluoride, { name: 'Polish', price: usd(10), extraMinutes: 0 }] },
              { calendarId: white.id, price: usd(200), addOns: [fluoride] },
            ],
          },
        ],
      }),
      'setting the service menu with a shared add-on',
    );
    const shared = menu.categories.flatMap((c) => c.services).map((s) => s.addOns.some((a) => a.id === fluoride.id));
    browser ??= await h.browser();
    const page = await browser.page({ host: host(), timezoneId: 'UTC' });
    await page.goto(new URL(menu.link, `https://${host()}`).href);
    await page.getByTestId('booking-menu').waitFor({ state: 'visible', timeout: WAIT });
    for (const name of ['Bayside Dental cleaning', 'Bayside Dental whitening']) {
      await page.locator(`[data-testid="booking-menu-service"][data-name="${name}"] [role="checkbox"]`).first().click({ timeout: WAIT });
    }
    const addOns = page.getByTestId('booking-addon');
    for (let i = 0; i < 80 && (await addOns.count()) < 3; i++) await page.waitForTimeout(250);
    const list = await boxes(page);
    const tree = await page.getByTestId('booking-menu').ariaSnapshot();
    expect({ shared, addOns: await addOns.count(), ...(await named(page, list)), repeated: await repeatedIds(page) }, `${JSON.stringify(list)}\n${tree}`).toEqual({
      shared: [true, true],
      addOns: 3,
      boxes: 5,
      unnamed: 0,
      nameIsLabel: true,
      findableByName: true,
      repeated: [],
    });
  }, 4 * 60_000);

  it("a rental's page: each add-on checkbox is named by its label and no id repeats", async () => {
    const cal = await chair('Bayside Dental studio hire', {
      preset: 'rental',
      rental: { perHour: usd(40), perDay: usd(250), addOns: [{ name: 'Extra dental chair', price: usd(20), extraMinutes: 0 }, { name: 'Photography lights', price: usd(35), extraMinutes: 0 }] },
    });
    ok(await admin().call('calendars.pages.update', { calendarId: cal.id, published: true }), 'publishing the page');
    browser ??= await h.browser();
    const page = await browser.page({ host: host(), timezoneId: 'UTC' });
    await page.goto(new URL(cal.link, `https://${host()}`).href);
    const addOns = page.getByTestId('booking-addon');
    await addOns.first().waitFor({ state: 'visible', timeout: WAIT });
    const list = await boxes(page);
    expect({ addOns: await addOns.count(), ...(await named(page, list)), repeated: await repeatedIds(page) }, `${JSON.stringify(list)}\n${(await page.locator('body').innerText()).slice(0, 600)}`).toEqual({
      addOns: 2,
      boxes: 2,
      unnamed: 0,
      nameIsLabel: true,
      findableByName: true,
      repeated: [],
    });
  }, 4 * 60_000);
});
