// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { connect } from '../frontend/api.ts';
import type { Connection } from '../frontend/api.ts';
import { rowOf, sharedCount } from '../frontend/contacts.ts';
import type { Row } from '../frontend/contacts.ts';
import { sendAll } from '../frontend/send.ts';
import type { Outcome } from '../frontend/send.ts';

const connection: Connection = { apiKey: 'psk_example', subAccountId: 'sub-1' };
const rows = (n: number): Row[] => Array.from({ length: n }, (_, i) => ({ recordId: `rec${i}`, label: `Row ${i}`, input: { email: `row${i}@example.com` } }));

interface Call {
  at: number;
  path: string;
  operationId: string | null;
  email: string;
}
let calls: Call[] = [];

function server(answer: (call: Call, nth: number) => Response): void {
  calls = [];
  vi.stubGlobal('fetch', (url: string, init: RequestInit) => {
    const headers = new Headers(init.headers);
    const sent = typeof init.body === 'string' ? (JSON.parse(init.body) as { email: string }) : { email: '' };
    const call = { at: Date.now(), path: new URL(url).pathname, operationId: headers.get('Operation-Id'), email: sent.email };
    calls.push(call);
    return Promise.resolve(answer(call, calls.filter((c) => c.operationId === call.operationId).length));
  });
}
const created = (email: string): Response => Response.json({ data: { result: 'created', contact: { id: `id of ${email}` }, skipped: [] } });
const refused = (status: number, error: object): Response => Response.json({ error }, { status });

async function inFakeTime<T>(work: Promise<T>): Promise<T> {
  let over = false;
  const end = (): void => {
    over = true;
  };
  work.then(end, end);
  while (!over) await vi.advanceTimersByTimeAsync(20);
  return work;
}

async function sent(batch: Row[], runId: string, stopped = (): boolean => false): Promise<{ outcomes: Map<string, Outcome>; halted: string | null }> {
  const outcomes = new Map<string, Outcome>();
  const done = sendAll({ connection, runId, rows: batch, stopped, onOutcome: ({ row, outcome }) => outcomes.set(row.recordId, outcome) });
  return { halted: await inFakeTime(done), outcomes };
}

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

test('never more than 100 calls start in any 10 seconds, repeats included', async () => {
  server((call, nth) => (nth === 1 ? refused(503, {}) : created(call.email)));
  await sent(rows(300), 'run');
  expect(calls).toHaveLength(600);
  for (const from of calls) expect(calls.filter((c) => c.at >= from.at && c.at < from.at + 10_000).length).toBeLessThanOrEqual(100);
});

test('a retry of the failed records keeps their Operation-Ids, and a corrected or new run gets its own', async () => {
  server((call) => (call.email === 'row1@example.com' ? refused(400, { code: 'invalid_input', message: 'No.' }) : created(call.email)));
  const [, bad] = rows(3);
  if (!bad) throw new Error('No row');
  const { outcomes } = await sent(rows(3), 'run');
  expect([...outcomes.values()].map((o) => o.state).sort()).toEqual(['created', 'created', 'failed']);
  const before = calls.find((c) => c.email === 'row1@example.com')?.operationId;
  await sent([bad], 'run');
  expect(calls.at(-1)?.operationId).toBe(before);
  await sent([{ ...bad, input: { email: 'right@example.com' } }], 'run');
  expect(calls.at(-1)?.operationId).not.toBe(before);
  await sent([bad], 'next run');
  expect(calls.at(-1)?.operationId).not.toBe(before);
});

test('a refused key ends the run instead of failing every record alike', async () => {
  server(() => refused(401, { code: 'unauthenticated', message: 'This key was revoked.' }));
  const { outcomes, halted } = await sent(rows(200), 'run');
  expect(halted).toBe('This key was revoked.');
  expect(calls.length).toBeLessThan(10);
  expect([...outcomes.values()].filter((o) => o.state === 'unsent').length).toBeGreaterThan(190);
});

test('a used-up quota is waited out for as long as madOps says', async () => {
  server((call, nth) => (nth === 1 ? refused(429, { code: 'quota_exceeded', message: 'Wait.', retryAfterSeconds: 7 }) : created(call.email)));
  const { outcomes } = await sent(rows(1), 'run');
  expect(outcomes.get('rec0')?.state).toBe('created');
  expect((calls[1]?.at ?? 0) - (calls[0]?.at ?? 0)).toBeGreaterThanOrEqual(7000);
});

test('a key is trimmed, and says which Sub-account it acts in', async () => {
  server((call) => {
    if (call.path === '/api/session/get') return Response.json({ data: { principal: { kind: 'app' }, subAccountId: 'sub-1', brand: { name: 'Harbor' }, may: ['contacts.upsert'] } });
    if (call.path === '/api/clients/get') return refused(403, { code: 'forbidden', message: 'No.' });
    return new Response('<html>', { status: 200 });
  });
  const connected = connect({ apiKey: ' psk_example ' });
  expect(await inFakeTime(connected)).toEqual({ state: 'ready', connection, subAccount: { id: 'sub-1', name: null, brand: 'Harbor' } });
});

test('cells become a Contact: names split, tags from choices or text, blanks left out', () => {
  const table = { getFieldByIdIfExists: (id: string) => ({ id }) } as unknown as Parameters<typeof rowOf>[0];
  const record = (cells: { [id: string]: unknown }): Parameters<typeof rowOf>[1] =>
    ({ id: 'rec', getCellValue: (f: { id: string }) => cells[f.id] ?? null, getCellValueAsString: (f: { id: string }) => (typeof cells[f.id] === 'string' ? cells[f.id] : '') }) as unknown as Parameters<typeof rowOf>[1];
  const match = { email: 'a', fullName: 'b', tags: 'c', companyName: 'd' };
  expect(rowOf(table, record({ a: ' x@example.com ', b: 'Mary Ann  Lee', c: 'vip; new, vip', d: ' ' }), match).input).toEqual({ email: 'x@example.com', firstName: 'Mary', lastName: 'Ann Lee', tags: ['vip', 'new'] });
  expect(rowOf(table, record({ c: [{ id: '1', name: 'Web, print' }] }), match).input).toEqual({ tags: ['Web, print'] });
});

test('records that share an email or a phone are counted', () => {
  const row = (input: Row['input']): Row => ({ recordId: '', label: '', input });
  expect(sharedCount([row({ email: 'a@example.com' }), row({ email: 'A@example.com' }), row({ phone: '(202) 555-0100' }), row({ phone: '202 555 0100', email: 'b@example.com' }), row({ email: 'c@example.com' })])).toBe(2);
});
