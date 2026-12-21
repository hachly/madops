// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { OUTSIDE_NOTICE, calendarNetwork, outsideSeam, relayOutsideProvider, type OutsideMethod, type OutsideProvider } from '@mados/calendars';
import { relaySignIn, viaRelay } from '@mados/relay';
import type { FakeProviders } from '../fakes.ts';
import { randomUUID } from 'node:crypto';
import type { ObjectMakerContext } from './define.ts';
import { moduleTools } from '../rust-tools.ts';
import { defineHarnessModule } from './define.ts';
import { bridged, bridgeMethods } from '../rust-server.ts';

const DAY = 86_400_000;

const OUTSIDE_METHODS: readonly OutsideMethod[] = ['busy', 'push', 'remove', 'meeting', 'moveMeeting', 'endMeeting'];

const BRIDGED_METHODS: readonly string[] = ['approvalUrl', 'connect', ...OUTSIDE_METHODS, 'release', 'spend'];

const playedCodes = new WeakMap<object, Set<string>>();

async function atTheRelay(fakes: FakeProviders, name: string, code: string, ask: { subAccountId: string; returnTo: string; state: string; user?: string }): Promise<string> {
  const { url } = await relaySignIn(fakes.relay.connector).start({ network: calendarNetwork(name), subAccountId: ask.subAccountId, returnTo: ask.returnTo, state: ask.state, ...(ask.user === undefined ? {} : { user: ask.user }) });
  const back = await fakes.relay.fetch(new Request(`${url}?code=${encodeURIComponent(code)}`));
  const relayCode = new URL(back.headers.get('location') ?? 'https://none.invalid/').searchParams.get('code');
  if (relayCode === null) throw new Error('The sign-in was not finished at the relay.');
  return relayCode;
}

export async function relayCode(fakes: FakeProviders, provider: string, approval: { url: string; state: string }, ask: { subAccountId: string; user: string }): Promise<string> {
  const screen = new URL(approval.url);
  const code = await atTheRelay(fakes, provider, screen.searchParams.get('code') ?? '', { subAccountId: ask.subAccountId, returnTo: `${screen.origin}${screen.pathname}`, state: approval.state, user: ask.user });
  const played = playedCodes.get(fakes.relay) ?? new Set<string>();
  playedCodes.set(fakes.relay, played.add(code));
  return code;
}

function relayedOutside(fakes: FakeProviders): Record<string, OutsideProvider> {
  const asked = relaySignIn(fakes.relay.connector);
  const providers: Record<string, OutsideProvider> = {};
  for (const [name, fake] of Object.entries(fakes.calendarProviders() as Record<string, OutsideProvider>)) {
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
    const through = relayOutsideProvider(fakes.relay.connector, name, {
      kind: fake.kind,
      methods: OUTSIDE_METHODS.filter((method) => typeof fake[method] === 'function'),
      start: (input) => asked.start(input),
      finish: (code, state) => asked.finish({ code, state }),
      disconnect: (handle) => asked.disconnect({ handle }),
    });
    providers[name] = {
      ...through,
      ...(fake.approvalUrl ? { approvalUrl: fake.approvalUrl.bind(fake) } : {}),
      async connect(code, userId, sign) {
        if (!sign) throw new Error('a sign-in through the relay names its Sub-account');
        if (playedCodes.get(fakes.relay)?.has(code) === true) return through.connect(code, userId, sign);
        return through.connect(await atTheRelay(fakes, name, code, { subAccountId: sign.place.subAccountId, returnTo: sign.redirectUri, state: sign.state, user: userId }), userId, sign);
      },
    };
  }
  return providers;
}

export default defineHarnessModule({
  name: 'calendars',
  after: ['records', 'contacts'],
  compose({ pools, fakes, options, rust }) {
    const providers = options.relay?.calendars ? relayedOutside(fakes) : fakes.calendarProviders();
    const shapes: { name: string; kind: OutsideProvider['kind']; offers: string[] }[] = [];
    for (const [name, fake] of Object.entries(providers as Record<string, OutsideProvider>)) {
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
    const outsideNotice = async (body: string): Promise<Response> => {
      const notice = JSON.parse(body) as { provider: string; account: string; eventId: string | null; revoked: boolean };
      const given = { account: viaRelay(notice.account), eventId: notice.eventId, revoked: notice.revoked };
      await rust.server().hook('calendars', 'relay-notice', { provider: notice.provider, ...given });
      return Response.json({ data: { taken: true } });
    };

    const owner = async () => {
      const { rows } = await pools.migrator.query<{ id: string }>(`SELECT id FROM users WHERE name = 'Owner of Harbor'`);
      const id = rows[0]?.id;
      if (id === undefined) throw new Error('the seed has no Owner of Harbor');
      return id;
    };
    const booking = async ({ call }: ObjectMakerContext, withOwner = false) => {
      const userId = await owner();
      const calendar = await call('calendars.create', { name: 'Checks', timeZone: 'UTC', durationMinutes: 30, assignment: { mode: 'one', userIds: withOwner ? [userId] : [] } });
      const contact = await call('contacts.create', { firstName: 'Cy', email: `cy-${randomUUID()}@example.com` });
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
          const made = await call('calendars.bookings.create', { calendarId: calendar['id'], contactId: contact['id'], start: slot.start });
          return { id: String(made['id']), userId, start: slot.start };
        } catch (error) {
          if (attempt >= 5 || !String(error).includes('That time is taken')) throw error;
        }
      }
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
      relayReceivers: { [OUTSIDE_NOTICE]: outsideNotice },
      exampleFills: {
        'calendars.connections.connect': async ({ input, call }) => approved(call, input['provider'], input['kind']),
      },
      makers: {
        booking: async (context) => (await booking(context)).id,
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
