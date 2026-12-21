// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterEach, expect, it, vi } from 'vitest';
import { readMetric } from './metric-reads.ts';
import { createToolClient } from './tools.ts';

const period = { preset: 'last-week' } as const;
function caller(subAccountId: string) {
  const client = createToolClient({ baseUrl: 'https://local.example/api', session: () => null, subAccountId, renew: () => Promise.resolve(null) });
  return client.call.bind(client);
}

afterEach(() => vi.unstubAllGlobals());

it('groups at most twelve figures per view and never crosses callers or filters', async () => {
  const sent: string[][] = [];
  vi.stubGlobal('fetch', (url: string) => {
    const params = new URL(url).searchParams;
    const metric = params.get('metric');
    const keys = params.getAll('metrics');
    sent.push(metric ? [metric] : keys);
    return Promise.resolve(Response.json({ data: metric ? { metric } : { figures: keys.map((name) => ({ ok: true, data: { metric: name } })) } }));
  });
  const call = caller('first');
  const keys = Array.from({ length: 14 }, (_, index) => `figure.${index}`);
  const pages = await Promise.all([
    ...keys.map((metric) => readMetric(call, { period, metric })),
    readMetric(call, { period, metric: 'filtered', filter: { field: 'status', op: 'is', value: 'open' } }),
    readMetric(caller('other'), { period, metric: 'separate' }),
  ]);
  expect(sent).toEqual([keys.slice(0, 12), keys.slice(12), ['filtered'], ['separate']]);
  expect(pages.map((page) => page.metric)).toEqual([...keys, 'filtered', 'separate']);
});

it('returns refusals on their own tiles and lets just one tile retry', async () => {
  const request = vi.fn()
    .mockResolvedValueOnce(Response.json({ data: { figures: [{ ok: false, error: { code: 'forbidden', message: 'Unavailable' } }, { ok: true, data: { metric: 'contacts.new' } }] } }))
    .mockResolvedValueOnce(Response.json({ data: { metric: 'calls.count' } }));
  vi.stubGlobal('fetch', request);
  const call = caller('first');
  const input = { period, metric: 'calls.count' };
  const results = await Promise.allSettled([readMetric(call, input), readMetric(call, { period, metric: 'contacts.new' })]);
  expect(results[0]).toMatchObject({ status: 'rejected', reason: { code: 'forbidden' } });
  expect(results[1]).toEqual({ status: 'fulfilled', value: { metric: 'contacts.new' } });
  await expect(readMetric(call, input)).resolves.toEqual({ metric: 'calls.count' });
  expect(request).toHaveBeenCalledTimes(2);
});
