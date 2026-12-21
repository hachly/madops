// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createCipheriv, createDecipheriv, createHash, randomBytes, randomUUID } from 'node:crypto';
import { isUuid } from '@mados/shared';

interface Queryable {
  query<R extends object>(text: string, values?: unknown[]): Promise<{ rows: R[] }>;
}

export interface MasterKey {
  readonly id: string;
  wrap(dataKey: Buffer, context: Buffer): Promise<Buffer>;
  unwrap(wrapped: Buffer, context: Buffer): Promise<Buffer>;
}

export interface SecretUse {
  action: 'put' | 'get' | 'delete' | 'rotate';
  accountId: string;
  subAccountId: string | null;
  secretId: string;
  purpose: string;
}

export interface SecretsConfig {
  masters: readonly MasterKey[];
  retired?: readonly MasterKey[];
  cacheMs?: number;
  onUse?: (use: SecretUse) => void;
}

export class SecretIntegrityError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'SecretIntegrityError';
  }
}

const VERSION = 1;
const NONCE = 12;
const TAG = 16;
const KEY_BYTES = 32;

function sealBytes(key: Buffer, plaintext: Buffer, context: Buffer): Buffer {
  const nonce = randomBytes(NONCE);
  const cipher = createCipheriv('aes-256-gcm', key, nonce);
  cipher.setAAD(context);
  const body = Buffer.concat([cipher.update(plaintext), cipher.final()]);
  return Buffer.concat([Buffer.from([VERSION]), nonce, cipher.getAuthTag(), body]);
}

function openBytes(key: Buffer, sealed: Buffer, context: Buffer): Buffer {
  if (sealed.length <= 1 + NONCE + TAG || sealed[0] !== VERSION) throw new SecretIntegrityError('a sealed value has an unknown format');
  try {
    const decipher = createDecipheriv('aes-256-gcm', key, sealed.subarray(1, 1 + NONCE));
    decipher.setAAD(context);
    decipher.setAuthTag(sealed.subarray(1 + NONCE, 1 + NONCE + TAG));
    return Buffer.concat([decipher.update(sealed.subarray(1 + NONCE + TAG)), decipher.final()]);
  } catch {
    throw new SecretIntegrityError('a sealed value does not open with its key, place and purpose');
  }
}

export function localMasterKey(key: Buffer | string, id = 'local'): MasterKey {
  const bytes = Buffer.from(typeof key === 'string' ? Buffer.from(key, 'base64') : key);
  if (bytes.length !== KEY_BYTES) throw new Error(`a local master key is ${KEY_BYTES} bytes`);
  if (!/^[a-z0-9][a-z0-9._-]{0,63}$/.test(id)) throw new Error(`a local master key's id is a short slug, got ${JSON.stringify(id)}`);
  return {
    id,
    wrap: (dataKey, context) => Promise.resolve(sealBytes(bytes, dataKey, context)),
    unwrap: (wrapped, context) => Promise.resolve(openBytes(bytes, wrapped, context)),
  };
}

const DEVELOPMENT_KEY_ID = 'local-development';
const developmentMasterKey = (): MasterKey =>
  localMasterKey(createHash('sha256').update('mados development secrets: never for production').digest(), DEVELOPMENT_KEY_ID);

const KMS_KEY_NAME = /^projects\/[^/]+\/locations\/[^/]+\/keyRings\/[^/]+\/cryptoKeys\/[^/]+$/;

export interface CloudKmsOptions {
  keyName: string;
  accessToken: () => Promise<string>;
  fetch?: typeof fetch;
}

export function cloudKmsMasterKey(options: CloudKmsOptions): MasterKey {
  if (!KMS_KEY_NAME.test(options.keyName)) throw new Error(`not a Cloud KMS crypto key name: ${options.keyName}`);
  const send = options.fetch ?? fetch;
  async function call(verb: 'encrypt' | 'decrypt', body: Record<string, string>, field: string): Promise<Buffer> {
    const response = await send(`https://cloudkms.googleapis.com/v1/${options.keyName}:${verb}`, {
      method: 'POST',
      headers: { authorization: `Bearer ${await options.accessToken()}`, 'content-type': 'application/json' },
      body: JSON.stringify(body),
    });
    if (!response.ok) throw new Error(`Cloud KMS ${verb} with ${options.keyName} answered ${response.status}`);
    const out = (await response.json()) as Record<string, unknown>;
    const value = out[field];
    if (typeof value !== 'string') throw new Error(`Cloud KMS ${verb} answered no ${field}`);
    return Buffer.from(value, 'base64');
  }
  return {
    id: `gcp-kms:${options.keyName}`,
    wrap: (dataKey, context) =>
      call('encrypt', { plaintext: dataKey.toString('base64'), additionalAuthenticatedData: context.toString('base64') }, 'ciphertext'),
    unwrap: (wrapped, context) =>
      call('decrypt', { ciphertext: wrapped.toString('base64'), additionalAuthenticatedData: context.toString('base64') }, 'plaintext'),
  };
}

export function metadataAccessToken(send: typeof fetch = fetch): () => Promise<string> {
  let cached: { token: string; until: number } | undefined;
  return async () => {
    if (cached && cached.until > performance.now()) return cached.token;
    const response = await send('http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/token', {
      headers: { 'Metadata-Flavor': 'Google' },
    });
    if (!response.ok) throw new Error(`the metadata server answered ${response.status} for an access token`);
    const out = (await response.json()) as { access_token?: unknown; expires_in?: unknown };
    if (typeof out.access_token !== 'string') throw new Error('the metadata server answered no access token');
    const seconds = typeof out.expires_in === 'number' ? out.expires_in : 300;
    cached = { token: out.access_token, until: performance.now() + Math.max(0, seconds - 60) * 1000 };
    return cached.token;
  };
}

function list(value: string | undefined): string[] {
  return (value ?? '').split(',').map((s) => s.trim()).filter((s) => s !== '');
}

function localKeys(value: string | undefined, name: string): MasterKey[] {
  return list(value).map((entry) => {
    const at = entry.indexOf(':');
    if (at < 1) throw new Error(`${name} lists keys as <id>:<base64 of 32 bytes>, separated by commas`);
    return localMasterKey(entry.slice(at + 1), entry.slice(0, at));
  });
}

export function secretsConfigFromEnv(env: Record<string, string | undefined> = process.env): SecretsConfig {
  const token = metadataAccessToken();
  const kms = (names: string | undefined) => list(names).map((keyName) => cloudKmsMasterKey({ keyName, accessToken: token }));
  const masters = [...kms(env['MADOS_SECRETS_KMS_KEYS']), ...localKeys(env['MADOS_SECRETS_KEYS'], 'MADOS_SECRETS_KEYS')];
  const retired = [...kms(env['MADOS_SECRETS_RETIRED_KMS_KEYS']), ...localKeys(env['MADOS_SECRETS_RETIRED_KEYS'], 'MADOS_SECRETS_RETIRED_KEYS')];
  if (masters.length === 0) {
    if (env['NODE_ENV'] === 'production') {
      throw new Error('no master key for the secrets store: set MADOS_SECRETS_KMS_KEYS (Cloud KMS) or MADOS_SECRETS_KEYS (local keys)');
    }
    masters.push(developmentMasterKey());
  }
  return { masters, retired };
}

let configured: SecretsConfig | undefined;
const cache = new Map<string, { key: Buffer; until: number }>();
const CACHE_LIMIT = 10_000;

function settings(): SecretsConfig {
  configured ??= secretsConfigFromEnv();
  if (process.env['NODE_ENV'] === 'production' && configured.masters.some((m) => m.id === DEVELOPMENT_KEY_ID)) {
    throw new Error('the development master key is never used in production');
  }
  return configured;
}

interface DataKeyRow {
  id: string;
  account_id: string;
  sub_account_id: string | null;
  wraps: Record<string, unknown>;
}

const placeOf = (accountId: string, subAccountId: string | null) => (subAccountId === null ? `account:${accountId}` : `sub-account:${subAccountId}`);
const keyContext = (place: string, keyId: string) => Buffer.from(`mados/data-key/1|${place}|${keyId}`);
const secretContext = (place: string, purpose: string, secretId: string) => Buffer.from(`mados/secret/1|${place}|${purpose}|${secretId}`);

async function unwrapDataKey(row: DataKeyRow): Promise<Buffer> {
  const config = settings();
  const cacheKey = `${row.id}|${createHash('sha256').update(JSON.stringify(row.wraps)).digest('hex')}`;
  const hit = cache.get(cacheKey);
  if (hit && hit.until > performance.now()) return hit.key;
  const context = keyContext(placeOf(row.account_id, row.sub_account_id), row.id);
  let failure: unknown = new SecretIntegrityError(`no master key configured here holds data key ${row.id}`);
  for (const master of [...config.masters, ...(config.retired ?? [])]) {
    const wrapped = row.wraps[master.id];
    if (typeof wrapped !== 'string') continue;
    try {
      const key = await master.unwrap(Buffer.from(wrapped, 'base64'), context);
      if (key.length !== KEY_BYTES) throw new SecretIntegrityError(`data key ${row.id} is not ${KEY_BYTES} bytes`);
      if (cache.size >= CACHE_LIMIT) cache.delete(cache.keys().next().value ?? '');
      cache.set(cacheKey, { key, until: performance.now() + (config.cacheMs ?? 5 * 60_000) });
      return key;
    } catch (error) {
      failure = error;
    }
  }
  throw failure;
}

async function wrapAll(key: Buffer, context: Buffer): Promise<Record<string, string>> {
  const wraps: Record<string, string> = {};
  for (const master of settings().masters) wraps[master.id] = (await master.wrap(key, context)).toString('base64');
  return wraps;
}

async function currentDataKey(db: Queryable, accountId: string, subAccountId: string | null): Promise<{ id: string; key: Buffer }> {
  const select = () =>
    db.query<DataKeyRow>(
      `SELECT id::text, account_id::text, sub_account_id::text, wraps FROM secrets.data_keys
       WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND retired_at IS NULL`,
      [accountId, subAccountId],
    );
  let row = (await select()).rows[0];
  if (!row) {
    const id = randomUUID();
    const key = randomBytes(KEY_BYTES);
    const wraps = await wrapAll(key, keyContext(placeOf(accountId, subAccountId), id));
    await db.query(
      `INSERT INTO secrets.data_keys (account_id, sub_account_id, id, wraps) VALUES ($1, $2, $3, $4)
       ON CONFLICT (account_id, sub_account_id) WHERE retired_at IS NULL DO NOTHING`,
      [accountId, subAccountId, id, JSON.stringify(wraps)],
    );
    row = (await select()).rows[0];
    if (!row) throw new Error('the data key vanished as it was made');
  }
  return { id: row.id, key: await unwrapDataKey(row) };
}

const PURPOSE = /^[a-z][a-z0-9-]*(\.[a-z0-9-]+)+$/;
const MAX_VALUE_BYTES = 64 * 1024;

function checkPurpose(purpose: string): void {
  if (!PURPOSE.test(purpose) || purpose.length > 64) throw new Error(`a secret's purpose looks like "<module>.<what>", got ${JSON.stringify(purpose)}`);
}

async function tenantOf(db: Queryable): Promise<{ accountId: string; subAccountId: string | null }> {
  const { rows } = await db.query<{ account_id: string | null; sub_account_id: string | null }>(
    'SELECT tenancy.account_id()::text AS account_id, tenancy.sub_account_id()::text AS sub_account_id',
  );
  const row = rows[0];
  if (!row?.account_id) throw new Error('secrets are kept and read inside a tenant transaction');
  return { accountId: row.account_id, subAccountId: row.sub_account_id };
}

function heard(use: SecretUse): void {
  try {
    settings().onUse?.(use);
  } catch {
  }
}

export interface SealedSecret {
  secretId: string;
  accountId: string;
  subAccountId: string | null;
  purpose: string;
  sealed: Buffer;
  dataKey: { id: string; subAccountId: string | null; wraps: Record<string, unknown> };
}

export async function openSealedSecret(secret: SealedSecret, purpose: string): Promise<string> {
  if (secret.purpose !== purpose) throw new SecretIntegrityError(`secret ${secret.secretId} is kept for ${secret.purpose}, not ${purpose}`);
  if (secret.dataKey.subAccountId !== secret.subAccountId) throw new SecretIntegrityError(`secret ${secret.secretId} is sealed with another place's key`);
  const key = await unwrapDataKey({ id: secret.dataKey.id, account_id: secret.accountId, sub_account_id: secret.dataKey.subAccountId, wraps: secret.dataKey.wraps });
  const plain = openBytes(key, secret.sealed, secretContext(placeOf(secret.accountId, secret.subAccountId), secret.purpose, secret.secretId));
  heard({ action: 'get', accountId: secret.accountId, subAccountId: secret.subAccountId, secretId: secret.secretId, purpose });
  return plain.toString('utf8');
}

interface SecretRow {
  id: string;
  account_id: string;
  sub_account_id: string | null;
  purpose: string;
  sealed: Buffer;
  data_key_id: string;
  key_sub_account_id: string | null;
  wraps: Record<string, unknown>;
}

const SELECT_SEALED = `SELECT s.id::text, s.account_id::text, s.sub_account_id::text, s.purpose, s.sealed,
                              k.id::text AS data_key_id, k.sub_account_id::text AS key_sub_account_id, k.wraps
                       FROM secrets.secrets s JOIN secrets.data_keys k ON k.account_id = s.account_id AND k.id = s.data_key_id`;

const sealedOf = (row: SecretRow): SealedSecret => ({
  secretId: row.id,
  accountId: row.account_id,
  subAccountId: row.sub_account_id,
  purpose: row.purpose,
  sealed: row.sealed,
  dataKey: { id: row.data_key_id, subAccountId: row.key_sub_account_id, wraps: row.wraps },
});

async function sealInto(
  db: Queryable,
  where: { accountId: string; subAccountId: string | null },
  purpose: string,
  value: string,
): Promise<string> {
  checkValue(value);
  const key = await currentDataKey(db, where.accountId, where.subAccountId);
  const id = randomUUID();
  const sealed = sealBytes(key.key, Buffer.from(value, 'utf8'), secretContext(placeOf(where.accountId, where.subAccountId), purpose, id));
  await db.query('INSERT INTO secrets.secrets (account_id, sub_account_id, id, purpose, data_key_id, sealed) VALUES ($1, $2, $3, $4, $5, $6)', [
    where.accountId,
    where.subAccountId,
    id,
    purpose,
    key.id,
    sealed,
  ]);
  return id;
}

function checkValue(value: string): void {
  if (typeof value !== 'string' || value === '') throw new Error('a secret is a non-empty string');
  if (Buffer.byteLength(value, 'utf8') > MAX_VALUE_BYTES) throw new Error(`a secret is at most ${MAX_VALUE_BYTES} bytes`);
}

async function put(db: Queryable, input: { purpose: string; value: string; subAccountId?: string | null }): Promise<string> {
  checkPurpose(input.purpose);
  const here = await tenantOf(db);
  const where = { accountId: here.accountId, subAccountId: input.subAccountId === undefined ? here.subAccountId : input.subAccountId };
  const id = await sealInto(db, where, input.purpose, input.value);
  heard({ action: 'put', ...where, secretId: id, purpose: input.purpose });
  return id;
}

async function get(db: Queryable, id: string, purpose: string): Promise<string | null> {
  checkPurpose(purpose);
  if (!isUuid(id)) return null;
  await tenantOf(db);
  const { rows } = await db.query<SecretRow>(`${SELECT_SEALED} WHERE s.id = $1`, [id]);
  const row = rows[0];
  return row ? openSealedSecret(sealedOf(row), purpose) : null;
}

async function remove(db: Queryable, id: string): Promise<boolean> {
  if (!isUuid(id)) return false;
  await tenantOf(db);
  const { rows } = await db.query<{ account_id: string; sub_account_id: string | null; purpose: string }>(
    'DELETE FROM secrets.secrets WHERE id = $1 RETURNING account_id::text, sub_account_id::text, purpose',
    [id],
  );
  const row = rows[0];
  if (!row) return false;
  heard({ action: 'delete', accountId: row.account_id, subAccountId: row.sub_account_id, secretId: id, purpose: row.purpose });
  return true;
}

async function rotate(db: Queryable, options: { subAccountId?: string | null } = {}): Promise<number> {
  const here = await tenantOf(db);
  const subAccountId = options.subAccountId === undefined ? here.subAccountId : options.subAccountId;
  const place = placeOf(here.accountId, subAccountId);
  await db.query(
    `UPDATE secrets.data_keys SET retired_at = now()
     WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND retired_at IS NULL`,
    [here.accountId, subAccountId],
  );
  const fresh = await currentDataKey(db, here.accountId, subAccountId);
  const { rows } = await db.query<SecretRow>(
    `${SELECT_SEALED} WHERE s.account_id = $1 AND s.sub_account_id IS NOT DISTINCT FROM $2 AND s.data_key_id <> $3`,
    [here.accountId, subAccountId, fresh.id],
  );
  for (const row of rows) {
    const secret = sealedOf(row);
    const old = await unwrapDataKey({ id: row.data_key_id, account_id: row.account_id, sub_account_id: row.key_sub_account_id, wraps: row.wraps });
    const context = secretContext(place, row.purpose, row.id);
    const resealed = sealBytes(fresh.key, openBytes(old, secret.sealed, context), context);
    await db.query('UPDATE secrets.secrets SET data_key_id = $3, sealed = $4 WHERE account_id = $1 AND id = $2', [here.accountId, row.id, fresh.id, resealed]);
    heard({ action: 'rotate', accountId: here.accountId, subAccountId, secretId: row.id, purpose: row.purpose });
  }
  await db.query(
    `DELETE FROM secrets.data_keys WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND retired_at IS NOT NULL`,
    [here.accountId, subAccountId],
  );
  return rows.length;
}

export const secrets = { put, get, delete: remove, rotate } as const;

export async function rewrapDataKeys(db: Queryable): Promise<number> {
  const wanted = settings().masters.map((m) => m.id).sort().join('\n');
  const { rows } = await db.query<DataKeyRow>('SELECT id::text, account_id::text, sub_account_id::text, wraps FROM secrets.data_keys ORDER BY account_id, id');
  let rewrapped = 0;
  for (const row of rows) {
    if (Object.keys(row.wraps).sort().join('\n') === wanted) continue;
    const key = await unwrapDataKey(row);
    const wraps = await wrapAll(key, keyContext(placeOf(row.account_id, row.sub_account_id), row.id));
    await db.query('UPDATE secrets.data_keys SET wraps = $3 WHERE account_id = $1 AND id = $2', [row.account_id, row.id, JSON.stringify(wraps)]);
    rewrapped += 1;
  }
  return rewrapped;
}

function qualified(relation: string): string {
  const parts = relation.split('.');
  if (parts.length !== 2 || !parts.every((p) => /^[a-z_][a-z0-9_]*$/.test(p))) throw new Error(`not a table name: ${relation}`);
  return parts.map((p) => `"${p}"`).join('.');
}

export async function sealStagedSecrets(db: Queryable): Promise<number> {
  const { rows } = await db.query<{
    relation: string;
    column_name: string;
    account_id: string;
    sub_account_id: string | null;
    row_id: string;
    purpose: string;
    plaintext: string;
  }>('SELECT relation, column_name, account_id::text, sub_account_id::text, row_id::text, purpose, plaintext FROM secrets.unsealed ORDER BY 1, 2, 3, 5');
  for (const row of rows) {
    checkPurpose(row.purpose);
    if (!/^[a-z_][a-z0-9_]*$/.test(row.column_name)) throw new Error(`not a column name: ${row.column_name}`);
    const id = await sealInto(db, { accountId: row.account_id, subAccountId: row.sub_account_id }, row.purpose, row.plaintext);
    await db.query(`UPDATE ${qualified(row.relation)} SET "${row.column_name}" = $3 WHERE account_id = $1 AND id = $2`, [row.account_id, row.row_id, id]);
    await db.query('DELETE FROM secrets.unsealed WHERE relation = $1 AND column_name = $2 AND account_id = $3 AND row_id = $4', [
      row.relation,
      row.column_name,
      row.account_id,
      row.row_id,
    ]);
  }
  return rows.length;
}
