// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export { allows, builtInRole, isBuiltInRole, type Rights, type Role, type RoleRef } from './rights.ts';
export { createRoleStore, type RoleStore } from './store.ts';
export { STALE_PERMISSIONS, createPermissionCheck, idsIn, type PermissionCheckOptions } from './check.ts';
export type { AgentGrant, AppInstall, ApprovalSource, ApprovalStatus, GrantSource, GrantSpends, ImportJob, LiveAgent, MemberAccess, ModuleSwitches, OperatorAccess, PrincipalSources, SendLimitSource, Source, WorkflowAiStep, WorkflowIdentity } from './sources.ts';
export { laterSwitches } from './sources.ts';
export { canSeeRecord, visibilityFor } from './visibility.ts';
