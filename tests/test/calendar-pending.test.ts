// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { boot } from '../src/index.ts';
import { ADMIN, allDay, book, calendar, contact, freshDay, rest } from './attack-calendars.ts';

it('opening an appointment cancels an earlier booking request still waiting for the calendars', async () => {
  const h = await boot();
  const release = Promise.withResolvers<void>();
  try {
    const name = 'Morning visits';
    const cal = await calendar(h, { name, timeZone: 'UTC', hours: allDay('UTC') });
    const contactId = await contact(h);
    await book(rest(h, ADMIN), { calendarId: cal.id, contactId, local: { date: freshDay(), time: '10:00' }, timeZone: 'UTC' });

    const browser = await h.browser();
    const page = await browser.page({ as: ADMIN, subAccount: 'Acme' });
    await page.route((url) => url.pathname === '/api/calendars/list', async (route) => {
      await release.promise;
      await route.fallback();
    });
    await page.goto(browser.path('Acme', 'calendars/list'));
    const appointment = page.getByTestId('appointment-row').first();
    await appointment.waitFor();
    await page.getByTestId('book-appointment').click();
    await appointment.click();
    const sheet = page.getByTestId('booking-sheet');
    await sheet.waitFor();
    release.resolve();
    await appointment.getByText(name, { exact: true }).waitFor();
    expect(await sheet.isVisible()).toBe(true);
    expect(await page.getByTestId('book-dialog').count()).toBe(0);
  } finally {
    release.resolve();
    await h.close();
  }
});
