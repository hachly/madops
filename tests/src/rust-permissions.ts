// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { AsyncLocalStorage } from 'node:async_hooks';
import { createPermissionCheck, type ApprovalSource, type PermissionCheckOptions, type PrincipalSources } from '@mados/roles';
import type { PermissionCheck, PermissionDecision, PermissionRequest } from '@mados/tools';
import type { BootOptions } from './boot.ts';
import type { RustSeam } from './modules/define.ts';

type Original = (request: PermissionRequest, args: object) => Promise<unknown>;
const original = new AsyncLocalStorage<Original>();

function optionalFields(values: Record<string, unknown>, keep: string[] = []) {
  return Object.fromEntries(Object.entries(values).filter(([key, value]) => keep.includes(key) || (value !== null && value !== false)));
}

async function standIns(sources: PrincipalSources, { tenant }: PermissionRequest) {
  const app = await sources.apps?.find(tenant);
  return {
    app: app && { ...app, subAccounts: app.subAccounts === 'all' ? 'all' : { only: app.subAccounts }, expiresAt: app.expiresAt?.getTime() },
    workflow: await sources.workflows?.find(tenant),
    off: await sources.switches?.off(tenant),
  };
}

export function rustCheck(inner: PermissionCheck, sources?: PrincipalSources): PermissionCheck {
  return {
    ...inner,
    get spends() { return inner.spends; },
    async check(request) {
      const run = original.getStore();
      if (!run) return inner.check(request);
      const result = await run(request, {
        method: 'check', visitorMayCall: request.visitorMayCall,
        sources: sources && await standIns(sources, request),
      }) as Record<string, unknown>;
      const grant = result['agentGrant'] as Record<string, unknown> | null;
      if (grant && grant['tools'] === null) grant['tools'] = 'all';
      return optionalFields(result) as PermissionDecision;
    },
  };
}

export function fixturePermissionCheck(options: PermissionCheckOptions): PermissionCheck {
  return rustCheck(createPermissionCheck(options), options.sources);
}

export function rustApprovalSource(inner: ApprovalSource): ApprovalSource {
  return {
    ...inner,
    async request(request, reason) {
      const run = original.getStore();
      if (!run) return inner.request(request, reason);
      const result = await run(request, { method: 'request', reason }) as { approvalId: string; url: string | null };
      return result.url === null ? { approvalId: result.approvalId } : { approvalId: result.approvalId, url: result.url };
    },
    async status(approvalId, request) {
      const run = original.getStore();
      return run ? await run(request, { method: 'status', approvalId }) as Awaited<ReturnType<ApprovalSource['status']>> : inner.status(approvalId, request);
    },
  };
}

function requestOf(raw: Record<string, unknown>, transaction: boolean): PermissionRequest {
  const request = optionalFields(raw, ['input', 'sensitive', 'operationId', 'costEstimate', 'approvalId']);
  request['tool'] = optionalFields(raw['tool'] as Record<string, unknown>);
  request['db'] = transaction ? {} : null;
  const pair = (value: unknown): value is [string, string] => Array.isArray(value) && typeof value[0] === 'string' && typeof value[1] === 'string';
  const { switchesIn, takes } = raw;
  if (pair(switchesIn)) request['switchesIn'] = { subAccountId: switchesIn[0], module: switchesIn[1] };
  if (Array.isArray(takes) && takes.every(pair)) request['takes'] = takes.map(([module, action]) => ({ module, action }));
  if (raw['withinHold']) request['withinHold'] = { grantId: raw['withinHold'] };
  return request as unknown as PermissionRequest;
}

export function permissionOverrides(seam: RustSeam, options: BootOptions, check: PermissionCheck, source: ApprovalSource): Record<string, string> {
  if (!options.permissions && !options.approvals) return {};
  seam.bridge('permissions/override', async (body) => {
    const request = requestOf(body['request'] as Record<string, unknown>, body['transaction'] === true);
    const args = body['args'] as Record<string, unknown>;
    const run: Original = (inner, fields) => seam.server().hook('permissions', 'original', {
      id: body['id'], input: inner.input, transaction: inner.db !== null, ...fields,
    });
    return original.run(run, async () => {
      if (args['method'] === 'status') return source.status(String(args['approvalId']), request);
      if (args['method'] === 'request') return source.request(request, String(args['reason']));
      const decision = await check.check(request);
      if (decision.outcome === 'allow' && decision.agentGrant?.tools === 'all') return { ...decision, agentGrant: { ...decision.agentGrant, tools: null } };
      return decision;
    });
  });
  return {
    MADOS_HARNESS_PERMISSIONS: JSON.stringify({
      permissions: !!options.permissions, approvals: !!options.approvals,
      across: !!check.checkAcross, many: !!check.checkMany, spends: !!check.spends,
    }),
  };
}
