// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { TenantAccessError, type TenantDatabase, type TenantTransaction } from '@mados/db';
import { actingUserOf, actsForAUser, operatorOnDuty, type PrincipalKind, type TenantContext } from '@mados/shared';
import type { ClientBase } from 'pg';
import { OPERATOR_OWN_MODULES, SEES_EVERYTHING, SEES_NOTHING, rightInWords, type AccountStanding, type PermissionCheck, type PermissionDecision, type PermissionRequest, type RecordVisibility, type RoleAction } from '@mados/tools';
import { allows, type Role } from './rights.ts';
import type { AgentGrant, PrincipalSources, WorkflowIdentity } from './sources.ts';
import { accountKindIn, findRole, findRoleIn, linkedCustomRecordsIn, placeStandingIn, reachableNamesIn, recordsTouchedIn, userAccessAcrossIn, userAccessIn, userReachesIn, type Standing } from './store.ts';

export const STALE_PERMISSIONS =
  'Your permissions changed since this session started. Get a fresh session and call again.';

export const LIVE_AGENT_NEVER: readonly RoleAction[] = ['export', 'delete', 'refund', 'publish', 'manage-settings'];
export const MEMBER_ACTIONS: readonly RoleAction[] = ['view', 'create', 'edit', 'delete'];
export const VISITOR_ACTIONS: readonly RoleAction[] = ['view', 'create'];
export const VISITOR_OWN_ACTIONS: readonly RoleAction[] = ['edit'];
export const VISITOR_PROVEN_ACTIONS: readonly RoleAction[] = ['edit', 'delete'];
export const IMPORT_ACTIONS: readonly RoleAction[] = ['view', 'create', 'edit'];
export const OPERATOR_ACTIONS: Readonly<Record<'read' | 'change', readonly RoleAction[]>> = {
  read: ['view'],
  change: ['view', 'create', 'edit', 'delete'],
};

export interface PermissionCheckOptions {
  db: TenantDatabase;
  sources?: PrincipalSources;
  now?: () => number;
}

const ALLOW: PermissionDecision = { outcome: 'allow' };

const SUSPENDED_STOP: ReadonlySet<PrincipalKind> = new Set<PrincipalKind>(['user', 'connected-assistant', 'in-app-assistant', 'routine', 'app', 'workflow', 'workflow-ai-step', 'live-ai-agent', 'import']);
const CLOSED_OWNER_TOOLS: ReadonlySet<string> = new Set(['accounts.state.get', 'accounts.reopen', 'accounts.close', 'activity-log.undo', 'data-exports.start', 'data-exports.get']);
const CLOSED_OWNER_READS: readonly string[] = ['billing.', 'wallet.'];

function closedOwnerMay(request: PermissionRequest): boolean {
  const outer = request.via?.[0];
  if (outer !== undefined && CLOSED_OWNER_TOOLS.has(outer)) return true;
  if (CLOSED_OWNER_TOOLS.has(request.tool.name)) return true;
  return request.tool.actionClass === 'read' && CLOSED_OWNER_READS.some((prefix) => request.tool.name.startsWith(prefix));
}

function clientPlanRecovery(request: PermissionRequest): boolean {
  if (request.tenant.principal.kind !== 'user') return false;
  const via = request.via ?? [];
  if (via.length === 0) return request.tool.name === 'client-plans.subscription.get' || request.tool.name === 'client-plans.restart';
  const invoked = request.tool.invokedName ?? request.tool.name;
  return via.length === 1 && via[0] === 'client-plans.restart'
    && (invoked === 'brands.theme.get' || invoked === 'payments.subscription-checkouts.start' || invoked === 'payments.subscription-checkouts.expired');
}

const BILLING_TOOLS = 'billing.';
const SUSPENDED_STILL: ReadonlySet<string> = new Set(['wallet.topups.create', 'wallet.client-topups.create', 'phone-numbers.release', 'a2p-campaigns.delete']);

const SINGLE_BUSINESS_REFUSAL =
  "This is for agencies, and this Account is a single business's own. To serve clients as an agency, its Owner switches the Account to an agency in Settings › Account and billing (accounts.agency.switch).";

function sees(role: Role, viewerId: string | null): RecordVisibility {
  return { viewerId, onlyAssigned: role.onlyAssigned, hiddenFields: [...role.hiddenFields] };
}


function limitedTo(decision: PermissionDecision, visibility: RecordVisibility): PermissionDecision {
  if (decision.outcome !== 'allow') return decision;
  return decision.replayOnly === true ? { outcome: 'allow', visibility, replayOnly: true } : { outcome: 'allow', visibility };
}

function refuse(reason: string, standing?: AccountStanding): PermissionDecision {
  return { outcome: 'deny', reason, as: 'forbidden', ...(standing === undefined ? {} : { standing }) };
}

function listCovers(tools: 'all' | readonly string[], request: PermissionRequest): boolean {
  const { tool } = request;
  if (tools === 'all' || tools.includes(tool.name)) return true;
  return tool.actionClass === 'read' && (tool.partOf ?? []).some((name) => tools.includes(name));
}

const RECORD_TOOL = /^(contacts|companies|opportunities|tasks|projects|tickets|records|custom-objects\.records)\./;

function ownAction(request: PermissionRequest): boolean {
  return (request.tool.partOf?.length ?? 0) === 0 && !(request.via ?? []).includes(request.tool.name);
}

const UUID_TEXT = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export function idsIn(input: unknown): string[] {
  const out = new Set<string>();
  const walk = (value: unknown, depth: number): void => {
    if (out.size >= 500 || depth > 8) return;
    if (typeof value === 'string') {
      if (UUID_TEXT.test(value)) out.add(value.toLowerCase());
    } else if (Array.isArray(value)) {
      for (const item of value) walk(item, depth + 1);
    } else if (value !== null && typeof value === 'object') {
      for (const item of Object.values(value)) walk(item, depth + 1);
    }
  };
  walk(input, 0);
  return [...out];
}

function outOfReach(reason: string): PermissionDecision {
  return { outcome: 'deny', reason, as: 'not-found' };
}

type Read<T> = { ok: true; value: T } | { ok: false; decision: PermissionDecision };

type Approved = { micros: number | null } | null;

function covers(subAccounts: 'all' | readonly string[], subAccountId: string | null): boolean {
  if (subAccounts === 'all') return true;
  return subAccountId !== null && subAccounts.includes(subAccountId);
}

function stale(request: PermissionRequest, version: number | null): boolean {
  if (request.queued === true) return version === null;
  return version !== request.tenant.permissionVersion;
}

function right(request: PermissionRequest): string {
  return rightInWords(request.tool.permission.module, request.tool.permission.action);
}

function readOnce<T extends object>(target: T, seen: Map<string, unknown>, path = ''): T {
  return new Proxy(target, {
    get(object, key) {
      const value: unknown = Reflect.get(object, key, object);
      const at = `${path}.${String(key)}`;
      if (typeof value === 'function') {
        return (...args: unknown[]): unknown => {
          const id = `${at}(${JSON.stringify(args)})`;
          if (!seen.has(id)) seen.set(id, Reflect.apply(value, object, args));
          return seen.get(id);
        };
      }
      return value !== null && typeof value === 'object' ? readOnce(value, seen, at) : value;
    },
  });
}

function readsOnce(db: ClientBase): ClientBase {
  const seen = new Map<string, unknown>();
  return new Proxy(db, {
    get(object, key) {
      const value: unknown = Reflect.get(object, key, object);
      if (typeof value !== 'function') return value;
      if (key !== 'query') return (...args: unknown[]): unknown => Reflect.apply(value, object, args);
      return (...args: unknown[]): unknown => {
        const first = args[0];
        const text = typeof first === 'string' ? first : typeof first === 'object' && first !== null && 'text' in first ? String(first.text) : '';
        if (!/^\s*select\b/i.test(text) || typeof args.at(-1) === 'function') return Reflect.apply(value, object, args);
        const id = JSON.stringify(args);
        if (!seen.has(id)) seen.set(id, Reflect.apply(value, object, args));
        return seen.get(id);
      };
    },
  });
}

export function createPermissionCheck(options: PermissionCheckOptions): PermissionCheck {
  const { db } = options;
  const sources = options.sources ?? {};
  const now = options.now ?? Date.now;

  const expired = (at: Date | null): boolean => at !== null && at.getTime() <= now();

  function inTenant<T>(tenant: TenantContext, fn: (tx: TenantTransaction) => Promise<T>): Promise<Read<T>> {
    return entered(() => db.withTenant(tenant, fn));
  }

  function inTenantClient<T>(tenant: TenantContext, fn: (client: ClientBase) => Promise<T>): Promise<Read<T>> {
    return entered(() => db.withTenantClient(tenant, fn));
  }

  async function entered<T>(run: () => Promise<T>): Promise<Read<T>> {
    try {
      return { ok: true, value: await run() };
    } catch (err) {
      if (!(err instanceof TenantAccessError)) throw err;
      if (/outside the reach|is not in this Account|does not exist/.test(err.message)) {
        return { ok: false, decision: outOfReach('Not found.') };
      }
      return { ok: false, decision: refuse(`Refused for this tenant: ${err.message}.`) };
    }
  }

  async function userAccess(request: PermissionRequest, userId: string): Promise<Read<{ version: number | null; role: Role | null; standing: Standing | null }>> {
    const { tenant } = request;
    if (request.db) return { ok: true, value: await userAccessIn(request.db, tenant.subAccountId, userId) };
    return inTenantClient(tenant, (client) => userAccessIn(client, tenant.subAccountId, userId));
  }

  function standingRefusal(request: PermissionRequest, standing: Standing | null): PermissionDecision | null {
    if (!standing) return null;
    const sub = request.tenant.subAccountId === null ? null : standing.subAccount;
    const event = request.tenant.principal.kind === 'provider';
    const settling = request.tenant.principal.kind === 'system' && request.tool.settles === true;
    if (sub?.deleted && !event && !settling) return outOfReach('Not found.');
    const closedAccountJob = request.tenant.principal.kind === 'system' && request.tenant.subAccountId === null;
    if (standing.closed && !standing.accountOwner && !closedAccountJob) {
      return refuse(`${standing.accountName} is closed, so its staff are signed out. Its Owner can reopen it.`, { kind: 'account-closed' });
    }
    if (standing.closed && standing.accountOwner && !closedOwnerMay(request)) {
      return refuse(`${standing.accountName} is closed: until it is reopened, its Owner can only reopen it, export its data and read its billing and Wallet.`, { kind: 'account-closed' });
    }
    const pausedPurge = request.tenant.principal.kind === 'system' && request.tool.purges === true;
    if (sub?.paused && !standing.accountStaff && !pausedPurge && !event && !settling && !clientPlanRecovery(request)) {
      return refuse(`${sub.name} is paused, so its staff are signed out until its Account resumes it.`);
    }
    return suspendedRefusal(request, standing);
  }

  function suspendedRefusal(request: PermissionRequest, standing: Standing): PermissionDecision | null {
    if (standing.suspended === null || !SUSPENDED_STOP.has(request.tenant.principal.kind)) return null;
    if (request.tool.name.startsWith(BILLING_TOOLS) || SUSPENDED_STILL.has(request.tool.name)) return null;
    if (!standing.accountStaff) return refuse('This service is unavailable right now.', { kind: 'service-unavailable' });
    return refuse(
      standing.suspended === 'unpaid'
        ? `${standing.accountName} is suspended until its open invoice is paid: pay it in billing, or add a new card there, and everything works again at once.`
        : `${standing.accountName}'s Plan has ended, so it is suspended until a Plan is started again in billing. Nothing was deleted.`,
      { kind: 'account-suspended', why: standing.suspended === 'unpaid' ? 'unpaid' : 'plan-ended' },
    );
  }

  async function placeRefusal(request: PermissionRequest): Promise<PermissionDecision | null> {
    const { db: call, tenant } = request;
    if (call) return standingRefusal(request, await placeStandingIn(call, tenant.subAccountId));
    const read = await inTenantClient(tenant, (client) => placeStandingIn(client, tenant.subAccountId));
    return read.ok ? standingRefusal(request, read.value) : null;
  }

  async function outOfTheirReach(request: PermissionRequest, userId: string): Promise<boolean> {
    const here = request.tenant.subAccountId;
    if (request.forAnother !== true || here === null) return false;
    return request.db === null || !(await userReachesIn(request.db, userId, here));
  }

  async function noRole(request: PermissionRequest): Promise<PermissionDecision> {
    const atAccount = request.tenant.subAccountId === null;
    const here = atAccount ? 'at Account level' : 'in this Sub-account';
    const reach = atAccount && request.db ? await reachableNamesIn(request.db, 10) : { names: [], more: false };
    if (reach.names.length === 0) return refuse(`You have no Role ${here}.`);
    const list = reach.more ? `${reach.names.join(', ')} and others` : reach.names.join(', ');
    return refuse(`You have no Role ${here}. You can work in ${list}: open ${reach.names.length === 1 ? 'it' : 'one of them'} instead.`);
  }

  async function roleAccess(request: PermissionRequest, ref: Parameters<typeof findRole>[1]): Promise<Read<Role | null>> {
    if (request.db) return { ok: true, value: await findRoleIn(request.db, ref) };
    return inTenant(request.tenant, (tx) => findRole(tx, ref));
  }

  async function needsPerson(request: PermissionRequest, reason: string): Promise<PermissionDecision> {
    const approvals = sources.approvals;
    if (!approvals) return refuse(`${reason} Approvals are not available, so it is refused.`);
    if (request.approvalId !== null) {
      const status = await approvals.status(request.approvalId, request);
      if (status === 'approved') return ALLOW;
      if (status === 'used-by-this-operation') return { outcome: 'allow', replayOnly: true };
      if (status === 'pending') {
        return { outcome: 'approval-required', approvalId: request.approvalId, reason: 'A person has not decided yet.' };
      }
      if (status === 'declined') {
        const decided = await approvals.decision?.(request.approvalId, request);
        return refuse(`${decided?.decidedBy ?? 'A person'} declined approval ${request.approvalId}${decided?.reason ? `: ${decided.reason}` : ''}.`);
      }
      if (status === 'expired') return refuse(`Approval ${request.approvalId} expired before anyone decided it.`);
      if (status !== 'outgrown') return refuse(`Approval ${request.approvalId} is not for this action.`);
    }
    const filed = await approvals.request(request, reason);
    return filed.url === undefined
      ? { outcome: 'approval-required', approvalId: filed.approvalId, reason }
      : { outcome: 'approval-required', approvalId: filed.approvalId, url: filed.url, reason };
  }

  const approvedByPerson = (request: PermissionRequest, decision: PermissionDecision): boolean =>
    request.approvalId !== null && decision.outcome === 'allow' && decision.replayOnly !== true;

  async function approvalOf(request: PermissionRequest, decision: PermissionDecision): Promise<Approved> {
    if (!approvedByPerson(request, decision) || request.approvalId === null) return null;
    const read = await sources.approvals?.approvedMicros?.(request.approvalId, request);
    return { micros: read === undefined ? (request.costEstimate?.amountMicros ?? null) : read };
  }

  async function leftOf(tenant: TenantContext, grant: { id: string; spendingLeftMicros: number | null }, forApproval: string | undefined): Promise<number | null> {
    if (grant.spendingLeftMicros === null) return null;
    const spent = (await sources.grants?.spends?.spent(tenant, grant.id, forApproval)) ?? 0;
    return grant.spendingLeftMicros - spent;
  }

  function costOnCap(request: PermissionRequest, grantId: string): number | null {
    const cost = request.costEstimate;
    if (!cost || request.withinHold?.grantId === grantId) return null;
    return cost.amountMicros;
  }

  async function pastCap(request: PermissionRequest, grantId: string, reason: string): Promise<{ decision: PermissionDecision; approved: Approved }> {
    const decision = await needsPerson(request, reason);
    const approved = approvedByPerson(request, decision);
    const spends = sources.grants?.spends;
    if (approved && request.approvalId !== null && spends !== undefined) {
      await spends.raise({ tenant: request.tenant, db: request.db, grantId, approvalId: request.approvalId });
    }
    return { decision, approved: await approvalOf(request, decision) };
  }

  function spending(decision: PermissionDecision, request: PermissionRequest, grant: { id: string; spendingLeftMicros: number | null }, approved: Approved): PermissionDecision {
    if (decision.outcome !== 'allow' || decision.replayOnly === true || request.tool.actionClass === 'read') return decision;
    const ceiling =
      approved === null
        ? {}
        : { approved: true as const, ...(approved.micros === null ? {} : { approvedMicros: approved.micros }) };
    const forApproval = request.forApproval ?? (approved !== null && request.approvalId !== null ? request.approvalId : undefined);
    return { ...decision, spends: { grantId: grant.id, capMicros: grant.spendingLeftMicros, ...ceiling, ...(forApproval === undefined ? {} : { forApproval }) } };
  }

  type Access = Awaited<ReturnType<typeof userAccess>>;

  async function forUser(request: PermissionRequest, prepared?: Access): Promise<PermissionDecision> {
    const { tenant } = request;
    if (tenant.principal.onBehalfOf !== undefined) return refuse('A User acts only for themselves.');
    if (await outOfTheirReach(request, tenant.principal.id)) return outOfReach('Not found.');
    const access = prepared ?? await userAccess(request, tenant.principal.id);
    if (!access.ok) return access.decision;
    return userDecision(request, access.value);
  }

  async function userDecision(request: PermissionRequest, access: { version: number | null; role: Role | null; standing: Standing | null }): Promise<PermissionDecision> {
    const { tenant } = request;
    const { permission } = request.tool;
    const { version, role, standing } = access;
    if (stale(request, version)) return refuse(STALE_PERMISSIONS);
    const stands = standingRefusal(request, standing);
    if (stands) return stands;
    if (request.tool.callerOwn === true) return limitedTo(ALLOW, SEES_NOTHING);
    if (!role) return noRole(request);
    if (request.tool.anyRole !== true && !allows(role, permission.module, permission.action)) return refuse(`Your Role does not allow you to ${right(request)}.`);
    if (request.sensitive && request.throughCode !== undefined) {
      return limitedTo(await needsPerson(request, request.reason ?? 'This is a sensitive action, so a person must approve it before code acting for you takes it.'), sees(role, tenant.principal.id));
    }
    return limitedTo(ALLOW, sees(role, tenant.principal.id));
  }

  async function forInternalAgent(request: PermissionRequest): Promise<PermissionDecision> {
    const { tenant, tool } = request;
    const sponsorId = tenant.principal.onBehalfOf;
    if (sponsorId === undefined) return refuse('An agent must act for a User.');
    const grant = (await sources.grants?.find(tenant)) ?? null;
    if (!grant) return refuse('This agent has no Grant here.');
    if (grant.revoked) return refuse(`Grant ${grant.id} was revoked.`);
    if (expired(grant.expiresAt)) return refuse(`Grant ${grant.id} expired. Its User must reconnect the agent.`);
    if (grant.sponsorId !== sponsorId) return refuse(`Grant ${grant.id} belongs to another User.`);
    const ownRead = tool.listsPlaces === true || tool.callerOwn === true;
    const places = tenant.subAccountId === null && grant.subAccounts !== 'all' && (ownRead || tool.reportsOnPlaces === true) ? grant.subAccounts : null;
    if (places === null && !covers(grant.subAccounts, tenant.subAccountId)) return outOfReach('Not found.');
    if (await outOfTheirReach(request, sponsorId)) return outOfReach('Not found.');
    if (!listCovers(grant.tools, request)) {
      return refuse(`Grant ${grant.id} does not include ${tool.name}.`);
    }
    const access = await userAccess(request, sponsorId);
    if (!access.ok) return access.decision;
    const { version, role, standing } = access.value;
    if (stale(request, version)) return refuse(STALE_PERMISSIONS);
    const stands = standingRefusal(request, standing);
    if (stands) return stands;
    const callerOwn = tool.callerOwn === true;
    const namedReport = places !== null && tool.reportsOnPlaces === true;
    if (!ownRead && !namedReport && (!role || (tool.anyRole !== true && !allows(role, tool.permission.module, tool.permission.action)))) {
      return refuse(`The User this agent acts for may not ${right(request)}.`);
    }
    const visibility = { ...(callerOwn || !role ? SEES_NOTHING : sees(role, sponsorId)), ...(places === null ? {} : { subAccounts: places }) };
    const claimed = (decision: PermissionDecision, approved: Approved = null): PermissionDecision =>
      spending(decision.outcome === 'allow' ? { ...decision, agentGrant: { id: grant.id, tools: grant.tools } } : decision, request, grant, approved);
    const cost = costOnCap(request, grant.id);
    const left = cost !== null ? await leftOf(tenant, grant, request.forApproval) : null;
    if (cost !== null && left !== null && cost > left) {
      const asked = await pastCap(request, grant.id, 'This costs more than this agent has left under its spending cap, so a person must approve it.');
      return claimed(limitedTo(asked.decision, visibility), asked.approved);
    }
    if (request.sensitive) {
      const decision = await needsPerson(request, request.reason ?? 'This is a sensitive action, so a person must approve it.');
      return claimed(limitedTo(decision, visibility), await approvalOf(request, decision));
    }
    return claimed(limitedTo(ALLOW, visibility));
  }

  function roleCapped(request: PermissionRequest, role: Read<Role | null>, gone: string, narrowed: string | null, viewerId: string | null = null): PermissionDecision {
    if (!role.ok) return role.decision;
    const found = role.value;
    if (!found || found.deleted) return refuse(gone);
    if (stale(request, found.version)) return refuse(STALE_PERMISSIONS);
    if (narrowed !== null && request.tool.anyRole !== true && !allows(found, request.tool.permission.module, request.tool.permission.action)) return refuse(narrowed);
    return limitedTo(ALLOW, sees(found, viewerId));
  }

  async function forApp(request: PermissionRequest): Promise<PermissionDecision> {
    const { tenant, tool } = request;
    const app = (await sources.apps?.find(tenant)) ?? null;
    if (!app) return refuse('This App is not installed here.');
    if (app.revoked) return refuse('This App was revoked.');
    if (expired(app.expiresAt)) return refuse("This App's key expired.");
    if (!covers(app.subAccounts, tenant.subAccountId)) return outOfReach('Not found.');
    if (tool.callerOwn === true) {
      const capped = roleCapped(request, await roleAccess(request, app.installerRole), 'The Role that capped this App was deleted. An Admin must approve the App again.', null);
      return limitedTo(capped, SEES_NOTHING);
    }
    const own = tool.appOwn === true;
    if (own && request.sensitive) return refuse(`${tool.name} is a sensitive action, which an App never takes on its own settings.`);
    if (!own && !app.scopes[tool.permission.module]?.includes(tool.permission.action)) {
      return refuse(`The App's scopes do not include ${tool.permission.module}.${tool.permission.action} (${right(request)}).`);
    }
    const kind = request.sensitiveKind;
    if (request.sensitive && !app.sensitiveTools.includes(tool.name) && !(kind !== undefined && app.sensitiveKinds?.includes(kind))) {
      return refuse(
        kind === undefined
          ? `${tool.name} is a sensitive action; the App needs a scope for it, approved by name.`
          : `${tool.name} is a sensitive action here (${kind.replaceAll('-', ' ')}); the App needs the sensitive.${kind} scope, approved by name.`,
      );
    }
    const capped = roleCapped(
      request,
      await roleAccess(request, app.installerRole),
      'The Role that capped this App was deleted. An Admin must approve the App again.',
      own ? null : `The Role that caps this App no longer allows it to ${right(request)}. An Admin must approve the App again.`,
    );
    if (capped.outcome !== 'allow' || app.placeRole === undefined) return capped;
    const here = await roleAccess(request, app.placeRole);
    if (!here.ok) return here.decision;
    const role = here.value;
    if (!role || role.deleted) return refuse('The Role its approver holds here was deleted, so this App does nothing here.');
    if (!own && request.tool.anyRole !== true && !allows(role, request.tool.permission.module, request.tool.permission.action)) {
      return refuse(`The Role its approver holds here does not allow them to ${right(request)}, so neither may this App.`);
    }
    const seen = capped.visibility ?? SEES_NOTHING;
    return limitedTo(capped, { ...seen, onlyAssigned: seen.onlyAssigned || role.onlyAssigned, hiddenFields: [...new Set([...seen.hiddenFields, ...role.hiddenFields])] });
  }

  async function forWorkflow(request: PermissionRequest): Promise<PermissionDecision> {
    const { tenant } = request;
    const workflow = (await sources.workflows?.find(tenant)) ?? null;
    if (!workflow) return refuse('This workflow is not published here.');
    if (workflow.subAccountId !== tenant.subAccountId) return outOfReach('Not found.');
    const capped = roleCapped(
      request,
      await roleAccess(request, workflow.publisherRole),
      "The publisher's Role was deleted. An Admin must publish the workflow again.",
      `The publisher's Role no longer allows the workflow to ${right(request)}. An Admin must publish the workflow again.`,
      workflow.publisherUserId ?? null,
    );
    const copy = tenant.workflowContactCopy;
    if (!copy || capped.outcome !== 'allow') return workflow.grant && capped.outcome === 'allow' ? underPublisherGrant(request, workflow.grant, capped) : capped;
    if (request.tool.name === 'workflows.steps.copy-contact') return capped;
    const publisher = tenant.principal.onBehalfOf;
    if (!publisher || publisher !== workflow.publisherUserId) return outOfReach('Not found.');
    if (tenant.subAccountId !== null && tenant.subAccountId !== copy.sourceBusinessId && tenant.subAccountId !== copy.destinationBusinessId) return outOfReach('Not found.');
    const live = await forUser({ ...request, queued: true, tenant: { ...tenant, principal: { kind: 'user', id: publisher } } });
    if (live.outcome !== 'allow') return live;
    const published = capped.visibility ?? SEES_NOTHING;
    const current = live.visibility ?? SEES_NOTHING;
    const allowed = { ...capped, visibility: {
      ...published, viewerId: publisher, onlyAssigned: published.onlyAssigned || current.onlyAssigned,
      hiddenFields: [...new Set([...published.hiddenFields, ...current.hiddenFields])],
    } };
    return workflow.grant ? underPublisherGrant(request, workflow.grant, allowed) : allowed;
  }

  async function underPublisherGrant(request: PermissionRequest, publisher: NonNullable<WorkflowIdentity['grant']>, capped: PermissionDecision): Promise<PermissionDecision> {
    const { tenant, tool } = request;
    const again = 'A person must publish the workflow again.';
    const grant = await publisherGrant(tenant, publisher);
    const acting = (request.via?.length ?? 0) > 0 || request.asked === true || request.queued === true;
    if (!acting) return grant && capped.outcome === 'allow' ? { ...capped, grantId: grant.id } : capped;
    if (!grant) return refuse(`The Grant this workflow was published on is gone. ${again}`);
    if (grant.revoked) return refuse(`Grant ${grant.id}, which this workflow was published on, was revoked. ${again}`);
    if (expired(grant.expiresAt)) return refuse(`Grant ${grant.id}, which this workflow was published on, expired. ${again}`);
    if (grant.sponsorId !== publisher.sponsorId) return refuse(`Grant ${grant.id} belongs to another User. ${again}`);
    if (!covers(grant.subAccounts, tenant.subAccountId)) return outOfReach('Not found.');
    if (request.asked !== true && !listCovers(grant.tools, request)) {
      return refuse(`Grant ${grant.id}, which this workflow was published on, does not include ${tool.name}.`);
    }
    const named = (decision: PermissionDecision, approved: Approved = null): PermissionDecision =>
      spending(decision.outcome === 'allow' ? { ...decision, grantId: grant.id } : decision, request, grant, approved);
    if (request.sensitive) {
      const visibility = capped.outcome === 'allow' ? (capped.visibility ?? SEES_NOTHING) : SEES_NOTHING;
      const decision = await needsPerson(request, request.reason ?? 'This is a sensitive action in a workflow an agent published, so a person must approve it.');
      return named(limitedTo(decision, visibility), await approvalOf(request, decision));
    }
    const run = await heldToRun(request, capped.outcome === 'allow' ? (capped.visibility ?? SEES_NOTHING) : SEES_NOTHING, { grantId: grant.id }, 'a workflow an agent published');
    if (run.waits) return named(run.waits);
    const { visibility } = run;
    const cost = costOnCap(request, grant.id);
    const left = cost !== null ? await leftOf(tenant, grant, request.forApproval) : null;
    if (cost !== null && left !== null && cost > left) {
      const asked = await pastCap(request, grant.id, 'This costs more than the agent that published this workflow has left under its spending cap, so a person must approve it.');
      return named(limitedTo(asked.decision, visibility), asked.approved);
    }
    return named(limitedTo(capped, visibility));
  }

  async function forWorkflowAiStep(request: PermissionRequest): Promise<PermissionDecision> {
    const { tenant, tool } = request;
    const step = (await sources.workflowAiSteps?.find(tenant)) ?? null;
    if (!step) return refuse('This workflow AI step is not published here.');
    const { workflow, grant } = step;
    if (workflow.subAccountId !== tenant.subAccountId) return outOfReach('Not found.');
    if (grant.revoked) return refuse(`Grant ${grant.id} was revoked.`);
    if (expired(grant.expiresAt)) return refuse(`Grant ${grant.id} expired. A person must publish the workflow again.`);
    if (!covers(grant.subAccounts, tenant.subAccountId)) return outOfReach('Not found.');
    if (!listCovers(grant.tools, request)) {
      return refuse(`Grant ${grant.id} does not include ${tool.name}.`);
    }
    const capped = roleCapped(
      request,
      await roleAccess(request, workflow.publisherRole),
      "The publisher's Role was deleted. An Admin must publish the workflow again.",
      `The publisher's Role no longer allows the workflow to ${right(request)}. An Admin must publish the workflow again.`,
      workflow.publisherUserId ?? null,
    );
    if (capped.outcome !== 'allow') return capped;
    if (request.sensitive) {
      const decision = await needsPerson(request, request.reason ?? 'This is a sensitive action, so a person must approve it.');
      return spending(limitedTo(decision, capped.visibility ?? SEES_NOTHING), request, grant, await approvalOf(request, decision));
    }
    const published = workflow.grant ? { grantId: (await publisherGrant(tenant, workflow.grant))?.id ?? null } : undefined;
    const run = await heldToRun(request, capped.visibility ?? SEES_NOTHING, published, 'this workflow AI step');
    if (run.waits) return run.waits;
    const { visibility } = run;
    const cost = costOnCap(request, grant.id);
    const left = cost !== null ? await leftOf(tenant, grant, request.forApproval) : null;
    if (cost !== null && left !== null && cost > left) {
      const asked = await pastCap(request, grant.id, 'This costs more than the agent that published this workflow has left under its spending cap, so a person must approve it.');
      return spending(limitedTo(asked.decision, visibility), request, grant, asked.approved);
    }
    return spending(limitedTo(capped, visibility), request, grant, null);
  }

  async function publisherGrant(tenant: TenantContext, publisher: NonNullable<WorkflowIdentity['grant']>): Promise<AgentGrant | null> {
    if (publisher.sponsorId === null) return null;
    const agent = { ...tenant, principal: { kind: publisher.kind, id: publisher.id, onBehalfOf: publisher.sponsorId } };
    if (publisher.kind === 'workflow-ai-step') {
      const step = (await sources.workflowAiSteps?.find(agent)) ?? null;
      const sponsorId = step?.workflow.publisherUserId ?? null;
      return step && sponsorId !== null ? { ...step.grant, sponsorId } : null;
    }
    return (await sources.grants?.find(agent)) ?? null;
  }

  async function heldToRun(
    request: PermissionRequest,
    visibility: RecordVisibility,
    published: { grantId: string | null } | undefined,
    who: string,
  ): Promise<{ waits?: PermissionDecision; visibility: RecordVisibility }> {
    const run = request.tenant.startedOn;
    if (run === undefined || !sources.sendLimits || !ownAction(request) || request.asked === true) return { visibility };
    const grantGone = published !== undefined && published.grantId === null;
    if (!grantGone && !(await sources.sendLimits.on(request.tenant, published?.grantId ?? undefined))) return { visibility };
    const { tool } = request;
    const touched = request.db ? await recordsTouchedIn(request.db, idsIn(request.input)) : [];
    const others = touched.filter((id) => id !== run.recordId);
    const linked = tool.actionClass === 'read' && request.db && others.length > 0 ? await linkedCustomRecordsIn(request.db, others, [run.recordId]) : new Set<string>();
    if (others.some((id) => !linked.has(id)) || (RECORD_TOOL.test(tool.name) && touched.length === 0)) {
      const reason = `The Send limit is on, so ${who} reads and changes only the Record its run started on; this action on any other Record waits for a person to approve it.`;
      return { waits: limitedTo(await needsPerson(request, reason), visibility), visibility };
    }
    return { visibility: tool.actionClass === 'read' ? { ...visibility, viewerId: null, onlyAssigned: true, recordIds: [run.recordId] } : visibility };
  }

  async function forLiveAgent(request: PermissionRequest): Promise<PermissionDecision> {
    const { tenant, tool } = request;
    if (tenant.subAccountId === null) return refuse('A Live AI agent works only in its own Sub-account.');
    if (request.sensitive) return refuse('Live AI agents never take sensitive actions.');
    if (LIVE_AGENT_NEVER.includes(tool.permission.action)) {
      return refuse(`Live AI agents may never ${tool.permission.action.replace('-', ' ')}.`);
    }
    const agent = (await sources.liveAgents?.find(tenant)) ?? null;
    if (!agent) return refuse('This Live AI agent does not exist here.');
    if (agent.subAccountId !== tenant.subAccountId) return outOfReach('Not found.');
    if (stale(request, agent.permissionVersion)) return refuse(STALE_PERMISSIONS);
    if (!listCovers(agent.tools, request)) return refuse(`${tool.name} is not on this agent's tool list.`);
    return limitedTo(ALLOW, tenant.talkingTo === undefined ? SEES_NOTHING : { ...SEES_NOTHING, recordIds: [tenant.talkingTo] });
  }

  async function forOperator(request: PermissionRequest): Promise<PermissionDecision> {
    const { tenant, tool } = request;
    if (request.sensitive) return refuse('Operators do not take sensitive actions in customer data.');
    if (tool.operatorOwn === true) {
      if ((await sources.operators?.installOwn?.(tenant.accountId)) === true) return limitedTo(ALLOW, SEES_NOTHING);
      return refuse("An Operator takes this only in the install's own Account.");
    }
    if (OPERATOR_OWN_MODULES.includes(tool.permission.module)) return limitedTo(ALLOW, SEES_NOTHING);
    const stands = await placeRefusal(request);
    if (stands) return stands;
    const access = (await sources.operators?.find(tenant)) ?? null;
    if (!access) return refuse("An Operator reaches a customer's data only with that customer's approval.");
    if (access.revoked) return refuse('The customer revoked this access.');
    if (expired(access.expiresAt)) return refuse('This access has ended.');
    if (tenant.subAccountId !== null && !access.subAccountIds.includes(tenant.subAccountId)) {
      return refuse('The customer did not approve access to this Sub-account.');
    }
    if (tenant.subAccountId === null && access.coversAccount !== true) {
      return refuse("The customer approved access to chosen Sub-accounts, not to the Account's own data.");
    }
    if (stale(request, access.permissionVersion)) return refuse(STALE_PERMISSIONS);
    const read = access.mode === 'read';
    if ((read && tool.actionClass !== 'read') || !OPERATOR_ACTIONS[access.mode].includes(tool.permission.action)) {
      return refuse(`The customer approved ${read ? 'read' : 'change'} access, which does not let you ${right(request)}.`);
    }
    return limitedTo(ALLOW, SEES_EVERYTHING);
  }

  async function forImport(request: PermissionRequest): Promise<PermissionDecision> {
    const { tenant, tool } = request;
    if (tenant.subAccountId === null) return refuse('An import writes into one Sub-account.');
    const job = (await sources.imports?.find(tenant)) ?? null;
    if (!job?.running) return refuse('No import is running here.');
    if (job.subAccountId !== tenant.subAccountId) return outOfReach('Not found.');
    if (stale(request, job.permissionVersion)) return refuse(STALE_PERMISSIONS);
    const history = tool.history === true;
    if (
      request.sensitive ||
      request.costEstimate !== null ||
      (!history && (tool.actionClass === 'irreversible' || !IMPORT_ACTIONS.includes(tool.permission.action)))
    ) {
      return refuse('An import writes history only: it never sends, charges, deletes or changes settings.');
    }
    return limitedTo(ALLOW, SEES_EVERYTHING);
  }

  async function forMember(request: PermissionRequest): Promise<PermissionDecision> {
    const { tenant, tool } = request;
    if (tenant.subAccountId === null) return refuse('A Member works only in their own portal.');
    const member = (await sources.members?.find(tenant)) ?? null;
    if (!member?.active) return refuse('Not a Member here.');
    if (member.subAccountId !== tenant.subAccountId) return outOfReach('Not found.');
    if (stale(request, member.permissionVersion)) return refuse(STALE_PERMISSIONS);
    if (request.sensitive || !MEMBER_ACTIONS.includes(tool.permission.action)) {
      return refuse(`A Member may not ${right(request)}.`);
    }
    return limitedTo(ALLOW, { viewerId: tenant.principal.id, onlyAssigned: true, hiddenFields: [], recordIds: [tenant.principal.id] });
  }

  function forVisitor(request: PermissionRequest): PermissionDecision {
    if (request.tenant.subAccountId === null) {
      const hostPage = request.tenant.principal.id.startsWith('host:') && ((request.via?.length ?? 0) === 0 || request.visitorMayCall === true);
      if (!hostPage) return refuse('A visitor works only in one Sub-account.');
    }
    if (request.sensitive) return refuse(`A visitor may not ${right(request)}.`);
    if ((request.via?.length ?? 0) > 0) {
      if (request.visitorMayCall !== true) return refuse(`A visitor may not ${right(request)} through ${request.via?.at(-1) ?? 'another tool'}.`);
      return limitedTo(ALLOW, SEES_NOTHING);
    }
    const { action } = request.tool.permission;
    const own = (request.tool.visitorOwnObject === true && VISITOR_OWN_ACTIONS.includes(action)) || (request.tool.visitorProves === true && VISITOR_PROVEN_ACTIONS.includes(action));
    if (!VISITOR_ACTIONS.includes(request.tool.permission.action) && !own) {
      return refuse(`A visitor may not ${right(request)}.`);
    }
    return limitedTo(ALLOW, SEES_NOTHING);
  }

  async function forSystem(request: PermissionRequest): Promise<PermissionDecision> {
    const grantId = request.underGrant;
    if (grantId === undefined) {
      if (request.sensitive) return refuse('A platform job never takes a sensitive action.');
      if (operatorOnDuty(request.tenant.principal) !== null) return limitedTo(ALLOW, SEES_NOTHING);
      return limitedTo(ALLOW, SEES_EVERYTHING);
    }
    const named = (decision: PermissionDecision): PermissionDecision => (decision.outcome === 'allow' ? { ...decision, grantId } : decision);
    if (request.sensitive) {
      const reason = request.reason ?? 'This is a sensitive action in work an agent set up, so a person must approve it.';
      return named(limitedTo(await needsPerson(request, reason), SEES_EVERYTHING));
    }
    return named(limitedTo(ALLOW, SEES_EVERYTHING));
  }

  function forProvider(request: PermissionRequest): PermissionDecision {
    const nested = (request.via?.length ?? 0) > 0;
    if (!nested && request.tool.ingress !== true) return refuse('A provider only posts signed events.');
    if (request.sensitive) return refuse('A provider event never takes a sensitive action.');
    return limitedTo(ALLOW, SEES_EVERYTHING);
  }

  async function ownerRefusal(request: PermissionRequest): Promise<PermissionDecision | null> {
    const { principal } = request.tenant;
    if (principal.kind === 'system' || principal.kind === 'provider') return null;
    const person = actingUserOf(principal) ?? undefined;
    const refused = refuse(`Only an Owner may ${right(request)}, whatever their Role allows.`);
    if (person === undefined) return refused;
    const access = await userAccess(request, person);
    if (!access.ok) return access.decision;
    return access.value.role?.builtIn === 'owner' ? null : refused;
  }

  return {
    async checkAcross(request, subAccountIds) {
      const { tenant, db: call } = request;
      const version = tenant.permissionVersion;
      if (tenant.principal.kind !== 'user' || tenant.principal.onBehalfOf !== undefined || tenant.subAccountId !== null || !call) return null;
      if (!Number.isSafeInteger(version) || version < 1 || request.inCreatedAccount === true || request.tool.owner === true) return null;
      if (request.sensitive || request.asked === true || request.queued === true || request.approvalId !== null || request.costEstimate !== null || request.underGrant !== undefined || request.visitorMayCall === true || request.forAnother === true) return null;
      const switches = sources.switches;
      if (switches && !switches.offAcross) return null;
      const ids = [...new Set(subAccountIds)];
      const accesses = await userAccessAcrossIn(call, ids, tenant.principal.id);
      const offs = switches?.offAcross ? await switches.offAcross(tenant.accountId, ids) : new Map<string, readonly string[]>(ids.map((id): [string, readonly string[]] => [id, []]));
      const { module } = request.tool.permission;
      const out = new Map<string, PermissionDecision>();
      for (const id of ids) {
        const access = accesses.get(id);
        const off = offs.get(id);
        if (!access || !off || access.standing === null) return null;
        if (access.standing.subAccount === null) {
          out.set(id, outOfReach('Not found.'));
          continue;
        }
        if (off.includes(module)) {
          out.set(id, refuse(`${module.charAt(0).toUpperCase()}${module.slice(1).replace(/-/g, ' ')} is switched off in this Sub-account. Its Account can switch it back on.`));
          continue;
        }
        const decision = await userDecision({ ...request, tenant: { ...tenant, subAccountId: id } }, access);
        out.set(id, decision.outcome !== 'allow' || off.length === 0 ? decision : { ...decision, visibility: { ...(decision.visibility ?? SEES_NOTHING), modulesOff: off } });
      }
      return out;
    },
    async check(request) {
      const decision = await checkAll(request);
      if (request.tool.owner !== true || decision.outcome === 'deny' || (request.inCreatedAccount === true && (request.via?.length ?? 0) > 0)) return decision;
      return (await ownerRefusal(request)) ?? decision;
    },
    async checkMany(request, tools) {
      const batch = createPermissionCheck({ ...options, sources: readOnce(sources, new Map()) });
      const db = request.db === null ? null : readsOnce(request.db);
      const out: PermissionDecision[] = [];
      for (const tool of tools) out.push(await batch.check({ ...request, tool, db }));
      return out;
    },
    get spends() {
      return sources.grants?.spends;
    },
  };

  async function checkAll(request: PermissionRequest): Promise<PermissionDecision> {
    {
      const version = request.tenant.permissionVersion;
      if (!Number.isSafeInteger(version) || version < 1) return refuse('The permission version must be a whole number from 1.');
      if (request.inCreatedAccount === true && (request.via?.length ?? 0) > 0) {
        return request.sensitive ? refuse('Setting up a new Account takes no sensitive action.') : limitedTo(ALLOW, SEES_EVERYTHING);
      }
      const kind = request.tenant.principal.kind;
      if (request.tool.actionClass !== 'read' && kind !== 'system' && kind !== 'provider' && kind !== 'operator' && (await sources.writeHolds?.held()) === true) {
        return refuse('Changes are paused for maintenance right now: everything can still be read. Try again in a little while.', { kind: 'service-unavailable' });
      }
      if (kind !== 'user' && !actsForAUser(kind) && kind !== 'operator') {
        const stands = await placeRefusal(request);
        if (stands) return stands;
      }
      const where =
        request.tenant.subAccountId !== null
          ? { tenant: request.tenant, module: request.tool.permission.module }
          : request.switchesIn !== undefined
            ? { tenant: { ...request.tenant, subAccountId: request.switchesIn.subAccountId }, module: request.switchesIn.module }
            : null;
      const switches = where !== null && kind !== 'system' && kind !== 'provider' && request.tool.callerOwn !== true ? sources.switches?.off(where.tenant) : undefined;
      let off: readonly string[];
      let prepared: PromiseSettledResult<Access> | undefined;
      if (switches && request.db && kind === 'user' && request.tenant.principal.onBehalfOf === undefined && request.forAnother !== true &&
          request.tool.actionClass === 'read' && request.tool.forAgencies !== true && !request.sensitive) {
        // Switches use a separate pool. Finish both reads before returning the tenant client.
        const [modules, access] = await Promise.allSettled([switches, userAccess(request, request.tenant.principal.id)]);
        if (modules.status === 'rejected') throw modules.reason;
        off = modules.value;
        prepared = access;
      } else {
        off = (await switches) ?? [];
      }
      if (where !== null && off.includes(where.module)) {
        const { module } = where;
        return refuse(`${module.charAt(0).toUpperCase()}${module.slice(1).replace(/-/g, ' ')} is switched off in this Sub-account. Its Account can switch it back on.`);
      }
      if (request.tool.forAgencies === true && kind !== 'system' && kind !== 'provider' && kind !== 'visitor') {
        const read = request.db ? null : await inTenantClient(request.tenant, (client) => accountKindIn(client));
        const accountKind = request.db ? await accountKindIn(request.db) : read?.ok ? read.value : null;
        if (accountKind === 'single-business') return refuse(SINGLE_BUSINESS_REFUSAL);
      }
      if (prepared?.status === 'rejected') throw prepared.reason;
      const decision = await decide(request, kind, prepared?.value);
      if (decision.outcome !== 'allow' || off.length === 0) return decision;
      return { ...decision, visibility: { ...(decision.visibility ?? SEES_NOTHING), modulesOff: off } };
    }
  }

  function decide(request: PermissionRequest, kind: PermissionRequest['tenant']['principal']['kind'], prepared?: Access): Promise<PermissionDecision> | PermissionDecision {
    switch (kind) {
      case 'user':
        return forUser(request, prepared);
      case 'connected-assistant':
      case 'in-app-assistant':
      case 'routine':
        return forInternalAgent(request);
      case 'app':
        return forApp(request);
      case 'workflow':
        return forWorkflow(request);
      case 'workflow-ai-step':
        return forWorkflowAiStep(request);
      case 'system':
        return forSystem(request);
      case 'live-ai-agent':
        return forLiveAgent(request);
      case 'operator':
        return forOperator(request);
      case 'import':
        return forImport(request);
      case 'member':
        return forMember(request);
      case 'visitor':
        return forVisitor(request);
      case 'provider':
        return forProvider(request);
      default: {
        const unknown: never = kind;
        return refuse(`Unknown principal kind ${String(unknown)}.`);
      }
    }
  }
}
