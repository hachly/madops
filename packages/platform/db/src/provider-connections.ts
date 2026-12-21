// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { isUuid } from '@mados/shared';
import { openSealedSecret, secrets as store, type SealedSecret } from './secrets.ts';

interface Queryable {
  query<R extends object>(text: string, values?: unknown[]): Promise<{ rows: R[] }>;
}

const PURPOSE = 'tenancy.provider-connection';

const PROVIDER = /^[a-z0-9][a-z0-9._-]{0,63}$/;

function isPossibleRef(ref: string): boolean {
  if (ref === '' || ref.length > 400 || ref.includes('\u0000')) return false;
  return [...ref].length <= 200;
}

function isDataException(error: unknown): boolean {
  const code = error !== null && typeof error === 'object' ? (error as { code?: unknown }).code : undefined;
  return typeof code === 'string' && code.startsWith('22');
}

function checkSecrets(secrets: readonly string[]): void {
  if (secrets.length === 0) throw new Error('a provider connection keeps at least one secret');
  if (secrets.length > 3) throw new Error('a provider connection keeps at most 3 secrets');
  if (!secrets.every((s) => typeof s === 'string' && s !== '' && !s.includes('\u0000'))) {
    throw new Error("a provider connection's secrets are non-empty strings");
  }
}

export interface ProviderConnection {
  id: string;
  accountId: string;
  subAccountId: string | null;
  secrets: string[];
}

interface SealedRow {
  id: string;
  account_id: string;
  sub_account_id: string | null;
  secret_id: string;
  purpose: string;
  sealed: Buffer;
  data_key_id: string;
  data_key_sub_account_id: string | null;
  wraps: Record<string, unknown>;
}

const SEALED_COLUMNS = `id::text, account_id::text, sub_account_id::text, secret_id::text, purpose, sealed,
  data_key_id::text, data_key_sub_account_id::text, wraps`;

async function secretsOf(row: SealedRow): Promise<string[]> {
  const sealed: SealedSecret = {
    secretId: row.secret_id,
    accountId: row.account_id,
    subAccountId: row.sub_account_id,
    purpose: row.purpose,
    sealed: row.sealed,
    dataKey: { id: row.data_key_id, subAccountId: row.data_key_sub_account_id, wraps: row.wraps },
  };
  const list: unknown = JSON.parse(await openSealedSecret(sealed, PURPOSE));
  if (!Array.isArray(list) || !list.every((s): s is string => typeof s === 'string')) throw new Error(`provider connection ${row.id} keeps no list of secrets`);
  return list;
}

export async function findProviderConnection(db: Queryable, provider: string, ref: string): Promise<ProviderConnection | null> {
  if (!PROVIDER.test(provider) || !isPossibleRef(ref)) return null;
  let rows: (SealedRow & { older_valid: boolean })[];
  try {
    ({ rows } = await db.query<SealedRow & { older_valid: boolean }>(
      `SELECT ${SEALED_COLUMNS}, older_valid FROM tenancy.provider_connection($1, $2)`,
      [provider, ref],
    ));
  } catch (error) {
    if (isDataException(error)) return null;
    throw error;
  }
  const row = rows[0];
  if (!row) return null;
  const secrets = await secretsOf(row);
  return { id: row.id, accountId: row.account_id, subAccountId: row.sub_account_id, secrets: row.older_valid ? secrets : secrets.slice(0, 1) };
}

export interface ConnectionGate {
  add: string;
  change: string;
}

const GATE_NAME = /^[a-z_]+\.[a-z_]+$/;

function gateOf(gate: ConnectionGate | undefined, which: keyof ConnectionGate): string {
  const name = gate?.[which] ?? `tenancy.provider_connection_${which}`;
  if (!GATE_NAME.test(name)) throw new Error(`a provider connection gate is <schema>.<name>, got ${JSON.stringify(name)}`);
  return name;
}

export async function addProviderConnection(
  db: Queryable,
  connection: { id?: string; provider: string; ref: string; secrets: readonly string[] },
  gate?: ConnectionGate,
): Promise<string> {
  if (connection.id !== undefined && !isUuid(connection.id)) throw new Error(`a provider connection id must be a UUID, got ${JSON.stringify(connection.id)}`);
  checkSecrets(connection.secrets);
  const secretId = await store.put(db, { purpose: PURPOSE, value: JSON.stringify(connection.secrets) });
  const { rows } = await db.query<{ id: string }>(`SELECT ${gateOf(gate, 'add')}($1::uuid, $2, $3, $4::uuid)::text AS id`, [
    connection.id ?? null,
    connection.provider,
    connection.ref,
    secretId,
  ]);
  const id = rows[0]?.id;
  if (id === undefined) throw new Error('adding the provider connection answered no id');
  return id;
}

export async function rotateProviderSecrets(db: Queryable, id: string, secrets: readonly string[], gate?: ConnectionGate): Promise<boolean> {
  checkSecrets(secrets);
  const { rows } = await db.query<SealedRow>(`SELECT ${SEALED_COLUMNS} FROM tenancy.provider_connection_current($1::uuid)`, [id]);
  const current = rows[0];
  if (!current) return false;
  const kept = await secretsOf(current);
  if (kept.length === secrets.length && kept.every((s, i) => s === secrets[i])) return true;
  const secretId = await store.put(db, { purpose: PURPOSE, value: JSON.stringify(secrets), subAccountId: current.sub_account_id });
  const changed = await db.query<{ found: boolean }>(`SELECT ${gateOf(gate, 'change')}($1::uuid, $2::uuid) AS found`, [id, secretId]);
  return changed.rows[0]?.found === true;
}

export async function revokeProviderConnection(db: Queryable, id: string, gate?: ConnectionGate): Promise<boolean> {
  const { rows } = await db.query<{ found: boolean }>(`SELECT ${gateOf(gate, 'change')}($1::uuid, NULL) AS found`, [id]);
  return rows[0]?.found === true;
}
