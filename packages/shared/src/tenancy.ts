// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export const PRINCIPAL_KINDS = [
  'user',
  'connected-assistant',
  'in-app-assistant',
  'live-ai-agent',
  'routine',
  'workflow-ai-step',
  'workflow',
  'app',
  'operator',
  'import',
  'member',
  'visitor',
  'system',
  'provider',
] as const;

export type PrincipalKind = (typeof PRINCIPAL_KINDS)[number];

export interface Principal {
  kind: PrincipalKind;
  id: string;
  onBehalfOf?: string;
}

export interface TenantContext {
  accountId: string;
  subAccountId: string | null;
  principal: Principal;
  permissionVersion: number;
  brandId?: string;
  workflowContactCopy?: { enrollmentId: string; stepId: string; sourceBusinessId: string; destinationBusinessId: string };
  talkingTo?: string;
  contactProven?: 'member-sign-in' | 'caller-name';
  startedOn?: { recordId: string; at: string };
  limitedTo?: { tools: readonly string[]; object: string; origin?: string };
  work?: { kind: string; id: string };
}

export const ACCOUNT_UNSUBSCRIBE: Principal = { kind: 'system', id: 'account-unsubscribe' };

export const OPERATOR_DUTY_PREFIX = 'operator-duty:';

export function operatorOnDuty(principal: Principal): string | null {
  return principal.kind === 'system' && principal.id.startsWith(OPERATOR_DUTY_PREFIX) ? principal.id.slice(OPERATOR_DUTY_PREFIX.length) : null;
}

export const INTERNAL_AGENTS: readonly PrincipalKind[] = ['connected-assistant', 'in-app-assistant', 'routine', 'workflow-ai-step'];

export function isInternalAgent(kind: string): boolean {
  return (INTERNAL_AGENTS as readonly string[]).includes(kind);
}

export function actsForAUser(kind: string): boolean {
  return isInternalAgent(kind) && kind !== 'workflow-ai-step';
}

export function actingUserOf(principal: Principal): string | null {
  if (principal.kind === 'user') return principal.onBehalfOf === undefined ? principal.id : null;
  if (actsForAUser(principal.kind)) return principal.onBehalfOf ?? null;
  return null;
}

export function isPrincipalKind(value: unknown): value is PrincipalKind {
  return typeof value === 'string' && (PRINCIPAL_KINDS as readonly string[]).includes(value);
}
