// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

interface Queryable {
  query<R extends object>(text: string, values?: unknown[]): Promise<{ rows: R[] }>;
}

export interface AppReach {
  appId: string;
  subAccountIds: readonly string[] | null;
}

export class AppReachRefused extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'AppReachRefused';
  }
}

async function put(db: Queryable, values: unknown[]): Promise<void> {
  await db.query('SAVEPOINT app_reach');
  try {
    await db.query('SELECT tenancy.app_access_put($1::uuid, $2, $3::uuid[], $4)', values);
  } catch (err) {
    await db.query('ROLLBACK TO SAVEPOINT app_reach');
    if ((err as { code?: unknown }).code === '42501') throw new AppReachRefused((err as Error).message);
    throw err;
  }
  await db.query('RELEASE SAVEPOINT app_reach');
}

export async function putAppReach(db: Queryable, reach: AppReach): Promise<void> {
  await put(db, [reach.appId, reach.subAccountIds === null, [...(reach.subAccountIds ?? [])], false]);
}
