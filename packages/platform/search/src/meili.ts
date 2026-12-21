// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface SearchIndexOptions {
  url: string;
  key?: string;
  prefix: string;
}

export function searchIndexFromEnv(env: NodeJS.ProcessEnv, database: { database?: string | undefined; connectionString?: string | undefined }): SearchIndexOptions {
  const prefix = database.database ?? (database.connectionString ? decodeURIComponent(new URL(database.connectionString).pathname.slice(1)) : '');
  if (!/^[A-Za-z0-9_-]+$/.test(prefix)) throw new Error(`the database's name (${prefix}) cannot name a search index`);
  const key = env['MEILI_MASTER_KEY'];
  return { url: env['MEILI_URL'] ?? `http://127.0.0.1:${env['MADOS_MEILI_PORT'] ?? '57700'}`, prefix, ...(key ? { key } : {}) };
}

export class MeiliError extends Error {
  readonly status: number;
  readonly code: string;
  constructor(status: number, code: string, message: string) {
    super(`Meilisearch ${status} ${code}: ${message}`);
    this.status = status;
    this.code = code;
  }
}

export const INDEXES = ['records', 'messages', 'state'] as const;
export type IndexName = (typeof INDEXES)[number];

export const indexUid = (options: SearchIndexOptions, name: IndexName) => `${options.prefix}_${name}`;

type BeforeSearch = (name: IndexName) => Promise<void>;
const readers = new Map<string, Set<BeforeSearch>>();

async function ready(index: SearchIndexOptions, name: IndexName): Promise<void> {
  const checks = readers.get(`${index.url}/${index.prefix}`);
  if (checks) for (const check of checks) await check(name);
}

export async function meili<T>(options: SearchIndexOptions, method: string, path: string, body?: unknown, signal?: AbortSignal): Promise<T> {
  if (method === 'POST' && path.endsWith('/search')) {
    const name = INDEXES.find((n) => path === `/indexes/${indexUid(options, n)}/search`);
    if (name) await ready(options, name);
  }
  const response = await fetch(`${options.url}${path}`, {
    method,
    headers: { 'content-type': 'application/json', ...(options.key ? { authorization: `Bearer ${options.key}` } : {}) },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    ...(signal === undefined ? {} : { signal }),
  });
  const text = await response.text();
  const parsed: unknown = text === '' ? null : JSON.parse(text);
  if (!response.ok) {
    const error = (parsed ?? {}) as { code?: string; message?: string };
    throw new MeiliError(response.status, error.code ?? 'unknown', error.message ?? text);
  }
  return parsed as T;
}
