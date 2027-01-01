// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { APP_ROLE, MIGRATOR_ROLE } from '@mados/db';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import pg from 'pg';
import { testUrls } from './db.ts';

const TABLES = ['account_user_roles', 'roles', 'sub_account_user_roles'];

let db: pg.Pool;

beforeAll(() => {
  db = new pg.Pool({ connectionString: testUrls().migrator, max: 2 });
});

afterAll(async () => {
  await db.end();
});

describe('the Role tables', () => {
  it('are owned by the migration role, with row-level security enabled and forced', async () => {
    const { rows } = await db.query(
      `SELECT c.relname AS table, pg_get_userbyid(c.relowner) AS owner, c.relrowsecurity AS enabled, c.relforcerowsecurity AS forced
       FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
       WHERE n.nspname = 'public' AND c.relname = ANY ($1) ORDER BY 1`,
      [TABLES],
    );
    expect(rows).toEqual(TABLES.map((table) => ({ table, owner: MIGRATOR_ROLE, enabled: true, forced: true })));
  });

  it('each have an app policy and a migrator policy, and no app policy passes with a constant true', async () => {
    const { rows } = await db.query<{ tablename: string; roles: string[]; qual: string | null; with_check: string | null }>(
      `SELECT tablename, roles::text[] AS roles, qual, with_check FROM pg_policies
       WHERE schemaname = 'public' AND tablename = ANY ($1)`,
      [TABLES],
    );
    for (const table of TABLES) {
      const policies = rows.filter((r) => r.tablename === table);
      expect(policies.some((p) => p.roles.includes(APP_ROLE))).toBe(true);
      expect(policies.some((p) => p.roles.includes(MIGRATOR_ROLE))).toBe(true);
    }
    const constant = rows.filter((r) => r.roles.includes(APP_ROLE) && (r.qual === 'true' || r.with_check === 'true'));
    expect(constant).toEqual([]);
  });

  it('cannot be hard-deleted by the app (deletes are soft, so they can be undone)', async () => {
    const { rows } = await db.query(`SELECT has_table_privilege($1, 'roles', 'DELETE') AS delete`, [APP_ROLE]);
    expect(rows).toEqual([{ delete: false }]);
  });

  it('give the app only role_holders and caller_reaches_all_of among the definer functions, and no CREATE in their schema', async () => {
    const { rows } = await db.query<{ name: string; callable: boolean }>(
      `SELECT p.proname AS name, has_function_privilege($1, p.oid, 'EXECUTE') AS callable
       FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace
       WHERE n.nspname = 'permissions' AND p.prosecdef ORDER BY 1`,
      [APP_ROLE],
    );
    expect(rows.filter((r) => r.callable).map((r) => r.name)).toEqual(['caller_reaches_all_of', 'role_holders']);
    expect(rows.length).toBeGreaterThan(1);
    const { rows: create } = await db.query(`SELECT has_schema_privilege($1, 'permissions', 'CREATE') AS create`, [APP_ROLE]);
    expect(create).toEqual([{ create: false }]);
  });
});
