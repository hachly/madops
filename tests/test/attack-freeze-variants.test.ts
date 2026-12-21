// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ApprovalSource } from '@mados/roles';
import type { PermissionCheck } from '@mados/tools';
import { afterEach, describe, expect, it } from 'vitest';
import type { BootOptions } from '../src/index.ts';
import {
  boundApprovalOnlyReplays,
  bootFreeze,
  concurrentWritesChainVersions,
  failedBatchCallLeavesApprovalUnused,
  FreezeAttackFailure,
  type FreezeHarness,
} from './attack-freeze.ts';

let open: FreezeHarness | null = null;
afterEach(async () => {
  await open?.close();
  open = null;
});

const ownTransaction = (source: ApprovalSource): ApprovalSource => ({
  request: (request, reason) => source.request(request, reason),
  status: (id, request) => source.status(id, { ...request, db: null }),
});

const forgetsReplayOnly = (check: PermissionCheck): PermissionCheck => ({
  async check(request) {
    const decision = await check.check(request);
    if (decision.outcome !== 'allow') return decision;
    return decision.visibility === undefined ? { outcome: 'allow' } : { outcome: 'allow', visibility: decision.visibility };
  },
});



const VARIANTS: { check: string; run: (h: FreezeHarness) => Promise<void>; broken: string; options: Omit<BootOptions, 'tools'>; caught: RegExp }[] = [
  {
    check: 'a batch call that fails leaves its approval unused',
    run: failedBatchCallLeavesApprovalUnused,
    broken: 'an approvals source that uses an approval in a transaction of its own',
    options: { approvals: ownTransaction },
    caught: /the approval stayed used by a call that rolled back/,
  },
  {
    check: 'an approval bound to an operation lets it only replay',
    run: boundApprovalOnlyReplays,
    broken: 'a permission check that drops replayOnly',
    options: { permissions: forgetsReplayOnly },
    caught: /an approval bound to an operation that never ran let that operation run/,
  },
  {
    check: 'concurrent writes to one Record chain their versions',
    run: async (h) => {
      for (let round = 0; round < 3; round++) await concurrentWritesChainVersions(h);
    },
    broken: 'a runtime that reads Records without locking them',
    options: { runtimeFault: 'unlock-records' },
    caught: /do not chain|lost an earlier write's tag|lines for/,
  },
];

describe('each frozen-platform attack check catches its broken variant', () => {
  for (const variant of VARIANTS) {
    it(`"${variant.check}" catches ${variant.broken}`, async () => {
      open = await bootFreeze(variant.options);
      const failure = await variant.run(open).then(
        () => null,
        (error: unknown) => error,
      );
      expect(failure, `${variant.check} passed on ${variant.broken}`).toBeInstanceOf(FreezeAttackFailure);
      expect(String(failure)).toMatch(variant.caught);
    });
  }
});
