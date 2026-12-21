// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import { K, KIM, USER, book, calendar, oneUser, role, type Calendar } from '../_support/calendars.ts';
import { O, opportunity, pipeline, type Opportunity, type Pipeline } from '../_support/crm.ts';
import { V, fresh, freshPhone, texted, type Conversation } from '../_support/messaging.ts';
import { C, OWNER, done, poll, rest, withRole, type Contact } from '../_support/steps.ts';

const WAIT = 20_000;
const DAY = 86_400_000;
const MINUTE = 60_000;
type Locator = ReturnType<BrowserPage['locator']>;

async function opened(h: Harness, where: string, subAccount = 'Acme', who = USER): Promise<{ page: BrowserPage; errors: string[] }> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount });
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.goto(browser.path(subAccount, where));
  return { page, errors };
}

async function closing(page: BrowserPage | undefined): Promise<void> {
  await page?.context().close().catch(() => undefined);
}

const visible = (l: Locator, ms = WAIT): Promise<boolean> => l.waitFor({ state: 'visible', timeout: ms }).then(() => true, () => false);
const squash = (s: string): string => s.replace(/\s+/g, ' ').trim();

async function pageText(page: BrowserPage): Promise<string> {
  return JSON.stringify(squash(await page.locator('body').innerText().catch(() => '')).slice(0, 900));
}

type Surface = 'inbox' | 'record';

async function surface(h: Harness, expect: Expect, where: Surface, contact: Contact, conversation: Conversation | null): Promise<{ page: BrowserPage; scope: Locator; errors: string[] }> {
  if (where === 'inbox') {
    expect.ok(conversation, 'the inbox surface needs a conversation');
    const { page, errors } = await opened(h, `conversations/${conversation?.id ?? ''}`);
    const scope = page.getByTestId('contact-panel').first();
    expect.ok(await visible(scope), `the conversation's contact panel opens: ${await pageText(page)}`);
    expect.ok(await visible(scope.getByTestId('record-name').first()), `the panel names the Contact: ${await pageText(page)}`);
    return { page, scope, errors };
  }
  const { page, errors } = await opened(h, `contacts/${contact.id}`);
  const scope = page.getByTestId('record-page').first();
  expect.ok(await visible(scope), `the record page opens: ${await pageText(page)}`);
  expect.ok(await visible(scope.getByTestId('record-name').first()), `the record page names the Contact: ${await pageText(page)}`);
  return { page, scope, errors };
}

async function shownAs(page: BrowserPage, at: string): Promise<string> {
  const shown = await page.evaluate((iso) => new Intl.DateTimeFormat('en-GB', {
    timeZone: 'Europe/London', year: 'numeric', month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit',
  }).format(new Date(iso)), at);
  return squash(shown);
}

interface ApptRow {
  shown: boolean;
  bookingId: string | null;
  text: string;
}

async function appointmentRow(scope: Locator, ms = WAIT): Promise<ApptRow> {
  const row = scope.getByTestId('glance-appointment');
  if (!(await visible(row, ms))) return { shown: false, bookingId: null, text: '' };
  const link = row.getByTestId('glance-appointment-link');
  if ((await link.count()) === 0) return { shown: true, bookingId: null, text: squash(await row.innerText()) };
  const href = (await link.getAttribute('href')) ?? '';
  const url = new URL(href, 'http://app.invalid');
  return { shown: true, bookingId: url.searchParams.get('booking'), text: squash(await link.innerText()) };
}

interface DealRow {
  shown: boolean;
  dealId: string | null;
  name: string;
  text: string;
}

async function dealRow(scope: Locator, ms = WAIT): Promise<DealRow> {
  const row = scope.getByTestId('glance-deal');
  if (!(await visible(row, ms))) return { shown: false, dealId: null, name: '', text: '' };
  const text = squash(await row.innerText());
  const link = row.getByTestId('glance-deal-link');
  if ((await link.count()) === 0) return { shown: true, dealId: null, name: '', text };
  const href = (await link.getAttribute('href')) ?? '';
  return { shown: true, dealId: /\/opportunities\/([^/?#]+)/.exec(href)?.[1] ?? null, name: squash(await link.innerText()), text };
}

async function showsBooking(expect: Expect, page: BrowserPage, row: ApptRow, bookingId: string, at: string, what: string, not: readonly string[] = []): Promise<void> {
  expect.ok(row.shown, `${what}: the Appointment row is drawn`);
  expect.equal(row.bookingId, bookingId, `${what}: the Appointment row links to that booking (its text: '${row.text}')`);
  expect.equal(row.text, await shownAs(page, at), `${what}: the row reads the start ${at} in the browser's local date and time`);
  for (const other of not) expect.ok((await shownAs(page, other)) !== row.text, `${what}: the row does not read ${other} ('${row.text}')`);
}

function showsNone(expect: Expect, row: ApptRow, what: string): void {
  expect.ok(row.shown, `${what}: the Appointment row is drawn`);
  expect.equal(row.bookingId, null, `${what}: the Appointment row links to no booking`);
  expect.ok(/\bNone\b/.test(row.text), `${what}: the Appointment row says None ('${row.text}')`);
}

async function contact(h: Harness, expect: Expect, firstName: string, lastName: string, subAccount = 'Acme'): Promise<Contact> {
  return done(expect, rest(h, OWNER, subAccount), C.ContactCreate, { firstName, lastName, phone: freshPhone() }, `adding ${firstName} ${lastName} in ${subAccount}`);
}

async function talking(h: Harness, expect: Expect, who: Contact, body: string): Promise<Conversation> {
  return (await texted(h, expect, who, fresh(body))).conversation;
}

const calendars = new WeakMap<Harness, { sam: Calendar; kim: Calendar }>();

async function acmeCalendars(h: Harness, expect: Expect): Promise<{ sam: Calendar; kim: Calendar }> {
  const had = calendars.get(h);
  if (had) return had;
  const sam = await calendar(h, expect, 'Kitchen design visit', { timeZone: 'UTC', assignment: oneUser(h, USER) });
  const kim = await calendar(h, expect, 'Weekly cabinet fitting', { timeZone: 'UTC', assignment: oneUser(h, KIM) });
  const both = { sam, kim };
  calendars.set(h, both);
  return both;
}

let ahead = 1;
let behind = 1;
const nextDay = (): number => ++ahead;
const pastDay = (): number => -++behind;

function hourNow(): number {
  return Math.floor(Date.now() / 3_600_000) * 3_600_000;
}

async function bookAt(h: Harness, expect: Expect, calendarId: string, contactId: string, start: number, what: string, minutes = 30, subAccount = 'Acme') {
  const as = subAccount === 'Acme' ? {} : { who: `${subAccount} Admin`, subAccount };
  return book(h, expect, { calendarId, contactId, start: new Date(start).toISOString(), durationMinutes: minutes }, what, as);
}

async function cancel(h: Harness, expect: Expect, id: string, occurrenceDate?: string): Promise<void> {
  await done(expect, rest(h, USER), K.BookingCancel, { id, ...(occurrenceDate === undefined ? {} : { occurrenceDate }) }, occurrenceDate ? `cancelling the occurrence on ${occurrenceDate}` : 'cancelling the booking');
}

const isoDate = (t: number): string => new Date(t).toISOString().slice(0, 10);
const WEEKDAY = ['SU', 'MO', 'TU', 'WE', 'TH', 'FR', 'SA'];

async function weekly(h: Harness, expect: Expect, calendarId: string, contactId: string, fromDay: number, time: string, what: string, count = 8) {
  const today = Math.floor(Date.now() / DAY) * DAY;
  const startsOn = isoDate(today + fromDay * DAY);
  const rule = `FREQ=WEEKLY;BYDAY=${WEEKDAY[new Date(`${startsOn}T00:00:00Z`).getUTCDay()] ?? 'MO'}`;
  const made = await book(
    h,
    expect,
    { calendarId, contactId, local: { date: startsOn, time }, timeZone: 'UTC', durationMinutes: 30, recurrence: { rule, timeZone: 'UTC', startsOn, startsAt: time, count } },
    what,
  );
  const at = (weeks: number): string => new Date(Date.parse(`${startsOn}T${time}:00Z`) + weeks * 7 * DAY).toISOString();
  return { made, startsOn, at };
}

async function ownPipeline(h: Harness, expect: Expect, name: string, subAccount = 'Acme'): Promise<Pipeline> {
  return pipeline(h, expect, fresh(name), ['Enquiry', 'Site survey', 'Quote sent'], subAccount);
}

async function deal(h: Harness, expect: Expect, p: Pipeline, stageName: string, name: string, units: number, contactId: string, status: 'open' | 'won' | 'lost' | 'abandoned' = 'open', subAccount = 'Acme'): Promise<Opportunity> {
  return opportunity(h, expect, p, stageName, { name, units, contactId, ...(status === 'open' ? {} : { status }) }, OWNER, subAccount);
}

async function openDeals(h: Harness, expect: Expect, contactId: string): Promise<{ ids: string[]; count: number }> {
  const out = await done(
    expect,
    rest(h, USER),
    O.OpportunityList,
    { filter: { all: [{ field: 'contactId', op: 'is', value: contactId }, { field: 'status', op: 'is', value: 'open' }] }, sort: [{ field: 'createdAt', direction: 'desc' }], limit: 50 },
    'listing the Contact\'s open Opportunities',
  );
  return { ids: out.opportunities.map((o) => o.id), count: out.opportunities.length };
}

interface Scene {
  priya: Contact;
  conversation: Conversation;
  nextId: string;
  nextAt: string;
  others: string[];
  dealId: string;
}
const scenes = new WeakMap<Harness, Scene>();

async function priyaScene(h: Harness, expect: Expect): Promise<Scene> {
  const had = scenes.get(h);
  if (had) return had;
  const { sam } = await acmeCalendars(h, expect);
  const priya = await contact(h, expect, 'Priya', 'Raman');
  const conversation = await talking(h, expect, priya, 'Can we move the kitchen survey');
  const base = hourNow() + 10 * MINUTE;
  const past = base + pastDay() * DAY;
  const cancelled = base + nextDay() * DAY;
  const next = base + nextDay() * DAY;
  const later = base + nextDay() * DAY;
  await bookAt(h, expect, sam.id, priya.id, past, "Priya's visit three weeks back");
  const gone = await bookAt(h, expect, sam.id, priya.id, cancelled, "Priya's visit she cancelled");
  await cancel(h, expect, gone.id);
  const coming = await bookAt(h, expect, sam.id, priya.id, next, "Priya's next design visit");
  await bookAt(h, expect, sam.id, priya.id, later, "Priya's follow-up visit");
  expect.ok(cancelled < next && next < later, `the cancelled visit comes first, then the next, then the later one (${new Date(cancelled).toISOString()}, ${new Date(next).toISOString()}, ${new Date(later).toISOString()})`);
  const refits = await ownPipeline(h, expect, 'Kitchen refits');
  const open = await deal(h, expect, refits, 'Quote sent', 'Raman kitchen refit', 18_500, priya.id);
  await deal(h, expect, await ownPipeline(h, expect, 'Garden rooms'), 'Enquiry', 'Raman garden office', 42_000, priya.id, 'won');
  await deal(h, expect, await ownPipeline(h, expect, 'Bathrooms'), 'Site survey', 'Raman en-suite', 9_000, priya.id, 'lost');
  await deal(h, expect, await ownPipeline(h, expect, 'Loft conversions'), 'Enquiry', 'Raman loft', 61_000, priya.id, 'abandoned');
  const scene: Scene = { priya, conversation, nextId: coming.id, nextAt: new Date(next).toISOString(), others: [new Date(past).toISOString(), new Date(cancelled).toISOString(), new Date(later).toISOString()], dealId: open.id };
  scenes.set(h, scene);
  return scene;
}

async function bothRowsOn(h: Harness, expect: Expect, where: Surface): Promise<void> {
  const s = await priyaScene(h, expect);
  let page: BrowserPage | undefined;
  try {
    const opened_ = await surface(h, expect, where, s.priya, s.conversation);
    page = opened_.page;
    const what = where === 'inbox' ? 'beside her conversation' : 'on her record page';
    expect.ok(await visible(opened_.scope.getByTestId('contact-glance')), `${what} the two rows show: ${await pageText(page)}`);
    await showsBooking(expect, page, await appointmentRow(opened_.scope), s.nextId, s.nextAt, `${what}, her next booking (not the past, cancelled or later one)`, s.others);
    const d = await dealRow(opened_.scope);
    expect.ok(d.shown, `${what} the Opportunity row is drawn`);
    expect.equal({ id: d.dealId, name: d.name }, { id: s.dealId, name: 'Raman kitchen refit' }, `${what} the Opportunity row is her one open Opportunity, not the newer won, lost or abandoned ones ('${d.text}')`);
    expect.ok(d.text.includes('Quote sent'), `${what} it names its stage, Quote sent ('${d.text}')`);
    expect.ok(d.text.includes('18,500'), `${what} it names its value, 18,500 ('${d.text}')`);
    expect.ok(!/more open/i.test(d.text), `${what} with one open it says nothing of more open ('${d.text}')`);
    expect.equal(opened_.errors, [], `${what} the page throws nothing`);
  } finally {
    await closing(page);
  }
}

const inboxRows = (h: Harness, expect: Expect) => bothRowsOn(h, expect, 'inbox');
const recordRows = (h: Harness, expect: Expect) => bothRowsOn(h, expect, 'record');

function rightsWith(calendarsRights: readonly string[], opportunities: readonly string[]) {
  const spec = role({ calendars: calendarsRights });
  return { rights: { ...spec.rights, ...(opportunities.length ? { opportunities } : {}) } };
}

async function underRole(h: Harness, expect: Expect, spec: { rights: Record<string, readonly string[]> }, wantAppt: boolean, wantDeal: boolean, label: string): Promise<void> {
  const s = await priyaScene(h, expect);
  await withRole(h, USER, spec, async () => {
    for (const where of ['inbox', 'record'] as const) {
      let page: BrowserPage | undefined;
      try {
        const opened_ = await surface(h, expect, where, s.priya, s.conversation);
        page = opened_.page;
        const what = `${label}, ${where === 'inbox' ? 'in the inbox panel' : 'on the record page'}`;
        if (wantAppt || wantDeal) expect.ok(await visible(opened_.scope.getByTestId('contact-glance')), `${what}: the strip shows for the row the Role may read: ${await pageText(page)}`);
        else await page.waitForTimeout(4_000);
        const appt = await appointmentRow(opened_.scope, wantAppt ? WAIT : 3_000);
        const d = await dealRow(opened_.scope, wantDeal ? WAIT : 3_000);
        expect.equal(appt.shown, wantAppt, `${what}: the Appointment row is ${wantAppt ? '' : 'not '}drawn`);
        expect.equal(d.shown, wantDeal, `${what}: the Opportunity row is ${wantDeal ? '' : 'not '}drawn`);
        if (wantAppt) expect.equal(appt.bookingId, s.nextId, `${what}: the Appointment row still names her next booking`);
        if (wantDeal) expect.equal(d.dealId, s.dealId, `${what}: the Opportunity row still names her open Opportunity`);
        if (!wantAppt && !wantDeal) expect.equal(await opened_.scope.getByTestId('contact-glance').count(), 0, `${what}: no empty strip is left`);
        expect.equal(opened_.errors, [], `${what}: the page throws nothing`);
      } finally {
        await closing(page);
      }
    }
  });
}

const noCalendarRight = (h: Harness, expect: Expect) => underRole(h, expect, rightsWith([], ['view']), false, true, 'a Role with no Calendars right');
const noOpportunityRight = (h: Harness, expect: Expect) => underRole(h, expect, rightsWith(['view'], []), true, false, 'a Role with no Opportunities right');
const neitherRight = (h: Harness, expect: Expect) => underRole(h, expect, rightsWith([], []), false, false, 'a Role with neither right');

async function otherSubAccount(h: Harness, expect: Expect): Promise<void> {
  const acmeDaniel = await contact(h, expect, 'Daniel', 'Osei');
  const conversation = await talking(h, expect, acmeDaniel, 'Is the worktop template ready');
  const birchDaniel = await contact(h, expect, 'Daniel', 'Osei', 'Birch');
  const birchCal = await calendar(h, expect, 'Showroom appointment', { timeZone: 'UTC', assignment: oneUser(h, 'Birch User') }, { subAccount: 'Birch' });
  const birchBooking = await bookAt(h, expect, birchCal.id, birchDaniel.id, hourNow() + 2 * DAY, "Birch's Daniel's showroom visit", 30, 'Birch');
  const birchDeal = await deal(h, expect, await ownPipeline(h, expect, 'Birch flooring', 'Birch'), 'Quote sent', 'Osei oak flooring', 7_300, birchDaniel.id, 'open', 'Birch');
  let page: BrowserPage | undefined;
  try {
    for (const where of ['inbox', 'record'] as const) {
      const opened_ = await surface(h, expect, where, acmeDaniel, conversation);
      page = opened_.page;
      const what = `Acme's Daniel Osei ${where === 'inbox' ? 'in the inbox panel' : 'on his record page'}`;
      showsNone(expect, await appointmentRow(opened_.scope), what);
      const d = await dealRow(opened_.scope);
      expect.ok(d.shown && d.dealId === null && /\bNone\b/.test(d.text), `${what}: the Opportunity row says None, not Birch's 'Osei oak flooring' ('${d.text}')`);
      expect.ok(!(await opened_.scope.innerText()).includes('Osei oak flooring'), `${what}: Birch's Opportunity is named nowhere`);
      await closing(page);
      page = undefined;
    }
    const birchInAcme = await opened(h, `contacts/${birchDaniel.id}`);
    page = birchInAcme.page;
    await page.waitForTimeout(4_000);
    const strayAppt = await appointmentRow(page.locator('body'), 3_000);
    const strayDeal = await dealRow(page.locator('body'), 1_000);
    expect.ok(strayAppt.bookingId !== birchBooking.id, `Birch's Contact's id opened in Acme never links to his Birch booking (${JSON.stringify(strayAppt)})`);
    expect.ok(strayDeal.dealId !== birchDeal.id && !strayDeal.name.includes('Osei oak flooring'), `nor names his Birch Opportunity (${JSON.stringify(strayDeal)})`);
    expect.ok(!(await page.locator('body').innerText()).includes('Osei oak flooring'), "Birch's Opportunity is named nowhere on Acme's page");
    await closing(page);
    const list = await opened(h, `calendars/list?booking=${birchBooking.id}`);
    page = list.page;
    await page.waitForTimeout(4_000);
    const time = page.getByTestId('booking-sheet').getByTestId('booking-time');
    expect.equal(await time.count(), 0, `Acme's appointment list opened with Birch's booking id shows no time of it: ${await pageText(page)}`);
    expect.equal(list.errors, [], 'and throws nothing');
  } finally {
    await closing(page);
  }
}

async function pastAndCancelledOnly(h: Harness, expect: Expect): Promise<void> {
  const { sam } = await acmeCalendars(h, expect);
  const leah = await contact(h, expect, 'Leah', 'Fitzgerald');
  const base = hourNow() + 10 * MINUTE;
  await bookAt(h, expect, sam.id, leah.id, base + pastDay() * DAY, "Leah's visit last month");
  const gone = await bookAt(h, expect, sam.id, leah.id, base + nextDay() * DAY, "Leah's visit she then cancelled");
  await cancel(h, expect, gone.id);
  let page: BrowserPage | undefined;
  try {
    const opened_ = await surface(h, expect, 'record', leah, null);
    page = opened_.page;
    showsNone(expect, await appointmentRow(opened_.scope), 'Leah with only a past and a cancelled booking');
  } finally {
    await closing(page);
  }
}

async function underWay(h: Harness, expect: Expect): Promise<void> {
  const { sam } = await acmeCalendars(h, expect);
  const omar = await contact(h, expect, 'Omar', 'Haddad');
  const started = Math.floor((Date.now() - 10 * MINUTE) / MINUTE) * MINUTE;
  const now_ = await bookAt(h, expect, sam.id, omar.id, started, "Omar's visit under way", 60);
  const after = hourNow() + nextDay() * DAY;
  await bookAt(h, expect, sam.id, omar.id, after, "Omar's next visit");
  const listed = expect.done<{ bookings: { id: string }[] }>(await rest(h, USER).call('calendars.bookings.list', { filter: 'upcoming', contactId: omar.id }), "listing Omar's upcoming bookings");
  expect.ok(listed.bookings.some((b) => b.id === now_.id), 'calendars.bookings.list counts the booking under way as upcoming');
  let page: BrowserPage | undefined;
  try {
    const opened_ = await surface(h, expect, 'record', omar, null);
    page = opened_.page;
    await showsBooking(expect, page, await appointmentRow(opened_.scope), now_.id, new Date(started).toISOString(), 'Omar with a booking under way', [new Date(after).toISOString()]);
  } finally {
    await closing(page);
  }
}

async function seriesFromThePast(h: Harness, expect: Expect): Promise<void> {
  const { sam, kim } = await acmeCalendars(h, expect);
  const grace = await contact(h, expect, 'Grace', 'Mbeki');
  const s = await weekly(h, expect, kim.id, grace.id, -20, '15:00', "Grace's weekly fitting since three weeks back", 10);
  const single = hourNow() + (60 + nextDay()) * DAY;
  await bookAt(h, expect, sam.id, grace.id, single, "Grace's design visit next month");
  let page: BrowserPage | undefined;
  try {
    let opened_ = await surface(h, expect, 'record', grace, null);
    page = opened_.page;
    await showsBooking(expect, page, await appointmentRow(opened_.scope), s.made.id, s.at(3), "Grace's series, by its next occurrence", [s.at(0), s.at(4), new Date(single).toISOString()]);
    await closing(page);
    await cancel(h, expect, s.made.id, isoDate(Date.parse(s.at(3))));
    opened_ = await surface(h, expect, 'record', grace, null);
    page = opened_.page;
    await showsBooking(expect, page, await appointmentRow(opened_.scope), s.made.id, s.at(4), "Grace's series with its next occurrence cancelled, by the one after", [s.at(3), s.at(0)]);
  } finally {
    await closing(page);
  }
}

async function twoSeries(h: Harness, expect: Expect): Promise<void> {
  const { kim } = await acmeCalendars(h, expect);
  const ravi = await contact(h, expect, 'Ravi', 'Shankar');
  const first = await weekly(h, expect, kim.id, ravi.id, -12, '12:00', "Ravi's weekly fitting from 12 days back", 6);
  const second = await weekly(h, expect, kim.id, ravi.id, -6, '13:00', "Ravi's weekly check-in from 6 days back", 6);
  let page: BrowserPage | undefined;
  try {
    const opened_ = await surface(h, expect, 'record', ravi, null);
    page = opened_.page;
    await showsBooking(expect, page, await appointmentRow(opened_.scope), second.made.id, second.at(1), "Ravi's two series: the later-starting one comes round first, tomorrow", [first.at(2), first.at(0)]);
  } finally {
    await closing(page);
  }
}

async function seriesLinkOpensItsOccurrence(h: Harness, expect: Expect): Promise<void> {
  const { kim } = await acmeCalendars(h, expect);
  const nadia = await contact(h, expect, 'Nadia', 'Kowalczyk');
  const s = await weekly(h, expect, kim.id, nadia.id, -20, '16:30', "Nadia's weekly fitting since three weeks back", 8);
  let page: BrowserPage | undefined;
  try {
    const opened_ = await surface(h, expect, 'record', nadia, null);
    page = opened_.page;
    const row = await appointmentRow(opened_.scope);
    await showsBooking(expect, page, row, s.made.id, s.at(3), "Nadia's series, by its next occurrence", [s.at(0)]);
    await opened_.scope.getByTestId('glance-appointment-link').click();
    await page.waitForURL(/\/calendars\/list/, { timeout: WAIT }).catch(() => undefined);
    expect.equal(new URL(page.url()).searchParams.get('booking'), s.made.id, `the link opens the appointment list at the series: ${page.url()}`);
    const sheet = page.getByTestId('booking-sheet');
    expect.ok(await visible(sheet.getByTestId('booking-time')), `the series' sheet opens with a time: ${await pageText(page)}`);
    expect.ok((await sheet.innerText()).includes('Nadia'), 'the sheet names Nadia');
    const shown = squash(await sheet.getByTestId('booking-time').innerText());
    expect.ok(shown.startsWith(row.text), `the sheet reads the occurrence the row named, '${row.text}', not another; it reads '${shown}'`);
    expect.equal(opened_.errors, [], 'nothing throws');
  } finally {
    await closing(page);
  }
}

async function openOpportunities(h: Harness, expect: Expect): Promise<void> {
  const elena = await contact(h, expect, 'Elena', 'Petrova');
  await deal(h, expect, await ownPipeline(h, expect, 'Conservatories'), 'Quote sent', 'Petrova conservatory', 23_000, elena.id, 'won');
  await deal(h, expect, await ownPipeline(h, expect, 'Driveways'), 'Site survey', 'Petrova driveway', 6_400, elena.id, 'lost');
  await deal(h, expect, await ownPipeline(h, expect, 'Windows'), 'Enquiry', 'Petrova sash windows', 11_250, elena.id, 'abandoned');
  let page: BrowserPage | undefined;
  try {
    let opened_ = await surface(h, expect, 'record', elena, null);
    page = opened_.page;
    let d = await dealRow(opened_.scope);
    expect.ok(d.shown && d.dealId === null && /\bNone\b/.test(d.text), `with only won, lost and abandoned Opportunities the row says None ('${d.text}')`);
    await closing(page);

    const a = await deal(h, expect, await ownPipeline(h, expect, 'Home offices'), 'Enquiry', 'Petrova home office', 15_000, elena.id);
    const b = await deal(h, expect, await ownPipeline(h, expect, 'Extensions'), 'Site survey', 'Petrova rear extension', 88_000, elena.id);
    const c = await deal(h, expect, await ownPipeline(h, expect, 'Garages'), 'Quote sent', 'Petrova garage conversion', 27_500, elena.id);
    const listed = await openDeals(h, expect, elena.id);
    expect.equal(listed, { ids: [c.id, b.id, a.id], count: 3 }, 'opportunities.list answers her three open ones, newest first');
    opened_ = await surface(h, expect, 'record', elena, null);
    page = opened_.page;
    d = await dealRow(opened_.scope);
    expect.equal({ id: d.dealId, name: d.name }, { id: c.id, name: 'Petrova garage conversion' }, `with three open, the row names the newest ('${d.text}')`);
    expect.ok(d.text.includes('Quote sent') && d.text.includes('27,500'), `with its stage and value ('${d.text}')`);
    expect.ok(/\b2 more open\b/.test(d.text), `and says 2 more open ('${d.text}')`);
    await closing(page);

    await done(expect, rest(h, USER), O.StatusSet, { id: c.id, status: 'won' }, 'Sam marks the garage conversion won');
    opened_ = await surface(h, expect, 'record', elena, null);
    page = opened_.page;
    d = await dealRow(opened_.scope);
    expect.equal(d.dealId, b.id, `once the newest is won, the row names the next newest open one ('${d.text}')`);
    expect.ok(/\b1 more open\b/.test(d.text), `and says 1 more open ('${d.text}')`);
  } finally {
    await closing(page);
  }
}

async function linksOpen(h: Harness, expect: Expect): Promise<void> {
  const s = await priyaScene(h, expect);
  let page: BrowserPage | undefined;
  try {
    for (const where of ['record', 'inbox'] as const) {
      const opened_ = await surface(h, expect, where, s.priya, s.conversation);
      page = opened_.page;
      const what = where === 'inbox' ? 'from the inbox panel' : 'from the record page';
      const row = await appointmentRow(opened_.scope);
      await opened_.scope.getByTestId('glance-appointment-link').click();
      await page.waitForURL(/\/calendars\/list/, { timeout: WAIT }).catch(() => undefined);
      const url = new URL(page.url());
      expect.ok(url.pathname.endsWith('/calendars/list') && url.searchParams.get('booking') === s.nextId, `${what} the link opens the appointment list at ?booking=${s.nextId}: ${page.url()}`);
      const sheet = page.getByTestId('booking-sheet');
      expect.ok(await visible(sheet), `${what} the booking's sheet opens: ${await pageText(page)}`);
      const time = sheet.getByTestId('booking-time');
      expect.ok(await visible(time), `${what} the sheet shows the booking's time: ${await pageText(page)}`);
      const shown = squash(await time.innerText());
      expect.ok(shown.startsWith(row.text), `${what} the sheet is that booking's: its time '${shown}' starts as the row read, '${row.text}'`);
      expect.ok((await sheet.innerText()).includes('Priya'), `${what} the sheet names Priya`);
      if (where === 'record') {
        await page.goBack();
        const back = page.getByTestId('record-page').first();
        expect.ok(await visible(back.getByTestId('glance-deal-link')), `back on the record page the Opportunity link shows: ${await pageText(page)}`);
        await back.getByTestId('glance-deal-link').click();
        await page.waitForURL(/\/opportunities\//, { timeout: WAIT }).catch(() => undefined);
        expect.ok(new URL(page.url()).pathname.endsWith(`/opportunities/${s.dealId}`), `the Opportunity link opens its page: ${page.url()}`);
      }
      expect.equal(opened_.errors, [], `${what} nothing throws`);
      await closing(page);
      page = undefined;
    }
  } finally {
    await closing(page);
  }
}

interface Searched {
  tag: string;
  hit: Locator;
  page: BrowserPage;
  errors: string[];
}

const searchTexts = new WeakMap<Harness, { tag: string; decoy: string }>();
const HANNAH = 'Leeds';

async function searchScene(h: Harness, expect: Expect): Promise<{ tag: string; decoy: string }> {
  const had = searchTexts.get(h);
  if (had) return had;
  const hannah = await contact(h, expect, 'Hannah', 'Okafor');
  const femi = await contact(h, expect, 'Femi', 'Adeyemi');
  const tag = `wd${Date.now().toString(36)}`;
  const body = `Is the Walnut Dresser ready for collection on Friday? Order (ref 4471.B) - we can deliver it, Delivery to Leeds is fine. ${tag}`;
  const decoyBody = `Parcel 4471-B for the dresser was left at reception, see you Friday ${tag}x`;
  await texted(h, expect, hannah, body);
  await texted(h, expect, femi, decoyBody);
  for (const q of ['walnut', '4471']) {
    await poll(async () => {
      const found = await done(expect, rest(h, USER), V.Search, { q: `${q} ${tag}` }, `searching '${q}'`);
      return found.hits.length > 0 ? true : null;
    }, `the texts are found by '${q}'`, 60_000);
  }
  const scene = { tag, decoy: 'reception' };
  searchTexts.set(h, scene);
  return scene;
}

async function searchFor(h: Harness, expect: Expect, q: string, marker: string, page?: BrowserPage, errors: string[] = []): Promise<Searched> {
  let p = page;
  if (!p) {
    const o = await opened(h, 'conversations');
    p = o.page;
    errors = o.errors;
  }
  const box = p.getByTestId('inbox-search');
  expect.ok(await visible(box), `the inbox's search box shows: ${await pageText(p)}`);
  await box.fill(q);
  const results = p.getByTestId('search-results');
  await visible(results);
  const hit = results.locator('li').filter({ hasText: marker }).first();
  return { tag: marker, hit, page: p, errors };
}

async function matches(l: Locator): Promise<string[]> {
  return (await l.getByTestId('search-match').allInnerTexts()).map((t) => t.trim());
}

async function searchBoldsWords(h: Harness, expect: Expect): Promise<void> {
  const { tag } = await searchScene(h, expect);
  let page: BrowserPage | undefined;
  try {
    const s = await searchFor(h, expect, `wALNUT DRESSER ${tag}`, HANNAH);
    page = s.page;
    expect.ok(await visible(s.hit), `searching 'wALNUT DRESSER' finds Hannah's text: ${await pageText(page)}`);
    const bold = await matches(s.hit);
    expect.equal(bold.filter((b) => b.toLowerCase() !== tag), ['Walnut', 'Dresser'], `each word is in bold as the message writes it, whatever the case typed (bold: ${JSON.stringify(bold)})`);
    expect.ok((await s.hit.innerText()).includes('Is the Walnut Dresser ready'), 'the snippet keeps its words in their order');
    expect.equal(s.errors, [], 'the page throws nothing');
  } finally {
    await closing(page);
  }
}

async function searchRegexCharacters(h: Harness, expect: Expect): Promise<void> {
  const { tag, decoy } = await searchScene(h, expect);
  let page: BrowserPage | undefined;
  try {
    let s = await searchFor(h, expect, `(ref ${tag}`, HANNAH);
    page = s.page;
    expect.ok(await visible(s.hit), `searching '(ref' finds Hannah's text: ${await pageText(page)}`);
    expect.equal((await matches(s.hit)).filter((b) => b.toLowerCase() !== tag), ['(ref'], "'(ref' is in bold as itself, and nothing else");

    const thrown: string[][] = [s.errors];
    await closing(page);
    s = await searchFor(h, expect, `4471.B ${tag}`, HANNAH);
    thrown.push(s.errors);
    page = s.page;
    expect.ok(await visible(s.hit), `searching '4471.B' finds Hannah's text: ${await pageText(page)}`);
    expect.equal((await matches(s.hit)).filter((b) => b.toLowerCase() !== tag), ['4471.B'], "'4471.B' is in bold in Hannah's text");
    const femi = page.getByTestId('search-results').locator('li').filter({ hasText: decoy }).first();
    expect.ok(await visible(femi, 5_000), `Femi's text (4471-B) is a hit too, the server reading '4471' and 'b': ${await pageText(page)}`);
    const femiBold = await matches(femi);
    expect.ok(!femiBold.some((t) => t.includes('4471')), `the '.' matches only a dot: nothing of Femi's '4471-B' is in bold (bold: ${JSON.stringify(femiBold)})`);

    await closing(page);
    s = await searchFor(h, expect, `Friday? ${tag}`, HANNAH);
    thrown.push(s.errors);
    page = s.page;
    expect.ok(await visible(s.hit), `searching 'Friday?' finds Hannah's text: ${await pageText(page)}`);
    expect.equal((await matches(s.hit)).filter((b) => b.toLowerCase() !== tag), ['Friday?'], "'Friday?' is in bold as itself in Hannah's text");
    const femiFriday = page.getByTestId('search-results').locator('li').filter({ hasText: decoy }).first();
    expect.ok(await visible(femiFriday, 5_000), `Femi's text is a hit too: ${await pageText(page)}`);
    const femiFridayBold = await matches(femiFriday);
    expect.ok(!femiFridayBold.some((t) => /friday/i.test(t)), `the '?' is no regex: Femi's plain 'Friday' is not in bold (bold: ${JSON.stringify(femiFridayBold)})`);

    for (const q of ['.', '(', '.*']) {
      await page.getByTestId('inbox-search').fill(q);
      await page.waitForTimeout(1_000);
      const box = page.getByTestId('inbox-search');
      expect.ok(await visible(box, 5_000), `after searching '${q}' the inbox still stands: ${await pageText(page)}`);
      let bold: string[] = [];
      for (let i = 0; i < 20; i++) {
        bold = (await page.getByTestId('search-match').allInnerTexts()).map((b) => b.trim());
        if (bold.every((b) => b === q)) break;
        await page.waitForTimeout(500);
      }
      expect.equal(bold.filter((b) => b !== q), [], `searching '${q}' puts in bold only '${q}' itself, never other text`);
    }
    expect.equal(thrown.flat(), [], 'no page throws');
  } finally {
    await closing(page);
  }
}

async function searchOverlappingWords(h: Harness, expect: Expect): Promise<void> {
  const { tag } = await searchScene(h, expect);
  let page: BrowserPage | undefined;
  try {
    const s = await searchFor(h, expect, `deliver delivery ${tag}`, HANNAH);
    page = s.page;
    expect.ok(await visible(s.hit), `searching 'deliver delivery' finds Hannah's text: ${await pageText(page)}`);
    expect.equal((await matches(s.hit)).filter((b) => b.toLowerCase() !== tag), ['deliver', 'Delivery'], "'deliver' and 'Delivery' are each in bold whole");
  } finally {
    await closing(page);
  }
}

const run =
  (check: (h: Harness, expect: Expect) => Promise<void>): AttackChecks[string] =>
  async ({ h, expect }) => {
    h.currentStep = `contact-glance.${check.name}`;
    await check(h, expect);
  };

const checks: AttackChecks = {
  'the inbox panel shows the next booking and the open Opportunity': run(inboxRows),
  'the record page shows the next booking and the open Opportunity': run(recordRows),
  'a Role with no Calendars right sees no Appointment row': run(noCalendarRight),
  'a Role with no Opportunities right sees no Opportunity row': run(noOpportunityRight),
  'a Role with neither right sees no strip': run(neitherRight),
  "another Sub-account's bookings and Opportunities never show": run(otherSubAccount),
  'past and cancelled bookings leave None': run(pastAndCancelledOnly),
  'a booking under way is the next appointment': run(underWay),
  'a series from the past counts by its next occurrence': run(seriesFromThePast),
  'of two series the one coming round first is next': run(twoSeries),
  "a series' link opens its sheet at the occurrence the row named": run(seriesLinkOpensItsOccurrence),
  'won, lost and abandoned do not count; several open count': run(openOpportunities),
  "the links open the booking's sheet and the Opportunity": run(linksOpen),
  'search bolds each word without regard to case': run(searchBoldsWords),
  'search matches regex characters as themselves': run(searchRegexCharacters),
  'search bolds overlapping words whole': run(searchOverlappingWords),
};

export default checks;
