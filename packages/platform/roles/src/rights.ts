// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { own } from '@mados/shared';
import { ROLE_ACTIONS, type RoleAction } from '@mados/tools';

export const BUILT_IN_ROLES = ['owner', 'admin', 'user'] as const;
export type BuiltInRole = (typeof BUILT_IN_ROLES)[number];

export const BUILT_IN_ROLE_NAMES: Readonly<Record<BuiltInRole, string>> = { owner: 'Owner', admin: 'Admin', user: 'User' };

export const BUILT_IN_ROLE_VERSION = 1;

export const ADMINISTRATION_MODULES: readonly string[] = ['roles', 'users', 'keys', 'apps', 'operator-access', 'billing', 'client-plans', 'rebilling', 'reselling'];

export const BUILT_IN_USER_LACKS: readonly string[] = ['clients:create', 'clients:edit', 'clients:delete'];

export type Rights = Readonly<Record<string, readonly RoleAction[]>>;

export interface Role {
  id: string | null;
  builtIn: BuiltInRole | null;
  name: string;
  subAccountId: string | null;
  rights: Rights | null;
  onlyAssigned: boolean;
  hiddenFields: readonly string[];
  version: number;
  deleted: boolean;
}

export type RoleRef = { builtIn: BuiltInRole } | { roleId: string };

const MODULE = /^[a-z][a-z0-9-]{0,62}$/;
const FIELD_KEY = /^[A-Za-z0-9][A-Za-z0-9:._-]{0,127}$/;

export function isBuiltInRole(value: unknown): value is BuiltInRole {
  return typeof value === 'string' && (BUILT_IN_ROLES as readonly string[]).includes(value);
}

export function isRoleAction(value: unknown): value is RoleAction {
  return typeof value === 'string' && (ROLE_ACTIONS as readonly string[]).includes(value);
}

export function builtInRole(builtIn: BuiltInRole): Role {
  return {
    id: null,
    builtIn,
    name: BUILT_IN_ROLE_NAMES[builtIn],
    subAccountId: null,
    rights: null,
    onlyAssigned: false,
    hiddenFields: [],
    version: BUILT_IN_ROLE_VERSION,
    deleted: false,
  };
}

export function allows(role: Role, module: string, action: RoleAction): boolean {
  if (role.deleted) return false;
  switch (role.builtIn) {
    case 'owner':
    case 'admin':
      return true;
    case 'user':
      return action !== 'manage-settings' && !ADMINISTRATION_MODULES.includes(module) && !BUILT_IN_USER_LACKS.includes(`${module}:${action}`);
    case null:
      return own(role.rights, module)?.includes(action) ?? false;
  }
}

export function missingRights(role: Role, rights: Rights): { module: string; action: RoleAction }[] {
  const missing: { module: string; action: RoleAction }[] = [];
  for (const [module, actions] of Object.entries(rights)) {
    for (const action of actions) if (!allows(role, module, action)) missing.push({ module, action });
  }
  return missing;
}

export function normaliseRights(rights: Readonly<Record<string, readonly string[]>>): Rights {
  const out: Record<string, RoleAction[]> = {};
  for (const module of Object.keys(rights).sort()) {
    if (!MODULE.test(module)) throw new RangeError(`"${module}" is not a module name`);
    const actions = new Set<RoleAction>();
    for (const action of rights[module] ?? []) {
      if (!isRoleAction(action)) throw new RangeError(`"${action}" is not a Role action`);
      actions.add(action);
    }
    if (actions.size > 0) out[module] = ROLE_ACTIONS.filter((a) => actions.has(a));
  }
  return out;
}

export function normaliseFieldKeys(keys: readonly string[]): string[] {
  for (const key of keys) if (!FIELD_KEY.test(key)) throw new RangeError(`"${key}" is not a field key`);
  return [...new Set(keys)].sort();
}

export function rightsToRows(rights: Rights): string[] {
  return Object.entries(rights).flatMap(([module, actions]) => actions.map((action) => `${module}:${action}`));
}

export function rightsFromRows(rows: readonly string[]): Rights {
  const grouped: Record<string, string[]> = {};
  for (const row of rows) {
    const at = row.lastIndexOf(':');
    const module = row.slice(0, at);
    (grouped[module] ??= []).push(row.slice(at + 1));
  }
  return normaliseRights(grouped);
}

export function wideningReason(
  inner: Pick<Role, 'rights' | 'onlyAssigned' | 'hiddenFields'> & { builtIn?: BuiltInRole | null },
  outer: Role,
): string | null {
  if (outer.deleted) return 'the Role it is measured against was deleted';
  const innerBuiltIn = inner.builtIn ?? null;
  if (innerBuiltIn !== null) {
    if (outer.builtIn === 'owner') return null;
    if (innerBuiltIn === 'owner') return 'it is the Owner Role, which only an Owner gives';
    if (outer.builtIn === 'admin') return null;
    if (innerBuiltIn === 'user' && outer.builtIn === 'user') return null;
    return `it is the built-in ${BUILT_IN_ROLE_NAMES[innerBuiltIn]} Role, which allows more`;
  }
  const missing = missingRights(outer, inner.rights ?? {});
  if (missing.length > 0) {
    return `it allows ${missing.map((m) => `${m.action} in ${m.module}`).join(', ')}`;
  }
  if (outer.onlyAssigned && !inner.onlyAssigned) return 'it shows Records beyond those assigned';
  const shown = outer.hiddenFields.filter((field) => !inner.hiddenFields.includes(field));
  if (shown.length > 0) return `it shows the hidden field${shown.length > 1 ? 's' : ''} ${shown.join(', ')}`;
  return null;
}
