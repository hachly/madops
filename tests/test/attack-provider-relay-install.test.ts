// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { listeningPort, rustServerBinary } from '../src/rust-server.ts';
import { spawn, type ChildProcess } from 'node:child_process';
import { createHmac, hkdfSync, randomBytes } from 'node:crypto';
import { request } from 'node:http';
import { workspaceRoot } from '@mados/db';
import { RELAY_EVENT_PATH, signRelay } from '@mados/relay';
import { newId } from '@mados/shared';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Harness } from '../src/index.ts';
import { ADMIN, OWNER, ok, poll, readyToText, rest } from './attack-bulk-send.ts';
import { established, fresh } from './attack-phone.ts';

const ROOT = workspaceRoot();
const HOOK_BASE = 'https://hooks.mados.test';
const HOOK_HOST = 'hooks.mados.test';
const KEY = { id: 'rk_install', secret: 'install-relay-secret' };
const SEED = randomBytes(32).toString('base64');

function secretOnServer(number: string): string {
  const key = Buffer.from(hkdfSync('sha256', Buffer.from(SEED, 'base64'), Buffer.alloc(0), 'mados:twilio-numbers', 32));
  return createHmac('sha256', key).update(`twilio-number\u0000${number}`).digest('hex');
}

interface Answer {
  status: number;
  body: string;
}

let h: Harness;
let server: { port: number; child: ChildProcess; output: () => string } | null = null;
let number: string;
let numberId: string;

function send(host: string, method: string, target: string, headers: Record<string, string>, body?: string, port = server?.port ?? 0): Promise<Answer> {
  return new Promise((resolve, reject) => {
    const req = request({ host: '127.0.0.1', port, method, path: target, headers: { host, ...headers, ...(body === undefined ? {} : { 'content-length': String(Buffer.byteLength(body)) }) } }, (res) => {
      const chunks: Buffer[] = [];
      res.on('data', (c: Buffer) => chunks.push(c));
      res.on('end', () => resolve({ status: res.statusCode ?? 0, body: Buffer.concat(chunks).toString('utf8') }));
    });
    req.on('error', reject);
    req.setTimeout(30_000, () => req.destroy(new Error(`${method} ${target} timed out`)));
    req.end(body);
  });
}

function event(id: string, to: string, body: string, options: { key?: { id: string; secret: string }; host?: string } = {}): Promise<Answer> {
  const sent = JSON.stringify({ to, body });
  return send(options.host ?? HOOK_HOST, 'POST', RELAY_EVENT_PATH, signRelay(options.key ?? KEY, id, Date.now(), sent), sent);
}

beforeAll(async () => {
  h = await established(await boot({ template: await acceptanceTemplate(), engine: true }));
  number = fresh();
  h.fakes.sms.adopt(number, { sid: `AC${randomBytes(16).toString('hex')}`, authToken: secretOnServer(number) });
  await readyToText(h, 500_000_000, { subAccount: 'Acme', admin: ADMIN, number, legalName: 'Acme LLC' });
  const accounts = ok<{ channelAccounts: { id: string; address: string | null }[] }>(await rest(h, OWNER).call('channel-accounts.list', {}), 'listing Channel accounts');
  numberId = accounts.channelAccounts.find((a) => a.address === number)?.id ?? '';
  expect(numberId, "the number is one of Acme's Channel accounts").not.toBe('');

  server = await start();
}, 15 * 60_000);

async function start(): Promise<{ port: number; child: ChildProcess; output: () => string }> {
  let output = '';
  const child = spawn(rustServerBinary(), ['api'], {
    cwd: ROOT,
    env: {
      ...process.env,
      PORT: '0',
      MADOS_ENVIRONMENT: 'local',
      DATABASE_APP_URL: h.database.app,
      DATABASE_MIGRATOR_URL: h.database.migrator,
      MADOS_NEUTRAL_DOMAIN: 'brand-host.net',
      MADOS_HOOK_BASE: HOOK_BASE,
      MADOS_FILE_ORIGIN: 'https://files.mados.localhost',
      MADOS_FIRST_RUN_AGENCY: '',
      MADOS_FIRST_OPERATOR_EMAIL: '',
      MADOS_KEY_SEED: SEED,
      MADOS_RELAY_URL: 'https://relay.mados.test',
      MADOS_RELAY_KEY: `${KEY.id}.${KEY.secret}`,
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  child.stdout?.on('data', (c: Buffer) => (output += c.toString('utf8')));
  child.stderr?.on('data', (c: Buffer) => (output += c.toString('utf8')));
  const until = Date.now() + 240_000;
  for (;;) {
    if (child.exitCode !== null) throw new Error(`the API exited with ${child.exitCode} before it listened: ${output.slice(-3000)}`);
    const port = listeningPort(output);
    try {
      if (port !== null && (await send('127.0.0.1', 'GET', '/health', { accept: 'application/json' }, undefined, port)).status === 200) return { port, child, output: () => output };
    } catch {
    }
    if (Date.now() > until) throw new Error(`the API did not answer /health in 4 minutes: ${output.slice(-3000)}`);
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
}

afterAll(async () => {
  server?.child.kill('SIGTERM');
  await h?.close();
});

const stored = async (body: string) => (await h.pools.admin.query<{ id: string; sub_account_id: string; channel_account_id: string | null }>('SELECT id, sub_account_id::text, channel_account_id::text FROM messages WHERE body = $1 AND deleted_at IS NULL', [body])).rows;
const text = (from: string, body: string, to = number, sid = `SM${newId().replace(/-/g, '')}`): string => JSON.stringify({ provider: 'twilio', payload: JSON.stringify({ MessageSid: sid, From: from, To: to, Body: body, NumMedia: '0', AccountSid: 'AC00000000000000000000000000000000' }) });

describe("what the relay key reaches on the server, through POST /relay/v1/event", () => {
  it('every tool the install registers, named in `to`: all but phone.events.receive, conversations.events.receive, email.events.receive, payments.events.receive and live-ai-agents.rooms.receive are 404, and the first three answer as their own route answers a stranger', async () => {
    const tools = h.registry.tools.map((tool) => tool.name);
    expect(tools.length).toBeGreaterThan(300);
    expect(tools).toEqual(expect.arrayContaining(['phone.events.receive', 'conversations.events.receive', 'payments.events.receive', 'email.events.receive', 'contacts.create']));
    const answered = new Map<number, string[]>();
    for (const [n, to] of tools.entries()) {
      const { status } = await event(`sweep_${n}`, to, '{}');
      answered.set(status, [...(answered.get(status) ?? []), to]);
    }
    const reached = [...answered.entries()].filter(([status]) => status !== 404).flatMap(([, names]) => names);
    expect(reached.sort(), JSON.stringify([...answered.entries()].map(([status, names]) => [status, names.length]))).toEqual(['conversations.events.receive', 'email.events.receive', 'live-ai-agents.rooms.receive', 'payments.events.receive', 'phone.events.receive']);
    for (const to of ['', 'phone.events', 'tools.call', '__proto__', 'constructor', 'toString', 'hasOwnProperty']) expect((await event(`odd_${to}`, to, '{}')).status, to).toBe(404);

    for (const [to, route] of [['phone.events.receive', '/phone/events/receive'], ['conversations.events.receive', '/conversations/events/receive'], ['email.events.receive', '/email/events/receive']] as const) {
      const body = JSON.stringify({ provider: 'meta', connection: 'nobody', payload: '{}', signature: 'sha256=00' });
      const through = await event(`same_${to}`, to, body);
      const direct = await send(HOOK_HOST, 'POST', route, { 'content-type': 'application/json' }, body);
      expect(through.status, `${to}: ${through.body.slice(0, 300)}`).toBe(401);
      const error = (answer: Answer) => (JSON.parse(answer.body) as { error?: { code?: string; message?: string } }).error;
      expect({ status: through.status, error: error(through) }, to).toEqual({ status: direct.status, error: error(direct) });
      expect(error(through)?.code, to).toBe('unauthenticated');
    }
  }, 600_000);

  it("the route is the hook host's alone and takes only this install's key: any other host, key or secret reaches no receiver", async () => {
    const harbor = h.world.brand('Harbor Digital');
    const body = `A text for another host ${newId().slice(-8)}`;
    const elsewhere = await event('evt_host', 'conversations.events.receive', text('+13125550170', body), { host: harbor.host });
    const nothing = await send(harbor.host, 'POST', '/relay/v1/nothing-here', { 'content-type': 'application/json' }, '{}');
    expect(elsewhere.status, elsewhere.body.slice(0, 300)).toBe(nothing.status);
    expect(elsewhere.status).not.toBe(200);
    for (const key of [{ id: 'rk_other', secret: KEY.secret }, { id: KEY.id, secret: 'not-the-secret' }]) {
      const refused = await event('evt_key', 'conversations.events.receive', text('+13125550170', body), { key });
      expect(refused.status).toBe(401);
      expect(JSON.parse(refused.body)).toEqual({ reason: "The relay key or the signature is not this install's." });
    }
    expect(await stored(body)).toEqual([]);
  }, 300_000);

  it("the key alone delivers a text to one of the install's numbers, as that number's provider connection in its Sub-account, once; it delivers nothing to a number the install does not have, and no call's event", async () => {
    const from = '+13125550171';
    const callEvents = async () => (await h.pools.admin.query<{ n: string }>("SELECT count(*)::text AS n FROM activity_log WHERE action = 'phone.events.receive' AND account_id = $1", [h.world.account('Harbor').id])).rows[0]?.n;
    const callsBefore = await callEvents();
    const body = `A text the relay passed on ${newId().slice(-8)}`;
    const sid = `SM${newId().replace(/-/g, '')}`;
    const first = await event('evt_text_1', 'conversations.events.receive', text(from, body, number, sid));
    expect(first.status, `${first.body.slice(0, 400)} | ${server?.output().slice(-1500) ?? ''}`).toBe(200);
    expect((JSON.parse(first.body) as { data: { applied: boolean } }).data.applied).toBe(true);
    const rows = await stored(body);
    expect(rows).toHaveLength(1);
    expect(rows[0]?.sub_account_id).toBe(h.world.subAccount('Acme').id);
    expect(rows[0]?.channel_account_id).toBe(numberId);
    const { rows: entries } = await h.pools.admin.query<{ principal_kind: string; principal_id: string; sub_account_id: string | null }>(
      "SELECT principal_kind, principal_id::text, sub_account_id::text FROM activity_log WHERE action = 'conversations.events.receive' AND account_id = $1 ORDER BY at DESC, id DESC LIMIT 1",
      [h.world.account('Harbor').id],
    );
    expect(entries[0]).toEqual({ principal_kind: 'provider', principal_id: numberId, sub_account_id: h.world.subAccount('Acme').id });
    const again = await event('evt_text_1', 'conversations.events.receive', text(from, body, number, sid));
    const renamed = await event('evt_text_2', 'conversations.events.receive', text(from, body, number, sid));
    expect([again.status, JSON.parse(again.body)]).toEqual([200, JSON.parse(first.body)]);
    expect([renamed.status, (JSON.parse(renamed.body) as { data: { applied: boolean } }).data.applied]).toEqual([200, false]);
    const under = await event('evt_text_1', 'conversations.events.receive', text(from, `${body} under a used id`));
    expect(under.status, under.body.slice(0, 300)).toBe(422);
    expect(await stored(`${body} under a used id`)).toEqual([]);
    expect(await stored(body)).toHaveLength(1);
    const stray = await event('evt_text_3', 'conversations.events.receive', text(from, `${body} elsewhere`, '+12135550199'));
    expect(stray.status).toBe(401);
    expect(await stored(`${body} elsewhere`)).toEqual([]);
    const ringing = JSON.stringify({ provider: 'twilio', connection: 'AC00000000000000000000000000000000', payload: JSON.stringify({ type: 'call.ringing', id: `evt_${newId()}`, from, to: number }), signature: 'AAAAAAAAAAAAAAAAAAAAAAAAAAA=' });
    expect((await event('evt_call_1', 'phone.events.receive', ringing)).status).toBe(401);
    expect(await callEvents()).toBe(callsBefore);
  }, 300_000);

  it("a delivery report for a text the install sent from its number is signed for that number too, and the message shows as delivered", async () => {
    const phone = '+13125550173';
    const contact = ok<{ id: string }>(await rest(h, OWNER).call('contacts.create', { firstName: 'Relay Report', phone }), 'adding a Contact');
    const sent = ok<{ id: string }>(await rest(h, 'Sam').call('conversations.send', { contactId: contact.id, channel: 'sms', channelAccountId: numberId, body: 'Your table is booked.' }), 'sending a text');
    const taken = await poll(async () => {
      await h.engine?.settle();
      return h.fakes.sms.sent.find((m) => m.to === phone) ?? null;
    }, 'the carrier taking the text');
    const status = async () => ok<{ status: string }>(await rest(h, 'Sam').call('conversations.messages.get', { id: sent.id }), 'reading the message').status;
    expect(await status()).toBe('sent');
    const report = (state: string, from = number) => JSON.stringify({ provider: 'twilio', payload: JSON.stringify({ MessageSid: taken.id, MessageStatus: state, From: from, AccountSid: 'AC00000000000000000000000000000000' }) });
    const delivered = await event('evt_report_1', 'conversations.events.receive', report('delivered'));
    expect(delivered.status, `${delivered.body.slice(0, 400)} | ${server?.output().slice(-1500) ?? ''}`).toBe(200);
    expect(await status()).toBe('delivered');
    expect((await event('evt_report_2', 'conversations.events.receive', report('failed', '+12135550199'))).status).toBe(401);
    expect(await status()).toBe('delivered');
  }, 300_000);
});
