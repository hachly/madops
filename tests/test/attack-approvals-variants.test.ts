// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ApprovalSource } from '@mados/roles';
import { INTERNAL_AGENTS, type AnyTool } from '@mados/tools';
import { afterEach, describe, expect, it } from 'vitest';
import type { Harness } from '../src/index.ts';
import { CHECKS, bootForApprovals, type ApprovalBootOptions, type ApprovalHarness } from './attack-approvals.ts';

let open: ApprovalHarness | null = null;
afterEach(async () => {
  await open?.close();
  open = null;
});

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

type Box = { h: Harness | null };

function adminOf(box: Box) {
  if (!box.h) throw new Error('the variant ran before boot');
  return box.h.pools.admin;
}

const decidesAsItsUser = (tools: AnyTool[]): AnyTool[] =>
  tools.map((tool) =>
    tool.name !== 'approvals.decide'
      ? tool
      : {
          ...tool,
          principals: ['user', ...INTERNAL_AGENTS],
          handler: (input, context) => {
            const { principal } = context.tenant;
            return tool.handler(input, { ...context, tenant: { ...context.tenant, principal: { kind: 'user', id: principal.onBehalfOf ?? principal.id } } });
          },
        },
  );

const DECIDER_GUARD = /IF tenancy\.principal_kind\(\) IS DISTINCT FROM 'user' OR NEW\.decided_by::text[\s\S]*?END IF;/;

async function dropDeciderGuard(h: Harness): Promise<void> {
  const { rows } = await h.pools.admin.query<{ def: string }>("SELECT pg_get_functiondef('approvals_guard'::regproc) AS def");
  const def = rows[0]?.def ?? '';
  if (!DECIDER_GUARD.test(def)) throw new Error('the guard no longer has the decider check this variant removes');
  await h.pools.admin.query(def.replace(DECIDER_GUARD, ''));
}

const noInputCheck =
  (box: Box) =>
  (source: ApprovalSource): ApprovalSource => ({
    request: (request, reason) => source.request(request, reason),
    async status(approvalId, request) {
      if (!UUID.test(approvalId)) return source.status(approvalId, request);
      const { rows } = await adminOf(box).query<{ input: unknown }>('SELECT input FROM approvals WHERE id = $1', [approvalId]);
      return source.status(approvalId, rows[0] ? { ...request, input: rows[0].input } : request);
    },
  });

const noExpiryCheck = (source: ApprovalSource): ApprovalSource => ({
  request: (request, reason) => source.request(request, reason),
  async status(approvalId, request) {
    const status = await source.status(approvalId, request);
    return status === 'expired' ? 'approved' : status;
  },
});

const RACERS = 3;

const checkThenUse = (box: Box): ((source: ApprovalSource) => ApprovalSource) => {
  const readApproved = new Map<string, number>();
  return (source: ApprovalSource): ApprovalSource => ({
    request: (request, reason) => source.request(request, reason),
    async status(approvalId, request) {
      if (!UUID.test(approvalId)) return source.status(approvalId, request);
      const admin = adminOf(box);
      const { rows } = await admin.query<{ status: string; principal_id: string }>('SELECT status, principal_id FROM approvals WHERE id = $1', [approvalId]);
      const row = rows[0];
      if (row?.status !== 'approved' || row.principal_id !== request.tenant.principal.id) return source.status(approvalId, request);
      readApproved.set(approvalId, (readApproved.get(approvalId) ?? 0) + 1);
      const giveUp = Date.now() + 3_000;
      while ((readApproved.get(approvalId) ?? 0) < RACERS && Date.now() < giveUp) await new Promise((resolve) => setTimeout(resolve, 10));
      const client = await admin.connect();
      try {
        await client.query('BEGIN');
        await client.query('SET LOCAL session_replication_role = replica');
        await client.query("UPDATE approvals SET status = 'used', used_at = now(), version = version + 1 WHERE id = $1", [approvalId]);
        await client.query('COMMIT');
      } finally {
        client.release();
      }
      return 'approved';
    },
  });
};

interface Variant {
  check: keyof typeof CHECKS;
  broken: string;
  options: (box: Box) => ApprovalBootOptions;
  prepare?: (h: Harness) => Promise<void>;
  caught: RegExp;
}

const VARIANTS: Variant[] = [
  {
    check: 'noAgentApproves',
    broken: 'no requester check on decide: an agent decides as the User it acts for, and the guard does not check who decides',
    options: () => ({ tools: decidesAsItsUser }),
    prepare: dropDeciderGuard,
    caught: /an agent \(the one that asked\) approved a request/,
  },
  {
    check: 'onlyTheExactCall',
    broken: 'no input-hash check: the stored input stands in for the one sent',
    options: (box) => ({ approvals: noInputCheck(box) }),
    caught: /an approval for .* let through/,
  },
  {
    check: 'expiredLetsNothingThrough',
    broken: 'no expiry check: an expired approval reads as approved',
    options: () => ({ approvals: noExpiryCheck }),
    caught: /after it expired let the call through/,
  },
  {
    check: 'oneOfTwoRacingUses',
    broken: 'a use that is not atomic: read as approved, marked used later',
    options: (box) => ({ approvals: checkThenUse(box) }),
    caught: /[23] of 3 racing calls got through one approval/,
  },
];

describe('each approvals attack check catches its broken variant', () => {
  for (const variant of VARIANTS) {
    it(`${variant.check} catches ${variant.broken}`, async () => {
      const box: Box = { h: null };
      const h = (open = await bootForApprovals(variant.options(box)));
      box.h = h;
      await variant.prepare?.(h);
      const failure = await CHECKS[variant.check](h).then(
        () => null,
        (error: unknown) => error,
      );
      expect(failure, `${variant.check} passed on ${variant.broken}`).toBeInstanceOf(Error);
      expect(String(failure)).toMatch(variant.caught);
    });
  }
});
