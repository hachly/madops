// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { HarnessBrowser } from '../src/browser.ts';
import { boot, type Harness } from '../src/index.ts';
import { ADMIN, BRAND, allDay, contact, ok, rest, roomCalendar, unique, type BookingOut } from './attack-calendars.ts';

let h: Harness;
let browser: HarnessBrowser;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  browser = await h.browser();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const WAIT = 20_000;
const DAY = 86_400_000;
const admin = () => rest(h, ADMIN);
const host = () => h.world.brands.find((brand) => brand.name === BRAND)?.host ?? '';
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const dateOf = (at: number) => new Date(at).toISOString().slice(0, 10);
const written = (iso: string) => new Intl.DateTimeFormat('en-GB', { timeZone: 'UTC' }).format(new Date(iso));

type Page = Awaited<ReturnType<HarnessBrowser['page']>>;

interface Occurrence {
  originalDate: string;
  start: string;
  state: string;
  status: string;
}
interface Series {
  id: string;
  occurrences: Occurrence[];
  selfService: { link: string; token: string } | null;
}

async function chair(name: string): Promise<string> {
  return (await roomCalendar(h, { name: unique(name), timeZone: 'UTC', durationMinutes: 60, slotIntervalMinutes: 60, hours: allDay('UTC') }, 'UTC')).cal.id;
}

async function weekly(calendarId: string, contactId: string, first: number, count: number): Promise<Series> {
  return ok<Series>(
    await admin().call('calendars.bookings.create', { calendarId, contactId, start: new Date(first).toISOString(), durationMinutes: 60, recurrence: { rule: 'FREQ=WEEKLY', timeZone: 'UTC', startsOn: dateOf(first), count } }),
    'booking the series',
  );
}

const read = async (id: string) => ok<Series>(await admin().call('calendars.bookings.get', { id }), 'reading the booking');

async function poll<T>(check: () => Promise<T | null>, ms = WAIT): Promise<T | null> {
  const end = Date.now() + ms;
  for (;;) {
    const got = await check();
    if (got !== null || Date.now() > end) return got;
    await sleep(250);
  }
}

async function weekGrid(): Promise<Page> {
  const page = await browser.page({ as: ADMIN, subAccount: 'Acme', timezoneId: 'UTC' });
  await page.setViewportSize({ width: 1600, height: 1000 });
  await page.goto(browser.path('Acme', 'calendars'));
  await page.getByTestId('calendar-grid').waitFor({ state: 'visible', timeout: WAIT });
  await page.locator('[data-testid="day-column"]').first().waitFor({ state: 'visible', timeout: WAIT });
  return page;
}

async function showWeekOf(page: Page, date: string): Promise<void> {
  const columns = page.locator('[data-testid="day-column"]');
  for (let i = 0; i < 12; i++) {
    if ((await page.locator(`[data-testid="day-column"][data-date="${date}"]`).count()) > 0) return;
    const firstShown = (await columns.first().getAttribute('data-date')) ?? '';
    await page.getByRole('button', { name: firstShown < date ? 'Next' : 'Previous' }).first().click();
    for (let j = 0; j < 80 && ((await columns.first().getAttribute('data-date')) ?? firstShown) === firstShown; j++) await page.waitForTimeout(250);
  }
  throw new Error(`the grid never showed ${date}`);
}

const eventsOn = (page: Page, date: string) => page.locator(`[data-testid="day-column"][data-date="${date}"] [data-testid="booking-event"]`);

async function openOn(page: Page, date: string): Promise<void> {
  await showWeekOf(page, date);
  await eventsOn(page, date).first().waitFor({ state: 'visible', timeout: WAIT });
  await eventsOn(page, date).first().click();
  await page.getByTestId('booking-sheet').getByTestId('booking-time').waitFor({ state: 'visible', timeout: WAIT });
}

async function drawerOpenAfter(page: Page, ms: number): Promise<boolean> {
  const end = Date.now() + ms;
  for (;;) {
    const open = await page.getByTestId('booking-sheet').isVisible();
    if (!open || Date.now() > end) return open;
    await page.waitForTimeout(250);
  }
}

async function shownOn(page: Page, date: string): Promise<number> {
  await showWeekOf(page, date);
  const end = Date.now() + 10_000;
  for (;;) {
    const n = await eventsOn(page, date).count();
    if (n === 0 || Date.now() > end) return n;
    await page.waitForTimeout(250);
  }
}

const unloaded = async (page: Page) => (await page.locator('body').innerText()).includes('could not be loaded');

describe('D1. the appointment drawer after a cancel, from the Week grid', () => {
  it("cancelling one appointment of a weekly series with This and following closes the drawer, the grid drops it and the later ones, and nothing says it could not be loaded; This appointment keeps the drawer open on Cancelled; a single booking's cancel keeps it open on Cancelled", async () => {
    const cal = await chair('Bayside Dental hygiene');
    const now = Date.now();
    const monday = Date.parse(`${dateOf(now - ((new Date(now).getUTCDay() + 6) % 7) * DAY)}T10:00:00.000Z`);
    const s = await weekly(cal, await contact(h, { firstName: 'Rosa', lastName: 'Delgado' }), monday + 9 * DAY, 4);
    const [d0, d1, d2] = [s.occurrences[0]?.originalDate ?? '', s.occurrences[1]?.originalDate ?? '', s.occurrences[2]?.originalDate ?? ''];
    const single = ok<BookingOut>(
      await admin().call('calendars.bookings.create', { calendarId: cal, contactId: await contact(h, { firstName: 'Elena', lastName: 'Sokolova' }), start: new Date(monday + 10 * DAY).toISOString() }),
      "booking Elena's check-up",
    );
    const singleDate = dateOf(Date.parse(single.start));
    const page = await weekGrid();

    await openOn(page, d1);
    await page.getByTestId('booking-cancel').click({ timeout: WAIT });
    await page.getByTestId('scope-following').click({ timeout: WAIT });
    await page.getByTestId('scope-confirm').click({ timeout: WAIT });
    const following = {
      drawerOpen: await drawerOpenAfter(page, 10_000),
      unloaded: await (async () => {
        await page.waitForTimeout(1_500);
        return unloaded(page);
      })(),
      shownOnSecond: await shownOn(page, d1),
      shownOnThird: await shownOn(page, d2),
    };

    await openOn(page, d0);
    await page.getByTestId('booking-cancel').click({ timeout: WAIT });
    await page.getByTestId('scope-this').click({ timeout: WAIT });
    await page.getByTestId('scope-confirm').click({ timeout: WAIT });
    const sheet = page.getByTestId('booking-sheet');
    const thisOne = {
      status: (await poll(async () => ((await sheet.getByTestId('booking-status').innerText().catch(() => '')).includes('Cancelled') ? 'Cancelled' : null), 10_000)) ?? (await sheet.getByTestId('booking-status').innerText().catch(() => 'no drawer')),
      drawerOpen: await sheet.isVisible(),
      unloaded: await unloaded(page),
    };
    await page.keyboard.press('Escape');
    await sheet.waitFor({ state: 'hidden', timeout: WAIT });

    await openOn(page, singleDate);
    await page.getByTestId('booking-cancel').click({ timeout: WAIT });
    await page.getByTestId('booking-cancel-confirm').click({ timeout: WAIT });
    const alone = {
      status: (await poll(async () => ((await sheet.getByTestId('booking-status').innerText().catch(() => '')).includes('Cancelled') ? 'Cancelled' : null), 10_000)) ?? (await sheet.getByTestId('booking-status').innerText().catch(() => 'no drawer')),
      drawerOpen: await sheet.isVisible(),
      unloaded: await unloaded(page),
    };
    expect(
      { following, thisOne, alone },
      (await page.locator('body').innerText()).slice(0, 600),
    ).toEqual({
      following: { drawerOpen: false, unloaded: false, shownOnSecond: 0, shownOnThird: 0 },
      thisOne: { status: 'Cancelled', drawerOpen: true, unloaded: false },
      alone: { status: 'Cancelled', drawerOpen: true, unloaded: false },
    });
  }, 6 * 60_000);
});

async function appointment(id: string, date: string): Promise<Page> {
  const page = await browser.page({ as: ADMIN, subAccount: 'Acme', timezoneId: 'UTC' });
  await page.goto(browser.path('Acme', `calendars/appointments/${id}?date=${date}`));
  await page.getByTestId('booking-time').waitFor({ state: 'visible', timeout: WAIT });
  await page.getByTestId('booking-history').waitFor({ state: 'visible', timeout: WAIT });
  return page;
}

const history = (page: Page) => page.locator('[data-testid="booking-history-entry"] > span:first-child').allInnerTexts();

async function setStatus(page: Page, status: string, scope: 'this' | 'following' | 'all'): Promise<void> {
  await page.getByTestId('booking-status-select').click({ timeout: WAIT });
  await page.getByRole('option', { name: status, exact: true }).click({ timeout: WAIT });
  await page.getByTestId(`scope-${scope}`).click({ timeout: WAIT });
  await page.getByTestId('scope-confirm').click({ timeout: WAIT });
}

async function historyWith(page: Page, line: string): Promise<string[]> {
  return (await poll(async () => { const lines = await history(page); return lines.includes(line) ? lines : null; })) ?? history(page);
}

describe("D2. History's words for a status change", () => {
  it('Confirmed on one appointment of a series with This appointment reads "Status set to Confirmed for <date>", with This and following "... from <date> on", never "Status set to Booked"; a whole series\' change reads "Status set to Confirmed" and a title edit "Changed"', async () => {
    const cal = await chair('Bayside Dental check-up');
    const first = Date.parse(`${dateOf(Date.now() + 160 * DAY)}T10:00:00.000Z`);
    const a = await weekly(cal, await contact(h, { firstName: 'Marcus', lastName: 'Bell' }), first, 4);
    const b = await weekly(cal, await contact(h, { firstName: 'Owen', lastName: 'Hart' }), first + 2 * 3_600_000, 4);
    const [a0, a1] = [a.occurrences[0], a.occurrences[1]];

    const onFirst = await appointment(a.id, a0?.originalDate ?? '');
    await setStatus(onFirst, 'Confirmed', 'this');
    const thisLine = `Status set to Confirmed for ${written(a0?.start ?? '')}`;
    const afterThis = await historyWith(onFirst, thisLine);

    const onSecond = await appointment(a.id, a1?.originalDate ?? '');
    await setStatus(onSecond, 'Confirmed', 'following');
    const followingLine = `Status set to Confirmed from ${written(a1?.start ?? '')} on`;
    const afterFollowing = await historyWith(onSecond, followingLine);

    const whole = await appointment(b.id, b.occurrences[0]?.originalDate ?? '');
    await setStatus(whole, 'Confirmed', 'all');
    const afterAll = await historyWith(whole, 'Status set to Confirmed');
    await whole.getByTestId('booking-title-edit').click({ timeout: WAIT });
    await whole.getByTestId('booking-title-input').fill('Six-month check-up');
    await whole.getByTestId('booking-title-input').press('Enter');
    const afterTitle = await historyWith(whole, 'Changed');

    expect(
      {
        thisOne: { has: afterThis.includes(thisLine), booked: afterThis.includes('Status set to Booked') },
        following: { has: afterFollowing.includes(followingLine), booked: afterFollowing.includes('Status set to Booked') },
        whole: afterAll.includes('Status set to Confirmed'),
        title: afterTitle.includes('Changed'),
      },
      JSON.stringify({ thisLine, followingLine, afterThis, afterFollowing, afterAll, afterTitle }),
    ).toEqual({
      thisOne: { has: true, booked: false },
      following: { has: true, booked: false },
      whole: true,
      title: true,
    });
  }, 6 * 60_000);
});

describe("P1. the change-or-cancel page's calendar", () => {
  it("picking a later appointment of a series, in another month, and pressing Change the time opens the calendar on that appointment's month with its day chosen", async () => {
    const cal = await chair('Bayside Dental orthodontic review');
    const ahead = new Date(Date.now() + 70 * DAY);
    const first = Date.UTC(ahead.getUTCFullYear(), ahead.getUTCMonth(), 24, 10);
    const s = await weekly(cal, await contact(h, { firstName: 'Rosa', lastName: 'Delgado' }), first, 5);
    const third = s.occurrences[2]?.originalDate ?? '';
    const link = (await read(s.id)).selfService?.link ?? '';
    const page = await browser.page({ host: host(), timezoneId: 'UTC' });
    await page.goto(new URL(link, `https://${host()}`).href);
    const picks = page.getByTestId('booking-manage-occurrence');
    await picks.first().waitFor({ state: 'visible', timeout: WAIT });
    await picks.nth(2).click();
    await page.getByTestId('booking-manage-change').click({ timeout: WAIT });
    const chosen = page.locator('[role="gridcell"][aria-selected="true"] button').first();
    await chosen.waitFor({ state: 'visible', timeout: WAIT });
    expect({ otherMonth: third.slice(0, 7) !== dateOf(first).slice(0, 7), opened: (await chosen.getAttribute('data-date')) ?? '' }).toEqual({ otherMonth: true, opened: third });
  }, 5 * 60_000);
});
