// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { OUTSIDE_NOTICE, calendarNetwork, outsideSeam, type OutsideMethod, type OutsideProvider } from '@mados/calendars';
import type { FakeProviders } from '../fakes.ts';
import { randomUUID } from 'node:crypto';
import type { ObjectMakerContext } from './define.ts';
import { moduleTools } from '../rust-tools.ts';
import { defineHarnessModule } from './define.ts';
import { bridged, bridgeMethods } from '../rust-server.ts';

const DAY = 86_400_000;

const OUTSIDE_METHODS: readonly OutsideMethod[] = ['busy', 'push', 'remove', 'meeting', 'moveMeeting', 'endMeeting'];

const BRIDGED_METHODS: readonly string[] = ['approvalUrl', 'connect', ...OUTSIDE_METHODS, 'release', 'spend'];

const AT_THE_RELAY: Readonly<Record<string, string>> = { google: 'fake-calendar', zoom: 'fake-video' };

const standIn = (fakes: FakeProviders, name: string): OutsideProvider => {
  const found = (fakes.calendarProviders() as Record<string, OutsideProvider>)[AT_THE_RELAY[name] ?? ''];
  if (!found) throw new Error(`the relay signs in to no ${name}`);
  return found;
};

export async function approvalCode(fakes: FakeProviders, name: string, userId: string): Promise<string> {
  const screen = await standIn(fakes, name).approvalUrl?.('the-relay-s-state', 'https://relay.harness.example/back', userId);
  return new URL(screen ?? '').searchParams.get('code') ?? '';
}

function serveOutside(fakes: FakeProviders): void {
  for (const name of Object.keys(AT_THE_RELAY)) {
    const fake = standIn(fakes, name);
    fakes.relay.serve(outsideSeam(name), fake);
    fakes.relay.signsInTo(calendarNetwork(name), {
      label: name,
      async exchange(code, ask) {
        try {
          const got = await fake.connect(code, ask.user ?? '');
          return { subject: { name }, accounts: got.calendars.map((c) => ({ ref: c.id, name: c.name })), rights: [], token: got.account };
        } catch (error) {
          return { refused: error instanceof Error ? error.message : String(error) };
        }
      },
    });
    fake.onNotice?.(async (notice) => {
      for (const handle of fakes.relay.broker.handlesOf(calendarNetwork(name), notice.account)) {
        await fakes.relay.send(OUTSIDE_NOTICE, JSON.stringify({ provider: name, account: handle, eventId: notice.eventId, revoked: notice.revoked }));
      }
    });
  }
}

export default defineHarnessModule({
  name: 'calendars',
  after: ['records', 'contacts'],
  compose({ pools, fakes, options, rust }) {
    if (options.relay?.calendars) serveOutside(fakes);
    const shapes: { name: string; kind: OutsideProvider['kind']; offers: string[] }[] = [];
    for (const [name, fake] of Object.entries(fakes.calendarProviders() as Record<string, OutsideProvider>)) {
      const prefix = `fakes/calendar-providers/${name}`;
      const methods = BRIDGED_METHODS.filter((method) => typeof Reflect.get(fake, method) === 'function');
      bridgeMethods((route, handler) => rust.bridge(route, handler), prefix, fake, methods);
      const offers = methods.filter((method) => method !== 'connect');
      if (fake.onNotice) offers.push('onNotice');
      const scope = fake.forSubAccount?.bind(fake);
      if (scope) {
        offers.push('forSubAccount');
        for (const method of methods) {
          rust.bridge(`${prefix}/forSubAccount/${method}`, bridged((id, ...args) => {
            const provider = scope(String(id));
            const run: unknown = Reflect.get(provider, method);
            if (typeof run !== 'function') throw new Error(`${prefix} has no method ${method}`);
            return Reflect.apply(run, provider, args) as unknown;
          }));
        }
      }
      shapes.push({ name, kind: fake.kind, offers });
      fake.onNotice?.(async (notice) => {
        await rust.server().hook('calendars', 'notice', { provider: name, ...notice });
      });
    }
    rust.bridge('fakes/calendar-providers/outside', () => Promise.resolve(shapes));
    const owner = async () => {
      const { rows } = await pools.migrator.query<{ id: string }>(`SELECT id FROM users WHERE name = 'Owner of Harbor'`);
      const id = rows[0]?.id;
      if (id === undefined) throw new Error('the seed has no Owner of Harbor');
      return id;
    };
    const contact = ({ call }: Pick<ObjectMakerContext, 'call'>) => call('contacts.create', { firstName: 'Cy', email: `cy-${randomUUID()}@example.com` });
    const booking = async ({ call }: Pick<ObjectMakerContext, 'call'>, withOwner = false, seats = 1) => {
      const userId = await owner();
      const calendar = await call('calendars.create', { name: 'Checks', timeZone: 'UTC', durationMinutes: 30, seats, assignment: { mode: 'one', userIds: withOwner ? [userId] : [] } });
      const booked = await contact({ call });
      const day = (n: number) => new Date(Date.now() + n * DAY).toISOString().slice(0, 10);
      for (let attempt = 1; ; attempt++) {
        let slot: { start: string } | undefined;
        for (let week = 0; week < 8 && slot === undefined; week++) {
          const first = 2 + week * 7;
          const open = (await call('calendars.slots.list', { calendarId: calendar['id'], from: day(first), to: day(first + 6) })) as { slots: { start: string }[] };
          slot = open.slots[Math.floor(Math.random() * open.slots.length)];
        }
        if (slot === undefined) throw new Error('the Calendar made for the checks has no open slot in the next eight weeks');
        try {
          const made = await call('calendars.bookings.create', { calendarId: calendar['id'], contactId: booked['id'], start: slot.start });
          return { id: String(made['id']), calendarId: String(calendar['id']), userId, start: slot.start };
        } catch (error) {
          if (attempt >= 5 || !String(error).includes('That time is taken')) throw error;
        }
      }
    };
    const fullClass = async ({ call }: Pick<ObjectMakerContext, 'call'>) => {
      const { calendarId, start } = await booking({ call }, false, 2);
      const [second, waits] = [await contact({ call }), await contact({ call })];
      await call('calendars.bookings.create', { calendarId, contactId: second['id'], start });
      return { calendarId, start, contactId: waits['id'] };
    };
    const priced = async (call: ObjectMakerContext['call']) => {
      const { account } = (await call('payments.accounts.connect', { provider: 'fake' })) as { account: { id: string } };
      const payment = { price: { amountMicros: 10_000_000, currency: 'GBP' }, paymentAccountId: account.id, holdSeconds: 600 };
      const calendar = await call('calendars.create', { name: 'Priced', timeZone: 'UTC', durationMinutes: 30, payment });
      const start = new Date(Math.ceil(Date.now() / DAY) * DAY + 3 * DAY + 10 * 3_600_000).toISOString();
      return String((await call('calendars.bookings.create', { calendarId: calendar['id'], contactId: (await contact({ call }))['id'], start }))['id']);
    };
    const approved = async (call: ObjectMakerContext['call'], provider: unknown, kind: unknown) => {
      const asked = await call('calendars.connections.approval', { provider, kind });
      return { code: new URL(String(asked['url'])).searchParams.get('code') ?? '', state: String(asked['state']) };
    };
    const connection = async ({ call }: ObjectMakerContext) => {
      const userId = await owner();
      const { code, state } = await approved(call, 'fake-calendar', 'calendar');
      return { id: String((await call('calendars.connections.connect', { provider: 'fake-calendar', kind: 'calendar', code, state }))['id']), userId };
    };

    return {
      tools: moduleTools('calendars'),
      exampleFills: {
        'calendars.connections.connect': async ({ input, call }) => approved(call, input['provider'], input['kind']),
        'calendars.classes.hand-over': async ({ call }) => {
          const { calendarId, start, userId } = await booking({ call }, false, 5);
          return { calendarId, start, userIds: [userId] };
        },
        'calendars.classes.cancel': async ({ call }) => {
          const { calendarId, start } = await booking({ call }, false, 5);
          return { calendarId, start };
        },
        'calendars.classes.cancel-preview': async ({ call }) => {
          const { calendarId, start } = await booking({ call }, false, 5);
          return { calendarId, start };
        },
        'calendars.bookings.mark-paid': async ({ call }) => ({ id: await priced(call) }),
        'calendars.bookings.mark-unpaid': async ({ call }) => {
          const id = await priced(call);
          await call('calendars.bookings.mark-paid', { id, method: 'cash' });
          return { id };
        },
        'calendars.waitlist.join': ({ call }) => fullClass({ call }),
      },
      makers: {
        booking: async (context) => (await booking(context)).id,
        'calendars.waitlist:waitlist': async (context) => String((await context.call('calendars.waitlist.join', await fullClass(context)))['id']),
        'calendars.bookings.payment:booking': async (context) => (await booking(context)).id,
        'calendars.bookings.payment:checkout': () => Promise.resolve(randomUUID()),
        connection: async (context) => (await connection(context)).id,
        clashe: async (context) => {
          const made = await booking(context, true);
          await connection(context);
          const start = Date.parse(made.start);
          await context.fakes.calendar.addEvent(made.userId, { title: 'Busy', start: new Date(start).toISOString(), end: new Date(start + 30 * 60_000).toISOString(), busy: true });
          for (let i = 0; i < 100; i++) {
            const { clashes } = (await context.call('calendars.clashes.list', { status: 'open' })) as { clashes: { id: string; bookingId: string }[] };
            const found = clashes.find((c) => c.bookingId === made.id);
            if (found) return found.id;
            await new Promise((resolve) => setTimeout(resolve, 50));
          }
          throw new Error('the sync found no clash for a busy outside event over a booking');
        },
      },
    };
  },
});
