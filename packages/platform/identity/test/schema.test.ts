// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { fileURLToPath } from 'node:url';
import { databaseUrls } from '@mados/db';
import { newId } from '@mados/shared';
import pg from 'pg';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

const urls = databaseUrls(process.env, fileURLToPath(new URL('..', import.meta.url)));

let admin: pg.Pool;
let app: pg.Pool;

beforeAll(() => {
  admin = new pg.Pool({ connectionString: urls.migrator, max: 2 });
  app = new pg.Pool({ connectionString: urls.app, max: 2 });
});

afterAll(async () => {
  await admin.end();
  await app.end();
});

describe('the identity schema', () => {
  it('has every table owned by the migration role, with row-level security enabled and forced', async () => {
    const { rows } = await admin.query(
      `SELECT c.relname AS table, pg_get_userbyid(c.relowner) AS owner,
              c.relrowsecurity AS enabled, c.relforcerowsecurity AS forced
       FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
       WHERE n.nspname = 'identity' AND c.relkind IN ('r', 'p') ORDER BY 1`,
    );
    expect(rows).toEqual(['app_client_links', 'clients', 'connect_tickets', 'front_clients', 'front_requests', 'front_tokens', 'grant_sessions', 'handover_tickets', 'hosts', 'mcp_clients', 'mcp_sign_ins', 'refresh_chains', 'sign_in_codes', 'subjects'].map((table) => ({ table, owner: 'mados_migrator', enabled: true, forced: true })));
  });

  it('gives the app role no table privileges and nothing to create, and only the three lookups to call', async () => {
    const { rows } = await admin.query(
      `SELECT c.relname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
       WHERE n.nspname = 'identity' AND (has_table_privilege('mados_app', c.oid, 'SELECT')
         OR has_table_privilege('mados_app', c.oid, 'INSERT') OR has_table_privilege('mados_app', c.oid, 'UPDATE')
         OR has_table_privilege('mados_app', c.oid, 'DELETE'))`,
    );
    expect(rows).toEqual([]);
    const { rows: create } = await admin.query(`SELECT has_schema_privilege('mados_app', 'identity', 'CREATE') AS can`);
    expect(create).toEqual([{ can: false }]);
    await expect(app.query(`SELECT * FROM identity.subjects`)).rejects.toMatchObject({ code: '42501' });
    const { rows: callable } = await admin.query<{ name: string }>(
      `SELECT p.proname AS name FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace
       WHERE n.nspname = 'identity' AND has_function_privilege('mados_app', p.oid, 'EXECUTE') ORDER BY 1`,
    );
    expect(callable.map((r) => r.name)).toEqual(['host_brand', 'host_client', 'subject_user']);
  });

  it('keeps an active host with one Brand only, across Accounts', async () => {
    const client = await admin.connect();
    try {
      await client.query('BEGIN');
      const ids = { a: newId(), b: newId(), brandA: newId(), brandB: newId() };
      for (const [account, brand] of [
        [ids.a, ids.brandA],
        [ids.b, ids.brandB],
      ] as const) {
        await client.query(`INSERT INTO accounts (id, name, kind) VALUES ($1, $2, 'agency')`, [account, `e2e ${account}`]);
        await client.query('INSERT INTO brands (account_id, id, name, is_default) VALUES ($1, $2, $3, true)', [account, brand, `e2e ${brand}`]);
      }
      const host = `app.${ids.a.slice(0, 8)}.example`;
      await client.query(`INSERT INTO identity.hosts (account_id, brand_id, host, kind) VALUES ($1, $2, $3, 'app')`, [ids.a, ids.brandA, host]);
      await expect(
        client.query(`INSERT INTO identity.hosts (account_id, brand_id, host, kind) VALUES ($1, $2, $3, 'app')`, [ids.b, ids.brandB, host]),
      ).rejects.toMatchObject({ code: '23505' });
    } finally {
      await client.query('ROLLBACK');
      client.release();
    }
  });
});
