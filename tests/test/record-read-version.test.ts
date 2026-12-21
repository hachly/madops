// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import pg from 'pg';
import { expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot } from '../src/index.ts';
import { opportunity, pipeline } from './attack-opportunities.ts';
import { ok, rest } from './attack-records.ts';

let afterRecordRead: (() => Promise<void>) | undefined;

async function editDuringRead<T>(read: () => Promise<T>, edit: () => Promise<void>): Promise<T> {
  const started = Promise.withResolvers<void>();
  const resume = Promise.withResolvers<void>();
  const original = Reflect.get(pg.Client.prototype, 'query');
  let paused = false;
  const pause = async () => {
    if (paused) return;
    paused = true;
    started.resolve();
    await resume.promise;
  };
  afterRecordRead = pause;
  pg.Client.prototype.query = new Proxy(original, {
    apply(target, client, args: unknown[]) {
      const result: unknown = Reflect.apply(target, client, args);
      const input = args[0];
      const sql = typeof input === 'string' ? input : (input as { text?: string }).text ?? '';
      if (paused || !(result instanceof Promise) || !sql.includes('AS follower_ids') || !sql.includes('FROM records r')) return result;
      return result.then(async (value: unknown) => {
        await pause();
        return value;
      });
    },
  });
  try {
    const pending = read();
    await Promise.race([started.promise, pending]);
    try {
      expect(paused).toBe(true);
      await edit();
    } finally {
      resume.resolve();
    }
    return await pending;
  } finally {
    afterRecordRead = undefined;
    pg.Client.prototype.query = original;
  }
}

it('returns the version and the corresponding values together when a record changes during a detail or list read', async () => {
  const h = await boot({ template: await acceptanceTemplate(), afterRecordRead: async () => { await afterRecordRead?.(); } });
  try {
    const driver = rest(h);
    const cases = [
      ['contacts', 'firstName', { firstName: 'Before', lastName: 'Edit', email: 'snapshot@example.test' }],
      ['companies', 'name', { name: 'Before', domain: 'snapshot.example.test' }],
      ['opportunities', 'name', { name: 'Before' }],
      ['tasks', 'title', { title: 'Before' }],
      ['projects', 'name', { name: 'Before' }],
    ] as const;
    type Row = { id: string; version: number } & Record<string, unknown>;
    for (const [kind, field, input] of cases) {
      const { id } = kind === 'opportunities'
        ? await opportunity(h, await pipeline(h), input, driver)
        : ok<Row>(await driver.call(`${kind}.create`, input), kind);
      const get = async () => ok<Row>(await driver.call(`${kind}.get`, { id }), kind);
      const list = async () => ok<Record<string, Row[]>>(await driver.call(`${kind}.list`, {}), kind)[kind]?.find(r => r.id === id);
      for (const read of [get, list]) {
        const before = await get();
        const value = await editDuringRead(read, async () => {
          ok(await driver.call(`${kind}.update`, { id, version: before.version, [field]: `After ${read.name}` }), kind);
        });
        expect(value, kind).toMatchObject({ id, version: before.version, [field]: before[field] });
        const after = await get();
        expect(after.version).toBeGreaterThan(before.version);
        expect(after[field]).toBe(`After ${read.name}`);
      }
    }
  } finally {
    await h.close();
  }
});
