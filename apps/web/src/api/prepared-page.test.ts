// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { ReadCache } from './read-cache.ts';

const key = ReadCache.key('calendars.bookings.list', { limit: 200 });

it('takes a prepared page once so a refresh reads the range again', async () => {
  const cache = new ReadCache();
  cache.prepare(key, () => Promise.resolve({ cursor: 'next' }));
  expect(await cache.takePrepared(key)).toEqual({ cursor: 'next' });
  expect(await cache.takePrepared(key)).toBeUndefined();
});

it('ignores stale, failed and superseded pages without consuming a subscribed read', async () => {
  const cache = new ReadCache();
  cache.prepare(key, () => Promise.reject(new Error('offline')));
  expect(await cache.takePrepared(key)).toBeUndefined();
  cache.prepare(key, () => Promise.resolve(['old']));
  const first = cache.takePrepared(key);
  cache.invalidate('calendars.bookings.list');
  cache.set(key, ['next']);
  expect(await first).toBeUndefined();
  const off = cache.subscribe(key, () => undefined);
  expect(await cache.takePrepared(key)).toBeUndefined();
  expect(cache.get(key)?.data).toEqual(['next']);
  off();
  cache.invalidate('calendars.bookings.list');
  expect(await cache.takePrepared(key)).toBeUndefined();
});
