// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import type { Out } from '../contracts/shared.ts';
import * as S from '../contracts/shared-items.ts';
import { ACTIONS, ADMIN, BIRCH_ADMIN, OWNER, P, USER, account, as, lacking, sub } from '../_support/platform.ts';
import { call, done, forbidden, poll, withRole } from '../_support/steps.ts';

const WAIT = 20_000;

interface Sent {
  method: string;
  tool: string;
  body: string;
}

interface Opened {
  page: BrowserPage;
  sent: Sent[];
  may: string[][];
  api: string;
}

function opened(h: Harness, who: string, section: string, askedAbout = '', place = 'Acme'): Promise<Opened> {
  return openedAt(h, who, place, `settings/${section}`, askedAbout);
}

async function openedAt(h: Harness, who: string, place: string | null, path: string, askedAbout = ''): Promise<Opened> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: place });
  await page.setViewportSize({ width: 1440, height: 900 });
  const api = `${browser.origin}/api/`;
  const sent: Sent[] = [];
  const may: string[][] = [];
  page.on('request', (r) => {
    if (!r.url().startsWith(api)) return;
    const url = new URL(r.url());
    sent.push({ method: r.method(), tool: url.pathname.replace(/^\/api\//, '').split('/').join('.'), body: r.postData() ?? '' });
  });
  page.on('response', (r) => {
    if (askedAbout === '' || !r.url().startsWith(`${api}session/get`) || !decodeURIComponent(r.url()).includes(askedAbout)) return;
    void r.json().then(
      (body: { data?: { may?: string[] } }) => void may.push(body.data?.may ?? []),
      () => void may.push([]),
    );
  });
  await page.goto(place === null ? path : browser.path(place, path));
  return { page, sent, may, api };
}

const SOURCE_WORDS = ['Set for the whole Account', 'Set here', "The platform's default", 'Your choice'];

async function sourceSaid(scope: ReturnType<BrowserPage['getByTestId']>): Promise<string | null> {
  const text = await scope.innerText({ timeout: WAIT }).catch(() => '');
  return SOURCE_WORDS.find((w) => text.includes(w)) ?? null;
}

const changes = (sent: readonly Sent[]) => sent.filter((s) => s.method !== 'GET');
const listed = (sent: readonly Sent[]) => JSON.stringify(changes(sent).map((s) => `${s.method} ${s.tool} ${s.body}`));

async function settled(sent: readonly Sent[], quiet = 1_500): Promise<void> {
  let count = -1;
  let since = Date.now();
  const until = Date.now() + WAIT;
  while (Date.now() < until) {
    if (sent.length !== count) {
      count = sent.length;
      since = Date.now();
    } else if (Date.now() - since >= quiet) return;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}

async function words(page: BrowserPage, max = 600): Promise<string> {
  const said = await page.locator('body').innerText({ timeout: 3_000 }).catch(() => '');
  return said.replace(/\s+/g, ' ').trim().slice(0, max);
}

async function timesSaid(page: BrowserPage, text: string): Promise<number> {
  const body = await page.locator('main').first().innerText({ timeout: WAIT }).catch(() => '');
  return body.split(text).length - 1;
}

async function shows(page: BrowserPage, expect: Expect, testId: string, what: string): Promise<void> {
  const shown = await page.getByTestId(testId).first().waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
  expect.ok(shown, `${what} shows; the page says: ${await words(page)}`);
}

async function oneChange(o: Opened, expect: Expect, tool: string, act: () => Promise<void>, what: string): Promise<{ body: unknown; status: number; answer: unknown }> {
  const before = changes(o.sent).length;
  const path = `${o.api}${tool.split('.').join('/')}`;
  const answered = o.page.waitForResponse((r) => r.url().startsWith(path) && r.request().method() !== 'GET', { timeout: WAIT });
  await act();
  const response = await answered.catch(() => null);
  expect.ok(response !== null, `${what} sends ${tool}; the page sent ${listed(o.sent)} and says: ${await words(o.page)}`);
  await settled(o.sent);
  const made = changes(o.sent).slice(before);
  expect.equal(made.length, 1, `${what} sends one change, got ${listed(made)}`);
  expect.equal(made[0]?.tool, tool, `${what} sends ${tool}`);
  const answer: unknown = response ? await response.json().catch(() => null) : null;
  return { body: JSON.parse(made[0]?.body || 'null') as unknown, status: response?.status() ?? 0, answer };
}

async function isOn(page: BrowserPage, testId: string): Promise<boolean> {
  return (await page.getByTestId(testId).getAttribute('aria-checked', { timeout: WAIT })) === 'true';
}

type Hours = NonNullable<Out<typeof P.BusinessHoursGet>['hours']>;
type Day = Hours['weekly'][number]['day'];
type Window = { opens: string; closes: string };

const NINE_TO_FIVE: Window[] = [{ opens: '09:00', closes: '17:00' }];
const week = (days: readonly Day[]) => days.map((day) => ({ day, windows: NINE_TO_FIVE }));
const WEEKDAYS: readonly Day[] = ['mon', 'tue', 'wed', 'thu', 'fri'];

const hoursRead = (h: Harness, expect: Expect, what: string) => done(expect, as(h, ADMIN), P.BusinessHoursGet, {}, what);

async function weekdays(h: Harness, expect: Expect): Promise<void> {
  await done(expect, as(h, ADMIN), P.BusinessHoursSetTool, { hours: { weekly: week(WEEKDAYS), exceptions: [] } }, "Acme's business hours Monday to Friday, 9 to 5");
}

const daysOf = (weekly: readonly { day: string; windows: readonly Window[] }[]) => weekly.map((d) => ({ day: d.day, windows: d.windows.map((w) => ({ opens: w.opens, closes: w.closes })) }));

async function hoursFromHarbor(h: Harness, expect: Expect): Promise<string> {
  const made = await done(expect, account(h, OWNER), S.SharedItemCreate, { kind: 'setting', key: 'general.business-hours', name: 'Harbor opening hours', definition: { value: { weekly: week(WEEKDAYS), exceptions: [] } } }, "Harbor's business hours as a Shared item");
  await done(expect, account(h, OWNER), S.SharedItemLink, { id: made.id, subAccountIds: [sub(h, 'Birch')] }, 'linking them to Birch');
  return made.id;
}
const unlinkHours = (h: Harness, id: string) => call(account(h, OWNER), S.SharedItemUnlink, { id, subAccountIds: [sub(h, 'Birch')] });

async function birchHours(h: Harness, expect: Expect, who: string, what: string): Promise<{ hours: Hours | null; source?: string; text?: string }> {
  const out = await call(as(h, who, 'Birch'), P.BusinessHoursGet, {});
  expect.ok(out.ok, `${what} (${out.ok ? 'ok' : out.error.message})`);
  return out.ok ? (out.data as { hours: Hours | null; source?: string; text?: string }) : { hours: null };
}

const SECTIONS = [
  'business-profile', 'notifications', 'channels', 'phone-numbers', 'phone-calls', 'phone-menus', 'number-pools', 'call-tracking', 'phone-registration', 'call-outcomes',
  'email', 'email-delivery', 'consent', 'live-chat', 'snippets', 'ticket-sla', 'help-centre', 'own-providers', 'payment-accounts', 'payment-taxes',
  'payment-shipping', 'payment-invoices', 'custom-metrics', 'calendars', 'calendar-sync', 'ai', 'ai-usage', 'ai-connectors', 'ai-own-keys',
] as const;

const MOVED: Partial<Record<(typeof SECTIONS)[number], { home: string; name: string; body: string; show?: string }>> = {
  calendars: { home: 'calendars/settings', name: 'Calendar settings', body: 'calendars-settings' },
  'calendar-sync': { home: 'calendars/settings', show: 'connections', name: 'Calendar settings', body: 'calendars-settings' },
  'live-chat': { home: 'sites/chat-widgets', name: 'Chat widgets', body: 'chat-widgets' },
  snippets: { home: 'conversations/snippets', name: 'Snippets', body: 'settings-snippets' },
  'help-centre': { home: 'conversations/settings/help-centre', name: 'Help centre', body: 'settings-help-centre' },
  'payment-accounts': { home: 'payments/settings/payment-accounts', name: 'Payments', body: 'payment-accounts' },
  'payment-taxes': { home: 'payments/settings/payment-taxes', name: 'Taxes', body: 'payment-taxes' },
  'payment-shipping': { home: 'payments/settings/payment-shipping', name: 'Shipping', body: 'payment-shipping' },
  'payment-invoices': { home: 'payments/settings/payment-invoices', name: 'Invoice settings', body: 'payment-invoices' },
};

export const uses: BindingFile['uses'] = {
  'platform.settings.cards.ac14': ['clients.get', 'settings.business-hours.get'],
  'platform.settings.cards.ac15': ['email-domains.list'],
  'platform.settings.cards.ac16': ['notifications.preferences.get'],
  'platform.settings.cards.ac17': ['email-domains.list'],
};

export default {
  'platform.settings.cards.ac1': async ({ h, expect }) => {
    await done(expect, as(h, ADMIN), P.BusinessHoursSetTool, { hours: null }, 'Acme with no business hours');
    const o = await opened(h, ADMIN, 'business-profile');
    try {
      await shows(o.page, expect, 'profile-hours-add', "the business hours card's 'Set business hours'");
      await settled(o.sent);
      expect.equal(changes(o.sent).length, 0, `opening Business profile sends nothing, got ${listed(o.sent)}`);
      await o.page.getByTestId('profile-hours-add').click({ timeout: WAIT });
      await o.page.locator('#profile-hours-sat').click({ timeout: WAIT });
      const sent = await oneChange(o, expect, 'settings.business-hours.set', () => o.page.getByTestId('profile-hours-save').click({ timeout: WAIT }), 'saving the business hours');
      const six = week([...WEEKDAYS, 'sat']);
      expect.equal(sent.body, { hours: { weekly: six, exceptions: [] } }, 'the change is the hours alone: Monday to Saturday, 9 to 5, and no dates that differ');
      expect.ok(sent.status >= 200 && sent.status < 300, `the save is taken: ${sent.status} ${JSON.stringify(sent.answer)}`);
      const read = await hoursRead(h, expect, "reading Acme's business hours");
      expect.equal(daysOf(read.hours?.weekly ?? []), six, 'the hours read back as saved');
      const values = await done(expect, as(h, ADMIN), P.CustomValueList, {}, "reading Acme's custom values");
      expect.ok(typeof read.text === 'string' && read.text !== '', `the hours are said in words: ${JSON.stringify(read.text)}`);
      expect.equal(values.businessHours, read.text, "the custom values' business hours, which {{business.hours}} fills, say the hours in the same words");
      const card = o.page.getByTestId('profile-hours');
      const text = read.text ?? '\u0000';
      const said = await poll(
        async () => {
          const now = (await card.innerText().catch(() => '')).replace(/\s+/g, ' ');
          return now.includes(text) ? now : null;
        },
        'the card showing the hours in words',
        WAIT,
      ).catch(async () => (await card.innerText().catch(() => '')).replace(/\s+/g, ' '));
      expect.ok(said.includes(text), `the card shows the same words, '${text}'; it says: ${said}`);
    } finally {
      await o.page.context().close();
    }
  },

  'platform.settings.cards.ac2': async ({ h, expect }) => {
    await weekdays(h, expect);
    const o = await opened(h, ADMIN, 'business-profile');
    try {
      await shows(o.page, expect, 'profile-hours-save', "the business hours card's 'Save'");
      await settled(o.sent);
      expect.ok(await o.page.getByTestId('profile-hours-save').isDisabled(), "the untouched card's 'Save' cannot be pressed");
      expect.equal(changes(o.sent).length, 0, `nothing is sent, got ${listed(o.sent)}`);
    } finally {
      await o.page.context().close();
    }
  },

  'platform.settings.cards.ac3': async ({ h, expect }) => {
    await weekdays(h, expect);
    const before = await hoursRead(h, expect, "Acme's business hours before");
    const o = await opened(h, ADMIN, 'business-profile');
    try {
      await shows(o.page, expect, 'profile-hours-save', "the business hours card's 'Save'");
      const closes = o.page.getByTestId('profile-hours').getByLabel('Monday closes');
      await closes.fill('08:00', { timeout: WAIT });
      const save = o.page.getByTestId('profile-hours-save');
      expect.ok(await save.isEnabled(), "a change to Monday's hours offers 'Save'");
      const sent = await oneChange(o, expect, 'settings.business-hours.set', () => save.click({ timeout: WAIT }), 'saving Monday closing at 8, before it opens');
      const error = (sent.answer as { error?: { code?: string; fields?: { path: string; message: string }[] } } | null)?.error;
      expect.ok(sent.status >= 400 && error?.code === 'invalid_input', `the save is refused as invalid: ${sent.status} ${JSON.stringify(sent.answer)}`);
      const monday = (error?.fields ?? []).find((f) => f.path.startsWith('hours.weekly.0'));
      expect.ok(monday !== undefined && /closes after it opens/i.test(monday.message), `the refusal says Monday's window must close after it opens: ${JSON.stringify(error)}`);
      const shown = await o.page.getByText(/closes after it opens/i).first().waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false);
      const page = await words(o.page, 2_000);
      expect.ok(shown, `the page shows why; it says: ${page}`);
      expect.ok(!page.includes('settings.business-hours.set'), `in plain words, naming no tool: ${page}`);
      expect.equal(await closes.inputValue(), '08:00', 'the card keeps the change, to fix');
      expect.ok(await save.isEnabled(), "'Save' is still offered");
      const after = await hoursRead(h, expect, "Acme's business hours after");
      expect.equal(daysOf(after.hours?.weekly ?? []), daysOf(before.hours?.weekly ?? []), 'the hours stay as they were');
    } finally {
      await o.page.context().close();
    }
  },

  'platform.settings.cards.ac4': async ({ h, expect }) => {
    const harbor = account(h, OWNER);
    await done(expect, harbor, P.TrackingSet, { clicks: false }, 'the Account turning click tracking off for its Sub-accounts');
    try {
      const read = await done(expect, as(h, ADMIN), P.SettingsGet, { key: 'tracking' }, "Acme's tracking");
      expect.equal(read.source, 'account', `Acme set no tracking of its own: ${JSON.stringify(read)}`);
      const o = await opened(h, ADMIN, 'email');
      try {
        await shows(o.page, expect, 'tracking-clicks', "the 'Open and click tracking' card's switches");
        expect.equal(await sourceSaid(o.page.getByTestId('email-tracking')), null, 'the card says nothing of who set click tracking');
        expect.equal(await isOn(o.page, 'tracking-clicks'), false, 'the card shows click tracking off, as the Account set it');
        await settled(o.sent);
        expect.equal(changes(o.sent).length, 0, `opening Email sends nothing, got ${listed(o.sent)}`);
      } finally {
        await o.page.context().close();
      }
    } finally {
      await done(expect, harbor, P.TrackingSet, { clicks: true }, 'the Account turning click tracking on again, for later steps');
    }
  },

  'platform.settings.cards.ac5': async ({ h, expect }) => {
    const o = await opened(h, ADMIN, 'email');
    try {
      await shows(o.page, expect, 'tracking-opens', "the 'Open and click tracking' card's switches");
      await settled(o.sent);
      expect.equal(changes(o.sent).length, 0, `opening Email sends nothing, got ${listed(o.sent)}`);
      const opens = await isOn(o.page, 'tracking-opens');
      const first = await oneChange(o, expect, 'tracking.set', () => o.page.getByTestId('tracking-opens').click({ timeout: WAIT }), "flipping 'Count opens'");
      expect.equal(first.body, { opens: !opens }, "flipping 'Count opens' sends open tracking alone");
      const clicks = await isOn(o.page, 'tracking-clicks');
      const second = await oneChange(o, expect, 'tracking.set', () => o.page.getByTestId('tracking-clicks').click({ timeout: WAIT }), "flipping 'Count link clicks'");
      expect.equal(second.body, { clicks: !clicks }, "flipping 'Count link clicks' sends click tracking alone");
      const read = await done(expect, as(h, ADMIN), P.SettingsGet, { key: 'tracking' }, "reading Acme's tracking");
      const value = read.value as { opens?: boolean; clicks?: boolean } | null;
      expect.equal({ opens: value?.opens, clicks: value?.clicks }, { opens: !opens, clicks: !clicks }, `the tracking read holds both new values: ${JSON.stringify(read)}`);
      const shown = await poll(async () => ((await isOn(o.page, 'tracking-opens')) === !opens && (await isOn(o.page, 'tracking-clicks')) === !clicks ? true : null), 'the switches showing the new values', WAIT).catch(() => false);
      expect.ok(shown, 'the switches show the new values');
    } finally {
      await o.page.context().close();
    }
  },

  'platform.settings.cards.ac6': async ({ h, expect }) => {
    const o = await opened(h, ADMIN, 'notifications');
    const switchId = 'notification-default-booking.new-email';
    try {
      await shows(o.page, expect, 'notification-defaults-card', "the 'Team defaults' card");
      await shows(o.page, expect, switchId, "the default for 'A new appointment' by email");
      await settled(o.sent);
      expect.equal(changes(o.sent).length, 0, `opening Notifications sends nothing, got ${listed(o.sent)}`);
      const before = await isOn(o.page, switchId);
      const sent = await oneChange(o, expect, 'notifications.defaults.set', () => o.page.getByTestId(switchId).click({ timeout: WAIT }), "flipping the default for 'A new appointment' by email");
      expect.equal(sent.body, { choices: [{ kind: 'booking.new', email: !before }] }, 'the change names that one kind and channel alone');
      const read = await done(expect, as(h, ADMIN), P.SettingsGet, { key: 'notifications.defaults' }, "reading Acme's Notification defaults");
      const value = read.value as Record<string, { email?: boolean } | undefined> | null;
      expect.equal(value?.['booking.new']?.email, !before, `the defaults read holds the new choice: ${JSON.stringify(read)}`);
      const shown = await poll(async () => ((await isOn(o.page, switchId)) === !before ? true : null), 'the switch showing the new default', WAIT).catch(() => false);
      expect.ok(shown, 'the switch shows the new default');
    } finally {
      await o.page.context().close();
      await call(as(h, ADMIN), P.DefaultsNotify, { choices: [{ kind: 'booking.new', email: true }] });
    }
  },

  'platform.settings.cards.ac7': async ({ h, expect }) => {
    const o = await opened(h, USER, 'notifications', 'notifications.defaults.set');
    try {
      await shows(o.page, expect, 'notification-choices', "Sam's own Notification choices");
      const may = await poll(async () => o.may.at(-1) ?? null, "the page's question whether Sam may change the defaults", WAIT).catch(() => null);
      expect.ok(may !== null, 'the page asked whether Sam may change the team defaults');
      expect.ok(may !== null && !may.includes('notifications.defaults.set'), `Sam may not change them: ${JSON.stringify(may)}`);
      await settled(o.sent);
      expect.equal(await o.page.getByTestId('notification-defaults-card').count(), 0, `Sam sees no 'Team defaults' card; the page says: ${await words(o.page)}`);
      expect.equal(await o.page.getByText('Team defaults', { exact: true }).count(), 0, "no 'Team defaults' title shows either");
      expect.equal(changes(o.sent).length, 0, `nothing is sent, got ${listed(o.sent)}`);
      forbidden(expect, await call(as(h, USER), P.DefaultsNotify, { choices: [{ kind: 'booking.new', email: false }] }), 'Sam changing a default through the tool');
    } finally {
      await o.page.context().close();
    }
  },

  'platform.settings.cards.ac8': async ({ h, expect }) => {
    const o = await opened(h, ADMIN, SECTIONS[0]);
    const browser = await h.browser();
    const titled: string[] = [];
    const sentIn: Record<string, string[]> = {};
    try {
      for (const section of SECTIONS) {
        const from = o.sent.length;
        if (section !== SECTIONS[0]) await o.page.goto(browser.path('Acme', `settings/${section}`));
        const moved = MOVED[section];
        const title = moved
          ? o.page.waitForURL((url) => url.pathname === `/s/${sub(h, 'Acme')}/${moved.home}` && url.searchParams.get('show') === (moved.show ?? null), { timeout: WAIT }).then(
              () => o.page.getByTestId(moved.body).getByRole('heading', { name: moved.name, exact: true }).first().waitFor({ state: 'attached', timeout: WAIT }),
            )
          : o.page.locator(`[data-testid="settings-section-${section}"] h2:not(.sr-only), [data-testid="settings-tab-${section}"][aria-current="page"]`).first().waitFor({ state: 'visible', timeout: WAIT });
        if (await title.then(() => true, () => false)) titled.push(section);
        await settled(o.sent);
        const made = changes(o.sent.slice(from));
        if (made.length > 0) sentIn[section] = made.map((s) => `${s.method} ${s.tool} ${s.body}`);
      }
      expect.equal(titled.length, SECTIONS.length, `every section opens with its title, missing: ${JSON.stringify(SECTIONS.filter((s) => !titled.includes(s)))}`);
      expect.equal(sentIn, {}, 'no section sends a change: every request is a read');
    } finally {
      await o.page.context().close();
    }
  },

  'platform.settings.cards.ac9': async ({ h, expect }) => {
    const harbor = account(h, OWNER);
    const birch = as(h, BIRCH_ADMIN, 'Birch');
    await done(expect, harbor, P.TrackingSet, { opens: true, clicks: false }, 'the Account setting open tracking on and click tracking off for its Sub-accounts');
    try {
      const before = await done(expect, birch, P.SettingsGet, { key: 'tracking' }, "Birch's tracking before");
      expect.equal({ opens: before.sources?.['opens'], clicks: before.sources?.['clicks'] }, { opens: 'account', clicks: 'account' }, `Birch set no tracking of its own: both follow the Account (${JSON.stringify(before.sources)})`);
      const o = await opened(h, BIRCH_ADMIN, 'email', '', 'Birch');
      try {
        await shows(o.page, expect, 'tracking-opens', "the 'Open and click tracking' card's switches");
        const card = o.page.getByTestId('email-tracking');
        expect.equal(await sourceSaid(card), null, 'before the save, no switch says who set it');
        await settled(o.sent);
        expect.equal(changes(o.sent).length, 0, `opening Email sends nothing, got ${listed(o.sent)}`);
        expect.equal(await isOn(o.page, 'tracking-opens'), true, 'open tracking is on, as the Account set it');
        const sent = await oneChange(o, expect, 'tracking.set', () => o.page.getByTestId('tracking-opens').click({ timeout: WAIT }), "turning 'Count opens' off");
        expect.equal(sent.body, { opens: false }, "turning 'Count opens' off sends open tracking alone, off");
        const read = await done(expect, birch, P.SettingsGet, { key: 'tracking' }, "Birch's tracking after");
        expect.equal({ opens: read.sources?.['opens'], clicks: read.sources?.['clicks'] }, { opens: 'sub-account', clicks: 'account' }, `open tracking is now Birch's own and click tracking still follows the Account (${JSON.stringify(read.sources)})`);
        expect.equal(await sourceSaid(card), null, 'and still no switch says who set it');
      } finally {
        await o.page.context().close();
      }
    } finally {
      await call(birch, P.TrackingSet, { opens: true });
      await call(harbor, P.TrackingSet, { clicks: true });
    }
  },

  'platform.settings.cards.ac10': async ({ h, expect }) => {
    const harbor = account(h, OWNER);
    const birch = as(h, BIRCH_ADMIN, 'Birch');
    await done(expect, harbor, P.DefaultsNotify, { choices: [{ kind: 'task.due', push: false }] }, "the Account making push off by default for 'A Task is due'");
    const o = await opened(h, BIRCH_ADMIN, 'notifications', '', 'Birch');
    try {
      await shows(o.page, expect, 'notification-defaults-card', "the 'Team defaults' card");
      await shows(o.page, expect, 'notification-default-mention-email', "the row for 'Someone mentions you'");
      const card = o.page.getByTestId('notification-defaults-card');
      expect.equal(await sourceSaid(card), null, 'no row says who set it');
      await settled(o.sent);
      expect.equal(changes(o.sent).length, 0, `opening Notifications sends nothing, got ${listed(o.sent)}`);
      const booking = await isOn(o.page, 'notification-default-booking.new-email');
      const sent = await oneChange(o, expect, 'notifications.defaults.set', () => o.page.getByTestId('notification-default-booking.new-email').click({ timeout: WAIT }), "flipping email for 'A new appointment'");
      expect.equal(sent.body, { choices: [{ kind: 'booking.new', email: !booking }] }, 'the flip names that kind and way alone');
      const flipped = (await done(expect, birch, P.SettingsGet, { key: 'notifications.defaults' }, "Birch's Notification defaults after the first flip")).sources?.['booking.new'];
      expect.ok(typeof flipped === 'object' && flipped['email'] === 'sub-account', `'A new appointment' email is now Birch's own: ${JSON.stringify(flipped)}`);
      const task = await isOn(o.page, 'notification-default-task.due-email');
      const mixed = await oneChange(o, expect, 'notifications.defaults.set', () => o.page.getByTestId('notification-default-task.due-email').click({ timeout: WAIT }), "flipping email for 'A Task is due'");
      expect.equal(mixed.body, { choices: [{ kind: 'task.due', email: !task }] }, 'the flip names that kind and way alone');
      const read = await done(expect, birch, P.SettingsGet, { key: 'notifications.defaults' }, "Birch's Notification defaults");
      const ways = read.sources?.['task.due'];
      expect.ok(typeof ways === 'object' && ways['email'] === 'sub-account' && ways['push'] === 'account', `'A Task is due' now has a way of Birch's own beside one that follows the Account: ${JSON.stringify(read.sources)}`);
      await settled(o.sent);
      expect.equal(await sourceSaid(card), null, 'and still no row says who set it');
    } finally {
      await o.page.context().close();
      await call(birch, P.DefaultsNotify, { choices: [{ kind: 'booking.new', email: true }, { kind: 'task.due', email: true }] });
      await call(harbor, P.DefaultsNotify, { choices: [{ kind: 'task.due', push: true }] });
    }
  },

  'platform.settings.cards.ac11': async ({ h, expect }) => {
    const birch = as(h, BIRCH_ADMIN, 'Birch');
    const hours = async (what: string) => {
      const out = await call(birch, P.BusinessHoursGet, {});
      expect.ok(out.ok, `${what} (${out.ok ? 'ok' : out.error.message})`);
      return out.ok ? (out.data as { hours: unknown; source?: string }) : { hours: null };
    };
    const before = await hours("Birch's business hours before");
    expect.ok(before.hours === null && before.source === 'default', `Birch has no business hours: ${JSON.stringify(before)}`);
    const o = await opened(h, BIRCH_ADMIN, 'business-profile', '', 'Birch');
    try {
      await shows(o.page, expect, 'profile-hours-add', "the business hours card's 'Set business hours'");
      const card = o.page.getByTestId('profile-hours');
      await settled(o.sent);
      expect.equal(await sourceSaid(card), null, `with nothing set, the card says nothing of who set them: ${(await card.innerText()).replace(/\s+/g, ' ')}`);
      await o.page.getByTestId('profile-hours-add').click({ timeout: WAIT });
      const sent = await oneChange(o, expect, 'settings.business-hours.set', () => o.page.getByTestId('profile-hours-save').click({ timeout: WAIT }), 'saving the business hours');
      expect.equal(sent.body, { hours: { weekly: week(WEEKDAYS), exceptions: [] } }, 'the save sends the hours alone: Monday to Friday, 9 to 5');
      const after = await hours("Birch's business hours after");
      expect.equal(after.source, 'sub-account', `the hours read says they are Birch's own: ${JSON.stringify(after)}`);
      expect.equal(await sourceSaid(card), null, 'and the card still says nothing of who set them');
    } finally {
      await o.page.context().close();
    }
  },

  'platform.settings.cards.ac12': async ({ h, expect }) => {
    const id = await hoursFromHarbor(h, expect);
    try {
      const before = await birchHours(h, expect, BIRCH_ADMIN, "Birch's business hours from Harbor's copy");
      expect.equal(before.source, 'account', `Birch's hours follow Harbor's copy: ${JSON.stringify(before)}`);
      const o = await opened(h, BIRCH_ADMIN, 'business-profile', '', 'Birch');
      try {
        await shows(o.page, expect, 'profile-hours-save', "the business hours card's 'Save'");
        const card = o.page.getByTestId('profile-hours');
        expect.equal(await sourceSaid(card), null, 'before the save the card says nothing of who set them');
        await settled(o.sent);
        expect.equal(changes(o.sent).length, 0, `opening Business profile sends nothing, got ${listed(o.sent)}`);
        await o.page.locator('#profile-hours-sat').click({ timeout: WAIT });
        const sent = await oneChange(o, expect, 'settings.business-hours.set', () => o.page.getByTestId('profile-hours-save').click({ timeout: WAIT }), 'saving the business hours');
        expect.equal(sent.body, { hours: { weekly: week([...WEEKDAYS, 'sat']), exceptions: [] } }, 'the save sends the hours alone: Monday to Saturday, 9 to 5');
        const after = await birchHours(h, expect, BIRCH_ADMIN, "Birch's business hours after");
        expect.equal(after.source, 'sub-account', `the hours read says they are Birch's own: ${JSON.stringify(after)}`);
        expect.equal(await sourceSaid(card), null, 'and the card still says nothing of who set them');
        expect.equal(daysOf(after.hours?.weekly ?? []), daysOf(week([...WEEKDAYS, 'sat'])), 'and the hours are the ones saved');
      } finally {
        await o.page.context().close();
      }
    } finally {
      await unlinkHours(h, id);
    }
  },

  'platform.settings.cards.ac13': async ({ h, expect }) => {
    const id = await hoursFromHarbor(h, expect);
    try {
      const role = lacking('settings', ['manage-settings']);
      await withRole(h, 'Lee', { ...role, rights: { ...role.rights, clients: ['view'] } }, async () => {
        const before = await birchHours(h, expect, 'Lee', "Birch's business hours before, as Lee reads them");
        expect.equal(before.source, 'account', `Birch's hours follow Harbor's copy: ${JSON.stringify(before)}`);
        const o = await opened(h, 'Lee', 'business-profile', '', 'Birch');
        try {
          await shows(o.page, expect, 'profile-hours-save', "the business hours card's 'Save'");
          const card = o.page.getByTestId('profile-hours');
          expect.equal(await sourceSaid(card), null, 'the card says nothing of who set them');
          await o.page.locator('#profile-hours-sat').click({ timeout: WAIT });
          const sent = await oneChange(o, expect, 'settings.business-hours.set', () => o.page.getByTestId('profile-hours-save').click({ timeout: WAIT }), "Lee saving Birch's business hours");
          const error = (sent.answer as { error?: { code?: string; message?: string } } | null)?.error;
          expect.ok(sent.status === 403 && error?.code === 'forbidden', `the save is refused with the permission error: ${sent.status} ${JSON.stringify(sent.answer)}`);
          const message = error?.message ?? '';
          const told = message !== '' && (await o.page.getByText(message).first().waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false));
          expect.ok(told, `the page shows why (${JSON.stringify(message)}); it says: ${await words(o.page)}`);
          expect.ok(!message.includes('settings.business-hours.set'), `in plain words, naming no tool: ${message}`);
        } finally {
          await o.page.context().close();
        }
        const after = await birchHours(h, expect, 'Lee', "Birch's business hours after");
        expect.equal({ source: after.source, days: daysOf(after.hours?.weekly ?? []) }, { source: 'account', days: daysOf(before.hours?.weekly ?? []) }, 'nothing is saved, and the hours still follow Harbor');
      });
    } finally {
      await unlinkHours(h, id);
    }
  },

  'platform.settings.cards.ac14': async ({ h, expect }) => {
    await withRole(h, 'Lee', lacking('clients', ACTIONS), async () => {
      const lee = as(h, 'Lee', 'Birch');
      const profile = await lee.call('clients.get', { id: sub(h, 'Birch') });
      expect.ok(!profile.ok && profile.error.code === 'forbidden', `Lee may not read Birch's profile: ${JSON.stringify(profile)}`);
      const message = profile.ok ? '' : profile.error.message;
      const hours = await lee.call('settings.business-hours.get', {});
      expect.ok(hours.ok, `while Lee may read Birch's business hours: ${JSON.stringify({ hours: hours.ok })}`);
      const o = await opened(h, 'Lee', 'business-profile', '', 'Birch');
      try {
        await shows(o.page, expect, 'profile-hours', 'the business hours card, which Lee may read,');
        await shows(o.page, expect, 'profile-duplicate-rules', "the 'Duplicate rules' card linking to its own page, which Lee may read,");
        const told = message !== '' && (await o.page.getByText(message).first().waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false));
        expect.ok(told, `the page says once why Lee may not read the profile, in plain words (${JSON.stringify(message)}); it says: ${await words(o.page)}`);
        await settled(o.sent);
        expect.equal(await timesSaid(o.page, message), 1, `one notice for the refused profile read, not one per card; the page says: ${await words(o.page)}`);
        const hidden = { details: await o.page.getByTestId('profile-details').count(), address: await o.page.getByTestId('profile-address').count() };
        expect.equal(hidden, { details: 0, address: 0 }, 'the cards that need the profile Lee may not read are hidden');
        expect.equal(changes(o.sent).length, 0, `opening Business profile sends nothing, got ${listed(o.sent)}`);
      } finally {
        await o.page.context().close();
      }
    });
  },

  'platform.settings.cards.ac15': async ({ h, expect }) => {
    await withRole(h, 'Lee', lacking('email', ACTIONS), async () => {
      const list = await as(h, 'Lee', 'Birch').call('email-domains.list', {});
      expect.ok(!list.ok && list.error.code === 'forbidden', `Lee may not list Birch's sending domains: ${JSON.stringify(list)}`);
      const message = list.ok ? '' : list.error.message;
      const o = await opened(h, 'Lee', 'email', '', 'Birch');
      try {
        const told = message !== '' && (await o.page.getByText(message).first().waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false));
        expect.ok(told, `Email says why Lee may not see the sending domains (${JSON.stringify(message)}); it says: ${await words(o.page)}`);
        await settled(o.sent);
        expect.equal(await o.page.getByText(/No sending domain yet|until you add a domain/).count(), 0, `and shows no empty sending domains card under the refusal; the page says: ${await words(o.page)}`);
        expect.equal(changes(o.sent).length, 0, `opening Email sends nothing, got ${listed(o.sent)}`);
      } finally {
        await o.page.context().close();
      }
    });
  },

  'platform.settings.cards.ac16': async ({ h, expect }) => {
    await withRole(h, 'Lee', lacking('contacts', ACTIONS), async () => {
      const own = await as(h, 'Lee', 'Birch').call('notifications.preferences.get', {});
      expect.ok(!own.ok && own.error.code === 'forbidden', `Lee may not read his own Notification choices: ${JSON.stringify(own)}`);
      const o = await opened(h, 'Lee', 'notifications', '', 'Birch');
      try {
        await shows(o.page, expect, 'notification-defaults-card', "the 'Team defaults' card, which Lee may change,");
        for (const kind of ['message.new', 'booking.new', 'task.due', 'mention']) {
          await shows(o.page, expect, `notification-default-${kind}-email`, `the team default for ${kind}`);
        }
        await settled(o.sent);
        expect.equal(changes(o.sent).length, 0, `opening Notifications sends nothing, got ${listed(o.sent)}`);
      } finally {
        await o.page.context().close();
      }
    });
  },

  'platform.settings.cards.ac17': async ({ h, expect }) => {
    await withRole(h, 'Lee', lacking('email', ACTIONS), async () => {
      const list = await as(h, 'Lee', 'Birch').call('email-domains.list', {});
      expect.ok(!list.ok && list.error.code === 'forbidden', `Lee may not list Birch's sending domains: ${JSON.stringify(list)}`);
      const message = list.ok ? '' : list.error.message;
      const o = await opened(h, 'Lee', 'email', '', 'Birch');
      try {
        const told = message !== '' && (await o.page.getByText(message).first().waitFor({ state: 'visible', timeout: WAIT }).then(() => true, () => false));
        expect.ok(told, `Email says why Lee may not see it (${JSON.stringify(message)}); it says: ${await words(o.page)}`);
        await settled(o.sent);
        expect.equal(await timesSaid(o.page, message), 1, `it says so once on the page, not once per card; the page says: ${await words(o.page, 3_000)}`);
      } finally {
        await o.page.context().close();
      }
    });
  },

  'platform.settings.cards.ac18': async ({ h, expect }) => {
    const harbor = account(h, OWNER);
    const birch = as(h, BIRCH_ADMIN, 'Birch');
    const sources = async (what: string) => (await done(expect, birch, P.SettingsGet, { key: 'notifications.defaults' }, what)).sources ?? {};
    try {
      const agency = await openedAt(h, OWNER, null, '/agency/settings/notifications');
      try {
        await shows(agency.page, expect, 'notification-defaults-card', "the 'Team defaults' card in the Agency view's Settings");
        await shows(agency.page, expect, 'notification-default-mention-email', "the email switch for 'Someone mentions you'");
        await settled(agency.sent);
        expect.equal(changes(agency.sent).length, 0, `opening Notifications in the Agency view sends nothing, got ${listed(agency.sent)}`);
        expect.ok(await isOn(agency.page, 'notification-default-mention-email'), "email for 'Someone mentions you' starts on");
        const sent = await oneChange(agency, expect, 'notifications.defaults.set', () => agency.page.getByTestId('notification-default-mention-email').click({ timeout: WAIT }), "the Owner turning email off for 'Someone mentions you'");
        expect.equal(sent.body, { choices: [{ kind: 'mention', email: false }] }, 'the flip names that kind and way alone');
        expect.ok(sent.status < 300, `and is saved: ${sent.status} ${JSON.stringify(sent.answer).slice(0, 300)}`);
      } finally {
        await agency.page.context().close();
      }
      const followed = (await sources("Birch's Notification defaults after the Account's change"))['mention'];
      expect.ok(followed === 'account' || (typeof followed === 'object' && followed['email'] === 'account'), `Birch's default for mentions now follows the Account: ${JSON.stringify(followed)}`);
      const o = await opened(h, BIRCH_ADMIN, 'notifications', '', 'Birch');
      try {
        await shows(o.page, expect, 'notification-defaults-card', "Birch's 'Team defaults' card");
        expect.equal(await sourceSaid(o.page.getByTestId('notification-defaults-card')), null, "in Birch no row says who set it");
        expect.ok(!(await isOn(o.page, 'notification-default-mention-email')), "and its email switch is off, the Account's value");
        const was = await isOn(o.page, 'notification-default-message.new-email');
        const own = await oneChange(o, expect, 'notifications.defaults.set', () => o.page.getByTestId('notification-default-message.new-email').click({ timeout: WAIT }), "Birch's Admin flipping email for a new message");
        expect.equal(own.body, { choices: [{ kind: 'message.new', email: !was }] }, 'the flip names that kind and way alone');
        await settled(o.sent);
        expect.equal(await sourceSaid(o.page.getByTestId('notification-defaults-card')), null, 'nor after the flip');
        expect.ok(!(await isOn(o.page, 'notification-default-mention-email')), 'and its email switch is still off');
        const after = await sources("Birch's Notification defaults after its own save");
        const mine = after['message.new'];
        const theirs = after['mention'];
        expect.ok(mine === 'sub-account' || (typeof mine === 'object' && mine['email'] === 'sub-account'), `the read says the new message row is Birch's own: ${JSON.stringify(mine)}`);
        expect.ok(theirs === 'account' || (typeof theirs === 'object' && theirs['email'] === 'account'), `and mentions still follow the Account: ${JSON.stringify(theirs)}`);
      } finally {
        await o.page.context().close();
      }
    } finally {
      await call(birch, P.DefaultsNotify, { choices: [{ kind: 'message.new', email: true }] });
      await call(harbor, P.DefaultsNotify, { choices: [{ kind: 'mention', email: true }] });
    }
  },
} satisfies Bindings;
