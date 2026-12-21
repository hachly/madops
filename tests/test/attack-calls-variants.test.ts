// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import { SEES_EVERYTHING, ToolError, type PermissionCheck, type Runtime, type ToolCaller } from '@mados/tools';
import { findProviderConnection } from '@mados/db';
import { afterEach, describe, expect, it } from 'vitest';
import type { BootOptions, Harness } from '../src/index.ts';
import {
  badSignaturesAreRefused,
  bootCalls,
  cyclesAreRefused,
  eventIdsAreTheirConnections,
  eventsReachOnlyProviderTools,
  eventsReplay,
  failedNestedCallLeavesNothing,
  keysBindNestedIdsAcrossRetries,
  nestedCallAddsNoRight,
  nestedWritesShareOneEntryAndUndo,
  newHooks,
  readsCallOnlyReads,
  refusalsLookAlike,
  rotatedSecretIsRefused,
  type CallHooks,
} from './attack-calls.ts';

let open: Harness | null = null;
afterEach(async () => {
  await open?.close();
  open = null;
});

const nestedCallsAllowed = (check: PermissionCheck): PermissionCheck => ({
  async check(request) {
    const decision = await check.check(request);
    return request.via !== undefined && decision.outcome === 'deny' ? { outcome: 'allow', visibility: SEES_EVERYTHING } : decision;
  },
});

const providerSensitiveAllowed = (check: PermissionCheck): PermissionCheck => ({
  async check(request) {
    const decision = await check.check(request);
    return request.tenant.principal.kind === 'provider' && request.via !== undefined ? { outcome: 'allow', visibility: SEES_EVERYTHING } : decision;
  },
});


const asTopLevelCalls =
  (runtime: () => Runtime) =>
  (context: Parameters<NonNullable<CallHooks['caller']>>[0]): ToolCaller => ({
    call: (name, input) => runtime().run(name, input, { tenant: context.tenant, surface: context.surface }),
  });

const freshNestedIds = (context: Parameters<NonNullable<CallHooks['caller']>>[0]): ToolCaller => ({
  call: (name, input) => context.tools.call(name, input, { key: newId() }),
});



interface Variant {
  check: string;
  broken: string;
  run: (h: Harness, hooks: CallHooks) => Promise<void>;
  options?: Omit<BootOptions, 'tools'>;
  hooks?: (hooks: CallHooks, h: Harness) => void;
  caught: RegExp;
}

const VARIANTS: Variant[] = [
  {
    check: 'a nested call adds no right',
    broken: 'a permission check that allows nested calls it would refuse',
    run: (h) => nestedCallAddsNoRight(h),
    options: { permissions: nestedCallsAllowed },
    caught: /Kim's nested contacts.create over rest answered \{"ok":true/,
  },
  {
    check: 'a failed nested call leaves nothing',
    broken: "a transaction that never rolls back to a nested call's savepoint",
    run: (h) => failedNestedCallLeavesNothing(h),
    options: { runtimeFault: 'keep-failed-writes' },
    caught: /the failed nested call kept its contacts.update/,
  },
  {
    check: 'nested writes share one entry and undo together',
    broken: 'nested calls run as calls of their own',
    run: (h) => nestedWritesShareOneEntryAndUndo(h),
    hooks: (hooks, h) => {
      hooks.caller = asTopLevelCalls(() => h.runtime);
    },
    caught: /a nested contacts.update wrote an Activity log entry of its own/,
  },
  {
    check: 'cycles are refused',
    broken: 'nested calls that forget the calls they run in',
    run: (h) => cyclesAreRefused(h),
    hooks: (hooks, h) => {
      hooks.caller = asTopLevelCalls(() => h.runtime);
    },
    caught: /the cycle ran/,
  },
  {
    check: 'reads call only reads',
    broken: "a read's nested write run in a transaction of its own",
    run: (h) => readsCallOnlyReads(h),
    hooks: (hooks, h) => {
      hooks.caller = asTopLevelCalls(() => h.runtime);
    },
    caught: /fx.peek's nested write: ok/,
  },
  {
    check: 'keys bind nested ids across retries',
    broken: 'nested operation ids made afresh on every try',
    run: (h, hooks) => keysBindNestedIdsAcrossRetries(h, hooks),
    hooks: (hooks) => {
      hooks.caller = freshNestedIds;
    },
    caught: /a retry gave the nested calls new ids/,
  },
  {
    check: 'bad signatures are refused',
    broken: 'a verifier that finds the connection and never checks the signature',
    run: (h) => badSignaturesAreRefused(h),
    hooks: (hooks, h) => {
      hooks.ingress = () => ({
        async verify(input) {
          const { rows } = await h.pools.app.query<{ id: string; account_id: string; sub_account_id: string | null }>(
            'SELECT id::text, account_id::text, sub_account_id::text FROM tenancy.provider_connection($1, $2)',
            ['fxpay', input.account],
          );
          const row = rows[0];
          return row ? { connectionId: row.id, accountId: row.account_id, subAccountId: row.sub_account_id, eventId: input.id } : null;
        },
      });
    },
    caught: /an event signed with another secret: 200/,
  },
  {
    check: 'a rotated secret is refused',
    broken: 'a verifier that caches each connection the first time it finds it',
    run: (h) => rotatedSecretIsRefused(h),
    hooks: (hooks) => {
      const cache = new Map<string, Awaited<ReturnType<NonNullable<CallHooks['find']>>>>();
      hooks.find = async (pools, provider, ref) => {
        const key = `${provider}|${ref}`;
        if (!cache.has(key)) cache.set(key, await findProviderConnection(pools.app, provider, ref));
        return cache.get(key) ?? null;
      };
    },
    caught: /the old secret after a rotation: 200/,
  },
  {
    check: 'events replay',
    broken: 'an operation store that forgets provider events',
    run: (h) => eventsReplay(h),
    options: { runtimeFault: 'forget-events' },
    caught: /two deliveries wrote 2 entries/,
  },
  {
    check: 'event ids are their connections',
    broken: 'operations keyed without their principal',
    run: (h) => eventIdsAreTheirConnections(h),
    options: { runtimeFault: 'operation-without-principal' },
    caught: /B's event with A's event id wrote 0 entries/,
  },
  {
    check: 'refusals look alike',
    broken: 'a verifier that says when no connection has the ref',
    run: (h) => refusalsLookAlike(h),
    hooks: (hooks, h) => {
      hooks.ingress = (built) => ({
        async verify(input, request) {
          if (!(await findProviderConnection(h.pools.app, 'fxpay', input.account))) throw new ToolError({ code: 'not_found', message: `No connection is named ${input.account}.` });
          return built.verify(input, request);
        },
      });
    },
    caught: /no such connection: 404/,
  },
  {
    check: 'events reach only provider tools',
    broken: "a permission check that lets a provider's nested calls through",
    run: (h) => eventsReachOnlyProviderTools(h),
    options: { permissions: providerSensitiveAllowed },
    caught: /a sensitive tool from an event: \{"ok":true/,
  },
];

describe('the nested-call and signed-event checks catch broken stacks', () => {
  for (const variant of VARIANTS) {
    it(`${variant.check}: catches ${variant.broken}`, async () => {
      const hooks = newHooks();
      open = await bootCalls(hooks, variant.options ?? {});
      const h = open;
      variant.hooks?.(hooks, h);
      const failure = await variant.run(h, hooks).then(
        () => null,
        (error: unknown) => (error instanceof Error ? error.message : String(error)),
      );
      expect(failure, `${variant.check} passed on ${variant.broken}`).not.toBeNull();
      expect(failure).toMatch(variant.caught);
    });
  }
});
