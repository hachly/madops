// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { listeningPort, rustServerBinary } from '../src/rust-server.ts';
import { spawn, type ChildProcess } from 'node:child_process';
import { createHash, createHmac, randomBytes } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { request } from 'node:http';
import { fileURLToPath } from 'node:url';
import { inspect } from 'node:util';
import { secrets } from '@mados/db';
import { RELAY_CALL_PATH, RELAY_EVENT_PATH, RELAY_EXCHANGE_PATH, signRelay } from '@mados/relay';
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Driver, type Harness, type Outcome } from '../src/index.ts';

const OWNER = 'Owner of Harbor';
const ADMIN = 'Admin of Harbor';
const MINUTE = 60_000;
const RETURN = 'https://app.harbor-digital.example/agency/settings/relay';
const INSTALL_RETURN = 'https://app.madops.example/agency/settings/relay';

interface Key {
  id: string;
  secret: string;
}
interface Connection {
  available: boolean;
  connected: boolean;
  source: string | null;
  relay: string | null;
  account: string | null;
  installId: string | null;
  level: string | null;
  connectedAt: string | null;
  balance: { micros: number; currency: string } | null;
  suspended: string | null;
  problem: string | null;
  defaultRelay: string | null;
  providers: { provider: string; through: string; own: boolean }[];
}
const BALANCE = { micros: 25_000_000, currency: 'USD' };
interface Started {
  address: string;
  state: string;
  relay: string;
  returnsTo: string;
}
interface StoredRow {
  account_id: string;
  version: string;
  data: { status: string; url: string; keyId: string | null; secretId: string | null; installId: string | null; level: string | null; by: string; at: string | null; pending: { nonce: string; until: string }[] };
}

const said = (outcome: Outcome): string => (outcome.ok ? `ok ${JSON.stringify(outcome.data).slice(0, 300)}` : JSON.stringify(outcome.error).slice(0, 500));
function ok<T = Record<string, unknown>>(outcome: Outcome, what: string): T {
  if (!outcome.ok) throw new Error(`${what}: ${JSON.stringify(outcome.error)}`);
  return outcome.data as T;
}
function refused(outcome: Outcome, code: string, field: string | null, what: string): string {
  expect(outcome.ok ? `ok ${said(outcome)}` : outcome.error.code, what).toBe(code);
  if (outcome.ok) return '';
  if (field !== null) expect((outcome.error.fields ?? []).map((f) => f.path), `${what}: the field it names`).toEqual([field]);
  return outcome.error.message;
}

const owner = (h: Harness, surface: 'rest' | 'cli' = 'rest'): Driver => h.as(OWNER).driver(surface);
const operator = (h: Harness): Driver => {
  const [driver] = h.staffOperator().drivers;
  if (!driver) throw new Error('an Operator has no driver');
  return driver;
};

async function start(driver: Driver, input: Record<string, unknown> = {}): Promise<Started> {
  return ok<Started>(await driver.call('relay-connection.start', input), 'starting a connect');
}

async function agree(h: Harness, address: string): Promise<{ status: number; location: string; cache: string | null; body: string; code: string; state: string; error: string | null }> {
  const response = await h.fakes.relay.fetch(new Request(address));
  const location = response.headers.get('location') ?? '';
  const back = new URL(location === '' ? 'https://none.invalid/' : location);
  return { status: response.status, location, cache: response.headers.get('cache-control'), body: await response.text(), code: back.searchParams.get('code') ?? '', state: back.searchParams.get('state') ?? '', error: back.searchParams.get('error') };
}

const finish = (driver: Driver, code: string, state: string): Promise<Outcome> => driver.call('relay-connection.finish', { code, state });

async function connect(h: Harness, driver: Driver = owner(h), input: Record<string, unknown> = {}): Promise<Connection> {
  const started = await start(driver, input);
  const back = await agree(h, started.address);
  return ok<Connection>(await finish(driver, back.code, back.state), 'finishing a connect');
}

const get = async (driver: Driver): Promise<Connection> => ok<Connection>(await driver.call('relay-connection.get', {}), 'reading the connection');

function newestKey(h: Harness): Key {
  const key = h.fakes.relay.issued.at(-1);
  if (!key) throw new Error('the test relay gave no key yet');
  return key;
}

async function stored(h: Harness): Promise<StoredRow[]> {
  return (await h.pools.admin.query<StoredRow>("SELECT account_id::text, version::text, data FROM platform_objects WHERE kind = 'relay-connection' AND deleted_at IS NULL ORDER BY account_id")).rows;
}
async function storedIn(h: Harness, accountId: string): Promise<StoredRow['data'] | null> {
  return (await stored(h)).find((row) => row.account_id === accountId)?.data ?? null;
}
async function sealed(h: Harness): Promise<{ id: string; account_id: string; sealed: string }[]> {
  return (await h.pools.admin.query<{ id: string; account_id: string; sealed: string }>("SELECT id::text, account_id::text, encode(sealed, 'hex') AS sealed FROM secrets.secrets WHERE purpose = 'platform.relay-key' ORDER BY account_id, id")).rows;
}

async function snapshot(h: Harness, options: { pending?: boolean } = {}): Promise<string> {
  const objects = (await stored(h)).map((row) => (options.pending === false ? { account_id: row.account_id, data: { ...row.data, pending: [] } } : row));
  return JSON.stringify({ stored: objects, sealed: await sealed(h), get: await get(owner(h)), issued: h.fakes.relay.issued.length });
}
const keptAs = (state: string): string => createHash('sha256').update(state, 'utf8').digest('base64url');
async function pendingIn(h: Harness, accountId: string): Promise<string[]> {
  return ((await storedIn(h, accountId))?.pending ?? []).map((p) => p.nonce);
}

async function draft(h: Harness, text: string) {
  h.fakes.ai.script([{ text }]);
  const at = h.fakes.relay.calls.length;
  const outcome = await h.as('Sam', { subAccount: 'Acme' }).driver('rest').call('ai.text.draft', { action: 'draft', brief: `Write this, word for word: ${text} (${randomBytes(4).toString('hex')})` });
  return { outcome, relayed: h.fakes.relay.calls.slice(at).filter((call) => call.seam === 'ai.model') };
}

const sentSince = (h: Harness, at: number): string[] => h.fakes.relay.calls.slice(at).map((call) => `${call.seam ?? 'no seam'}.${call.method ?? 'no method'} ${call.status ?? 'unanswered'}`);

async function byHand(h: Harness, key: Key): Promise<number> {
  const body = JSON.stringify({ seam: 'none.such', method: 'nothing', args: [] });
  const response = await h.fakes.relay.fetch(new Request(`${h.fakes.relay.url}${RELAY_CALL_PATH}`, { method: 'POST', headers: signRelay(key, `by-hand-${randomBytes(6).toString('hex')}`, h.clock.now(), body), body }));
  return response.status;
}

async function tablesHolding(h: Harness, text: string): Promise<string[]> {
  const { rows: tables } = await h.pools.admin.query<{ name: string }>(
    "SELECT quote_ident(table_schema) || '.' || quote_ident(table_name) AS name FROM information_schema.tables WHERE table_type = 'BASE TABLE' AND table_schema NOT IN ('pg_catalog', 'information_schema') AND table_schema NOT LIKE 'pg\\_%' ORDER BY 1",
  );
  expect(tables.length, 'tables searched').toBeGreaterThan(50);
  const found: string[] = [];
  for (const { name } of tables) {
    const { rows } = await h.pools.admin.query<{ n: number }>(`SELECT count(*)::int AS n FROM ${name} t WHERE strpos(t::text, $1) > 0 OR strpos(t::text, $2) > 0`, [text, Buffer.from(text, 'utf8').toString('hex')]);
    if ((rows[0]?.n ?? 0) > 0) found.push(name);
  }
  return found;
}

async function funded(h: Harness): Promise<void> {
  ok(await owner(h).call('wallet.topups.create', { amount: { amountMicros: 500_000_000, currency: 'USD' } }), "topping up Harbor's Wallet");
}

const harbor = (h: Harness): string => h.world.account('Harbor').id;
function installAccount(h: Harness): string {
  const install = h.world.install;
  if (!install) throw new Error("this database holds no install's own Account");
  return install.accountId;
}
const installOwner = (h: Harness, name: string): string => `install-owner:${h.world.user(name).id}`;
async function keptIn(h: Harness): Promise<{ objects: string[]; keys: string[] }> {
  return { objects: (await stored(h)).map((row) => row.account_id), keys: (await sealed(h)).map((s) => s.account_id) };
}

describe('connecting with a click, and what the connection then does', () => {
  let h: Harness;
  beforeAll(async () => {
    h = await boot({ template: await acceptanceTemplate(), engine: true });
    await funded(h);
  }, 10 * MINUTE);
  afterAll(async () => {
    await h?.close();
  });

  it("start, the relay, finish: the install is connected, the connection is kept in the install's own Account, and our model is reached through the relay with the key Connect gave", async () => {
    const before = await draft(h, 'Straight to our own model.');
    expect(ok<{ suggestion: string }>(before.outcome, 'drafting before any connect').suggestion).toBe('Straight to our own model.');
    expect(before.relayed, 'model calls through the relay before any connect').toEqual([]);
    expect(await get(owner(h))).toMatchObject({ available: true, connected: false, source: null, relay: null, defaultRelay: h.fakes.relay.url });

    const relayAt = h.fakes.relay.calls.length;
    const started = await start(owner(h));
    expect(sentSince(h, relayAt), 'requests the relay got from a start').toEqual([]);
    const address = new URL(started.address);
    expect(`${address.origin}${address.pathname}`).toBe(`${h.fakes.relay.url}/connect`);
    expect([...address.searchParams.keys()].sort()).toEqual(['code_challenge', 'code_challenge_method', 'redirect_uri', 'state']);
    expect(address.searchParams.get('redirect_uri')).toBe(RETURN);
    expect(address.searchParams.get('state')).toBe(started.state);
    expect(address.searchParams.get('code_challenge_method')).toBe('S256');
    expect(address.searchParams.get('code_challenge')).toMatch(/^[A-Za-z0-9_-]{43}$/);
    expect(started).toMatchObject({ relay: h.fakes.relay.url, returnsTo: RETURN });
    expect(await storedIn(h, installAccount(h))).toMatchObject({ status: 'new', keyId: null, secretId: null, at: null, by: installOwner(h, OWNER) });
    expect(await keptIn(h)).toEqual({ objects: [installAccount(h)], keys: [] });
    expect((await get(owner(h))).connected).toBe(false);

    const back = await agree(h, started.address);
    expect(back.status).toBe(302);
    const returned = new URL(back.location);
    expect(`${returned.origin}${returned.pathname}`).toBe(RETURN);
    expect([...returned.searchParams.keys()].sort()).toEqual(['code', 'state']);
    expect(back.state).toBe(started.state);

    const connected = ok<Connection>(await finish(owner(h), back.code, back.state), 'finishing the connect');
    expect(connected).toMatchObject({ available: true, connected: true, source: 'connect', relay: h.fakes.relay.url, account: `${h.fakes.relay.url}/account`, installId: 'install_harness', level: 'instant' });
    expect(connected.providers).toEqual([
      { provider: 'ai', through: 'relay', own: true },
      { provider: 'phone', through: 'relay', own: false },
      { provider: 'email', through: 'relay', own: false },
      { provider: 'networks', through: 'relay', own: false },
    ]);
    expect(connected).toMatchObject({ balance: null, suspended: null });
    expect(await get(owner(h))).toEqual({ ...connected, balance: BALANCE });
    expect(h.fakes.relay.issued.length).toBe(1);
    const key = newestKey(h);
    const kept = await storedIn(h, installAccount(h));
    expect(kept).toMatchObject({ status: 'connected', url: h.fakes.relay.url, keyId: key.id, installId: 'install_harness', level: 'instant', by: installOwner(h, OWNER), pending: [] });
    expect((await sealed(h)).map((s) => [s.account_id, s.id])).toEqual([[installAccount(h), kept?.secretId]]);
    expect(await keptIn(h)).toEqual({ objects: [installAccount(h)], keys: [installAccount(h)] });

    const through = await draft(h, 'Through the relay.');
    expect(ok<{ suggestion: string }>(through.outcome, 'drafting once connected').suggestion).toBe('Through the relay.');
    expect(through.relayed.map((call) => ({ key: call.key, method: call.method, status: call.status, ran: call.ran }))).toEqual([{ key: key.id, method: 'generate', status: 200, ran: true }]);

    const own = ok<Connection>(await owner(h).call('relay-connection.switch', { provider: 'ai', through: 'own' }), 'switching AI to the server own settings');
    expect(own.providers[0]).toEqual({ provider: 'ai', through: 'own', own: true });
    expect((await draft(h, 'Our own again.')).relayed).toEqual([]);
    ok(await owner(h).call('relay-connection.switch', { provider: 'ai', through: 'relay' }), 'switching AI back to the relay');
    expect((await draft(h, 'And back.')).relayed.map((call) => call.key)).toEqual([key.id]);
  }, 120_000);

  it('a second connect replaces the key: the new one signs at once, the one before works until the next connect and is then refused', async () => {
    ok(await owner(h).call('relay-connection.disconnect', {}), 'starting from no connection');
    await connect(h);
    const first = newestKey(h);
    const firstSealed = await sealed(h);
    expect((await draft(h, 'With the first key.')).relayed.map((call) => [call.key, call.status])).toEqual([[first.id, 200]]);

    h.fakes.relay.level('approved');
    const again = await connect(h);
    h.fakes.relay.level('instant');
    const second = newestKey(h);
    expect(second.id).not.toBe(first.id);
    expect(second.secret).not.toBe(first.secret);
    expect(again).toMatchObject({ connected: true, level: 'approved', installId: 'install_harness' });
    expect(await storedIn(h, installAccount(h))).toMatchObject({ status: 'connected', keyId: second.id, level: 'approved' });
    const secondSealed = await sealed(h);
    expect(await keptIn(h)).toEqual({ objects: [installAccount(h)], keys: [installAccount(h)] });
    expect(secondSealed[0]?.id).not.toBe(firstSealed[0]?.id);
    expect(secondSealed[0]?.sealed).not.toBe(firstSealed[0]?.sealed);
    expect((await draft(h, 'With the second key.')).relayed.map((call) => [call.key, call.status])).toEqual([[second.id, 200]]);
    expect(await byHand(h, first), 'the key before, after the second connect').toBe(404);
    expect(await byHand(h, second)).toBe(404);

    await connect(h);
    const third = newestKey(h);
    expect(await byHand(h, first), 'the oldest key, after the third connect').toBe(401);
    expect(await byHand(h, second), 'the key before, after the third connect').toBe(404);
    expect(await byHand(h, third)).toBe(404);
    expect((await sealed(h)).length).toBe(1);
    const last = await draft(h, 'With the third key.');
    expect(ok<{ suggestion: string }>(last.outcome, 'drafting after the third connect').suggestion).toBe('With the third key.');
    expect(last.relayed.map((call) => [call.key, call.status])).toEqual([[third.id, 200]]);
  }, 180_000);

  it('a disconnect forgets the key: it is gone from the database, the relay is sent nothing more, and our model falls back to the server own settings', async () => {
    await connect(h);
    const key = newestKey(h);
    expect((await draft(h, 'Connected.')).relayed.map((call) => call.key)).toEqual([key.id]);
    expect((await sealed(h)).length).toBe(1);
    const disconnects = async () => ok<{ entries: { action: string }[] }>(await owner(h).call('activity-log.list', { limit: 200 }), 'reading the Activity log').entries.filter((entry) => entry.action === 'relay-connection.disconnect').length;
    const loggedBefore = await disconnects();

    const relayAt = h.fakes.relay.calls.length;
    const off = ok<Connection>(await owner(h).call('relay-connection.disconnect', {}), 'disconnecting');
    expect(sentSince(h, relayAt), 'requests the relay got from a disconnect').toEqual([]);
    expect(off).toMatchObject({ available: true, connected: false, source: null, relay: null, account: null, installId: null, level: null, connectedAt: null, balance: null, suspended: null });
    expect(off.providers).toEqual([
      { provider: 'ai', through: 'own', own: true },
      { provider: 'phone', through: 'none', own: false },
      { provider: 'email', through: 'none', own: false },
      { provider: 'networks', through: 'none', own: false },
    ]);
    expect(await get(owner(h))).toEqual(off);
    expect(await storedIn(h, installAccount(h))).toMatchObject({ status: 'disconnected', keyId: null, secretId: null, by: installOwner(h, OWNER), pending: [] });
    expect((await keptIn(h)).objects).toEqual([installAccount(h)]);
    expect(await sealed(h), 'relay keys sealed in the database after the disconnect').toEqual([]);
    expect(await disconnects()).toBe(loggedBefore + 1);

    const after = await draft(h, 'On our own model.');
    expect(ok<{ suggestion: string }>(after.outcome, 'drafting after the disconnect').suggestion).toBe('On our own model.');
    expect(after.relayed, 'model calls through the relay after the disconnect').toEqual([]);
    expect(sentSince(h, relayAt), 'requests the relay got after the disconnect').toEqual([]);
    refused(await owner(h).call('relay-connection.switch', { provider: 'ai', through: 'relay' }), 'invalid_input', 'provider', 'switching a provider with no connection');
    expect(ok<Connection>(await owner(h).call('relay-connection.disconnect', {}), 'disconnecting again').connected).toBe(false);
    expect(await disconnects()).toBe(loggedBefore + 1);

    expect(await connect(h)).toMatchObject({ connected: true, installId: 'install_harness' });
    expect((await draft(h, 'Connected again.')).relayed.map((call) => call.key)).toEqual([newestKey(h).id]);
  }, 120_000);

  it('the key never appears: in no address, tool answer, Activity log entry, page, row of the database or log line', async () => {
    ok(await owner(h).call('relay-connection.disconnect', {}), 'starting from no connection');
    const issuedAt = h.fakes.relay.issued.length;
    const shown: string[] = [];
    const show = (what: string, value: unknown) => void shown.push(`${what}: ${typeof value === 'string' ? value : JSON.stringify(value)}`);
    const logged: string[] = [];
    const methods = ['log', 'info', 'warn', 'error', 'debug'] as const;
    const spies = [
      ...methods.map((method) => vi.spyOn(console, method).mockImplementation((...args: unknown[]) => void logged.push(args.map((arg) => inspect(arg, { depth: 8 })).join(' ')))),
      vi.spyOn(process.stdout, 'write').mockImplementation((chunk: unknown) => (logged.push(String(chunk)), true)),
      vi.spyOn(process.stderr, 'write').mockImplementation((chunk: unknown) => (logged.push(String(chunk)), true)),
    ];
    const errorsAt = h.unexpectedErrors.length;
    try {
      const started = await owner(h).call('relay-connection.start', {});
      show('start (REST)', started);
      const back = await agree(h, ok<Started>(started, 'starting').address);
      show('the relay sent the browser back', [back.status, back.location, back.body]);
      const page = await h.api.fetch(new Request(back.location, { headers: { accept: 'text/html' } }));
      show('the page it came back to', [page.status, [...page.headers.entries()], await page.text()]);
      show('finish (REST)', await finish(owner(h), back.code, back.state));
      show('get (REST)', await owner(h).call('relay-connection.get', {}));
      show('get (CLI)', await owner(h, 'cli').call('relay-connection.get', {}));
      show('get (MCP)', await h.assistant(OWNER).driver('mcp').call('relay-connection.get', {}));
      show('get (Admin)', await h.as(ADMIN).driver('rest').call('relay-connection.get', {}));
      show('switch', await owner(h).call('relay-connection.switch', { provider: 'email', through: 'own' }));
      show('switch back', await owner(h).call('relay-connection.switch', { provider: 'email', through: 'relay' }));
      show('a draft through it', (await draft(h, 'Signed with the key.')).outcome);
      const cli = await owner(h, 'cli').call('relay-connection.start', {});
      show('start (CLI)', cli);
      const second = await agree(h, ok<Started>(cli, 'starting over the CLI').address);
      show('the relay sent the browser back again', second.location);
      const operationId = `connect-${randomBytes(6).toString('hex')}`;
      show('finish (CLI)', await owner(h, 'cli').call('relay-connection.finish', { code: second.code, state: second.state }, { operationId }));
      show('finish (CLI), replayed', await owner(h, 'cli').call('relay-connection.finish', { code: second.code, state: second.state }, { operationId }));
      show('finish with the state used', await finish(owner(h), second.code, second.state));
      const entries = await owner(h).call('activity-log.list', { limit: 200 });
      expect(ok<{ entries: { action: string }[] }>(entries, 'reading the Activity log').entries.filter((entry) => entry.action === 'relay-connection.finish').length).toBeGreaterThanOrEqual(2);
      show("the Activity log's entries", entries);
      show("the Admin's Activity log", await h.as(ADMIN).driver('rest').call('activity-log.list', { limit: 200 }));
    } finally {
      for (const spy of spies) spy.mockRestore();
    }
    const keys = h.fakes.relay.issued.slice(issuedAt);
    expect(keys.length, 'keys the relay gave in this flow').toBe(2);
    expect(shown.length).toBeGreaterThan(15);
    for (const key of keys) {
      for (const line of shown) expect(line.includes(key.secret), `the key's secret in ${line.slice(0, 80)}`).toBe(false);
      for (const line of logged) expect(line.includes(key.secret), `the key's secret in a log line: ${line.slice(0, 120)}`).toBe(false);
      expect(await tablesHolding(h, key.secret), "tables holding the key's secret unsealed").toEqual([]);
    }
    for (const error of h.unexpectedErrors.slice(errorsAt)) expect(keys.some((key) => inspect(error, { depth: 8 }).includes(key.secret)), `the key's secret in an error the runtime hid (${error.tool})`).toBe(false);
    expect(await tablesHolding(h, newestKey(h).id)).toContain('public.platform_objects');
    ok(await owner(h).call('relay-connection.disconnect', {}), 'disconnecting at the end');
    for (const key of keys) expect(await tablesHolding(h, key.secret), "tables holding the key's secret after the disconnect").toEqual([]);
  }, 300_000);

  it('regression: the state a start handed the relay named the Account that connects: it is a random value that says nothing of the install', async () => {
    const started = await start(owner(h));
    const again = await start(owner(h));
    expect(started.state).toMatch(/^[A-Za-z0-9_-]{22,512}$/);
    expect(again.state).not.toBe(started.state);
    const read = (value: string) => [value, ...value.split('.').flatMap((part) => [Buffer.from(part, 'base64url').toString('utf8'), Buffer.from(part, 'base64url').toString('latin1')])];
    const state = read(started.state).join('\n');
    const kept = (await storedIn(h, installAccount(h)))?.pending.find((p) => p.nonce === keptAs(started.state));
    expect(kept, "the connect the install's own Account keeps for the state").toBeDefined();
    expect(JSON.stringify(await stored(h)).includes(started.state), 'the state itself in what is kept').toBe(false);
    expect((await keptIn(h)).objects).toEqual([installAccount(h)]);
    for (const [what, text] of [
      ["Harbor's id", harbor(h)],
      ["the install's own Account's id", installAccount(h)],
      ["the Owner's id", h.world.user(OWNER).id],
      ['an address', 'http'],
      ['the relay', new URL(h.fakes.relay.url).host],
      ["the return address's host", new URL(RETURN).host],
      ['the day it ends', (kept?.until ?? 'no end').slice(0, 10)],
      ['the time it ends, in milliseconds', String(Date.parse(kept?.until ?? '')).slice(0, 8)],
    ] as const) {
      expect(state.includes(text), `${what} in the state`).toBe(false);
    }
    const address = new URL(started.address);
    expect([...address.searchParams.keys()].sort()).toEqual(['code_challenge', 'code_challenge_method', 'redirect_uri', 'state']);
    const sent = [...address.searchParams.values()].flatMap(read).join('\n');
    expect(sent).toContain(RETURN);
    for (const id of [harbor(h), installAccount(h), h.world.user(OWNER).id]) expect(sent.includes(id), `${id} in what the address carries`).toBe(false);
  }, 60_000);
});

describe('the state and the code of a connect', () => {
  let h: Harness;
  let base: string;
  beforeAll(async () => {
    h = await boot({ template: await acceptanceTemplate(), engine: true });
    await connect(h);
    base = await snapshot(h);
  }, 10 * MINUTE);
  afterAll(async () => {
    await h?.close();
  });

  it('a state is used once: finishing again with it, and a fresh code, is refused and changes nothing', async () => {
    const started = await start(owner(h));
    const back = await agree(h, started.address);
    ok(await finish(owner(h), back.code, back.state), 'the first finish');
    const fresh = await agree(h, started.address);
    expect(fresh.code).not.toBe(back.code);
    const before = await snapshot(h);
    refused(await finish(owner(h), fresh.code, started.state), 'invalid_input', 'state', 'finishing a second time with the state');
    expect(await snapshot(h)).toBe(before);
    expect(before).not.toBe(base);
  }, 120_000);

  it('a state the install never gave out is refused: random text, a real one changed, cut short or added to, and a signed one naming the Account', async () => {
    const started = await start(owner(h));
    const back = await agree(h, started.address);
    const claims = Buffer.from(JSON.stringify({ k: 'relay-connect', a: harbor(h), r: h.fakes.relay.url, u: RETURN, e: h.clock.now() + 10 * MINUTE, n: started.state }), 'utf8').toString('base64url');
    const never: Record<string, string> = {
      "random text of a state's length": randomBytes(24).toString('base64url'),
      'a real one with its last character changed': `${started.state.slice(0, -1)}${started.state.endsWith('A') ? 'B' : 'A'}`,
      'a real one with its first character changed': `${started.state.startsWith('A') ? 'B' : 'A'}${started.state.slice(1)}`,
      'a real one cut short': started.state.slice(0, -4),
      'a real one with more after it': `${started.state}AAAA`,
      'a real one with a space after it': `${started.state} `,
      'signed claims that name the Account and hold the real state': `${claims}.${createHmac('sha256', randomBytes(32)).update(claims).digest('base64url')}`,
    };
    const before = await snapshot(h);
    for (const [what, state] of Object.entries(never)) {
      refused(await finish(owner(h), back.code, state), 'invalid_input', 'state', `finishing with ${what}`);
      expect(await snapshot(h), `after finishing with ${what}`).toBe(before);
    }
    expect(await pendingIn(h, installAccount(h))).toContain(keptAs(started.state));
    expect(ok<Connection>(await finish(owner(h), back.code, started.state), 'finishing with the real state').connected).toBe(true);
  }, 120_000);

  it('regression: a state outlived an exchange the relay refused: a refused code, and a relay that does not answer, each end the state', async () => {
    const before = await snapshot(h, { pending: false });
    const started = await start(owner(h));
    expect(await pendingIn(h, installAccount(h)), 'the connects begun, as the start kept them').toContain(keptAs(started.state));
    const why = refused(await finish(owner(h), 'not-a-code-the-relay-gave', started.state), 'invalid_input', 'code', 'finishing with a code the relay never gave');
    expect(why).toMatch(/The relay refused the code/);
    expect(await pendingIn(h, installAccount(h)), 'the connects still kept').not.toContain(keptAs(started.state));
    const fresh = await agree(h, started.address);
    expect(fresh.code).not.toBe('');
    refused(await finish(owner(h), fresh.code, started.state), 'invalid_input', 'state', 'finishing again with the state of a refused exchange');

    const second = await start(owner(h));
    const back = await agree(h, second.address);
    h.fakes.relay.down();
    const unanswered = await finish(owner(h), back.code, second.state).finally(() => h.fakes.relay.down(false));
    expect(refused(unanswered, 'invalid_input', 'code', 'finishing while the relay does not answer')).toMatch(/did not answer the exchange, so nothing was connected/);
    expect(await pendingIn(h, installAccount(h))).not.toContain(keptAs(second.state));
    refused(await finish(owner(h), back.code, second.state), 'invalid_input', 'state', 'finishing again with the state of an unanswered exchange');
    expect(await snapshot(h, { pending: false })).toBe(before);
  }, 120_000);

  it("a connect one party began is finished by the other, an Operator's by Harbor's Owner and the Owner's by an Operator, and each state is still used once, whoever uses it", async () => {
    const theirs = await start(operator(h), { returnsTo: INSTALL_RETURN });
    const theirCode = await agree(h, theirs.address);
    const ours = await start(owner(h));
    const ourCode = await agree(h, ours.address);
    expect(await pendingIn(h, installAccount(h))).toEqual(expect.arrayContaining([keptAs(theirs.state), keptAs(ours.state)]));
    expect((await keptIn(h)).objects).toEqual([installAccount(h)]);

    const issued = h.fakes.relay.issued.length;
    expect(ok<Connection>(await finish(owner(h), theirCode.code, theirs.state), "Harbor's Owner finishing an Operator's connect")).toMatchObject({ connected: true, relay: h.fakes.relay.url });
    const first = newestKey(h);
    expect(h.fakes.relay.issued.length).toBe(issued + 1);
    expect(await storedIn(h, installAccount(h))).toMatchObject({ status: 'connected', keyId: first.id, by: installOwner(h, OWNER) });
    expect(ok<Connection>(await finish(operator(h), ourCode.code, ours.state), "an Operator finishing the Owner's connect")).toMatchObject({ connected: true, relay: h.fakes.relay.url });
    const second = newestKey(h);
    expect(h.fakes.relay.issued.length).toBe(issued + 2);
    const kept = await storedIn(h, installAccount(h));
    expect(kept).toMatchObject({ status: 'connected', keyId: second.id });
    expect(kept?.by.startsWith('install-owner:'), `who the Operator's finish says connected: ${kept?.by ?? ''}`).toBe(false);
    expect(await keptIn(h)).toEqual({ objects: [installAccount(h)], keys: [installAccount(h)] });
    expect(await get(owner(h))).toEqual(await get(operator(h)));

    const before = await snapshot(h);
    for (const [who, driver] of [["Harbor's Owner", owner(h)], ['an Operator', operator(h)]] as const) {
      for (const [whose, started] of [["the Operator's", theirs], ["the Owner's", ours]] as const) {
        const fresh = await agree(h, started.address);
        refused(await finish(driver, fresh.code, started.state), 'invalid_input', 'state', `${who} finishing ${whose} connect a second time`);
      }
    }
    expect(await snapshot(h)).toBe(before);
  }, 120_000);

  it('a code works only with the verifier of its own connect: with the state of another it is refused, and that one try uses it up', async () => {
    const one = await start(owner(h));
    const other = await start(owner(h));
    expect(new URL(one.address).searchParams.get('code_challenge')).not.toBe(new URL(other.address).searchParams.get('code_challenge'));
    const back = await agree(h, one.address);
    const before = await snapshot(h, { pending: false });
    const why = refused(await finish(owner(h), back.code, other.state), 'invalid_input', 'code', "finishing with another connect's state");
    expect(why).toMatch(/The relay refused the code/);
    expect(await snapshot(h, { pending: false })).toBe(before);
    expect(await pendingIn(h, installAccount(h))).not.toContain(keptAs(other.state));
    expect(await pendingIn(h, installAccount(h))).toContain(keptAs(one.state));
    expect(refused(await finish(owner(h), back.code, one.state), 'invalid_input', 'code', 'finishing with the code a wrong try used up')).toMatch(/The relay refused the code/);
    expect(await snapshot(h, { pending: false })).toBe(before);
  }, 120_000);

  it('a code works once: the one that connected is refused with a new state', async () => {
    const started = await start(owner(h));
    const back = await agree(h, started.address);
    ok(await finish(owner(h), back.code, back.state), 'the connect the code was given for');
    const next = await start(owner(h));
    const before = await snapshot(h, { pending: false });
    refused(await finish(owner(h), back.code, next.state), 'invalid_input', 'code', 'finishing a new connect with a used code');
    refused(await finish(owner(h), back.code, started.state), 'invalid_input', 'state', 'finishing the old connect again');
    expect(await snapshot(h, { pending: false })).toBe(before);
  }, 120_000);

  it('the code goes only to the relay its connect named: a connect begun for another relay never asks this one', async () => {
    const here = await start(owner(h));
    const back = await agree(h, here.address);
    const elsewhere = await start(owner(h), { relay: 'https://other-relay.example' });
    expect(new URL(elsewhere.address).origin).toBe('https://other-relay.example');
    const before = await snapshot(h, { pending: false });
    const relayAt = h.fakes.relay.calls.length;
    const why = refused(await finish(owner(h), back.code, elsewhere.state), 'invalid_input', 'code', "finishing another relay's connect with this relay's code");
    expect(why).toContain('https://other-relay.example');
    expect(sentSince(h, relayAt), 'requests this relay got').toEqual([]);
    expect(await snapshot(h, { pending: false })).toBe(before);
    expect(ok<Connection>(await finish(owner(h), back.code, here.state), 'finishing the connect the code was given for')).toMatchObject({ connected: true, relay: h.fakes.relay.url });
  }, 120_000);

  it('a code the relay gave for another return address is refused, though the state and its challenge are the right ones', async () => {
    const started = await start(owner(h));
    const elsewhere = new URL(started.address);
    elsewhere.searchParams.set('redirect_uri', 'https://elsewhere.example/back');
    const back = await agree(h, elsewhere.toString());
    expect(back.location.startsWith('https://elsewhere.example/back?')).toBe(true);
    const before = await snapshot(h, { pending: false });
    refused(await finish(owner(h), back.code, started.state), 'invalid_input', 'code', 'finishing with a code given for another return address');
    expect(await snapshot(h, { pending: false })).toBe(before);
  }, 120_000);

  it("the relay's own answers: a refusal at its page comes back with no code, the key travels only in the exchange's body, and nothing of it is kept", async () => {
    const started = await start(owner(h));
    const before = await snapshot(h);
    h.fakes.relay.refuseConnect();
    const denied = await agree(h, started.address).finally(() => h.fakes.relay.refuseConnect(false));
    expect(denied).toMatchObject({ status: 302, code: '', error: 'access_denied', state: started.state, cache: 'no-store' });
    expect(denied.location.startsWith(`${RETURN}?`)).toBe(true);
    expect(await snapshot(h)).toBe(before);

    const verifier = randomBytes(32).toString('base64url');
    const page = new URL(`${h.fakes.relay.url}/connect`);
    page.search = new URLSearchParams({ redirect_uri: RETURN, state: randomBytes(16).toString('base64url'), code_challenge: createHash('sha256').update(verifier, 'ascii').digest('base64url'), code_challenge_method: 'S256' }).toString();
    const exchange = (code: string, codeVerifier: string) =>
      h.fakes.relay.fetch(new Request(`${h.fakes.relay.url}${RELAY_EXCHANGE_PATH}`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ code, code_verifier: codeVerifier, redirect_uri: RETURN }) }));
    const first = await agree(h, page.toString());
    expect(first.cache).toBe('no-store');
    const issuedAt = h.fakes.relay.issued.length;
    const wrong = await exchange(first.code, randomBytes(32).toString('base64url'));
    expect([wrong.status, wrong.headers.get('cache-control')]).toEqual([400, 'no-store']);
    expect(Object.keys((await wrong.json()) as object)).toEqual(['reason']);
    expect((await exchange(first.code, verifier)).status).toBe(400);
    expect(h.fakes.relay.issued.length).toBe(issuedAt);

    const second = await agree(h, page.toString());
    const answer = await exchange(second.code, verifier);
    expect([answer.status, answer.headers.get('cache-control')]).toEqual([200, 'no-store']);
    const given = (await answer.json()) as { install_id: string; key: Key; level: string };
    expect(given).toEqual({ install_id: 'install_harness', key: newestKey(h), level: 'instant' });
    expect(second.location.includes(given.key.secret) || second.location.includes(given.key.id)).toBe(false);
    expect((await exchange(second.code, verifier)).status).toBe(400);
    expect(h.fakes.relay.issued.length).toBe(issuedAt + 1);
    const held = (text: string) => {
      const { stored: objects, sealed: keys } = JSON.parse(text) as { stored: unknown; sealed: unknown };
      return { objects, keys };
    };
    expect(held(await snapshot(h))).toEqual(held(before));
  }, 120_000);

  it('a state is good for 10 minutes: one finished just inside them connects, one a second past them is refused and changes nothing', async () => {
    const keyBefore = newestKey(h);
    const inside = await start(owner(h));
    await h.clock.advance(10 * MINUTE - 5_000);
    const soon = await agree(h, inside.address);
    expect(ok<Connection>(await finish(owner(h), soon.code, inside.state), 'finishing 5 seconds inside the 10 minutes').connected).toBe(true);
    expect(newestKey(h).id).not.toBe(keyBefore.id);

    const late = await start(owner(h));
    const before = await snapshot(h);
    await h.clock.advance(10 * MINUTE + 1_000);
    const back = await agree(h, late.address);
    refused(await finish(owner(h), back.code, late.state), 'invalid_input', 'state', 'finishing a second past the 10 minutes');
    expect(await snapshot(h)).toBe(before);
    expect(await byHand(h, keyBefore), 'the key before, 20 minutes after it was replaced').toBe(404);
    expect(await byHand(h, newestKey(h))).toBe(404);
  }, 180_000);
});

describe("who may connect: whoever may change provider settings in the Account first run made, and the install's Operators", () => {
  let h: Harness;
  beforeAll(async () => {
    h = await boot({ template: await acceptanceTemplate(), engine: true });
    await funded(h);
  }, 10 * MINUTE);
  afterAll(async () => {
    await h?.close();
  });

  it('everyone else is refused on start, finish, switch and disconnect, changes nothing, and is told nothing by get', async () => {
    await connect(h);
    const key = ok<{ key: { id: string }; secret: string }>(await owner(h).call('keys.create', { name: `master ${randomBytes(3).toString('hex')}`, kind: 'master' }), "the Owner's master key");
    const started = await start(owner(h));
    const back = await agree(h, started.address);
    const before = await snapshot(h);
    const others: { who: string; drivers: readonly Driver[]; code: string; get: 'nothing' | 'refused' }[] = [
      { who: 'Sam, a User of Harbor, at Account scope', drivers: h.as('Sam').drivers, code: 'forbidden', get: 'nothing' },
      { who: "Harbor's Owner in a Sub-account", drivers: h.as(OWNER, { subAccount: 'Acme' }).drivers, code: 'forbidden', get: 'refused' },
      { who: 'the Owner of another Account', drivers: h.as('Owner of Juniper').drivers, code: 'forbidden', get: 'nothing' },
      { who: "the assistant of Sam, a User of Harbor", drivers: h.assistant('Sam').drivers, code: 'forbidden', get: 'nothing' },
      { who: "the assistant of another Account's Owner", drivers: h.assistant('Owner of Juniper').drivers, code: 'forbidden', get: 'nothing' },
      { who: "a Routine of Harbor's Owner", drivers: h.routine(OWNER).drivers, code: 'forbidden', get: 'refused' },
      { who: 'an Operator in another Account', drivers: h.operator('Juniper', { subAccount: 'Juniper', mode: 'change' }).drivers, code: 'forbidden', get: 'nothing' },
      { who: 'an Operator Harbor let into its Account to change a Sub-account', drivers: h.operator('Harbor', { subAccount: 'Acme', mode: 'change' }).drivers, code: 'forbidden', get: 'nothing' },
      { who: 'a Live AI agent', drivers: h.liveAgent('Acme').drivers, code: 'forbidden', get: 'refused' },
      { who: 'an Import', drivers: h.importer('Acme').drivers, code: 'forbidden', get: 'refused' },
      { who: "Harbor's master key", drivers: h.app({ id: key.key.id, secret: key.secret }, { subAccount: null, brand: 'Harbor Digital' }).drivers, code: 'forbidden', get: 'refused' },
      { who: 'no one signed in', drivers: h.anonymous('Harbor Digital').drivers, code: 'unauthenticated', get: 'refused' },
    ];
    const NOTHING: Connection = { available: false, connected: false, source: null, relay: null, account: null, installId: null, level: null, connectedAt: null, balance: null, suspended: null, problem: null, defaultRelay: null, providers: [] };
    let asked = 0;
    for (const other of others) {
      expect(other.drivers.length, `${other.who}: ways in`).toBeGreaterThan(0);
      for (const driver of other.drivers) {
        const as = `${other.who} over ${driver.surface}`;
        refused(await driver.call('relay-connection.start', {}), other.code, null, `${as}: start`);
        refused(await driver.call('relay-connection.start', { relay: 'https://their-relay.example', returnsTo: 'https://their-relay.example/back' }), other.code, null, `${as}: start naming a relay`);
        refused(await finish(driver, back.code, back.state), other.code, null, `${as}: finish`);
        refused(await driver.call('relay-connection.switch', { provider: 'ai', through: 'own' }), other.code, null, `${as}: switch`);
        refused(await driver.call('relay-connection.disconnect', {}), other.code, null, `${as}: disconnect`);
        const read = await driver.call('relay-connection.get', {});
        if (other.get === 'nothing') expect(ok<Connection>(read, `${as}: get`), `${as}: what get tells`).toEqual(NOTHING);
        else refused(read, other.code, null, `${as}: get`);
        asked++;
      }
    }
    expect(asked).toBeGreaterThanOrEqual(15);
    expect(await snapshot(h)).toBe(before);
    expect((await draft(h, 'Still connected.')).relayed.map((call) => [call.key, call.status])).toEqual([[newestKey(h).id, 200]]);
    expect(await get(h.as(ADMIN).driver('rest'))).toEqual(await get(owner(h)));
    expect(ok<Connection>(await finish(h.as(ADMIN).driver('cli'), back.code, back.state), "Harbor's Admin finishing the Owner's connect over the CLI")).toMatchObject({ available: true, connected: true });
    expect(await storedIn(h, installAccount(h))).toMatchObject({ status: 'connected', keyId: newestKey(h).id, by: installOwner(h, ADMIN) });
  }, 300_000);

  it("an Operator of this install connects it too, in the install's own Account: Harbor's Owner reads that connection, switches its providers and disconnects it, and an Operator switches one of the Owner's", async () => {
    ok(await owner(h).call('relay-connection.disconnect', {}), 'starting from no connection');
    refused(await operator(h).call('relay-connection.start', {}), 'invalid_input', 'returnsTo', 'an Operator starting without a return address');
    const made = await connect(h, operator(h), { returnsTo: INSTALL_RETURN });
    expect(made).toMatchObject({ available: true, connected: true, source: 'connect', relay: h.fakes.relay.url });
    const key = newestKey(h);
    expect(await storedIn(h, installAccount(h))).toMatchObject({ status: 'connected', keyId: key.id });
    expect(await keptIn(h)).toEqual({ objects: [installAccount(h)], keys: [installAccount(h)] });
    expect(await get(owner(h))).toEqual(await get(operator(h)));
    expect((await get(owner(h))).connected).toBe(true);
    expect((await draft(h, "Through the Operator's connection.")).relayed.map((call) => [call.key, call.status])).toEqual([[key.id, 200]]);
    const own = ok<Connection>(await owner(h).call('relay-connection.switch', { provider: 'ai', through: 'own' }), "Harbor's Owner switching a provider of the Operator's connection");
    expect(own.providers[0]).toEqual({ provider: 'ai', through: 'own', own: true });
    expect((await get(operator(h))).providers[0]).toEqual({ provider: 'ai', through: 'own', own: true });
    expect((await draft(h, 'Our own model, by the Owner.')).relayed).toEqual([]);
    expect(ok<Connection>(await operator(h).call('relay-connection.switch', { provider: 'ai', through: 'relay' }), "an Operator switching it back").providers[0]).toEqual({ provider: 'ai', through: 'relay', own: true });
    expect((await get(owner(h))).providers[0]).toEqual({ provider: 'ai', through: 'relay', own: true });
    expect((await draft(h, 'The relay again, by an Operator.')).relayed.map((call) => [call.key, call.status])).toEqual([[key.id, 200]]);
    expect(await keptIn(h)).toEqual({ objects: [installAccount(h)], keys: [installAccount(h)] });

    expect(ok<Connection>(await owner(h).call('relay-connection.disconnect', {}), "Harbor's Owner disconnecting").connected).toBe(false);
    expect((await get(operator(h))).connected).toBe(false);
    expect((await draft(h, 'On our own model.')).relayed).toEqual([]);
    expect(await storedIn(h, installAccount(h))).toMatchObject({ status: 'disconnected', keyId: null, secretId: null, by: installOwner(h, OWNER) });
    expect(await keptIn(h)).toEqual({ objects: [installAccount(h)], keys: [] });
  }, 180_000);

  it("regression: a disconnect by the install's other party left the relay key sealed in the database: whoever connected, the one key is the install's own Account's, and either party's disconnect deletes it", async () => {
    const made = installAccount(h);
    const directions = [
      { who: "Harbor's Owner connects and an Operator disconnects", connects: () => connect(h), disconnects: () => operator(h), again: () => owner(h) },
      { who: "an Operator connects and Harbor's Owner disconnects", connects: () => connect(h, operator(h), { returnsTo: INSTALL_RETURN }), disconnects: () => owner(h), again: () => operator(h) },
    ];
    for (const { who, connects, disconnects, again } of directions) {
      ok(await owner(h).call('relay-connection.disconnect', {}), 'starting from no connection');
      ok(await operator(h).call('relay-connection.disconnect', {}), 'starting from no connection');
      expect(await sealed(h), `${who}: relay keys sealed before`).toEqual([]);
      await connects();
      const key = newestKey(h);
      expect((await sealed(h)).map((s) => s.account_id), `${who}: where the key is sealed`).toEqual([made]);
      expect(await storedIn(h, made)).toMatchObject({ status: 'connected', keyId: key.id });
      expect((await draft(h, 'Connected.')).relayed.map((call) => call.key)).toEqual([key.id]);

      const relayAt = h.fakes.relay.calls.length;
      const off = ok<Connection>(await disconnects().call('relay-connection.disconnect', {}), `${who}: the disconnect`);
      expect(off, who).toMatchObject({ connected: false, source: null, relay: null });
      expect(sentSince(h, relayAt), `${who}: requests the relay got from the disconnect`).toEqual([]);
      expect(await sealed(h), `${who}: relay keys sealed after the disconnect`).toEqual([]);
      expect(await storedIn(h, made), `${who}: the connection object`).toMatchObject({ status: 'disconnected', keyId: null, secretId: null });
      expect((await keptIn(h)).objects, `${who}: where a connection object is kept`).toEqual([made]);
      expect(await tablesHolding(h, key.secret), `${who}: tables holding the key unsealed`).toEqual([]);
      expect((await get(owner(h))).connected).toBe(false);
      expect((await get(operator(h))).connected).toBe(false);
      expect((await draft(h, 'On our own model.')).relayed).toEqual([]);
      expect(ok<Connection>(await again().call('relay-connection.disconnect', {}), `${who}: the connecting Owner's own disconnect afterwards`).connected).toBe(false);
      expect(await sealed(h)).toEqual([]);
    }
  }, 240_000);

  it('regression: both parties had connected, and each Account kept a key, one of which outlived a disconnect: the second connect replaces the one key, whoever made the first, and a disconnect by either leaves none', async () => {
    const orders = [
      { who: "an Operator first, Harbor's Owner after, and the Operator disconnects", first: () => connect(h, operator(h), { returnsTo: INSTALL_RETURN }), second: () => connect(h), off: () => operator(h), by: installOwner(h, OWNER) },
      { who: "Harbor's Owner first, an Operator after, and the Owner disconnects", first: () => connect(h), second: () => connect(h, operator(h), { returnsTo: INSTALL_RETURN }), off: () => owner(h), by: null },
    ];
    for (const { who, first, second, off, by } of orders) {
      ok(await owner(h).call('relay-connection.disconnect', {}), 'starting from no connection');
      expect(await sealed(h), `${who}: relay keys sealed before`).toEqual([]);
      await first();
      const older = newestKey(h);
      const [olderSealed] = await sealed(h);
      await second();
      const newer = newestKey(h);
      expect(newer.id, who).not.toBe(older.id);
      expect((await stored(h)).map((row) => [row.account_id, row.data.status, row.data.keyId]), who).toEqual([[installAccount(h), 'connected', newer.id]]);
      if (by !== null) expect((await storedIn(h, installAccount(h)))?.by, who).toBe(by);
      const [nowSealed, ...more] = await sealed(h);
      expect([nowSealed?.account_id, more.length, nowSealed?.id === olderSealed?.id, nowSealed?.sealed === olderSealed?.sealed], `${who}: the sealed key`).toEqual([installAccount(h), 0, false, false]);
      expect((await draft(h, 'On the newer connection.')).relayed.map((call) => call.key), who).toEqual([newer.id]);
      expect(await byHand(h, older), who).toBe(404);
      expect(await tablesHolding(h, older.secret), `${who}: tables holding the key before, unsealed`).toEqual([]);

      expect(ok<Connection>(await off().call('relay-connection.disconnect', {}), `${who}: the disconnect`).connected).toBe(false);
      expect(await sealed(h), `${who}: relay keys sealed after the disconnect`).toEqual([]);
      expect((await stored(h)).map((row) => [row.account_id, row.data.status, row.data.keyId, row.data.secretId]), who).toEqual([[installAccount(h), 'disconnected', null, null]]);
      expect([(await get(owner(h))).connected, (await get(operator(h))).connected], who).toEqual([false, false]);
      expect((await draft(h, 'On our own model.')).relayed, who).toEqual([]);
    }
  }, 240_000);

  const STAFF = 'staff-of-the-relay-connect-attack';
  const staff = (): Driver => {
    const [driver] = h.staffOperator({ userId: STAFF }).drivers;
    if (!driver) throw new Error('an Operator has no driver');
    return driver;
  };
  const entryIds = async () => new Set((await h.pools.admin.query<{ id: string }>("SELECT id::text FROM activity_log WHERE action LIKE 'relay-connection.%'")).rows.map((row) => row.id));
  async function entriesOf<T = unknown>(call: () => Promise<Outcome>, what: string): Promise<{ left: string[]; data: T }> {
    const known = await entryIds();
    const data = ok<T>(await call(), what);
    const { rows } = await h.pools.admin.query<{ id: string; account_id: string; action: string; principal_kind: string; principal_id: string; lines: string[] }>(
      `SELECT e.id::text, e.account_id::text, e.action, e.principal_kind, e.principal_id,
              COALESCE((SELECT array_agg(l.record_kind || ' ' || l.record_id::text ORDER BY l.line) FROM activity_log_lines l WHERE l.account_id = e.account_id AND l.entry_id = e.id), '{}') AS lines
         FROM activity_log e WHERE e.action LIKE 'relay-connection.%'`,
    );
    const object = (await h.pools.admin.query<{ id: string }>("SELECT id::text FROM platform_objects WHERE kind = 'relay-connection' AND account_id = $1 AND deleted_at IS NULL", [installAccount(h)])).rows[0]?.id ?? 'no connection object';
    const names: [string, string][] = [
      [object, '<the connection object>'],
      [installAccount(h), "<the install's own Account>"],
      [harbor(h), '<Harbor>'],
      [h.world.user(OWNER).id, "<Harbor's Owner>"],
      [h.world.user(ADMIN).id, "<Harbor's Admin>"],
    ];
    const named = (text: string) => names.reduce((now, [id, name]) => now.replaceAll(id, name), text);
    const left = rows
      .filter((row) => !known.has(row.id))
      .map((row) => named(`in ${row.account_id}: ${row.action} by ${row.principal_kind} ${row.principal_id}, changing ${row.lines.join(' and ')}`))
      .sort();
    return { left, data };
  }

  it("each connect begun, switch and disconnect leaves an entry in the install's own Account naming who did it, install-owner:<User> for a User of Harbor, and one in Harbor saying its User changed the connection; a call that changes nothing leaves none in Harbor", async () => {
    ok(await owner(h).call('relay-connection.disconnect', {}), 'starting from no connection');
    const admin = h.as(ADMIN).driver('rest');
    const HERE = "in <the install's own Account>";
    const OBJECT = 'changing platform.relay-connection <the connection object>';
    const THEIRS = "changing platform.relay-connection <the install's own Account>";
    const seen: Record<string, string[]> = {};
    const left = async (what: string, call: () => Promise<Outcome>) => {
      seen[what] = (await entriesOf(call, what)).left;
    };
    const started = await entriesOf<Started>(() => owner(h).call('relay-connection.start', {}), 'the Owner starting');
    seen["Harbor's Owner starts a connect"] = started.left;
    const back = await agree(h, started.data.address);
    await left("Harbor's Admin finishes it", () => finish(admin, back.code, back.state));
    await left("Harbor's Owner switches email to the server's own settings", () => owner(h).call('relay-connection.switch', { provider: 'email', through: 'own' }));
    await left('and again, which changes nothing', () => owner(h).call('relay-connection.switch', { provider: 'email', through: 'own' }));
    await left('an Operator switches it back', () => staff().call('relay-connection.switch', { provider: 'email', through: 'relay' }));
    await left("Harbor's Admin disconnects", () => admin.call('relay-connection.disconnect', {}));
    await left('and once more, which changes nothing', () => owner(h).call('relay-connection.disconnect', {}));
    const theirs = await entriesOf<Started>(() => staff().call('relay-connection.start', { returnsTo: INSTALL_RETURN }), 'an Operator starting');
    seen['an Operator starts a connect'] = theirs.left;
    const theirBack = await agree(h, theirs.data.address);
    await left('the Operator finishes it', () => finish(staff(), theirBack.code, theirBack.state));
    await left("Harbor's Owner disconnects the Operator's connection", () => owner(h).call('relay-connection.disconnect', {}));
    expect(seen).toEqual({
      "Harbor's Owner starts a connect": [`${HERE}: relay-connection.start by operator install-owner:<Harbor's Owner>, ${OBJECT}`, `in <Harbor>: relay-connection.start by user <Harbor's Owner>, ${THEIRS}`].sort(),
      "Harbor's Admin finishes it": [`${HERE}: relay-connection.finish by operator install-owner:<Harbor's Admin>, ${OBJECT}`, `in <Harbor>: relay-connection.finish by user <Harbor's Admin>, ${THEIRS}`].sort(),
      "Harbor's Owner switches email to the server's own settings": [`${HERE}: relay-connection.switch by operator install-owner:<Harbor's Owner>, ${OBJECT}`, `in <Harbor>: relay-connection.switch by user <Harbor's Owner>, ${THEIRS}`].sort(),
      'and again, which changes nothing': [],
      'an Operator switches it back': [`${HERE}: relay-connection.switch by operator ${STAFF}, ${OBJECT}`],
      "Harbor's Admin disconnects": [`${HERE}: relay-connection.disconnect by operator install-owner:<Harbor's Admin>, ${OBJECT}`, `in <Harbor>: relay-connection.disconnect by user <Harbor's Admin>, ${THEIRS}`].sort(),
      'and once more, which changes nothing': [],
      'an Operator starts a connect': [`${HERE}: relay-connection.start by operator ${STAFF}, ${OBJECT}`],
      'the Operator finishes it': [`${HERE}: relay-connection.finish by operator ${STAFF}, ${OBJECT}`],
      "Harbor's Owner disconnects the Operator's connection": [`${HERE}: relay-connection.disconnect by operator install-owner:<Harbor's Owner>, ${OBJECT}`, `in <Harbor>: relay-connection.disconnect by user <Harbor's Owner>, ${THEIRS}`].sort(),
    });
  }, 240_000);

  it("migration 0043 deletes the connection objects kept outside the install's own Account, each with its sealed relay key, and leaves the install's own connection working and every other secret where it was", async () => {
    ok(await owner(h).call('relay-connection.disconnect', {}), 'starting from no connection');
    await connect(h, operator(h), { returnsTo: INSTALL_RETURN });
    const key = newestKey(h);
    const juniper = h.world.account('Juniper').id;
    const others = async (accountId: string) => Number((await h.pools.admin.query<{ n: string }>("SELECT count(*) AS n FROM secrets.secrets WHERE account_id = $1 AND purpose <> 'platform.relay-key'", [accountId])).rows[0]?.n);
    const secretsBefore = [await others(harbor(h)), await others(juniper), await others(installAccount(h))];
    const OLD_SECRET = `secret-kept-in-harbor-${randomBytes(6).toString('hex')}`;
    const secretId = await h.db.withTenantClient(await h.tenant(OWNER, null), (client) => secrets.put(client, { purpose: 'platform.relay-key', value: OLD_SECRET }));
    const old = { url: h.fakes.relay.url, installId: 'install_harness', level: 'instant', providers: {}, by: h.world.user(OWNER).id, at: new Date(h.clock.now()).toISOString(), pending: [] };
    for (const [accountId, data] of [
      [harbor(h), { ...old, status: 'connected', keyId: 'rk_kept_in_harbor', secretId }],
      [juniper, { ...old, status: 'disconnected', keyId: null, secretId: null }],
    ] as const) {
      await h.pools.migrator.query("INSERT INTO platform_objects (account_id, id, sub_account_id, kind, data) VALUES ($1, gen_random_uuid(), NULL, 'relay-connection', $2)", [accountId, JSON.stringify(data)]);
    }
    expect(await keptIn(h)).toEqual({ objects: [harbor(h), juniper, installAccount(h)].sort(), keys: [harbor(h), installAccount(h)].sort() });
    expect(await get(owner(h))).toMatchObject({ connected: true, installId: 'install_harness' });
    expect((await draft(h, 'Before the migration.')).relayed.map((call) => [call.key, call.status])).toEqual([[key.id, 200]]);

    const migration = await readFile(fileURLToPath(new URL('../../packages/modules/platform/migrations/0043_relay_connection_kept_once.sql', import.meta.url)), 'utf8');
    const client = await h.pools.migrator.connect();
    try {
      await client.query('BEGIN');
      await client.query("DELETE FROM engine.due_tools WHERE tool = 'relay-sign-ins.release'");
      await client.query(migration);
      await client.query('COMMIT');
    } catch (error) {
      await client.query('ROLLBACK');
      throw error;
    } finally {
      client.release();
    }

    const kept = await stored(h);
    expect(kept.map((row) => [row.account_id, row.data.status, row.data.keyId])).toEqual([[installAccount(h), 'connected', key.id]]);
    expect(await keptIn(h)).toEqual({ objects: [installAccount(h)], keys: [installAccount(h)] });
    expect((await h.pools.admin.query('SELECT 1 FROM secrets.secrets WHERE id::text = $1', [secretId])).rowCount, "Harbor's sealed relay key").toBe(0);
    expect([await others(harbor(h)), await others(juniper), await others(installAccount(h))], 'every other secret of each Account').toEqual(secretsBefore);
    expect((await h.pools.admin.query("SELECT 1 FROM engine.due_tools WHERE tool = 'relay-sign-ins.release'")).rowCount, 'the due tool the file names').toBe(1);
    expect(await get(owner(h))).toMatchObject({ connected: true, installId: 'install_harness' });
    expect((await draft(h, 'After the migration.')).relayed.map((call) => [call.key, call.status])).toEqual([[key.id, 200]]);
    ok(await owner(h).call('relay-connection.disconnect', {}), 'disconnecting at the end');
    expect(await keptIn(h)).toEqual({ objects: [installAccount(h)], keys: [] });
  }, 240_000);
});

describe("the server's settings win over a connection Connect made", () => {
  let made: Harness;
  let fixed: Harness;
  beforeAll(async () => {
    made = await boot({ template: await acceptanceTemplate(), engine: true });
    await funded(made);
    await connect(made);
    fixed = await boot({ database: made.database, engine: true, relay: { settings: true } });
  }, 10 * MINUTE);
  afterAll(async () => {
    await fixed?.close();
    await made?.close();
  });

  it('the connection is the one of the settings: calls are signed with its key, the stored one is not used, and no tool changes either', async () => {
    const storedKey = newestKey(made);
    const settingsKey = fixed.fakes.relay.key;
    expect(storedKey.id).not.toBe(settingsKey.id);
    const rowsBefore = JSON.stringify({ stored: await stored(made), sealed: await sealed(made) });
    expect(JSON.parse(rowsBefore)).toMatchObject({ stored: [{ account_id: installAccount(made), data: { status: 'connected', keyId: storedKey.id } }], sealed: [{ account_id: installAccount(made) }] });
    expect(await keptIn(made)).toEqual({ objects: [installAccount(made)], keys: [installAccount(made)] });

    const read = await owner(fixed).call('relay-connection.get', {});
    const connection = ok<Connection>(read, 'reading the connection');
    expect(connection).toMatchObject({ available: true, connected: true, source: 'settings', relay: fixed.fakes.relay.url, account: `${fixed.fakes.relay.url}/account`, installId: 'install_harness', level: 'instant', connectedAt: null, balance: BALANCE, suspended: null });
    expect(connection.providers.map((p) => p.through)).toEqual(['relay', 'relay', 'relay', 'relay']);
    expect(JSON.stringify(read).includes(settingsKey.secret), "the settings' key in what get answers").toBe(false);
    expect(ok<Connection>(await fixed.as(ADMIN).driver('rest').call('relay-connection.get', {}), "the Admin's get")).toEqual(connection);
    expect(ok<Connection>(await fixed.as('Sam').driver('rest').call('relay-connection.get', {}), "Sam's get")).toMatchObject({ available: false, connected: false, source: null, relay: null });

    const through = await draft(fixed, "Signed with the settings' key.");
    expect(ok<{ suggestion: string }>(through.outcome, 'drafting on the settings').suggestion).toBe("Signed with the settings' key.");
    expect(through.relayed.map((call) => [call.key, call.status])).toEqual([[settingsKey.id, 200]]);
    expect(fixed.fakes.relay.calls.some((call) => call.key === storedKey.id), 'a call signed with the stored key').toBe(false);

    const started = await start(owner(made));
    const back = await agree(made, started.address);
    for (const [tool, input] of [
      ['relay-connection.start', {}],
      ['relay-connection.start', { relay: 'https://other-relay.example' }],
      ['relay-connection.finish', { code: back.code, state: back.state }],
      ['relay-connection.switch', { provider: 'ai', through: 'own' }],
      ['relay-connection.disconnect', {}],
    ] as const) {
      for (const driver of [owner(fixed), owner(fixed, 'cli'), fixed.assistant(OWNER).driver('mcp'), operator(fixed)]) {
        const why = refused(await driver.call(tool, input), 'invalid_input', 'relay', `${tool} over ${driver.surface} with the relay in the server's settings`);
        expect(why).toMatch(/MADOS_RELAY_URL and MADOS_RELAY_KEY/);
      }
    }
    expect(fixed.fakes.relay.issued.length, 'keys the relay gave').toBe(0);
    const rowsAfter = JSON.parse(JSON.stringify({ stored: await stored(made), sealed: await sealed(made) })) as { stored: StoredRow[]; sealed: unknown[] };
    expect(rowsAfter.sealed).toEqual((JSON.parse(rowsBefore) as { sealed: unknown[] }).sealed);
    expect(rowsAfter.stored.map((row) => ({ ...row.data, pending: [] }))).toEqual((JSON.parse(rowsBefore) as { stored: StoredRow[] }).stored.map((row) => ({ ...row.data, pending: [] })));
    expect((await get(owner(fixed))).source).toBe('settings');
    expect((await draft(fixed, 'Still the settings.')).relayed.map((call) => call.key)).toEqual([settingsKey.id]);
  }, 300_000);
});

const ROOT = fileURLToPath(new URL('../../', import.meta.url));
const HOOK_HOST = 'hooks.mados.test';

function send(port: number, method: string, path: string, headers: Record<string, string>, body?: string): Promise<number> {
  return new Promise((resolve, reject) => {
    const req = request({ host: '127.0.0.1', port, method, path, headers: { ...headers, ...(body === undefined ? {} : { 'content-length': String(Buffer.byteLength(body)) }) } }, (res) => {
      res.resume();
      res.on('end', () => resolve(res.statusCode ?? 0));
    });
    req.on('error', reject);
    req.setTimeout(20_000, () => req.destroy(new Error(`${method} ${path} timed out`)));
    req.end(body);
  });
}

interface Server {
  port: number;
  output: () => string;
  stop: () => Promise<void>;
}

async function startServer(h: Harness, settings: Record<string, string>): Promise<Server> {
  let output = '';
  const child: ChildProcess = spawn(rustServerBinary(), ['api'], {
    cwd: ROOT,
    env: {
      ...process.env,
      PORT: '0',
      MADOS_ENVIRONMENT: 'local',
      DATABASE_APP_URL: h.database.app,
      DATABASE_MIGRATOR_URL: h.database.migrator,
      MADOS_NEUTRAL_DOMAIN: 'brand-host.net',
      MADOS_HOOK_BASE: `https://${HOOK_HOST}`,
      MADOS_FILE_ORIGIN: 'https://files.mados.localhost',
      MADOS_FIRST_RUN_AGENCY: '',
      MADOS_FIRST_OPERATOR_EMAIL: '',
      MADOS_RELAY_URL: '',
      MADOS_RELAY_KEY: '',
      ...settings,
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  child.stdout?.on('data', (chunk: Buffer) => (output += chunk.toString('utf8')));
  child.stderr?.on('data', (chunk: Buffer) => (output += chunk.toString('utf8')));
  const stop = () =>
    new Promise<void>((resolve) => {
      if (child.exitCode !== null || child.signalCode !== null) return resolve();
      child.once('exit', () => resolve());
      child.kill('SIGTERM');
      setTimeout(() => child.kill('SIGKILL'), 10_000).unref();
    });
  const end = Date.now() + 2 * MINUTE;
  for (;;) {
    if (child.exitCode !== null) throw new Error(`the API exited with ${child.exitCode} before it listened: ${output.slice(-2000)}`);
    const port = listeningPort(output);
    if (port !== null && (await send(port, 'GET', '/health', { host: `127.0.0.1:${port}`, accept: 'application/json' }).catch(() => 0)) === 200) return { port, output: () => output, stop };
    if (Date.now() > end) {
      await stop();
      throw new Error(`the API did not answer /health in 2 minutes: ${output.slice(-2000)}`);
    }
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
}

function eventSignedWith(server: Server, key: Key): Promise<number> {
  const body = JSON.stringify({ to: 'none.such', body: '{}' });
  return send(server.port, 'POST', RELAY_EVENT_PATH, { ...signRelay(key, `event-${randomBytes(6).toString('hex')}`, Date.now(), body), host: HOOK_HOST }, body);
}

async function eventually(server: Server, key: Key, wanted: number, ms: number): Promise<number> {
  const end = Date.now() + ms;
  for (;;) {
    const status = await eventSignedWith(server, key);
    if (status === wanted || Date.now() > end) return status;
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
}

describe('the server itself, on the database of an install its Operator connected', () => {
  let h: Harness;
  const servers: Server[] = [];
  beforeAll(async () => {
    h = await boot({ template: await acceptanceTemplate(), engine: true });
    await connect(h, operator(h), { returnsTo: INSTALL_RETURN });
  }, 10 * MINUTE);
  afterAll(async () => {
    for (const server of servers) await server.stop();
    await h?.close();
  });
  const started = async (settings: Record<string, string>): Promise<Server> => {
    const server = await startServer(h, settings);
    servers.push(server);
    return server;
  };

  it("with MADOS_RELAY_URL and MADOS_RELAY_KEY set, the server's relay key is the settings' one and the stored connection's is refused", async () => {
    const kept = newestKey(h);
    const settings: Key = { id: 'rk_settings', secret: randomBytes(24).toString('base64url') };
    const server = await started({ MADOS_RELAY_URL: h.fakes.relay.url, MADOS_RELAY_KEY: `${settings.id}.${settings.secret}` });
    expect(await eventSignedWith(server, settings), "an event signed with the settings' key").toBe(404);
    expect(await eventSignedWith(server, { id: settings.id, secret: `${settings.secret}x` }), "an event signed with another secret under the settings' key id").toBe(401);
    expect(await eventSignedWith(server, kept), "an event signed with the stored connection's key").toBe(401);
    await server.stop();
    expect(server.output().length, 'what the server logged').toBeGreaterThan(0);
    expect(server.output().includes(settings.secret), "the settings' key in the server's log").toBe(false);
    expect(server.output().includes(kept.secret), "the stored key in the server's log").toBe(false);
  }, 5 * MINUTE);

  it('with neither set, the server holds the key Connect made, and a disconnect and a new connect reach it within seconds, with no restart', async () => {
    const first = newestKey(h);
    const settings: Key = { id: 'rk_settings', secret: randomBytes(24).toString('base64url') };
    const server = await started({});
    expect(await eventually(server, first, 404, 20_000), "an event signed with the stored connection's key").toBe(404);
    expect(await eventSignedWith(server, settings), 'an event signed with a key of no connection').toBe(401);
    expect(await eventSignedWith(server, { id: first.id, secret: `${first.secret}x` }), 'an event signed with another secret under the stored key id').toBe(401);

    ok(await operator(h).call('relay-connection.disconnect', {}), 'disconnecting');
    expect(await eventually(server, first, 401, 30_000), 'an event signed with the forgotten key, after the disconnect').toBe(401);

    await connect(h, operator(h), { returnsTo: INSTALL_RETURN });
    const second = newestKey(h);
    expect(second.id).not.toBe(first.id);
    expect(await eventually(server, second, 404, 30_000), 'an event signed with the new key').toBe(404);
    expect(await eventSignedWith(server, first), 'an event signed with the key before').toBe(401);
    await server.stop();
    expect(server.output().length, 'what the server logged').toBeGreaterThan(0);
    for (const key of [first, second]) expect(server.output().includes(key.secret), "a relay key in the server's log").toBe(false);
  }, 5 * MINUTE);
});
