// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Harness } from '../src/index.ts';
import type { HarnessBrowser } from '../src/browser.ts';
import { acceptanceExpect } from './attack-acceptance.ts';
import { ADMIN, BRAND, allDay, asVisitor, calendar, contact, freshDay, instant, ok, rest, roomCalendar, said, unique, userId, visitor, type BookingOut } from './attack-calendars.ts';
import { attackCheck } from '../src/acceptance/attacks.ts';

let h: Harness;
let browser: HarnessBrowser;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  for (const who of ['Sam', 'Kim']) ok(await rest(h, ADMIN).call('calendars.schedules.set', { userId: userId(h, who), hours: allDay('UTC') }), `setting ${who}'s hours`);
  browser = await h.browser();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const WAIT = 20_000;
const FILE = 'calendars-top-tier.ts';
const check = <T = void>(name: string, given: Record<string, string> = {}) => attackCheck<T>(FILE, name, { h, expect: acceptanceExpect, given });
const FAKE_CALENDAR = 'fake-calendar';
interface Scrolled {
  parentElement: Scrolled | null;
  scrollHeight: number;
  clientHeight: number;
  scrollTop: number;
  getBoundingClientRect(): { top: number; height: number };
}
const DAY = 86_400_000;
const dateOf = (at: number) => new Date(at).toISOString().slice(0, 10);
const localDate = (at: string, timeZone: string) => new Intl.DateTimeFormat('en-CA', { timeZone, year: 'numeric', month: '2-digit', day: '2-digit' }).format(new Date(at));
const admin = () => rest(h, ADMIN);
const host = () => h.world.brands.find((brand) => brand.name === BRAND)?.host ?? '';
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function poll<T>(read: () => Promise<T | null>, ms = WAIT): Promise<T | null> {
  const until = Date.now() + ms;
  for (;;) {
    const got = await read();
    if (got !== null || Date.now() > until) return got;
    await sleep(250);
  }
}

type Page = Awaited<ReturnType<HarnessBrowser['page']>>;
type Section = 'basics' | 'team' | 'location' | 'availability' | 'rules' | 'form' | 'payments' | 'notifications' | 'sync';

async function editor(calendarId: string, section: Section = 'basics', page?: Page): Promise<Page> {
  const p = page ?? (await browser.page({ as: ADMIN, subAccount: 'Acme' }));
  await p.goto(browser.path('Acme', `calendars/settings/${calendarId}`));
  await p.getByTestId('calendar-editor').waitFor({ state: 'visible', timeout: WAIT });
  await p.getByTestId(`editor-nav-${section}`).click({ timeout: WAIT });
  await p.getByTestId(`editor-section-${section}`).waitFor({ state: 'visible', timeout: WAIT });
  return p;
}

const shown = (page: Page, section: Section) => page.getByTestId(`editor-section-${section}`);

async function save(page: Page): Promise<void> {
  await page.getByTestId('calendar-editor-save').click({ timeout: WAIT });
}

async function choose(page: Page, trigger: ReturnType<Page['getByTestId']>, option: string | RegExp): Promise<void> {
  await trigger.click({ timeout: WAIT });
  await page.getByRole('option', { name: option }).first().click({ timeout: WAIT });
}

async function addPerson(page: Page, scope: ReturnType<Page['getByTestId']>, who: RegExp): Promise<void> {
  await scope.locator('button[aria-label^="Team members"]').first().click({ timeout: WAIT });
  await page.getByRole('option', { name: who }).first().click({ timeout: WAIT });
}

interface CalendarRead {
  name: string;
  preset: string | null;
  seats: number;
  noticeMinutes: number;
  fixedTimeZone: boolean;
  notifyStaff: boolean;
  timeZone: string;
  locations: { kind: string; address?: string }[];
  reminders: { minutesBefore: number; channel: string; body: string }[];
  assignment: { mode: string; userIds: string[]; bookerPicks: boolean };
  payment: { price: { amountMicros: number } | null } | null;
}
const read = async (id: string) => ok<CalendarRead>(await admin().call('calendars.get', { id }), 'reading the Calendar');
async function until(id: string, done: (c: CalendarRead) => boolean): Promise<CalendarRead> {
  return (await poll(async () => { const c = await read(id); return done(c) ? c : null; })) ?? read(id);
}

it("regression: a clash's new time is read in the User's own zone, not the browser's", async () => {
  const zone = 'Europe/Madrid';
  const sam = rest(h, 'Sam');
  ok(await admin().call('calendars.schedules.set', { userId: userId(h, 'Sam'), hours: allDay('UTC') }), "Sam's hours");
  const cal = await calendar(h, { name: unique('Bayside Dental consult'), timeZone: zone, durationMinutes: 60, slotIntervalMinutes: 60, hours: allDay(zone), assignment: { mode: 'one', userIds: [userId(h, 'Sam')], bookerPicks: false } });
  const { code, state } = await check<{ code: string; state: string }>('calendar-approval', { who: 'Sam' });
  const connection = ok<{ id: string; calendars: { id: string }[] }>(await sam.call('calendars.connections.connect', { provider: FAKE_CALENDAR, kind: 'calendar', code, state }), 'Sam connects his outside calendar');
  try {
    ok(await sam.call('calendars.connections.update', { id: connection.id, calendars: connection.calendars.map((c, i) => ({ id: c.id, blocks: true, receivesBookings: i === 0 })) }), 'it blocks his time');
    const day = freshDay(2);
    await check('outside-event', { userId: userId(h, 'Sam'), title: 'Root canal (outside)', start: instant(day, '17:00', zone), end: instant(day, '18:00', zone) });
    const booking = ok<BookingOut>(await visitor(h).call('calendars.bookings.create', { calendarId: cal.id, person: { firstName: 'Rosa', lastName: 'Delgado', email: `rosa.${Date.now()}@example.com` }, local: { date: day, time: '17:00' }, timeZone: zone }), 'Rosa books 17:00 Madrid');
    await check('reconcile');
    const clash = await poll(async () => ok<{ clashes: { id: string; bookingId: string }[] }>(await sam.call('calendars.clashes.list', { status: 'open' }), "Sam's clashes").clashes.find((c) => c.bookingId === booking.id) ?? null);
    if (!clash) throw new Error('no clash for the booking');
    const page = await browser.page({ as: 'Sam', subAccount: 'Acme', timezoneId: 'Asia/Tokyo' });
    await page.addInitScript({ content: "window.localStorage.setItem('madops.preferences', JSON.stringify({ timeZone: 'Europe/London' }));" });
    await page.goto(browser.path('Acme', 'settings/calendar-sync'));
    const card = page.locator('[data-testid="calendar-clash"]').first();
    await card.getByTestId('clash-reschedule').click({ timeout: WAIT });
    await card.locator('input[type="datetime-local"]').fill(`${day}T10:00`);
    await card.getByTestId('clash-move').click();
    const want = instant(day, '10:00', 'Europe/London');
    const moved = await poll(async () => {
      const b = ok<BookingOut>(await admin().call('calendars.bookings.get', { id: booking.id }), 'reading the booking');
      return b.start !== booking.start ? b : null;
    });
    const text = await page.locator('body').innerText();
    expect(moved?.start ?? null, `wanted 10:00 London (${want}); page: ${text.slice(0, 500)}`).toBe(want);
  } finally {
    await sam.call('calendars.connections.disconnect', { id: connection.id });
  }
}, 5 * 60_000);

it("regression: the embed code's frame address is a whole address on the Brand's host, so it works on an outside site", async () => {
  const { cal } = await roomCalendar(h, { name: unique('Bayside Dental cleaning') });
  const out = ok<{ link: string; embed: string }>(await admin().call('calendars.pages.update', { calendarId: cal.id, published: true }), 'publishing the page');
  const src = /src="([^"]*)"/.exec(out.embed)?.[1] ?? '';
  expect(src.startsWith(`https://${host()}/book/`), `the embed code: ${out.embed}`).toBe(true);
}, 120_000);

it("regression: adding a person in a round-robin Calendar's Team section keeps it round robin, with its pool", async () => {
  const cal = await calendar(h, { name: unique('Bayside Dental hygiene'), timeZone: 'UTC', hours: allDay('UTC'), assignment: { mode: 'round-robin', userIds: [userId(h, 'Sam')], bookerPicks: false } });
  const page = await editor(cal.id, 'team');
  await addPerson(page, shown(page, 'team'), /Kim/);
  await save(page);
  const after = await until(cal.id, (c) => c.assignment.userIds.length === 2);
  expect({ mode: after.assignment.mode, pool: [...after.assignment.userIds].sort() }).toEqual({ mode: 'round-robin', pool: [userId(h, 'Sam'), userId(h, 'Kim')].sort() });
}, 5 * 60_000);

it('regression: saving the Notifications section keeps a WhatsApp reminder on WhatsApp with its Channel account', async () => {
  const cal = await calendar(h, { name: unique('Bayside Dental check-up'), timeZone: 'UTC', hours: allDay('UTC') });
  const whatsapp = { id: await check<string>('cast-account', { name: 'Acme WhatsApp' }) };
  ok(await admin().call('calendars.reminders.set', { calendarId: cal.id, reminders: [{ minutesBefore: 1440, channel: 'whatsapp', channelAccountId: whatsapp.id, body: 'Hi {{contact.firstName}}, see you tomorrow at Bayside Dental.' }], window: null }), 'a WhatsApp reminder');
  const page = await editor(cal.id, 'notifications');
  await shown(page, 'notifications').getByTestId('reminder-0-body').fill('Hi {{contact.firstName}}, see you tomorrow at Bayside Dental, 2 Harbour Road.');
  await save(page);
  await poll(async () => ((await read(cal.id)).reminders[0]?.body.includes('Harbour Road') ? true : null));
  const { rows } = await h.pools.admin.query<{ data: { reminders: { channel: string; channelAccountId?: string; body: string }[] } }>('SELECT data FROM calendar_objects WHERE id = $1', [cal.id]);
  const kept = rows[0]?.data.reminders.map((r) => ({ channel: r.channel, channelAccountId: r.channelAccountId ?? null, body: r.body }));
  expect(kept, 'the reminder as saved').toEqual([{ channel: 'whatsapp', channelAccountId: whatsapp.id, body: 'Hi {{contact.firstName}}, see you tomorrow at Bayside Dental, 2 Harbour Road.' }]);
}, 5 * 60_000);

it("regression: a booking with one of the Sub-account's own statuses still counts in the Bookings Metric", async () => {
  const cal = await calendar(h, { name: unique('Bayside Dental whitening'), timeZone: 'UTC', hours: allDay('UTC'), assignment: { mode: 'one', userIds: [userId(h, 'Kim')], bookerPicks: false } });
  const status = unique('Arrived late');
  ok(await admin().call('calendars.statuses.create', { name: status }), 'a status of Acme\'s own');
  const day = freshDay(3);
  const a = ok<BookingOut>(await admin().call('calendars.bookings.create', { calendarId: cal.id, contactId: await contact(h, { firstName: 'Rosa', lastName: 'Delgado' }), local: { date: day, time: '09:00' }, timeZone: 'UTC' }), 'booking Rosa');
  const b = ok<BookingOut>(await admin().call('calendars.bookings.create', { calendarId: cal.id, contactId: await contact(h, { firstName: 'Marcus', lastName: 'Bell' }), local: { date: day, time: '10:00' }, timeZone: 'UTC' }), 'booking Marcus');
  const report = () => check<{ total: number; byStatus: Record<string, number> }>('bookings-report', { calendarId: cal.id, day, statuses: 'showed,no-show' });
  ok(await admin().call('calendars.bookings.update', { id: a.id, status: 'showed' }), 'Rosa showed');
  const first = await poll(async () => { const r = await report(); return r.total === 2 && r.byStatus['showed'] === 1 ? r : null; }, 60_000);
  if (!first) throw new Error(`the report never took in the first change: ${JSON.stringify(await report())}`);
  ok(await admin().call('calendars.bookings.update', { id: a.id, status }), `Rosa set to "${status}"`);
  ok(await admin().call('calendars.bookings.update', { id: b.id, status: 'no-show' }), 'Marcus a no-show');
  const after = await poll(async () => { const r = await report(); return r.byStatus['no-show'] === 1 ? r : null; }, 60_000);
  expect(after ? after.total : null, `the report after: ${JSON.stringify(after)}`).toBe(2);
}, 5 * 60_000);

it('regression: a week with 210 appointments shows all 210 on the grid', async () => {
  const contactId = await contact(h, { firstName: 'Marcus', lastName: 'Bell' });
  const now = Date.now();
  const monday = now - ((new Date(now).getUTCDay() + 6) % 7) * DAY;
  const day = dateOf(monday + 9 * DAY);
  const calendars: string[] = [];
  for (let i = 0; i < 7; i++) calendars.push((await roomCalendar(h, { name: unique('Bayside Dental chair'), durationMinutes: 15, slotIntervalMinutes: 15, timeZone: 'UTC', hours: allDay('UTC') }, 'UTC')).cal.id);
  const asks: { calendarId: string; start: string; title: string }[] = [];
  for (const [chair, calendarId] of calendars.entries()) {
    for (let q = 0; q < 30; q++) {
      const start = new Date(Date.parse(`${day}T08:00:00Z`) + q * 15 * 60_000).toISOString();
      asks.push({ calendarId, start, title: `Checkup ${q + 1} in chair ${chair + 1}` });
    }
  }
  for (let i = 0; i < asks.length; i += 15) {
    const outcomes = await Promise.all(asks.slice(i, i + 15).map((a) => admin().call('calendars.bookings.create', { ...a, contactId })));
    for (const o of outcomes) if (!o.ok) throw new Error(`booking the busy week: ${said(o)}`);
  }
  const page = await browser.page({ as: ADMIN, subAccount: 'Acme' });
  await page.addInitScript({ content: `
    window.weekFormats = { headers: 0, clocks: 0 };
    Intl.DateTimeFormat = new Proxy(Intl.DateTimeFormat, {
      construct(target, args, newTarget) {
        const options = args[1] ?? {};
        if (options.weekday === 'short' && options.timeZone === 'UTC') window.weekFormats.headers++;
        if (options.hourCycle === 'h23' && options.year && options.second) window.weekFormats.clocks++;
        return Reflect.construct(target, args, newTarget);
      }
    });` });
  await page.setViewportSize({ width: 1600, height: 1000 });
  await page.goto(browser.path('Acme', 'calendars'));
  await page.getByTestId('calendar-grid').waitFor({ state: 'visible', timeout: WAIT });
  await page.evaluate('window.weekFormats = { headers: 0, clocks: 0 }');
  const [nextPage] = await Promise.all([
    page.waitForResponse(response => {
      const url = new URL(response.url());
      return url.pathname.endsWith('/api/calendars/bookings/list') && url.searchParams.has('cursor');
    }),
    page.getByRole('button', { name: 'Next' }).first().click(),
  ]);
  expect(nextPage.status()).toBe(200);
  const { data } = await nextPage.json() as { data: { bookings: { id: string; title: string | null }[] } };
  const titles = new Set(asks.map(a => a.title));
  const lastPageBooking = data.bookings.find(b => b.title !== null && titles.has(b.title));
  if (!lastPageBooking?.title) throw new Error('The next page did not contain one of the booked checkups');
  const column = page.locator(`[data-testid="day-column"][data-date="${day}"]`);
  const buttons = column.getByTestId('booking-event');
  await buttons.nth(209).waitFor({ state: 'attached', timeout: WAIT });
  const formats = await page.evaluate<{ headers: number; clocks: number }>('window.weekFormats');
  expect(formats.headers, 'weekday formatters while drawing the next week').toBeLessThan(asks.length);
  expect(formats.clocks, 'wall-clock formatters while placing appointments').toBeLessThan(asks.length);
  const shown = await buttons.evaluateAll(elements => elements.map(element => (element as unknown as { getAttribute(name: string): string | null }).getAttribute('aria-label')?.split(',')[0]));
  expect(shown.filter(title => title && titles.has(title)).sort()).toEqual([...titles].sort());
  const selected = column.getByRole('button', { name: new RegExp('^' + lastPageBooking.title + ',') });
  await selected.focus();
  const [details] = await Promise.all([
    page.waitForResponse(response => {
      const url = new URL(response.url());
      return url.pathname.endsWith('/api/calendars/bookings/get') && url.searchParams.get('id') === lastPageBooking.id;
    }),
    selected.press('Enter'),
  ]);
  expect(details.status()).toBe(200);
  await page.getByTestId('booking-sheet').getByText(lastPageBooking.title, { exact: true }).first().waitFor();
}, 8 * 60_000);

it("regression: the change-or-cancel page opens on the booking's own date for a late-evening booking west of UTC", async () => {
  const zone = 'America/Los_Angeles';
  const cal = await calendar(h, { name: unique('Bayside Dental evening clinic'), timeZone: zone, hours: allDay(zone), assignment: { mode: 'one', userIds: [userId(h, 'Sam')], bookerPicks: false } });
  const date = freshDay(2);
  const start = instant(date, '20:30', zone);
  const made = ok<BookingOut>(await asVisitor(h, cal.id, { start, timeZone: zone, person: { firstName: 'Rosa', lastName: 'Delgado' } }), 'Rosa books 20:30 in Los Angeles');
  const link = ok<{ selfService: { link: string } | null }>(await admin().call('calendars.bookings.get', { id: made.id }), 'reading the booking').selfService?.link ?? '';
  const page = await browser.page({ host: host(), timezoneId: zone });
  await page.goto(new URL(link, `https://${host()}`).href);
  await page.getByTestId('booking-manage-change').click({ timeout: WAIT });
  const chosen = page.locator('[role="gridcell"][aria-selected="true"] button').first();
  await chosen.waitFor({ state: 'visible', timeout: WAIT });
  const opened = (await chosen.getAttribute('data-date')) ?? '';
  expect(opened, `the page opened on ${opened} for ${date} 20:30 in ${zone} (${start})`).toBe(localDate(start, zone));
}, 5 * 60_000);

it('regression: clicking an empty time on the week grid opens Book appointment at that day and time', async () => {
  const { cal } = await roomCalendar(h, { name: unique('Bayside Dental x-ray'), timeZone: 'UTC', hours: allDay('UTC') }, 'UTC');
  void cal;
  const page = await browser.page({ as: ADMIN, subAccount: 'Acme', timezoneId: 'UTC' });
  await page.setViewportSize({ width: 1600, height: 1000 });
  await page.goto(browser.path('Acme', 'calendars'));
  await page.getByTestId('calendar-grid').waitFor({ state: 'visible', timeout: WAIT });
  const columns = page.locator('[data-testid="day-column"]');
  await columns.first().waitFor({ state: 'visible', timeout: WAIT });
  const thisWeek = (await columns.first().getAttribute('data-date')) ?? '';
  await page.getByRole('button', { name: 'Next' }).first().click();
  for (let i = 0; i < 80 && ((await columns.first().getAttribute('data-date')) ?? thisWeek) === thisWeek; i++) await page.waitForTimeout(250);
  const column = columns.nth(3);
  const date = (await column.getAttribute('data-date')) ?? '';
  await column.evaluate((node) => {
    const el = node as unknown as Scrolled;
    let scroller = el.parentElement;
    while (scroller && scroller.scrollHeight <= scroller.clientHeight + 1) scroller = scroller.parentElement;
    const r = el.getBoundingClientRect();
    if (scroller) scroller.scrollTop += r.top + (r.height * 14) / 24 - scroller.getBoundingClientRect().top - 200;
  });
  const box = await column.boundingBox();
  if (!box) throw new Error('no day column on the page');
  await page.mouse.click(box.x + box.width / 2, box.y + (box.height * 14) / 24 + 6);
  const dialog = page.getByTestId('book-dialog');
  await dialog.waitFor({ state: 'visible', timeout: WAIT });
  let picked: string[] = [];
  let values: string[] = [];
  let timeShown = false;
  for (let i = 0; i < 80 && !timeShown; i++) {
    if (i > 0) await page.waitForTimeout(250);
    picked = await dialog.locator('[aria-selected="true"], [aria-pressed="true"], [aria-checked="true"]').allInnerTexts();
    values = await dialog.locator('input').evaluateAll((els) => els.map((e) => (e as unknown as { value: string }).value));
    timeShown = [...picked, ...values].some((text) => /\b(14:00|2:00\s?PM)\b/i.test(text));
  }
  const dateShown = values.includes(date) ? date : '';
  expect({ date: dateShown, time: timeShown }, `picked ${JSON.stringify(picked)}; inputs ${JSON.stringify(values)}`).toEqual({ date, time: true });
}, 5 * 60_000);

describe("a Calendar's settings page", () => {
  it('each section saves what was changed in it, all with one Save', async () => {
    const cal = await calendar(h, { name: unique('Bayside Dental cleaning'), timeZone: 'UTC', hours: allDay('UTC'), assignment: { mode: 'one', userIds: [userId(h, 'Sam')], bookerPicks: false } });
    const name = unique('Bayside Dental scale and polish');
    const before = await read(cal.id);
    const page = await editor(cal.id, 'basics');
    await page.locator('#cal-name').fill(name);
    await page.getByTestId('editor-nav-team').click();
    await page.locator('#cal-seats').fill('3');
    await page.getByTestId('editor-nav-location').click();
    await page.locator('#loc-address').click();
    await shown(page, 'location').getByTestId('loc-address').fill('2 Harbour Road, Bayside');
    await page.getByTestId('editor-nav-rules').click();
    await page.locator('#rule-noticeMinutes').fill('120');
    await page.getByTestId('editor-nav-form').click();
    await shown(page, 'form').getByTestId('form-fixed-zone').click();
    await page.getByTestId('editor-nav-notifications').click();
    await page.locator('#notify-staff').click();
    await shown(page, 'notifications').getByTestId('reminder-add').click();
    const marked = await page.getByTestId('editor-nav').getByText('Not saved yet', { exact: false }).count();
    await save(page);
    const after = await until(cal.id, (c) => c.name === name && c.seats === 3 && c.noticeMinutes === 120 && c.fixedTimeZone && c.reminders.length === 1 && c.notifyStaff !== before.notifyStaff && c.locations.some((l) => l.kind === 'address'));
    expect({
      name: after.name,
      seats: after.seats,
      address: after.locations.find((l) => l.kind === 'address')?.address ?? null,
      notice: after.noticeMinutes,
      fixedTimeZone: after.fixedTimeZone,
      notifyStaff: after.notifyStaff !== before.notifyStaff,
      reminders: after.reminders.length,
      marked: marked > 0,
    }).toEqual({ name, seats: 3, address: '2 Harbour Road, Bayside', notice: 120, fixedTimeZone: true, notifyStaff: true, reminders: 1, marked: true });
    await page.getByTestId('editor-nav-basics').click();
    expect(await page.locator('#cal-name').inputValue()).toBe(name);
  }, 5 * 60_000);

  it("the Payments section changes a paid Calendar's price", async () => {
    const paid = await check<{ calendarId: string }>('paid-calendar', { name: unique('Bayside Dental whitening') });
    const page = await editor(paid.calendarId, 'payments');
    await page.locator('#pay-price').fill('75');
    await save(page);
    const after = await until(paid.calendarId, (c) => c.payment?.price?.amountMicros === 75_000_000);
    expect(after.payment?.price?.amountMicros ?? null).toBe(75_000_000);
  }, 5 * 60_000);

  it('a Calendar goes from one person to round robin with booker picks, to collective and back to one, each kept and shown again', async () => {
    const cal = await calendar(h, { name: unique('Bayside Dental implants'), timeZone: 'UTC', hours: allDay('UTC'), assignment: { mode: 'one', userIds: [userId(h, 'Sam')], bookerPicks: false } });
    const sam = userId(h, 'Sam');
    const kim = userId(h, 'Kim');
    const page = await editor(cal.id, 'team');
    const team = shown(page, 'team');
    await choose(page, team.getByTestId('cal-mode'), 'Round robin');
    await addPerson(page, team, /Kim/);
    await page.locator('#cal-booker-picks').click();
    await save(page);
    const roundRobin = (await until(cal.id, (c) => c.assignment.mode === 'round-robin' && c.assignment.userIds.length === 2 && c.assignment.bookerPicks)).assignment;
    await editor(cal.id, 'team', page);
    const chips = await shown(page, 'team').locator('[data-testid="people-chosen"] li').count();
    const modeShown = await shown(page, 'team').getByTestId('cal-mode').innerText();
    await choose(page, shown(page, 'team').getByTestId('cal-mode'), /Collective/);
    await save(page);
    const collective = (await until(cal.id, (c) => c.assignment.mode === 'collective')).assignment;
    await choose(page, shown(page, 'team').getByTestId('cal-mode'), 'One person');
    await save(page);
    const one = (await until(cal.id, (c) => c.assignment.mode === 'one')).assignment;
    expect({
      roundRobin: { mode: roundRobin.mode, pool: [...roundRobin.userIds].sort(), bookerPicks: roundRobin.bookerPicks },
      shownAgain: { chips, mode: modeShown.trim() },
      collective: { mode: collective.mode, pool: [...collective.userIds].sort() },
      one: { mode: one.mode, pool: one.userIds },
    }).toEqual({
      roundRobin: { mode: 'round-robin', pool: [sam, kim].sort(), bookerPicks: true },
      shownAgain: { chips: 2, mode: 'Round robin' },
      collective: { mode: 'collective', pool: [sam, kim].sort() },
      one: { mode: 'one', pool: [sam] },
    });
  }, 5 * 60_000);

  it('Back with changes not saved asks first: Keep stays with the change, Discard leaves and saves nothing', async () => {
    const cal = await calendar(h, { name: unique('Bayside Dental check-up'), timeZone: 'UTC', hours: allDay('UTC') });
    const before = await read(cal.id);
    const page = await editor(cal.id, 'basics');
    await page.locator('#cal-name').fill('Bayside Dental renamed');
    await page.getByTestId('editor-back').click();
    const asked = await page.getByTestId('editor-leave').isVisible();
    const stayed = page.url().includes(`/calendars/settings/${cal.id}`);
    await page.getByTestId('editor-keep').click();
    const kept = await page.locator('#cal-name').inputValue();
    await page.getByTestId('editor-back').click();
    await page.getByTestId('editor-discard').click();
    await page.getByTestId('calendars-settings').waitFor({ state: 'visible', timeout: WAIT });
    const after = await read(cal.id);
    expect({ asked, stayed, kept, left: !page.url().includes(cal.id), name: after.name }).toEqual({ asked: true, stayed: true, kept: 'Bayside Dental renamed', left: true, name: before.name });
  }, 5 * 60_000);

  it("regression: Back in the browser from the settings page opened by its address, with changes not saved, asks first (the browser's question)", async () => {
    const cal = await calendar(h, { name: unique('Bayside Dental x-ray'), timeZone: 'UTC', hours: allDay('UTC') });
    const page = await browser.page({ as: ADMIN, subAccount: 'Acme' });
    await page.goto(browser.path('Acme', 'calendars/settings'));
    await page.getByTestId('calendars-settings').waitFor({ state: 'visible', timeout: WAIT });
    await editor(cal.id, 'basics', page);
    await page.locator('#cal-name').fill('Bayside Dental renamed');
    const asked: string[] = [];
    page.on('dialog', (d) => {
      asked.push(d.type());
      void d.dismiss();
    });
    await page.goBack({ timeout: 5_000 }).catch(() => null);
    await page.waitForTimeout(1_000);
    const stillHere = page.url().includes(`/calendars/settings/${cal.id}`);
    expect({ stillHere, asked: asked.includes('beforeunload'), name: await page.locator('#cal-name').inputValue() }).toEqual({ stillHere: true, asked: true, name: 'Bayside Dental renamed' });
  }, 5 * 60_000);

  it('reached from the list in the app, the settings page asks before Back or a side-menu link drops changes not saved: Keep stays, Discard leaves (the router question)', async () => {
    const cal = await calendar(h, { name: unique('Bayside Dental crowns'), timeZone: 'UTC', hours: allDay('UTC') });
    const before = await read(cal.id);
    const page = await browser.page({ as: ADMIN, subAccount: 'Acme' });
    await page.goto(browser.path('Acme', 'calendars/settings'));
    await page.getByTestId('calendars-settings').waitFor({ state: 'visible', timeout: WAIT });
    await page.locator(`[data-testid="calendar-row"][data-link="${cal.link}"]`).first().locator('button').first().click({ timeout: WAIT });
    await page.getByTestId('calendar-editor').waitFor({ state: 'visible', timeout: WAIT });
    await page.locator('#cal-name').fill('Bayside Dental renamed');
    const browserAsked: string[] = [];
    page.on('dialog', (d) => {
      browserAsked.push(d.type());
      void d.dismiss();
    });
    await page.goBack({ timeout: 5_000 }).catch(() => null);
    const askedOnBack = await page.getByTestId('editor-leave').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
    const stayedOnBack = await page.getByTestId('calendar-editor').isVisible();
    await page.getByTestId('editor-keep').click({ timeout: WAIT });
    const kept = await page.locator('#cal-name').inputValue();
    await page.waitForTimeout(500);
    const backAfterKeep = page.url().includes(`/calendars/settings/${cal.id}`);
    await page.getByRole('navigation').getByRole('link', { name: 'Contacts', exact: true }).first().click({ timeout: WAIT });
    const askedOnLink = await page.getByTestId('editor-leave').waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
    const stayedOnLink = page.url().includes(`/calendars/settings/${cal.id}`);
    await page.getByTestId('editor-discard').click({ timeout: WAIT });
    await page.waitForTimeout(1_500);
    const after = await read(cal.id);
    expect({ askedOnBack, stayedOnBack, backAfterKeep, kept, askedOnLink, stayedOnLink, left: !page.url().includes(cal.id), name: after.name, browserAsked }).toEqual({
      askedOnBack: true, stayedOnBack: true, backAfterKeep: true, kept: 'Bayside Dental renamed', askedOnLink: true, stayedOnLink: true, left: true, name: before.name, browserAsked: [],
    });
  }, 5 * 60_000);

  it('New calendar starts with type cards, each filling in its preset, and opens the new settings page', async () => {
    const page = await browser.page({ as: ADMIN, subAccount: 'Acme' });
    const made: Record<string, CalendarRead & { id: string }> = {};
    for (const kind of ['personal', 'round-robin', 'class', 'collective'] as const) {
      await page.goto(browser.path('Acme', 'calendars/settings'));
      await page.getByTestId('create-calendar').click({ timeout: WAIT });
      const dialog = page.getByTestId('create-calendar-dialog');
      await dialog.getByTestId(`choice-${kind}`).click({ timeout: WAIT });
      await dialog.getByTestId('create-calendar-next').click();
      const name = unique(`Bayside Dental ${kind}`);
      await dialog.locator('#calendar-name').fill(name);
      if (kind === 'round-robin' || kind === 'collective') await addPerson(page, dialog, /Kim/);
      await dialog.getByTestId('create-calendar-submit').click();
      await page.getByTestId('calendar-editor').waitFor({ state: 'visible', timeout: WAIT });
      const id = /calendars\/settings\/([0-9a-f-]{36})/.exec(page.url())?.[1] ?? '';
      made[kind] = { ...(await read(id)), id };
    }
    const kim = userId(h, 'Kim');
    expect({
      personal: [made['personal']?.assignment.mode, made['personal']?.seats, made['personal']?.preset ?? null],
      roundRobin: [made['round-robin']?.assignment.mode, made['round-robin']?.preset, made['round-robin']?.assignment.userIds.includes(kim)],
      class: [made['class']?.assignment.mode, made['class']?.preset, (made['class']?.seats ?? 0) > 1],
      collective: [made['collective']?.assignment.mode, made['collective']?.assignment.userIds.includes(kim)],
    }).toEqual({
      personal: ['one', 1, null],
      roundRobin: ['round-robin', 'round-robin', true],
      class: ['one', 'class', true],
      collective: ['collective', true],
    });
  }, 8 * 60_000);

  it('the Service menu card opens the service menu editor, making no Calendar', async () => {
    const before = ok<{ calendars: unknown[] }>(await admin().call('calendars.list', {}), 'listing Calendars').calendars.length;
    const page = await browser.page({ as: ADMIN, subAccount: 'Acme' });
    await page.goto(browser.path('Acme', 'calendars/settings'));
    await page.getByTestId('create-calendar').click({ timeout: WAIT });
    await page.getByTestId('create-calendar-dialog').getByTestId('choice-menu').click({ timeout: WAIT });
    await page.getByTestId('create-calendar-dialog').getByTestId('create-calendar-next').click();
    await page.waitForTimeout(1_500);
    const after = ok<{ calendars: unknown[] }>(await admin().call('calendars.list', {}), 'listing Calendars').calendars.length;
    expect({ menu: page.url().includes('show=menu'), made: after - before }).toEqual({ menu: true, made: 0 });
  }, 5 * 60_000);
});
