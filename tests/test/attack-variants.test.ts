// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterEach, describe, expect, it } from 'vitest';
import type { BootOptions, Harness } from '../src/index.ts';
import { idsKeptApart, noTenantLeftOnPool, oneEntryAndNoticePerWrite, sameErrorsEverywhere, sameIdActsOnce } from './attack-checks.ts';
import { attackHooks, bootWithAttackTools } from './attack-tools.ts';

let open: Harness | null = null;
afterEach(async () => {
  await open?.close();
  open = null;
});

async function bootBroken(options: Omit<BootOptions, 'tools'>): Promise<Harness> {
  open = await bootWithAttackTools(attackHooks(), options);
  return open;
}





const mcpMapsErrorsItsOwnWay: BootOptions['fetch'] = (app) => async (url, init) => {
  const response = await app.request(url, init);
  if (!url.endsWith('/mcp')) return response;
  const text = (await response.text()).replaceAll('"code":"not_found"', '"code":"forbidden"');
  return new Response(text, { status: response.status, headers: response.headers });
};

const VARIANTS: { check: string; run: (h: Harness) => Promise<void>; broken: string; options: Omit<BootOptions, 'tools'>; caught: RegExp }[] = [
  {
    check: 'one entry and a change notice per write',
    run: oneEntryAndNoticePerWrite,
    broken: 'a runtime that loses the outbox events',
    options: { runtimeFault: 'lose-outbox' },
    caught: /a line and a matching change notice per changed Record/,
  },
  {
    check: 'no tenant left on a pooled connection',
    run: noTenantLeftOnPool,
    broken: 'a tenant transaction that sets the tenant for the session',
    options: { runtimeFault: 'session-tenant' },
    caught: /a pooled connection kept a tenant/,
  },
  {
    check: 'the same operation id acts once',
    run: sameIdActsOnce,
    broken: 'an operation store that never finds an earlier call',
    options: { runtimeFault: 'forget-operations' },
    caught: /the replies carry different results|acted more than once/,
  },
  {
    check: "one principal's operation id is theirs alone",
    run: idsKeptApart,
    broken: 'an operation store keyed by the id alone',
    options: { runtimeFault: 'operation-id-only' },
    caught: /another caller got an earlier caller's operation/,
  },
  {
    check: 'the same errors on every surface',
    run: sameErrorsEverywhere,
    broken: 'an MCP surface that maps errors its own way',
    options: { fetch: mcpMapsErrorsItsOwnWay },
    caught: /the surfaces disagree on a missing object/,
  },
];

describe('each attack check catches its broken variant', () => {
  for (const variant of VARIANTS) {
    it(`"${variant.check}" catches ${variant.broken}`, async () => {
      const h = await bootBroken(variant.options);
      const failure = await variant.run(h).then(
        () => null,
        (error: unknown) => error,
      );
      expect(failure, `${variant.check} passed on ${variant.broken}`).toBeInstanceOf(Error);
      expect(String(failure)).toMatch(variant.caught);
    });
  }
});
