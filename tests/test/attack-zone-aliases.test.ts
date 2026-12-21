// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Locator, Page } from '@playwright/test';
import { newId } from '@mados/shared';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Driver, type Harness, type Outcome } from '../src/index.ts';
import { OWNER, ok, rest } from './attack-records.ts';
import { buy, established, topUp } from './attack-phone.ts';
import { key } from './attack-workflows.ts';

const LONG = 8 * 60_000;
const WAIT = 30_000;
const MINUTE = 60_000;
const DAY = 24 * 60 * MINUTE;
const TAG = newId().slice(-5).toLowerCase();

const TODAY = ['America/Nuuk', 'Asia/Kolkata', 'Europe/Kyiv'] as const;
const NOT_ZONES = ['Mars/Olympus', '+05:30'] as const;
const OLD_NAMES = [
  'Africa/Asmera',
  'America/Buenos_Aires',
  'America/Catamarca',
  'America/Coral_Harbour',
  'America/Cordoba',
  'America/Godthab',
  'America/Indianapolis',
  'America/Jujuy',
  'America/Louisville',
  'America/Mendoza',
  'Asia/Calcutta',
  'Asia/Katmandu',
  'Asia/Rangoon',
  'Asia/Saigon',
  'Atlantic/Faeroe',
  'Europe/Kiev',
  'Pacific/Enderbury',
  'Pacific/Ponape',
  'Pacific/Truk',
] as const;

let h: Harness;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const owner = (): Driver => rest(h, OWNER, 'Acme');
const agency = (): Driver => rest(h, OWNER, null);
const acmeId = (): string => h.world.subAccount('Acme').id;
const said = (outcome: Outcome): string => (outcome.ok ? `ok ${JSON.stringify(outcome.data).slice(0, 300)}` : JSON.stringify(outcome.error));

const refusal = (outcome: Outcome): { code: string; fields: string[] } => (outcome.ok ? { code: 'ok', fields: [] } : { code: outcome.error.code, fields: (outcome.error.fields ?? []).map((f) => f.path) });

async function zoneSetting(driver: Driver = owner()): Promise<unknown> {
  return ok<{ value: unknown }>(await driver.call('settings.get', { key: 'general.time-zone' }), 'reading the time zone').value;
}

async function keepingZones<T>(fn: () => Promise<T>): Promise<T> {
  const acme = await zoneSetting();
  const account = await zoneSetting(agency());
  const mine = ok<{ timeZone: string }>(await owner().call('users.preferences.get', {}), "reading the Owner's preferences").timeZone;
  try {
    return await fn();
  } finally {
    ok(await owner().call('settings.general.set', { key: 'general.time-zone', value: typeof acme === 'string' ? acme : 'UTC' }), "putting Acme's zone back");
    ok(await agency().call('settings.general.set', { key: 'general.time-zone', value: typeof account === 'string' ? account : 'UTC' }), "putting the Account's zone back");
    ok(await owner().call('users.preferences.set', { timeZone: mine }), "putting the Owner's zone back");
    await h.engine?.settle();
  }
}

let met = 0;
const PATIENTS: readonly [string, string][] = [
  ['Ananya', 'Iyer'],
  ['Rohan', 'Mehta'],
  ['Kateryna', 'Bondar'],
  ['Aputsiaq', 'Lund'],
];
async function patient(tag?: string, more: Record<string, unknown> = {}): Promise<string> {
  const n = met++;
  const [firstName, lastName] = PATIENTS[n % PATIENTS.length] ?? ['Ananya', 'Iyer'];
  const email = `${firstName}.${lastName}.${TAG}${n}@baysidedental.example`.toLowerCase();
  const id = ok<{ id: string }>(await owner().call('contacts.create', { firstName, lastName, email, ...more }), `adding ${firstName} ${lastName}`).id;
  if (tag) ok(await owner().call('records.tags.add', { recordId: id, tags: [tag] }), `tagging ${firstName}`);
  return id;
}

describe("settings.general.set takes a zone by today's IANA name", () => {
  it("Acme's own zone: Asia/Kolkata, Europe/Kyiv and America/Nuuk are each taken and kept as written, as settings.get and clients.get read them back", async () => {
    const seen = await keepingZones(async () => {
      const out: Record<string, unknown> = {};
      for (const zone of TODAY) {
        const set = await owner().call('settings.general.set', { key: 'general.time-zone', value: zone });
        const client = ok<{ timeZone: string }>(await agency().call('clients.get', { id: acmeId() }), 'reading Acme').timeZone;
        out[zone] = { set: set.ok ? 'ok' : said(set), setting: await zoneSetting(), client };
      }
      return out;
    });
    expect(seen).toEqual(Object.fromEntries(TODAY.map((zone) => [zone, { set: 'ok', setting: zone, client: zone }])));
  }, LONG);

  it("the Account's default zone: Asia/Kolkata, Europe/Kyiv and America/Nuuk are each taken at Account scope and read back as written", async () => {
    const seen = await keepingZones(async () => {
      const out: Record<string, unknown> = {};
      for (const zone of TODAY) {
        const set = await agency().call('settings.general.set', { key: 'general.time-zone', value: zone });
        out[zone] = { set: set.ok ? 'ok' : said(set), setting: await zoneSetting(agency()) };
      }
      return out;
    });
    expect(seen).toEqual(Object.fromEntries(TODAY.map((zone) => [zone, { set: 'ok', setting: zone }])));
  }, LONG);

  it('over MCP and the CLI as over REST: Asia/Kolkata is taken and +05:30 refused as invalid_input naming value', async () => {
    const seen = await keepingZones(async () => {
      const out: Record<string, unknown> = {};
      for (const surface of ['rest', 'mcp', 'cli'] as const) {
        const driver = surface === 'mcp' ? h.assistant(OWNER, { subAccount: 'Acme' }).driver('mcp') : h.as(OWNER, { subAccount: 'Acme' }).driver(surface);
        ok(await driver.call('settings.general.set', { key: 'general.time-zone', value: 'Europe/London' }), `Acme on London time over ${surface}`);
        const taken = await driver.call('settings.general.set', { key: 'general.time-zone', value: 'Asia/Kolkata' });
        const reads = await zoneSetting();
        const offset = await driver.call('settings.general.set', { key: 'general.time-zone', value: '+05:30' });
        out[surface] = { taken: taken.ok ? 'ok' : said(taken), reads, offset: refusal(offset), after: await zoneSetting() };
      }
      return out;
    });
    const expected = { taken: 'ok', reads: 'Asia/Kolkata', offset: { code: 'invalid_input', fields: ['value'] }, after: 'Asia/Kolkata' };
    expect(seen).toEqual({ rest: expected, mcp: expected, cli: expected });
  }, LONG);

  it("refuses Mars/Olympus and +05:30 as invalid_input naming value, in Acme and at Account scope, and keeps the zone each had", async () => {
    const seen = await keepingZones(async () => {
      ok(await owner().call('settings.general.set', { key: 'general.time-zone', value: 'Europe/London' }), 'Acme on London time');
      ok(await agency().call('settings.general.set', { key: 'general.time-zone', value: 'America/Denver' }), 'the Account on Denver time');
      const out: Record<string, unknown> = {};
      for (const zone of NOT_ZONES) {
        out[`Acme ${zone}`] = refusal(await owner().call('settings.general.set', { key: 'general.time-zone', value: zone }));
        out[`Account ${zone}`] = refusal(await agency().call('settings.general.set', { key: 'general.time-zone', value: zone }));
      }
      return { ...out, acme: await zoneSetting(), account: await zoneSetting(agency()) };
    });
    const refused = { code: 'invalid_input', fields: ['value'] };
    expect(seen).toEqual({ 'Acme Mars/Olympus': refused, 'Account Mars/Olympus': refused, 'Acme +05:30': refused, 'Account +05:30': refused, acme: 'Europe/London', account: 'America/Denver' });
  }, LONG);
});

describe("each module's tool that takes a zone, through the one shared check", () => {
  let calls: Record<string, (zone: string) => Promise<Outcome>> = {};
  const FIELD: Record<string, string> = {
    'calendars.create': 'timeZone',
    'workflows.create': 'from.settings.timeZone',
    'metrics.query': 'timeZone',
    'payments.invoices.schedules.create': 'timeZone',
    'ivr.create': 'menu.hours.timeZone',
    'clients.update': 'timeZone',
    'users.preferences.set': 'timeZone',
  };

  function answeredZone(data: unknown): string {
    const d = data as { timeZone?: unknown; draft?: { hours?: { timeZone?: unknown } | null; settings?: { timeZone?: unknown } } };
    const zone = d.timeZone ?? d.draft?.hours?.timeZone ?? d.draft?.settings?.timeZone;
    return typeof zone === 'string' ? zone : `no zone answered: ${JSON.stringify(data).slice(0, 300)}`;
  }

  beforeAll(async () => {
    await topUp(await established(h));
    const number = await buy(h, 'Acme');
    const contactId = await patient();
    let n = 0;
    calls = {
      'calendars.create': (zone) => owner().call('calendars.create', { name: `Hygiene check ${TAG}-${++n}`, timeZone: zone, durationMinutes: 30 }),
      'workflows.create': (zone) => owner().call('workflows.create', { name: `Recall ${TAG}-${++n}`, type: 'marketing', from: { format: 1, triggers: [], steps: [], settings: { timeZone: zone } } }),
      'metrics.query': (zone) => owner().call('metrics.query', { metric: 'contacts.new', period: { preset: 'last-week' }, timeZone: zone }),
      'payments.invoices.schedules.create': (zone) =>
        owner().call('payments.invoices.schedules.create', {
          contactId,
          lines: [{ description: 'Hygiene plan', unitAmount: { amountMicros: 40_000_000, currency: 'USD' }, quantity: 1 }],
          interval: 'month',
          startsOn: new Date(h.clock.now() + 3 * DAY).toISOString().slice(0, 10),
          timeZone: zone,
          count: 2,
        }),
      'ivr.create': (zone) =>
        owner().call('ivr.create', {
          numberId: number.id,
          name: `Front desk ${TAG}-${++n}`,
          menu: { hours: { timeZone: zone, weekly: [{ day: 'mon', windows: [{ opens: '09:00', closes: '17:00' }] }], exceptions: [] } },
        }),
      'clients.update': (zone) => agency().call('clients.update', { id: acmeId(), timeZone: zone }),
      'users.preferences.set': (zone) => owner().call('users.preferences.set', { timeZone: zone }),
    };
  }, LONG);

  it('each takes Asia/Kolkata, Europe/Kyiv and America/Nuuk, and answers the zone as written where it answers one', async () => {
    const seen = await keepingZones(async () => {
      const out: Record<string, Record<string, string>> = {};
      for (const [tool, call] of Object.entries(calls)) {
        out[tool] = {};
        for (const zone of TODAY) {
          const outcome = await call(zone);
          out[tool][zone] = outcome.ok ? answeredZone(outcome.data) : said(outcome);
        }
      }
      return out;
    });
    const asWritten = Object.fromEntries(TODAY.map((zone) => [zone, zone]));
    expect(seen).toEqual(Object.fromEntries(Object.keys(calls).map((tool) => [tool, asWritten])));
  }, LONG);

  it('each refuses Mars/Olympus and +05:30 as invalid_input naming its zone field', async () => {
    const seen = await keepingZones(async () => {
      const out: Record<string, Record<string, { code: string; fields: string[] }>> = {};
      for (const [tool, call] of Object.entries(calls)) {
        out[tool] = {};
        for (const zone of NOT_ZONES) out[tool][zone] = refusal(await call(zone));
      }
      return out;
    });
    expect(seen).toEqual(Object.fromEntries(Object.keys(calls).map((tool) => [tool, Object.fromEntries(NOT_ZONES.map((zone) => [zone, { code: 'invalid_input', fields: [FIELD[tool]] }]))])));
  }, LONG);
});

describe('a timed workflow start in a Sub-account on India time', () => {
  let lists = 0;
  async function recallList(): Promise<{ listId: string; patients: string[] }> {
    const tag = `recall-${TAG}-${++lists}`;
    const listId = ok<{ id: string }>(await owner().call('records.smart-lists.save', { name: `Six-month recall ${tag}`, kind: 'contact', filter: { field: 'tags', op: 'is', value: tag } }), 'saving the list').id;
    return { listId, patients: [await patient(tag), await patient(tag)] };
  }

  async function dailyAtNine(listId: string): Promise<string> {
    const rest = { id: key('rest'), kind: 'wait', for: { amount: 30, unit: 'days' }, next: null };
    const note = { id: key('note'), kind: 'note', body: 'Recall reminder sent', next: rest.id };
    const from = { format: 1, triggers: [{ id: key('t'), kind: 'schedule', options: { every: 'daily', at: '09:00', smartListId: listId }, filter: null, start: note.id }], steps: [note, rest], settings: {} };
    const id = ok<{ id: string }>(await owner().call('workflows.create', { name: `Six-month recall ${TAG}-${lists}`, type: 'marketing', from }), 'making the workflow').id;
    ok(await owner().call('workflows.publish', { id }), 'publishing it');
    return id;
  }

  async function starts(workflowId: string, ids: readonly string[]): Promise<number[]> {
    const { rows } = await h.pools.admin.query<{ record_id: string }>('SELECT record_id::text FROM workflow_enrollments WHERE workflow_id = $1 AND NOT test AND deleted_at IS NULL', [workflowId]);
    return ids.map((id) => rows.filter((r) => r.record_id === id).length);
  }

  async function planned(workflowId: string): Promise<string | null> {
    const { rows } = await h.pools.admin.query<{ in_ms: string }>("SELECT (extract(epoch FROM run_at - now()) * 1000)::bigint::text AS in_ms FROM engine.scheduled_event WHERE key LIKE 'workflows.timed:' || $1 || ':%'", [workflowId]);
    if (rows.length > 1) return `${rows.length} planned`;
    const row = rows[0];
    return row ? new Date(Math.round((h.clock.now() + Number(row.in_ms)) / MINUTE) * MINUTE).toISOString() : null;
  }

  async function until(at: number): Promise<void> {
    const gap = at - h.clock.now();
    if (gap > 0) await h.clock.advance(gap);
    await h.engine?.settle();
  }

  function nextHalfPastThreeUtc(after: number): number {
    const d = new Date(after + MINUTE);
    const at = Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate(), 3, 30);
    return at > after + MINUTE ? at : at + DAY;
  }

  async function startIn(zone: string) {
    return keepingZones(async () => {
      ok(await owner().call('settings.general.set', { key: 'general.time-zone', value: zone }), `putting Acme on ${zone}`);
      const stored = await zoneSetting();
      const { listId, patients } = await recallList();
      const start = nextHalfPastThreeUtc(h.clock.now());
      const wf = await dailyAtNine(listId);
      const plannedAt = await planned(wf);
      await until(start - 5_000);
      const justBefore = await starts(wf, patients);
      await until(start + 5_000);
      const atStart = await starts(wf, patients);
      ok(await owner().call('workflows.unpublish', { id: wf }), 'unpublishing it');
      return { stored, plannedAt, justBefore, atStart, start: new Date(start).toISOString() };
    });
  }

  it('Acme on Asia/Kolkata, set through settings.general.set: a daily schedule at 09:00 in a workflow keeping no zone is planned at 03:30Z, starts nobody five seconds before, and each patient on the list five seconds after', async () => {
    const seen = await startIn('Asia/Kolkata');
    expect(seen.start.endsWith('T03:30:00.000Z'), seen.start).toBe(true);
    expect(seen).toEqual({ stored: 'Asia/Kolkata', plannedAt: seen.start, justBefore: [0, 0], atStart: [1, 1], start: seen.start });
  }, LONG);

  it('Acme already stored as Asia/Calcutta, as the older picker saved it: settings.get still reads Asia/Calcutta, and the 09:00 start is planned and made at 03:30Z', async () => {
    const seen = await startIn('Asia/Calcutta');
    expect(seen.start.endsWith('T03:30:00.000Z'), seen.start).toBe(true);
    expect(seen).toEqual({ stored: 'Asia/Calcutta', plannedAt: seen.start, justBefore: [0, 0], atStart: [1, 1], start: seen.start });
  }, LONG);
});

describe('the zone pickers', () => {
  type Opener = { name: string; path: (browser: Awaited<ReturnType<Harness['browser']>>) => string; agency?: boolean; open?: (page: Page) => Promise<void>; trigger: string };

  async function offered(page: Page, trigger: Locator): Promise<string[]> {
    await trigger.waitFor({ state: 'visible', timeout: WAIT });
    await trigger.scrollIntoViewIfNeeded();
    await trigger.click({ timeout: WAIT });
    const options = page.locator('[role="listbox"] [role="option"]');
    for (let i = 0; i < 60 && (await options.count()) <= 100; i++) await page.waitForTimeout(250);
    const names = (await options.allInnerTexts()).map((n) => (n.trim().split('\n').at(-1) ?? '').trim());
    await page.keyboard.press('Escape');
    await page.locator('[role="listbox"]').first().waitFor({ state: 'detached', timeout: 5_000 }).catch(() => undefined);
    return names.map((n) => n.replace(/ /g, '_'));
  }

  function sums(names: readonly string[]) {
    return {
      today: [...TODAY, 'Europe/London'].filter((z) => names.includes(z)),
      old: OLD_NAMES.filter((z) => names.includes(z)),
      twice: names.filter((n, i) => names.indexOf(n) !== i),
      whole: names.length > 300,
    };
  }
  const ALL_TODAY = [...TODAY, 'Europe/London'];

  async function opened(theme: 'light' | 'dark', agencyPage: boolean): Promise<{ page: Page; browser: Awaited<ReturnType<Harness['browser']>> }> {
    const browser = await h.browser();
    const page = await browser.page({ as: OWNER, subAccount: agencyPage ? null : 'Acme' });
    await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: '${theme}' }))` });
    await page.setViewportSize({ width: 1440, height: 900 });
    return { page, browser };
  }

  async function readPickers(theme: 'light' | 'dark', openers: readonly Opener[]) {
    const out: Record<string, unknown> = {};
    const facts: Record<string, unknown> = {};
    for (const agencyPage of [false, true]) {
      const mine = openers.filter((o) => Boolean(o.agency) === agencyPage);
      if (mine.length === 0) continue;
      const { page, browser } = await opened(theme, agencyPage);
      try {
        for (const o of mine) {
          try {
            await page.goto(o.path(browser));
            if (o.open) await o.open(page);
            const trigger = page.locator(o.trigger).first();
            const names = await offered(page, trigger);
            const text = ((await trigger.textContent()) ?? '').trim().replace(/ /g, '_');
            const shows = names.includes(text) ? text : (names.find((n) => n.split('/').at(-1) === text) ?? text);
            const dark = ((await page.locator('html').getAttribute('class')) ?? '').split(/\s+/).includes('dark');
            out[o.name] = { ...sums(names), shows, dark };
          } catch (e) {
            out[o.name] = `not read: ${String(e).slice(0, 300)}; the page says: ${(await page.locator('body').innerText().catch(() => '')).slice(0, 300)}`;
          }
        }
        facts[agencyPage ? 'agency' : 'acme'] = await page.evaluate(() => {
          const list = Intl.supportedValuesOf('timeZone');
          return { runtimeListsKolkata: list.includes('Asia/Kolkata'), runtimeListsCalcutta: list.includes('Asia/Calcutta') };
        });
      } finally {
        await page.context().close().catch(() => undefined);
      }
    }
    return { out, facts };
  }

  async function londonPickers(): Promise<Opener[]> {
    ok(await owner().call('settings.general.set', { key: 'general.time-zone', value: 'Europe/London' }), 'Acme on London time');
    ok(await agency().call('settings.general.set', { key: 'general.time-zone', value: 'Europe/London' }), 'the Account on London time');
    ok(await owner().call('users.preferences.set', { timeZone: 'Europe/London' }), 'the Owner on London time');
    const workflowId = ok<{ id: string }>(await owner().call('workflows.create', { name: `Recall picker ${TAG}-${newId().slice(-4)}`, type: 'marketing', from: { format: 1, triggers: [], steps: [], settings: { timeZone: 'Europe/London' } } }), 'a workflow on London time').id;
    const calendarId = ok<{ id: string }>(await owner().call('calendars.create', { name: `Hygiene picker ${TAG}-${newId().slice(-4)}`, timeZone: 'Europe/London', durationMinutes: 30 }), 'a Calendar on London time').id;
    const contactId = await patient(undefined, { timeZone: 'Europe/London' });
    return [
      { name: 'Business profile', path: (b) => b.path('Acme', 'settings/business-profile'), trigger: '#profile-zone' },
      { name: 'Preferences', path: (b) => b.path('Acme', 'settings/preferences'), trigger: '[data-testid="pref-timeZone"]' },
      { name: 'Workflow settings', path: (b) => b.path('Acme', `automation/workflows/${workflowId}?tab=settings`), trigger: '#workflow-zone' },
      {
        name: 'Calendar availability',
        path: (b) => b.path('Acme', `calendars/settings/${calendarId}`),
        open: async (page) => {
          await page.getByTestId('editor-nav-availability').click({ timeout: WAIT });
          await page.getByTestId('editor-section-availability').waitFor({ state: 'visible', timeout: WAIT });
        },
        trigger: '#cal-zone',
      },
      { name: 'Contact', path: (b) => b.path('Acme', `contacts/${contactId}`), trigger: '#contact-time-zone[role="combobox"]' },
      { name: 'Company regional', path: () => '/agency/settings/company', agency: true, trigger: '[data-testid="company-general.time-zone"]' },
      { name: "The Sub-account's page", path: () => `/agency/clients/${acmeId()}`, agency: true, trigger: '#detail-zone' },
      {
        name: 'Add Sub-account',
        path: () => '/agency/clients',
        agency: true,
        open: async (page) => {
          await page.getByTestId('create-client-open').click({ timeout: WAIT });
          await page.getByTestId('create-client').waitFor({ state: 'visible', timeout: WAIT });
          await page.getByTestId('start-none').click({ timeout: WAIT });
        },
        trigger: '#client-zone',
      },
    ];
  }

  for (const theme of ['light', 'dark'] as const) {
    it(`each picker (Business profile, Preferences, a workflow's settings, a Calendar's availability, a Contact, Company regional, the Sub-account's page, Add Sub-account) lists Asia/Kolkata, Europe/Kyiv and America/Nuuk, none of the runtime's older names, each name once, and shows London chosen (${theme})`, async () => {
      const seen = await keepingZones(async () => readPickers(theme, await londonPickers()));
      const expected = { today: ALL_TODAY, old: [], twice: [], whole: true, shows: 'Europe/London', dark: theme === 'dark' };
      expect(seen.out, JSON.stringify(seen.facts)).toEqual(Object.fromEntries(Object.keys(seen.out).map((name) => [name, expected])));
      expect(Object.keys(seen.out)).toHaveLength(8);
    }, LONG);

    it(`a zone already stored under an older name (Acme, the Account, a workflow, a Calendar and a Contact on Asia/Calcutta) is shown chosen and listed once beside Asia/Kolkata, and no other older name is listed (${theme})`, async () => {
      const seen = await keepingZones(async () => {
        const openers = await londonPickers();
        ok(await owner().call('settings.general.set', { key: 'general.time-zone', value: 'Asia/Calcutta' }), 'Acme on Asia/Calcutta');
        ok(await agency().call('settings.general.set', { key: 'general.time-zone', value: 'Asia/Calcutta' }), 'the Account on Asia/Calcutta');
        const workflowId = ok<{ id: string }>(await owner().call('workflows.create', { name: `Recall stored ${TAG}-${newId().slice(-4)}`, type: 'marketing', from: { format: 1, triggers: [], steps: [], settings: { timeZone: 'Asia/Calcutta' } } }), 'a workflow on Asia/Calcutta').id;
        const calendarId = ok<{ id: string }>(await owner().call('calendars.create', { name: `Hygiene stored ${TAG}-${newId().slice(-4)}`, timeZone: 'Asia/Calcutta', durationMinutes: 30 }), 'a Calendar on Asia/Calcutta').id;
        const contactId = await patient(undefined, { timeZone: 'Asia/Calcutta' });
        const stored = new Set(['Business profile', 'Company regional', "The Sub-account's page"]);
        const kept = openers.filter((o) => stored.has(o.name));
        return readPickers(theme, [
          ...kept,
          { name: 'Workflow settings', path: (b) => b.path('Acme', `automation/workflows/${workflowId}?tab=settings`), trigger: '#workflow-zone' },
          {
            name: 'Calendar availability',
            path: (b) => b.path('Acme', `calendars/settings/${calendarId}`),
            open: async (page) => {
              await page.getByTestId('editor-nav-availability').click({ timeout: WAIT });
              await page.getByTestId('editor-section-availability').waitFor({ state: 'visible', timeout: WAIT });
            },
            trigger: '#cal-zone',
          },
          { name: 'Contact', path: (b) => b.path('Acme', `contacts/${contactId}`), trigger: '#contact-time-zone[role="combobox"]' },
        ]);
      });
      const expected = { today: [...TODAY], old: ['Asia/Calcutta'], twice: [], whole: true, shows: 'Asia/Calcutta', dark: theme === 'dark' };
      const today = (s: unknown) => (typeof s === 'object' && s !== null ? { ...(s as Record<string, unknown>), today: ((s as { today: string[] }).today ?? []).filter((z) => z !== 'Europe/London') } : s);
      expect(Object.fromEntries(Object.entries(seen.out).map(([name, s]) => [name, today(s)])), JSON.stringify(seen.facts)).toEqual(Object.fromEntries(Object.keys(seen.out).map((name) => [name, expected])));
      expect(Object.keys(seen.out)).toHaveLength(6);
    }, LONG);
  }
});
