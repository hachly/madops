// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useCallback } from 'react';
import { useApi, useCachedToolRead, type Api } from './api-context.tsx';
import type { ToolInput, ToolOutput } from './tools.generated.ts';
import { ToolCallError } from './tools.ts';

type Input = ToolInput<'metrics.query'>;
interface Pending {
  metrics: string[];
  response: Promise<ToolOutput<'metrics.query-many'>>;
}

const pending = new WeakMap<Api['call'], Map<string, Pending>>();

// Share the request for one render while keeping cache entries, refusals and retries per metric.
export async function readMetric(call: Api['call'], input: Input): Promise<ToolOutput<'metrics.query'>> {
  const { metric, ...view } = input;
  const key = JSON.stringify(view);
  const groups = pending.get(call) ?? new Map<string, Pending>();
  pending.set(call, groups);
  let group = groups.get(key);
  if (!group || group.metrics.length === 12) {
    const metrics: string[] = [];
    const response = Promise.resolve().then(async () => {
      if (groups.get(key)?.metrics === metrics) groups.delete(key);
      if (metrics.length === 1) {
        const data = await call('metrics.query', input);
        return { figures: [{ ok: true as const, data }] };
      }
      return call('metrics.query-many', { ...view, metrics });
    });
    group = { metrics, response };
    groups.set(key, group);
  }
  const index = group.metrics.push(metric) - 1;
  const figure = (await group.response).figures[index];
  if (!figure) throw new ToolCallError({ code: 'internal', message: 'Missing metric result' });
  if (!figure.ok) throw new ToolCallError(figure.error);
  return figure.data;
}

export function useMetric(input: Input | null, { immediate = false } = {}) {
  const { call } = useApi();
  const read = useCallback((asked: Input) => immediate ? call('metrics.query', asked) : readMetric(call, asked), [call, immediate]);
  return useCachedToolRead('metrics.query', input, read);
}
