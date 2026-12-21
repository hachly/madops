// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { postgresError, type TenantDatabase, type TenantTransaction } from '@mados/db';
import { actingUserOf, NEVER_HIDDEN, newId, own, type TenantContext } from '@mados/shared';
import { ToolError } from '@mados/tools';
import { sql } from 'drizzle-orm';
import type { ClientBase } from 'pg';
import {
  BUILT_IN_ROLE_NAMES,
  builtInRole,
  isBuiltInRole,
  normaliseFieldKeys,
  normaliseRights,
  rightsFromRows,
  rightsToRows,
  wideningReason,
  type Role,
  type RoleRef,
} from './rights.ts';

interface RoleRow extends Record<string, unknown> {
  id: string;
  sub_account_id: string | null;
  name: string;
  rights: string[];
  only_assigned: boolean;
  hidden_fields: string[];
  version: string;
  deleted_at: Date | null;
}

interface AssignmentRow extends Record<string, unknown> {
  built_in: string | null;
  role_id: string | null;
}

const COLUMNS = sql.raw('id, sub_account_id, name, rights, only_assigned, hidden_fields, version, deleted_at');

function toRole(row: RoleRow): Role {
  return {
    id: row.id,
    builtIn: null,
    name: row.name,
    subAccountId: row.sub_account_id,
    rights: rightsFromRows(row.rights),
    onlyAssigned: row.only_assigned,
    hiddenFields: row.hidden_fields,
    version: Number(row.version),
    deleted: row.deleted_at !== null,
  };
}

function textArray(values: readonly string[]) {
  return sql`ARRAY(SELECT jsonb_array_elements_text(${JSON.stringify(values)}::jsonb))`;
}

function invalid(message: string, field?: string): ToolError {
  return new ToolError(
    field === undefined ? { code: 'invalid_input', message } : { code: 'invalid_input', message, fields: [{ path: field, message }] },
  );
}

const NOT_FOUND = () => new ToolError({ code: 'not_found', message: 'Not found.' });

function refuseNeverHidden(keys: readonly string[] | undefined): void {
  for (const key of keys ?? []) {
    const why = own(NEVER_HIDDEN, key);
    if (why !== undefined) throw invalid(`"${key}" is ${why}. Leave it out of hiddenFields.`, 'hiddenFields');
  }
}

export async function findRole(tx: TenantTransaction, ref: RoleRef): Promise<Role | null> {
  if ('builtIn' in ref) return builtInRole(ref.builtIn);
  const { rows } = await tx.execute<RoleRow>(sql`SELECT ${COLUMNS} FROM roles WHERE id = ${ref.roleId}::uuid`);
  const row = rows[0];
  return row ? toRole(row) : null;
}

export async function listRoles(tx: TenantTransaction, ctx: TenantContext): Promise<Role[]> {
  const { rows } = await tx.execute<RoleRow>(
    sql`SELECT ${COLUMNS} FROM roles
        WHERE deleted_at IS NULL AND (sub_account_id IS NULL OR sub_account_id = ${ctx.subAccountId}::uuid)
        ORDER BY lower(name), id`,
  );
  return [builtInRole('owner'), builtInRole('admin'), builtInRole('user'), ...rows.map(toRole)];
}

export async function roleOfUser(tx: TenantTransaction, subAccountId: string | null, userId: string): Promise<Role | null> {
  let assignment: AssignmentRow | undefined;
  if (subAccountId !== null) {
    const { rows } = await tx.execute<AssignmentRow>(
      sql`SELECT built_in, role_id FROM sub_account_user_roles WHERE sub_account_id = ${subAccountId}::uuid AND user_id = ${userId}::uuid`,
    );
    assignment = rows[0];
  }
  if (!assignment) {
    const { rows } = await tx.execute<AssignmentRow>(
      sql`SELECT built_in, role_id FROM account_user_roles WHERE user_id = ${userId}::uuid`,
    );
    assignment = rows[0];
  }
  if (!assignment) return null;
  if (isBuiltInRole(assignment.built_in)) return builtInRole(assignment.built_in);
  if (assignment.role_id === null) return null;
  const role = await findRole(tx, { roleId: assignment.role_id });
  return role && !role.deleted ? role : null;
}

export interface Standing {
  accountName: string;
  closed: boolean;
  suspended: 'unpaid' | 'ended' | null;
  accountStaff: boolean;
  accountOwner: boolean;
  subAccount: { name: string; paused: boolean; deleted: boolean } | null;
}

export async function userAccessIn(
  db: ClientBase,
  subAccountId: string | null,
  userId: string,
): Promise<{ version: number | null; role: Role | null; standing: Standing | null }> {
  const { rows } = await db.query<AccessRow>({
    name: 'roles.user_access.3',
    text: `SELECT u.permission_version::text AS permission_version, a.assigned::boolean AS assigned, a.built_in::text AS built_in,
              r.id::uuid AS id, r.sub_account_id::uuid AS sub_account_id, r.name::text AS name, r.rights::text[] AS rights,
              r.only_assigned::boolean AS only_assigned, r.hidden_fields::text[] AS hidden_fields, r.version::text AS version,
              r.deleted_at::timestamptz AS deleted_at,
              acc.name::text AS account_name, (acc.closed_at IS NOT NULL)::boolean AS account_closed, acc.suspended_for::text AS account_suspended,
              (ar.user_id IS NOT NULL)::boolean AS account_staff, (ar.built_in IS NOT DISTINCT FROM 'owner')::boolean AS account_owner,
              s.name::text AS sub_name, (s.paused_at IS NOT NULL)::boolean AS sub_paused, (s.deleted_at IS NOT NULL)::boolean AS sub_deleted
       FROM (SELECT 1) AS one
       LEFT JOIN users u ON u.id = $2::uuid AND u.deactivated_at IS NULL
       LEFT JOIN LATERAL (
         SELECT true AS assigned, x.built_in, x.role_id FROM (
           SELECT built_in, role_id, 0 AS rank FROM sub_account_user_roles WHERE $1::uuid IS NOT NULL AND sub_account_id = $1::uuid AND user_id = $2::uuid
           UNION ALL
           SELECT built_in, role_id, 1 AS rank FROM account_user_roles WHERE user_id = $2::uuid
         ) x ORDER BY x.rank LIMIT 1
       ) a ON true
       LEFT JOIN roles r ON r.id = a.role_id
       LEFT JOIN accounts acc ON acc.id = tenancy.account_id()
       LEFT JOIN account_user_roles ar ON ar.user_id = $2::uuid
       LEFT JOIN sub_accounts s ON $1::uuid IS NOT NULL AND s.id = $1::uuid`,
    values: [subAccountId, userId],
  });
  return accessOf(rows[0]);
}

export async function userAccessAcrossIn(
  db: ClientBase,
  subAccountIds: readonly string[],
  userId: string,
): Promise<Map<string, { version: number | null; role: Role | null; standing: Standing | null }>> {
  const out = new Map<string, { version: number | null; role: Role | null; standing: Standing | null }>();
  if (subAccountIds.length === 0) return out;
  const { rows } = await db.query<AccessRow & { place: string }>({
    name: 'roles.user_access_across.1',
    text: `SELECT ids.id::text AS place, u.permission_version::text AS permission_version, a.assigned::boolean AS assigned, a.built_in::text AS built_in,
              r.id::uuid AS id, r.sub_account_id::uuid AS sub_account_id, r.name::text AS name, r.rights::text[] AS rights,
              r.only_assigned::boolean AS only_assigned, r.hidden_fields::text[] AS hidden_fields, r.version::text AS version,
              r.deleted_at::timestamptz AS deleted_at,
              acc.name::text AS account_name, (acc.closed_at IS NOT NULL)::boolean AS account_closed, acc.suspended_for::text AS account_suspended,
              (ar.user_id IS NOT NULL)::boolean AS account_staff, (ar.built_in IS NOT DISTINCT FROM 'owner')::boolean AS account_owner,
              s.name::text AS sub_name, (s.paused_at IS NOT NULL)::boolean AS sub_paused, (s.deleted_at IS NOT NULL)::boolean AS sub_deleted
       FROM unnest($1::uuid[]) AS ids(id)
       LEFT JOIN users u ON u.id = $2::uuid AND u.deactivated_at IS NULL
       LEFT JOIN LATERAL (
         SELECT true AS assigned, x.built_in, x.role_id FROM (
           SELECT built_in, role_id, 0 AS rank FROM sub_account_user_roles WHERE sub_account_id = ids.id AND user_id = $2::uuid
           UNION ALL
           SELECT built_in, role_id, 1 AS rank FROM account_user_roles WHERE user_id = $2::uuid
         ) x ORDER BY x.rank LIMIT 1
       ) a ON true
       LEFT JOIN roles r ON r.id = a.role_id AND (r.sub_account_id IS NULL OR r.sub_account_id = ids.id)
       LEFT JOIN accounts acc ON acc.id = tenancy.account_id()
       LEFT JOIN account_user_roles ar ON ar.user_id = $2::uuid
       LEFT JOIN sub_accounts s ON s.id = ids.id`,
    values: [[...new Set(subAccountIds)], userId],
  });
  for (const row of rows) out.set(row.place, accessOf(row));
  return out;
}

function accessOf(row: AccessRow | undefined): { version: number | null; role: Role | null; standing: Standing | null } {
  const version = row?.permission_version == null ? null : Number(row.permission_version);
  const standing: Standing | null =
    row?.account_name == null
      ? null
      : {
          accountName: row.account_name,
          closed: row.account_closed === true,
          suspended: suspensionOf(row.account_suspended),
          accountStaff: row.account_staff === true,
          accountOwner: row.account_owner === true && row.account_staff === true,
          subAccount: row.sub_name == null ? null : { name: row.sub_name, paused: row.sub_paused === true, deleted: row.sub_deleted === true },
        };
  if (!row?.assigned) return { version, role: null, standing };
  if (isBuiltInRole(row.built_in)) return { version, role: builtInRole(row.built_in), standing };
  const { id, sub_account_id, name, rights, only_assigned, hidden_fields, version: roleVersion, deleted_at } = row;
  if (id === null || name === null || rights === null || only_assigned === null || hidden_fields === null || roleVersion === null) {
    return { version, role: null, standing };
  }
  const role = toRole({ id, sub_account_id, name, rights, only_assigned, hidden_fields, version: roleVersion, deleted_at });
  return { version, role: role.deleted ? null : role, standing };
}

export async function placeStandingIn(db: ClientBase, subAccountId: string | null): Promise<Standing | null> {
  const { rows } = await db.query<{ account_name: string | null; account_closed: boolean | null; account_suspended: string | null; sub_name: string | null; sub_paused: boolean | null; sub_deleted: boolean | null }>({
    name: 'roles.place_standing.2',
    text: `SELECT acc.name::text AS account_name, (acc.closed_at IS NOT NULL)::boolean AS account_closed, acc.suspended_for::text AS account_suspended,
              s.name::text AS sub_name, (s.paused_at IS NOT NULL)::boolean AS sub_paused, (s.deleted_at IS NOT NULL)::boolean AS sub_deleted
       FROM (SELECT 1) AS one
       LEFT JOIN accounts acc ON acc.id = tenancy.account_id()
       LEFT JOIN sub_accounts s ON $1::uuid IS NOT NULL AND s.id = $1::uuid`,
    values: [subAccountId],
  });
  const row = rows[0];
  if (row?.account_name == null) return null;
  return {
    accountName: row.account_name,
    closed: row.account_closed === true,
    suspended: suspensionOf(row.account_suspended),
    accountStaff: false,
    accountOwner: false,
    subAccount: row.sub_name == null ? null : { name: row.sub_name, paused: row.sub_paused === true, deleted: row.sub_deleted === true },
  };
}

export async function accountKindIn(db: ClientBase): Promise<'agency' | 'single-business' | null> {
  const { rows } = await db.query<{ kind: string | null }>({ name: 'roles.account_kind', text: 'SELECT kind::text AS kind FROM accounts WHERE id = tenancy.account_id()' });
  const kind = rows[0]?.kind;
  return kind === 'agency' || kind === 'single-business' ? kind : null;
}

export async function reachableNamesIn(db: ClientBase, limit: number): Promise<{ names: string[]; more: boolean }> {
  const { rows } = await db.query<{ name: string }>({
    name: 'roles.reachable_names',
    text: 'SELECT name::text AS name FROM sub_accounts WHERE deleted_at IS NULL ORDER BY lower(name), id LIMIT $1::int',
    values: [limit + 1],
  });
  return { names: rows.slice(0, limit).map((r) => r.name), more: rows.length > limit };
}

export async function userReachesIn(db: ClientBase, userId: string, subAccountId: string): Promise<boolean> {
  const { rows } = await db.query<{ reaches: boolean }>({
    name: 'roles.user_reaches',
    text: `SELECT EXISTS (SELECT 1 FROM users u WHERE u.id = $1::uuid AND u.deactivated_at IS NULL
              AND (u.reach = 'all' OR (u.reach = 'chosen' AND EXISTS (SELECT 1 FROM user_reach r WHERE r.user_id = u.id AND r.sub_account_id = $2::uuid))))::boolean AS reaches`,
    values: [userId, subAccountId],
  });
  return rows[0]?.reaches === true;
}

export async function recordsTouchedIn(db: ClientBase, ids: readonly string[]): Promise<string[]> {
  if (ids.length === 0) return [];
  const { rows } = await db.query<{ id: string }>({
    name: 'roles.records_touched',
    text: 'SELECT t::text AS id FROM permissions.records_touched($1::uuid[]) t',
    values: [[...ids]],
  });
  return rows.map((r) => r.id);
}

export async function linkedCustomRecordsIn(db: ClientBase, ids: readonly string[], named: readonly string[]): Promise<Set<string>> {
  if (ids.length === 0 || named.length === 0) return new Set();
  const { rows } = await db.query<{ id: string }>({
    name: 'roles.linked_custom_records',
    text: 'SELECT t::text AS id FROM permissions.linked_custom_records($1::uuid[], $2::uuid[]) t',
    values: [[...ids], [...named]],
  });
  return new Set(rows.map((r) => r.id));
}

export async function findRoleIn(db: ClientBase, ref: RoleRef): Promise<Role | null> {
  if ('builtIn' in ref) return builtInRole(ref.builtIn);
  const { rows } = await db.query<RoleRow>({
    name: 'roles.find',
    text: `SELECT id::uuid AS id, sub_account_id::uuid AS sub_account_id, name::text AS name, rights::text[] AS rights,
             only_assigned::boolean AS only_assigned, hidden_fields::text[] AS hidden_fields, version::text AS version,
             deleted_at::timestamptz AS deleted_at
           FROM roles WHERE id = $1::uuid`,
    values: [ref.roleId],
  });
  const row = rows[0];
  return row ? toRole(row) : null;
}

function suspensionOf(value: string | null | undefined): Standing['suspended'] {
  return value === 'unpaid' || value === 'ended' ? value : null;
}

interface AccessRow {
  permission_version: string | null;
  assigned: boolean | null;
  built_in: string | null;
  id: string | null;
  sub_account_id: string | null;
  name: string | null;
  rights: string[] | null;
  only_assigned: boolean | null;
  hidden_fields: string[] | null;
  version: string | null;
  deleted_at: Date | null;
  account_name: string | null;
  account_closed: boolean | null;
  account_suspended: string | null;
  account_staff: boolean | null;
  account_owner: boolean | null;
  sub_name: string | null;
  sub_paused: boolean | null;
  sub_deleted: boolean | null;
}

export function actingUserId(ctx: TenantContext): string | null {
  return actingUserOf(ctx.principal);
}

async function managerRole(tx: TenantTransaction, ctx: TenantContext): Promise<Role> {
  const userId = actingUserId(ctx);
  const role = userId === null ? null : await roleOfUser(tx, ctx.subAccountId, userId);
  if (!role) throw new ToolError({ code: 'forbidden', message: 'Only a User with a Role here, or an agent acting for one, manages Roles.' });
  return role;
}

export interface RoleInput {
  name: string;
  rights: Readonly<Record<string, readonly string[]>>;
  onlyAssigned?: boolean;
  hiddenFields?: readonly string[];
}

export interface RolePatch {
  name?: string;
  rights?: Readonly<Record<string, readonly string[]>>;
  onlyAssigned?: boolean;
  hiddenFields?: readonly string[];
}

interface CleanRole {
  name: string;
  rights: ReturnType<typeof normaliseRights>;
  onlyAssigned: boolean;
  hiddenFields: string[];
}

function clean(input: RoleInput): CleanRole {
  const name = input.name.trim();
  if (name === '' || name.length > 80) throw invalid('A Role needs a name of 1 to 80 characters.', 'name');
  if (Object.values(BUILT_IN_ROLE_NAMES).some((builtIn) => builtIn.toLowerCase() === name.toLowerCase())) {
    throw invalid(`"${name}" is the name of a built-in Role. Choose another name.`, 'name');
  }
  try {
    return {
      name,
      rights: normaliseRights(input.rights),
      onlyAssigned: input.onlyAssigned ?? false,
      hiddenFields: normaliseFieldKeys(input.hiddenFields ?? []),
    };
  } catch (err) {
    if (err instanceof RangeError) throw invalid(err.message);
    throw err;
  }
}

async function refuseNameClash(tx: TenantTransaction, ctx: TenantContext, name: string, except: string | null): Promise<void> {
  const { rows } = await tx.execute<{ name: string }>(
    sql`SELECT name FROM roles
        WHERE deleted_at IS NULL AND lower(btrim(name)) = lower(${name})
          AND (sub_account_id IS NULL OR sub_account_id = ${ctx.subAccountId}::uuid)
          AND id IS DISTINCT FROM ${except}::uuid
        LIMIT 1`,
  );
  if (rows[0]) throw invalid(`A Role named "${rows[0].name}" already exists. Choose another name.`, 'name');
}

function refuseWider(role: CleanRole, manager: Role): void {
  const reason = wideningReason(role, manager);
  if (reason !== null) {
    throw new ToolError({ code: 'forbidden', message: `A Role cannot allow more than its maker may do: ${reason}.` });
  }
}

function refuseWiderAsItStands(role: Role, manager: Role): void {
  const reason = wideningReason(role, manager);
  if (reason !== null) {
    throw new ToolError({ code: 'forbidden', message: `You cannot change a Role wider than yours: ${reason}.` });
  }
}

async function saving<T>(work: Promise<T>, name: string): Promise<T> {
  try {
    return await refusedAsForbidden(work);
  } catch (err) {
    if (postgresError(err)?.code === '23505') throw invalid(`A Role named "${name}" already exists. Choose another name.`, 'name');
    throw err;
  }
}

async function refusedAsForbidden<T>(work: Promise<T>): Promise<T> {
  try {
    return await work;
  } catch (err) {
    const pg = postgresError(err);
    if (pg?.code === '42501') throw new ToolError({ code: 'forbidden', message: `${pg.message.charAt(0).toUpperCase()}${pg.message.slice(1)}.` });
    throw err;
  }
}

export async function createRole(tx: TenantTransaction, ctx: TenantContext, input: RoleInput): Promise<Role> {
  refuseNeverHidden(input.hiddenFields);
  const role = clean(input);
  refuseWider(role, await managerRole(tx, ctx));
  await refuseNameClash(tx, ctx, role.name, null);
  const { rows } = await saving(
    tx.execute<RoleRow>(
      sql`SELECT ${COLUMNS} FROM staff_role_put(${newId()}::uuid, ${role.name}, ${textArray(rightsToRows(role.rights))},
                                                ${role.onlyAssigned}, ${textArray(role.hiddenFields)}, false)`,
    ),
    role.name,
  );
  return toRole(rows[0] as RoleRow);
}

async function ownRole(tx: TenantTransaction, ctx: TenantContext, roleId: string, deleted: boolean): Promise<Role> {
  const role = await findRole(tx, { roleId });
  if (!role || role.deleted !== deleted) throw NOT_FOUND();
  if (role.subAccountId !== ctx.subAccountId) {
    if (role.subAccountId === null) {
      throw new ToolError({ code: 'forbidden', message: `"${role.name}" is an Account Role; change it in Account scope.` });
    }
    throw NOT_FOUND();
  }
  return role;
}

export async function updateRole(
  tx: TenantTransaction,
  ctx: TenantContext,
  roleId: string,
  patch: RolePatch,
): Promise<{ before: Role; after: Role }> {
  const before = await ownRole(tx, ctx, roleId, false);
  refuseNeverHidden(patch.hiddenFields);
  const next = clean({
    name: patch.name ?? before.name,
    rights: patch.rights ?? before.rights ?? {},
    onlyAssigned: patch.onlyAssigned ?? before.onlyAssigned,
    hiddenFields: patch.hiddenFields ?? before.hiddenFields,
  });
  const manager = await managerRole(tx, ctx);
  refuseWiderAsItStands(before, manager);
  refuseWider(next, manager);
  if (next.name.toLowerCase() !== before.name.toLowerCase()) await refuseNameClash(tx, ctx, next.name, roleId);
  const { rows } = await saving(
    tx.execute<RoleRow>(
      sql`SELECT ${COLUMNS} FROM staff_role_put(${roleId}::uuid, ${next.name}, ${textArray(rightsToRows(next.rights))},
                                                ${next.onlyAssigned}, ${textArray(next.hiddenFields)}, false)`,
    ),
    next.name,
  );
  return { before, after: toRole(rows[0] as RoleRow) };
}

export async function roleHolders(tx: TenantTransaction, roleId: string): Promise<{ id: string; name: string }[]> {
  const { rows } = await tx.execute<{ id: string; name: string }>(
    sql`SELECT id, name FROM users WHERE id IN (SELECT permissions.role_holders(${roleId}::uuid)) ORDER BY name, id`,
  );
  return rows;
}

export async function deleteRole(tx: TenantTransaction, ctx: TenantContext, roleId: string): Promise<Role> {
  const role = await ownRole(tx, ctx, roleId, false);
  refuseWiderAsItStands(role, await managerRole(tx, ctx));
  const holders = await roleHolders(tx, roleId);
  if (holders.length > 0) {
    throw invalid(`"${role.name}" is held by ${holders.map((h) => h.name).join(', ')}, so it cannot be deleted. Give them another Role first.`);
  }
  const { rows } = await refusedAsForbidden(tx.execute<RoleRow>(sql`SELECT ${COLUMNS} FROM staff_role_put(${roleId}::uuid, NULL, NULL, NULL, NULL, true)`));
  return toRole(rows[0] as RoleRow);
}

export async function restoreRole(tx: TenantTransaction, ctx: TenantContext, roleId: string): Promise<Role> {
  const role = await ownRole(tx, ctx, roleId, true);
  refuseWider({ name: role.name, rights: role.rights ?? {}, onlyAssigned: role.onlyAssigned, hiddenFields: [...role.hiddenFields] }, await managerRole(tx, ctx));
  await refuseNameClash(tx, ctx, role.name, roleId);
  const { rows } = await saving(
    tx.execute<RoleRow>(sql`SELECT ${COLUMNS} FROM staff_role_put(${roleId}::uuid, NULL, NULL, NULL, NULL, false)`),
    role.name,
  );
  return toRole(rows[0] as RoleRow);
}

async function refuseWiderTarget(tx: TenantTransaction, ctx: TenantContext, manager: Role, userId: string): Promise<void> {
  const held = [await roleOfUser(tx, ctx.subAccountId, userId)];
  if (ctx.subAccountId !== null) held.push(await roleOfUser(tx, null, userId));
  for (const role of held) {
    const reason = role === null ? null : wideningReason(role, manager);
    if (reason !== null) {
      throw new ToolError({ code: 'forbidden', message: `You cannot change the Role of someone whose Role is wider than yours: ${reason}.` });
    }
  }
}

async function refuseLeavingNoOwner(tx: TenantTransaction, ctx: TenantContext, userId: string, next: Role | null): Promise<void> {
  if (ctx.subAccountId !== null || next?.builtIn === 'owner') return;
  const { rows } = await tx.execute<{ is_owner: boolean; others: string }>(
    sql`SELECT EXISTS (SELECT 1 FROM account_user_roles WHERE user_id = ${userId}::uuid AND built_in = 'owner') AS is_owner,
               (SELECT count(*) FROM account_user_roles r JOIN users u ON u.account_id = r.account_id AND u.id = r.user_id
                WHERE r.built_in = 'owner' AND r.user_id <> ${userId}::uuid AND u.deactivated_at IS NULL) AS others`,
  );
  const row = rows[0];
  if (row?.is_owner === true && Number(row.others) === 0) {
    throw invalid('An Account always keeps at least one Owner. Make another User an Owner first.', 'role');
  }
}

export async function assignRole(tx: TenantTransaction, ctx: TenantContext, userId: string, ref: RoleRef): Promise<Role> {
  const role = await findRole(tx, ref);
  if (!role || role.deleted || (role.subAccountId !== null && role.subAccountId !== ctx.subAccountId)) {
    throw invalid('That Role does not exist here.', 'role');
  }
  const manager = await managerRole(tx, ctx);
  const reason = wideningReason(role, manager);
  if (reason !== null) throw new ToolError({ code: 'forbidden', message: `You cannot give a Role wider than your own: ${reason}.` });
  await refuseWiderTarget(tx, ctx, manager, userId);
  await refuseLeavingNoOwner(tx, ctx, userId, role);
  const builtIn = 'builtIn' in ref ? ref.builtIn : null;
  const roleId = 'roleId' in ref ? ref.roleId : null;
  try {
    await refusedAsForbidden(tx.execute(sql`SELECT staff_assignment_set(${userId}::uuid, ${ctx.subAccountId}::uuid, ${builtIn}, ${roleId}::uuid, false)`));
  } catch (err) {
    if (postgresError(err)?.code === '23503') throw NOT_FOUND();
    throw err;
  }
  return role;
}

export async function unassignRole(tx: TenantTransaction, ctx: TenantContext, userId: string): Promise<void> {
  await refuseWiderTarget(tx, ctx, await managerRole(tx, ctx), userId);
  await refuseLeavingNoOwner(tx, ctx, userId, null);
  await refusedAsForbidden(tx.execute(sql`SELECT staff_assignment_set(${userId}::uuid, ${ctx.subAccountId}::uuid, NULL, NULL, true)`));
}

export interface RoleStore {
  list(ctx: TenantContext): Promise<Role[]>;
  create(ctx: TenantContext, input: RoleInput): Promise<Role>;
  update(ctx: TenantContext, roleId: string, patch: RolePatch): Promise<{ before: Role; after: Role }>;
  delete(ctx: TenantContext, roleId: string): Promise<Role>;
  restore(ctx: TenantContext, roleId: string): Promise<Role>;
  assign(ctx: TenantContext, userId: string, ref: RoleRef): Promise<Role>;
  unassign(ctx: TenantContext, userId: string): Promise<void>;
  roleOf(ctx: TenantContext, userId: string): Promise<Role | null>;
}

export function createRoleStore(db: TenantDatabase): RoleStore {
  return {
    list: (ctx) => db.withTenant(ctx, (tx) => listRoles(tx, ctx)),
    create: (ctx, input) => db.withTenant(ctx, (tx) => createRole(tx, ctx, input)),
    update: (ctx, roleId, patch) => db.withTenant(ctx, (tx) => updateRole(tx, ctx, roleId, patch)),
    delete: (ctx, roleId) => db.withTenant(ctx, (tx) => deleteRole(tx, ctx, roleId)),
    restore: (ctx, roleId) => db.withTenant(ctx, (tx) => restoreRole(tx, ctx, roleId)),
    assign: (ctx, userId, ref) => db.withTenant(ctx, (tx) => assignRole(tx, ctx, userId, ref)),
    unassign: (ctx, userId) => db.withTenant(ctx, (tx) => unassignRole(tx, ctx, userId)),
    roleOf: (ctx, userId) => db.withTenant(ctx, (tx) => roleOfUser(tx, ctx.subAccountId, userId)),
  };
}
