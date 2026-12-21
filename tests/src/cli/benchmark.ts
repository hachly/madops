// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { peerAddress, serve } from './serve.ts';
import { setTimeout as delay } from 'node:timers/promises';
import { MeiliError, indexUid, meili, searchIndexFromEnv } from '@mados/search';
import { native } from '@mados/shared/native';
import { ADMIN, bootedAt, codeOf, companyName, companyOf, contactId, emailOf, ok, rest, seedAcme, settled } from '../../scale/seed.ts';
import { boot, type Harness } from '../boot.ts';
import { restDriver } from '../drivers.ts';
import { dropDatabase, serverUrl, startRun, templateTarget } from '../database.ts';
import { buildSeededDatabase } from '../template.ts';

const contacts = process.argv.includes('--million') ? 1_000_000 : process.argv.includes('--large') ? 100_000 : 20_000;
const companies = contacts / 20;
const samples = 40;
const word = (value: string) => ({ any: ['firstName', 'lastName', 'email', 'phone'].map((field) => ({ field, op: 'contains', value })) });
const inProcess = process.argv.includes('--in-process');
const steady = process.argv.includes('--steady');

async function waitForIndex(h: Harness, fieldId: string) {
  const index = searchIndexFromEnv(process.env, h.pools.migrator.options);
  const records = `/indexes/${indexUid(index, 'records')}`;
  const since = await bootedAt(h);
  const start = performance.now();
  let last = 0;
  let progress = start;
  for (;;) {
    const stats = await meili<{ numberOfDocuments: number; isIndexing: boolean }>(index, 'GET', `${records}/stats`).catch((error: unknown) => {
      if (error instanceof MeiliError && error.code === 'index_not_found') return null;
      throw error;
    });
    if (stats && !stats.isIndexing && stats.numberOfDocuments >= contacts + companies + 2) break;
    if (stats && stats.numberOfDocuments > last) {
      last = stats.numberOfDocuments;
      progress = performance.now();
    }
    if (performance.now() - progress > 300_000) throw new Error(`Search stalled after ${last} records`);
    await delay(500);
  }
  await settled(h, since, 'CRM reads');
  for (const i of [1, Math.floor(contacts / 2), contacts]) {
    const doc = await meili<Record<string, unknown>>(index, 'GET', `${records}/documents/${contactId(i)}`);
    assert.deepEqual(doc['f_email'], [emailOf(i)]);
    assert.deepEqual(doc[`c_${fieldId.replaceAll('-', '')}`], [codeOf(i)]);
  }
  console.log(JSON.stringify({ waitForIndexSeconds: Math.round((performance.now() - start) / 1000) }));
}

async function loopback(h: Harness, port: number) {
  const session = h.as(ADMIN, { subAccount: 'Acme' });
  let signedAt = h.clock.now();
  let login = session.token('rest');
  assert.ok(await login);
  return restDriver({
    registry: h.registry,
    client: h.client,
    host: session.host,
    subAccountId: session.subAccountId,
    token: () => {
      // The test provider issues five-minute sessions.
      if (h.clock.now() - signedAt >= 4 * 60_000) {
        signedAt = h.clock.now();
        login = session.token('rest');
      }
      return login;
    },
    fetch: (url, init) => {
      const { pathname, search } = new URL(url);
      return fetch(`http://127.0.0.1:${port}/api${pathname}${search}`, {
        ...init,
        redirect: 'error',
        headers: { ...init.headers, 'x-forwarded-host': session.host, 'x-forwarded-proto': 'https' },
      });
    },
  });
}

async function measure<T>(name: string, workers: number, run: (i: number) => Promise<T>, fingerprint?: (value: T) => string): Promise<void> {
  const first = await run(0);
  const firstPageSha256 = fingerprint?.(first);
  for (let i = 1; i < 5; i++) await run(i);
  const times: number[] = [];
  const start = performance.now();
  await Promise.all(Array.from({ length: workers }, async (_, worker) => {
    for (let i = worker; i < samples; i += workers) {
      const before = performance.now();
      await run(i);
      times.push(performance.now() - before);
    }
  }));
  const elapsed = performance.now() - start;
  times.sort((a, b) => a - b);
  const percentile = (p: number) => Number(times[Math.ceil(p * samples) - 1]?.toFixed(2));
  console.log(JSON.stringify({ name, workers, samples, medianMs: percentile(0.5), p95Ms: percentile(0.95), perSecond: Number((1000 * samples / elapsed).toFixed(2)), firstPageSha256 }));
}

type RecordPage = { contacts: { id: string; email: string; fields: Record<string, unknown> }[]; count: number; cursor: string | null };

function contactPage(page: RecordPage, linked = false): string {
  const emails = page.contacts.map(({ id, email, fields }) => {
    let company = 'Template Corp';
    if (email !== 'template.scale@example.com') {
      const i = Number(email.match(/^p(\d+)@/)?.[1]);
      assert.ok(i >= 1 && i <= contacts);
      assert.equal(id, contactId(i));
      assert.equal(email, emailOf(i));
      company = companyName(companyOf(i, companies));
    }
    if (linked) assert.deepEqual(fields['linked.company.name'], [company]);
    return email;
  });
  assert.equal(new Set(emails).size, emails.length);
  return createHash('sha256').update(JSON.stringify(emails)).digest('hex');
}

async function main(): Promise<void> {
  startRun();
  const server = serverUrl();
  const database = await buildSeededDatabase(templateTarget(server), server);
  try {
    // The bulk fixture writes IDs before the corresponding field values.
    const setup = await boot({ database });
    const seeded = await seedAcme(setup, { contacts, companies, linked: contacts, valued: contacts }).finally(() => setup.close());
    const h = await boot({ database, trust: { trustedProxies: ['127.0.0.1'], peerAddress } });
    let listener: Awaited<ReturnType<typeof serve>> | undefined;
    try {
      if (steady) await waitForIndex(h, seeded.field.id);
      let client;
      if (inProcess) client = rest(h, ADMIN);
      else {
        listener = await serve(0, (request) => h.api.fetch(request));
        const address = listener.address();
        assert.ok(address && typeof address !== 'string' && address.address === '127.0.0.1');
        client = await loopback(h, address.port);
      }
      console.log(JSON.stringify({ node: process.version, native: native !== null, steady, transport: inProcess ? 'harness' : 'http', contacts, companies, seededSeconds: seeded.seconds, tools: h.registry.tools.length }));
      const page = async (columns: string[] = []) => {
        const data = ok<RecordPage>(await client.call('contacts.list', { limit: 20, ...(columns.length ? { columns } : {}) }), 'contacts');
        assert.equal(data.contacts.length, 20);
        assert.equal(data.count, contacts + 1);
        assert.ok(data.cursor);
        return data;
      };
      for (const workers of [1, 4]) {
        await measure('contacts.list', workers, () => page(), contactPage);
        await measure('contacts.get', workers, async (i) => {
          const index = (i * 1777) % contacts + 1;
          const id = contactId(index);
          const row = ok<{ id: string; email: string }>(await client.call('contacts.get', { id }), 'one contact');
          assert.equal(row.id, id);
          assert.equal(row.email, emailOf(index));
        });
        await measure('companies.list', workers, async () => {
          const data = ok<{ companies: { name: string; contactCount: number }[]; count: number }>(await client.call('companies.list', { limit: 20 }), 'companies');
          assert.equal(data.companies.length, 20);
          assert.equal(data.count, companies + 1);
          for (const company of data.companies) assert.equal(company.contactCount, company.name === 'Template Corp' ? 1 : contacts / companies);
        });
        await measure('contacts.list with company', workers, () => page(['linked.company.name']), (data) => contactPage(data, true));
        await measure('contacts.list by email prefix', workers, async (i) => {
          const index = (i * 1777) % contacts + 1;
          const filter = { field: 'email', op: 'starts_with', value: `p${index}@` };
          const data = ok<RecordPage>(await client.call('contacts.list', { filter, limit: 20 }), 'email prefix');
          assert.equal(data.count, 1);
          assert.equal(data.contacts[0]?.id, contactId(index));
        });
        await measure('contacts.list by search box', workers, async (i) => {
          const index = 1_000 + (i * 1777) % (contacts - 1_000);
          const data = ok<RecordPage>(await client.call('contacts.list', { filter: word(`p${index}@`), limit: 25 }), 'contact search');
          assert.equal(data.count, 1);
          assert.equal(data.contacts[0]?.id, contactId(index));
        });
        await measure('contacts.list with custom field', workers, async (i) => {
          // Codes repeat every 5,000 contacts in newest-first order.
          const match = contacts > 100_000 ? contacts - 5_000 + i + 1 : i + 1;
          const filter = { field: seeded.field.key, op: 'is', value: codeOf(match) };
          const data = ok<RecordPage>(await client.call('contacts.list', { filter, limit: 20 }), 'custom field');
          assert.equal(data.count, contacts / 5_000);
          assert.ok(data.contacts.some((c) => c.id === contactId(match)));
        });
      }
      const queries = ['add a contact', 'send an email', 'find workflows', 'a new pipeline', 'list tasks'];
      await measure('registry.search', 1, (i) => {
        assert.ok(h.registry.search(queries[i % queries.length] ?? '').length > 0);
        return Promise.resolve();
      });
      if (process.argv.includes('--words')) {
        const searches = [
          ['Patel', contacts / 40],
          ['Jo', 3 * contacts / 40],
          ['qz', 0],
          ['example', contacts + 1],
          ['a', contacts + 1],
          ['a p1222@', 1],
        ] as const;
        for (const [text, expected] of searches) {
          const filter = text.includes(' ') ? { all: text.split(' ').map(word) } : word(text);
          await measure(`contacts.list search "${text}"`, 1, async () => {
            const data = ok<RecordPage>(await client.call('contacts.list', { filter, limit: 25 }), 'contact search');
            assert.equal(data.count, expected);
            assert.equal(data.contacts.length, Math.min(expected, 25));
            if (expected === 1) assert.equal(data.contacts[0]?.id, contactId(1222));
            return data;
          }, contactPage);
        }
      }
    } finally {
      if (listener) await new Promise<void>((resolve) => listener?.close(() => resolve()));
      await h.close();
    }
  } finally {
    await dropDatabase(database, server);
  }
}

await main();
