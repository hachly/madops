// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { drizzle } from 'drizzle-orm/node-postgres';
import { migrate } from 'drizzle-orm/node-postgres/migrator';
import pg from 'pg';
import { sealStagedSecrets } from './secrets.ts';
import type { DatabaseUrls } from './urls.ts';
const ROLES_SQL = fileURLToPath(new URL('../migrations/bootstrap/roles.sql', import.meta.url));

const MIGRATION_LOCK = 4_706_170_727_371;

export interface MigrationSet {
  name: string;
  folder: string;
  table: string;
  after: string[];
}

interface Declaration {
  table?: unknown;
  after?: unknown;
}

export function workspaceRoot(from: string = fileURLToPath(new URL('.', import.meta.url))): string {
  for (let dir = path.resolve(from); ; dir = path.dirname(dir)) {
    if (existsSync(path.join(dir, 'pnpm-workspace.yaml'))) return dir;
    if (path.dirname(dir) === dir) throw new Error(`no pnpm-workspace.yaml at or above ${from}`);
  }
}

function packageDirs(root: string): string[] {
  const yaml = readFileSync(path.join(root, 'pnpm-workspace.yaml'), 'utf8');
  const globs: string[] = [];
  let inPackages = false;
  for (const line of yaml.split('\n')) {
    if (/^packages:\s*$/.test(line)) {
      inPackages = true;
      continue;
    }
    if (inPackages) {
      const match = /^\s+-\s+["']?([^"'#\s]+)["']?/.exec(line);
      if (match?.[1]) globs.push(match[1]);
      else if (/^\S/.test(line)) inPackages = false;
    }
  }
  const dirs: string[] = [];
  for (const glob of globs) {
    if (glob.endsWith('/*')) {
      const parent = path.join(root, glob.slice(0, -2));
      if (!existsSync(parent)) continue;
      for (const entry of readdirSync(parent).sort()) {
        const dir = path.join(parent, entry);
        if (statSync(dir).isDirectory() && existsSync(path.join(dir, 'package.json'))) dirs.push(dir);
      }
    } else if (existsSync(path.join(root, glob, 'package.json'))) {
      dirs.push(path.join(root, glob));
    }
  }
  return dirs;
}

export function migrationSets(root: string = workspaceRoot()): MigrationSet[] {
  const sets: MigrationSet[] = [];
  for (const dir of packageDirs(root)) {
    const manifest = JSON.parse(readFileSync(path.join(dir, 'package.json'), 'utf8')) as {
      name?: string;
      mados?: { migrations?: Declaration };
    };
    const name = manifest.name ?? path.relative(root, dir);
    const folder = path.join(dir, 'migrations');
    const declared = manifest.mados?.migrations;
    if (!declared) {
      if (existsSync(folder)) {
        throw new Error(`${name} has a migrations folder but no "mados.migrations" in its package.json`);
      }
      continue;
    }
    if (!existsSync(path.join(folder, 'meta', '_journal.json'))) {
      throw new Error(`${name} declares migrations but has no migrations/meta/_journal.json`);
    }
    if (typeof declared.table !== 'string' || !/^__[a-z0-9_]+$/.test(declared.table)) {
      throw new Error(`${name}: mados.migrations.table must look like "__name_migrations"`);
    }
    const after = declared.after ?? [];
    if (!Array.isArray(after) || !after.every((a): a is string => typeof a === 'string')) {
      throw new Error(`${name}: mados.migrations.after must be a list of package names`);
    }
    sets.push({ name, folder, table: declared.table, after });
  }

  const byName = new Map(sets.map((s) => [s.name, s]));
  const tables = new Map<string, string>();
  for (const set of sets) {
    const other = tables.get(set.table);
    if (other) throw new Error(`${set.name} and ${other} share the journal table ${set.table}`);
    tables.set(set.table, set.name);
    for (const dep of set.after) {
      if (!byName.has(dep)) throw new Error(`${set.name} runs after ${dep}, which declares no migrations`);
    }
  }

  const ordered: MigrationSet[] = [];
  const placed = new Set<string>();
  const remaining = [...sets].sort((a, b) => a.name.localeCompare(b.name));
  while (remaining.length) {
    const index = remaining.findIndex((s) => s.after.every((dep) => placed.has(dep)));
    if (index === -1) throw new Error(`migrations depend on each other in a circle: ${remaining.map((s) => s.name).join(', ')}`);
    const [next] = remaining.splice(index, 1);
    if (!next) break;
    ordered.push(next);
    placed.add(next.name);
  }
  return ordered;
}

async function withClient<T>(url: string, fn: (client: pg.Client) => Promise<T>): Promise<T> {
  const client = new pg.Client({ connectionString: url });
  client.on('notice', (said) => said.severity === 'WARNING' && console.log(JSON.stringify({ migration: said.message })));
  await client.connect();
  try {
    return await fn(client);
  } finally {
    await client.end();
  }
}

export async function ensureRoles(adminUrl: string): Promise<void> {
  const sql = readFileSync(ROLES_SQL, 'utf8');
  await withClient(adminUrl, async (client) => {
    await client.query('SELECT pg_advisory_lock($1)', [MIGRATION_LOCK]);
    await client.query(sql);
  });
}

async function refuseMuslCollation(client: pg.Client): Promise<void> {
  const { rows } = await client.query<{ name: string; collate: string; glibc: boolean }>(
    `SELECT datname AS name, datcollate AS collate, version() LIKE '%-linux-gnu%' AS glibc FROM pg_database
      WHERE datname = current_database() AND datlocprovider = 'c' AND datcollate NOT IN ('C', 'POSIX') AND datcollversion IS NULL`,
  );
  const found = rows[0];
  if (found?.glibc) {
    throw new Error(
      `database ${found.name} sorts text by its ${found.collate} locale as musl (the alpine image) did, which this glibc server reads differently, so its text indexes no longer match. ` +
        'Start this server on a new data volume (compose.yaml names one), then make the database again (pnpm db:worktree create).',
    );
  }
}

export async function migrateDatabase(
  urls: Pick<DatabaseUrls, 'admin' | 'migrator'>,
  sets: readonly MigrationSet[] = migrationSets(),
): Promise<string[]> {
  if (urls.admin) await ensureRoles(urls.admin);
  await withClient(urls.migrator, async (client) => {
    await refuseMuslCollation(client);
    await client.query('SELECT pg_advisory_lock($1)', [MIGRATION_LOCK]);
    try {
      const db = drizzle(client);
      for (const set of sets) {
        try {
          await migrate(db, { migrationsFolder: set.folder, migrationsTable: set.table });
        } catch (err) {
          throw new Error(`${set.name}: ${(err as Error).message}`, { cause: err });
        }
      }
      if (sets.some((set) => set.name === '@mados/db')) {
        await client.query('SELECT tenancy.defer_foreign_keys()');
        await client.query('SELECT tenancy.hoist_policy_calls()');
        await client.query('BEGIN');
        try {
          await sealStagedSecrets(client);
          await client.query('COMMIT');
        } catch (err) {
          await client.query('ROLLBACK');
          throw new Error(`sealing staged secrets: ${(err as Error).message}`, { cause: err });
        }
      }
    } finally {
      await client.query('SELECT pg_advisory_unlock($1)', [MIGRATION_LOCK]);
    }
  });
  return sets.map((s) => s.name);
}
