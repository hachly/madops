// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ClientBase, QueryResultRow } from 'pg';

export { kept } from '@mados/tools';

export interface Place {
  subAccountId: string;
  accountId: string;
}

export async function rows<R extends QueryResultRow>(db: ClientBase, text: string, values: unknown[] = [], name?: string): Promise<R[]> {
  const result = name ? await db.query<R>({ name, text, values }) : await db.query<R>(text, values);
  return result.rows;
}

export function slug(name: string): string {
  return name
    .toLowerCase()
    .normalize('NFKD')
    .replace(/[̀-ͯ]/g, '')
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-|-$/g, '');
}

