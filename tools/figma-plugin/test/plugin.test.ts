// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { readFileSync } from 'node:fs';
import { beforeEach, expect, test, vi } from 'vitest';
import { ADDRESS, apiKeyOf, type Transport } from '../core/api.ts';
import { checkUpload, reachOf, subAccountIdIn } from '../core/connect.ts';
import { MAX_BYTES, base64, distinct, fileName, tooLarge } from '../core/files.ts';
import type { FromFigma, ToFigma } from '../core/messages.ts';
import { Batch } from '../core/send.ts';

const PLACE = { address: 'https://app.example.com', apiKey: 'psk_test', subAccountId: '00000000-0000-4000-8000-000000000001' };
const answer = (status: number, body: unknown) => Promise.resolve({ status, text: JSON.stringify(body) });
const refusal = (status: number, code: string, message: string) => answer(status, { error: { code, message } });

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true, advanceTimeDelta: 200 });
  return () => vi.useRealTimers();
});

function library() {
  const made = new Map<string, { name: string; subAccountId: string | undefined; contentBase64: string }>();
  const state = { losing: new Set<string>(), refusing: null as (() => ReturnType<Transport>) | null, posts: 0 };
  const transport: Transport = (request) => {
    state.posts++;
    if (state.refusing) return state.refusing();
    const input = JSON.parse(request.body!) as { name: string; contentBase64: string };
    const id = request.headers['Operation-Id']!;
    if (!made.has(id)) made.set(id, { ...input, subAccountId: request.headers['Sub-Account-Id'] });
    if (state.losing.has(input.name)) return Promise.reject(new Error('lost'));
    return answer(200, { data: { publicUrl: `https://files.example.com/${id}` } });
  };
  return { made, state, transport };
}

const batchOf = (transport: Transport, place: { address: string; apiKey: string; subAccountId: string }, stems: string[]) =>
  new Batch(transport, place, 'PNG', stems.map((stem) => ({ stem, bytes: new Uint8Array([1, 2, 3]) })), () => undefined);

test('a file whose answer was lost is made once, however often it is retried', async () => {
  const { made, state, transport } = library();
  const place = { ...PLACE };
  const batch = batchOf(transport, place, ['One', 'Two', 'Three']);
  state.losing.add('Two.png');
  await batch.send();
  expect(batch.files.map((f) => f.state.kind)).toEqual(['sent', 'failed', 'not-sent']);
  await batch.send([1]);
  place.subAccountId = 'another';
  state.losing.clear();
  await batch.send();
  expect(batch.files.map((f) => f.state.kind)).toEqual(['sent', 'sent', 'sent']);
  expect([...made.values()].map((m) => [m.name, m.subAccountId])).toEqual(['One.png', 'Two.png', 'Three.png'].map((name) => [name, PLACE.subAccountId]));
  const { posts } = state;
  await batch.send();
  expect(state.posts).toBe(posts);
});

test('a refused key stops the rest, a refused file does not', async () => {
  const { state, transport } = library();
  state.refusing = () => refusal(401, 'unauthenticated', 'This API key was revoked.');
  const stopped = batchOf(transport, PLACE, ['One', 'Two']);
  await stopped.send();
  expect(stopped.files.map((f) => f.state)).toEqual([{ kind: 'failed', reason: 'This API key was revoked.' }, { kind: 'not-sent' }]);
  state.refusing = () => refusal(400, 'invalid_input', 'This file is above the 25 MB limit for images.');
  const refused = batchOf(transport, PLACE, ['One', 'Two']);
  await refused.send();
  expect(refused.files.map((f) => f.state.kind)).toEqual(['failed', 'failed']);
});

test('the Sub-account is always named before anything is sent', async () => {
  const keyFor = (answers: { [path: string]: ReturnType<Transport> }): Transport => (request) => answers[new URL(request.url).pathname] ?? refusal(404, 'unknown_tool', 'No route.');
  const own = answer(200, { data: { principal: {}, subAccountId: PLACE.subAccountId, may: [] } });
  const place = { address: PLACE.address, apiKey: PLACE.apiKey };
  expect(await reachOf(keyFor({ '/api/session/get': own, '/api/clients/get': answer(200, { data: { name: 'Acme', pausedAt: null } }) }), place)).toEqual({ kind: 'one', subAccount: { id: PLACE.subAccountId, name: 'Acme', paused: false } });
  await expect(reachOf(keyFor({ '/api/session/get': own, '/api/clients/get': refusal(403, 'forbidden', 'No.') }), place)).rejects.toThrow('which Sub-account');
  expect(await reachOf(keyFor({ '/api/session/get': refusal(404, 'not_found', 'Name one.') }), place)).toEqual({ kind: 'unnamed' });
  await expect(checkUpload(keyFor({ '/api/session/get': own }), place, 'Acme')).rejects.toThrow('can’t add files to Acme');
  expect(subAccountIdIn(`https://app.example.com/s/${PLACE.subAccountId}/media?x=1`)).toBe(PLACE.subAccountId);
  expect(subAccountIdIn('https://app.example.com/s/acme')).toBeUndefined();
});

test('the address, keys and names', () => {
  expect((JSON.parse(readFileSync(new URL('../manifest.json', import.meta.url), 'utf8')) as { networkAccess: { allowedDomains: string[] } }).networkAccess.allowedDomains).toEqual([ADDRESS]);
  expect(() => apiKeyOf('psk_“x”')).toThrow('Copy it again');
  expect(fileName('Cover.PNG', 'PNG')).toBe('Cover.png');
  expect(fileName(' \n ', 'JPG')).toBe('Untitled.jpg');
  expect(fileName('é'.repeat(400), 'PDF')).toHaveLength(255);
  expect(distinct('Card', new Set(['card', 'card (2)']), 'PNG')).toBe('Card (3)');
  expect(tooLarge(MAX_BYTES, { format: 'PNG', scale: 2 })).toBeNull();
  expect(tooLarge(MAX_BYTES + 1, { format: 'PNG', scale: 2 })).toBe('25.1 MB is over the 25 MB limit. Use a smaller scale.');
  const bytes = Uint8Array.from({ length: 100_001 }, (_, i) => i % 251);
  expect(base64(bytes)).toBe(Buffer.from(bytes).toString('base64'));
});

test('in Figma: the selection is read only on Send, and the key goes only to plugin storage', async () => {
  const stored = new Map<string, unknown>();
  const told: FromFigma[] = [];
  let reads = 0;
  const readOnly = <T extends object>(target: T): T => new Proxy(target, { set: () => { throw new Error('the design was changed'); } });
  const node = (name: string, x: number, y: number) =>
    readOnly({ name, removed: false, width: 10, height: 20, absoluteBoundingBox: { x, y }, exportAsync: () => (name === 'Broken' ? Promise.reject(new Error('empty')) : Promise.resolve(new Uint8Array([1]))) });
  const ui: { onmessage?: (message: ToFigma) => void; postMessage: (message: FromFigma) => void } = { postMessage: (message) => told.push(message) };
  vi.stubGlobal('__html__', '');
  vi.stubGlobal('figma', readOnly({
    ui,
    showUI: () => undefined,
    currentPage: readOnly({
      get selection() {
        reads++;
        return [node('Right', 100, 0), node('Below', 0, 50), node('Left', 0, 0), node('Broken', 0, 90)];
      },
    }),
    clientStorage: {
      getAsync: (key: string) => Promise.resolve(stored.get(key)),
      setAsync: (key: string, value: unknown) => Promise.resolve(void stored.set(key, value)),
      deleteAsync: (key: string) => Promise.resolve(void stored.delete(key)),
    },
  }));
  const main = '../figma/code.ts';
  await import(main);
  const connection = { address: PLACE.address, apiKey: 'psk_secret', subAccountId: PLACE.subAccountId, subAccountName: 'Acme', others: 'none' as const };
  ui.onmessage!({ type: 'connect', connection });
  ui.onmessage!({ type: 'ready' });
  await vi.waitFor(() => expect(told).toHaveLength(1));
  expect(told[0]).toMatchObject({ type: 'saved', saved: { connection } });
  expect(reads).toBe(0);
  ui.onmessage!({ type: 'send', run: 1, output: { format: 'PNG', scale: 2 } });
  await vi.waitFor(() => expect(told.at(-1)?.type).toBe('export-done'));
  expect(reads).toBe(1);
  expect(told.slice(1).map((m) => (m.type === 'exported' ? m.frame.name : m.type === 'export-failed' ? `${m.name}: ${m.reason}` : m.type))).toEqual(['selected', 'Left', 'Right', 'Below', 'Broken: empty', 'export-done']);
  ui.onmessage!({ type: 'disconnect' });
  await vi.waitFor(() => expect([...stored.keys()]).toEqual(['output']));
});
