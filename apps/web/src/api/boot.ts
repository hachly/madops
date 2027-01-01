// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useCallback, useMemo } from 'react';
import { BOOT_INPUT, bootTools } from './shell-tools.ts';
import { ReadCache, useApi, useCachedToolRead, useToolQuery, type Api, type Query } from './api-context.tsx';
import type { ToolOutput } from './tools.generated.ts';

export type Boot = ToolOutput<'session.boot'>;

export function useBoot(recheck = false): Query<Boot> {
  return useToolQuery('session.boot', BOOT_INPUT, recheck);
}

export function useOwnCurrency(): string | undefined {
  return useBoot().data?.session.currency ?? undefined;
}

export function useBootSession(recheck = false): { data: Boot['session'] | undefined; error: Query<Boot>['error']; refresh: () => Promise<void> } {
  const boot = useBoot(recheck);
  return { data: boot.data?.session, error: boot.error, refresh: boot.refresh };
}

type SessionRead = ToolOutput<'session.get'>;
interface Pending {
  names: Set<string>;
  response: Promise<SessionRead>;
}

const pending = new WeakMap<Api, Pending>();

async function permissions(api: Api, tools: string[]): Promise<SessionRead> {
  let group = pending.get(api);
  if (!group || group.names.size + tools.length > 200) {
    const names = new Set<string>();
    const response = Promise.resolve().then(() => {
      if (pending.get(api)?.names === names) pending.delete(api);
      return api.call('session.get', { tools: [...names] });
    });
    group = { names, response };
    pending.set(api, group);
  }
  for (const tool of tools) group.names.add(tool);
  const answer = await group.response;
  const may = new Set(answer.may);
  return { ...answer, may: tools.filter((tool) => may.has(tool)) };
}

export function useAllowed(tools: readonly string[] | null): { allowed: ReadonlySet<string> | undefined; failed: boolean } {
  const asked = bootTools();
  const id = tools === null ? null : JSON.stringify([...new Set(tools)]);
  const wanted = useMemo(() => (id === null ? null : (JSON.parse(id) as string[])), [id]);
  const covered = wanted === null || wanted.every((tool) => asked.includes(tool));
  const boot = useBoot();
  const api = useApi();
  const read = useCallback((input: { tools: string[] }) => permissions(api, input.tools), [api]);
  const own = useCachedToolRead('session.get', covered || wanted === null ? null : { tools: wanted }, read);
  const answer = covered ? boot : own;
  const may = answer.data?.may;
  const failed = answer.error !== null && answer.data === undefined;
  const key = useMemo(() => {
    if (!may || wanted === null) return undefined;
    const callable = new Set(may);
    return wanted.filter((tool) => callable.has(tool)).join('\n');
  }, [may, wanted]);
  const allowed = useMemo(() => (key === undefined ? undefined : new Set(key === '' ? [] : key.split('\n'))), [key]);
  return { allowed, failed };
}

export function keepSession(cache: ReadCache, fresh: ToolOutput<'session.get'>): void {
  cache.set(ReadCache.key('session.get', {}), fresh);
  const { principal, user, account, brand, subAccountId, country, currency, timeZone, subAccounts, grant } = fresh;
  cache.update<Boot>('session.boot', (boot) => ({ ...boot, session: { principal, user, account, brand, subAccountId, country, currency, timeZone, subAccounts, grant } }));
}
