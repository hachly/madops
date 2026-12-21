// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash, createHmac, randomBytes, timingSafeEqual } from 'node:crypto';
import type { Pool } from 'pg';
import { MCP_CALLBACK_PATH, type Instances } from './instances.ts';
import type { OutsideRead } from './passwords.ts';

export const MCP_REGISTER_PATH = '/oauth/mcp/register';
export { MCP_CALLBACK_PATH };

const REGISTERED_PREFIX = 'mcp_';
const sha256 = (text: string) => createHash('sha256').update(text).digest('hex');
const LOOPBACK = new Set(['localhost', '127.0.0.1', '[::1]']);
const STATE_MS = 30 * 60_000;
const DOCUMENT_MS = 5 * 60_000;

export interface McpClient {
  accountId: string;
  host: string;
  clientId: string;
  name: string;
  redirectUris: readonly string[];
  registered: boolean;
  serviceClientId: string | null;
}

export interface McpRefusal {
  refused: { error: string; description: string; status?: number };
}

export function metadataAddress(clientId: string): URL | null {
  if (!clientId.startsWith('https://') || clientId.length > 2000 || !URL.canParse(clientId)) return null;
  const url = new URL(clientId);
  if (url.hash !== '' || url.username !== '' || url.password !== '' || url.pathname === '/' || url.href !== clientId) return null;
  if (url.pathname.split('/').some((part) => part === '.' || part === '..')) return null;
  return url;
}

const UNSAFE_SCHEMES = new Set(['javascript:', 'data:', 'file:', 'blob:', 'about:', 'vbscript:', 'filesystem:', 'view-source:', 'ws:', 'wss:', 'ftp:']);

export function redirectAllowed(uri: string): boolean {
  if (uri.length > 2000 || !URL.canParse(uri)) return false;
  const url = new URL(uri);
  if (url.hash !== '' || url.username !== '' || url.password !== '') return false;
  if (url.protocol === 'https:') return true;
  if (url.protocol === 'http:') return LOOPBACK.has(url.hostname);
  return /^[a-z][a-z0-9+.-]*:$/.test(url.protocol) && !UNSAFE_SCHEMES.has(url.protocol);
}

export function redirectMatches(registered: readonly string[], given: string): boolean {
  if (registered.includes(given)) return true;
  if (!URL.canParse(given)) return false;
  const asked = new URL(given);
  if (asked.protocol !== 'http:' || !LOOPBACK.has(asked.hostname) || asked.hash !== '') return false;
  return registered.some((uri) => {
    if (!URL.canParse(uri)) return false;
    const known = new URL(uri);
    return known.protocol === 'http:' && known.hostname === asked.hostname && known.pathname === asked.pathname && known.search === asked.search;
  });
}

export const plainName = (value: unknown): string | null => {
  if (typeof value !== 'string') return null;
  // eslint-disable-next-line no-control-regex -- control characters are exactly what is taken out
  const name = value.replace(/[\u0000-\u001f\u007f]+/g, ' ').trim().slice(0, 100);
  return name === '' ? null : name;
};

function signsInPublic(doc: Record<string, unknown>): boolean {
  const method = doc['token_endpoint_auth_method'];
  const methods = doc['token_endpoint_auth_methods_supported'];
  return method === undefined || method === 'none' || (Array.isArray(methods) && methods.includes('none'));
}

export const redirectsOf = (value: unknown): string[] | null => {
  if (!Array.isArray(value) || value.length === 0 || value.length > 10) return null;
  const uris = value.filter((v): v is string => typeof v === 'string');
  return uris.length === value.length && uris.every(redirectAllowed) ? [...new Set(uris)] : null;
};

interface Row {
  account_id: string;
  host: string;
  client_id: string;
  name: string;
  redirect_uris: string[];
  registered: boolean;
  service_client_id: string | null;
}

const clientOf = (row: Row): McpClient => ({
  accountId: row.account_id,
  host: row.host,
  clientId: row.client_id,
  name: row.name,
  redirectUris: row.redirect_uris,
  registered: row.registered,
  serviceClientId: row.service_client_id,
});

export interface McpClients {
  ours(clientId: string): boolean;
  forSignIn(host: string, clientId: string, mayAdd: () => boolean): Promise<McpClient | McpRefusal>;
  standsIn(clientId: string): Promise<boolean>;
  began(signIn: { id: string; host: string; clientId: string; redirectUri: string; authRequest: string | null; state?: string | null }): Promise<void>;
  landed(id: string, host: string, code: string): Promise<void>;
  redeem(value: { host: string; clientId: string; redirectUri: string; code: string }): Promise<boolean>;
  kept(host: string, clientId: string): Promise<McpClient | null>;
  byService(serviceClientId: string): Promise<McpClient | null>;
  service(client: McpClient): Promise<string>;
  register(host: string, metadata: unknown): Promise<{ status: number; body: Record<string, unknown> }>;
  describe(clientId: string): Promise<{ name: string; redirectUris: string[] } | McpRefusal>;
  standIn(host: string, frontClientId: string, name: string, redirectUri: string): Promise<McpClient | null>;
  seal(value: { signIn: string; host: string; clientId: string; redirectUri: string; state: string | null }): string;
  open(sealed: string, host: string): { signIn: string; clientId: string; redirectUri: string; state: string | null } | null;
}

export function mcpClients(options: { pool: Pool; instances: Pick<Instances, 'mcpClient' | 'removeMcpClient'>; outside?: OutsideRead; sealKey: Buffer; now?: () => number }): McpClients {
  const { pool } = options;
  const now = options.now ?? Date.now;
  const stateKey = createHmac('sha256', options.sealKey).update('mcp-sign-in-state').digest();
  const documents = new Map<string, { at: number; read: { name: string; redirectUris: string[] } | McpRefusal }>();
  const refusal = (error: string, description: string): McpRefusal => ({ refused: { error, description } });

  async function accountOf(host: string): Promise<string | null> {
    const { rows } = await pool.query<{ account_id: string; kind: string }>('SELECT account_id, kind FROM identity.host_brand($1)', [host]);
    const found = rows[0];
    return found !== undefined && found.kind === 'app' ? found.account_id : null;
  }

  async function readDocument(url: URL): Promise<{ name: string; redirectUris: string[] } | McpRefusal> {
    const cached = documents.get(url.href);
    if (cached && now() - cached.at < DOCUMENT_MS) return cached.read;
    let read: { name: string; redirectUris: string[] } | McpRefusal;
    if (!options.outside) read = refusal('invalid_client', 'this server reads no client metadata documents');
    else {
      const answer = await options.outside(url.href).catch(() => null);
      const doc = answer !== null && answer.status === 200 && typeof answer.json === 'object' && answer.json !== null ? (answer.json as Record<string, unknown>) : null;
      const redirectUris = doc === null ? null : redirectsOf(doc['redirect_uris']);
      if (doc === null) read = refusal('invalid_client', 'the client metadata document could not be read');
      else if (doc['client_id'] !== url.href) read = refusal('invalid_client', "the client metadata document's client_id is not its own address");
      else if (redirectUris === null) read = refusal('invalid_client', "the client metadata document names no redirect_uris this server takes (https, http on the loopback, or an app's own scheme)");
      else if (!signsInPublic(doc)) read = refusal('invalid_client', 'only public clients (token_endpoint_auth_method none) sign in here');
      else read = { name: plainName(doc['client_name']) ?? url.host, redirectUris };
    }
    if (documents.size > 1_000) documents.clear();
    documents.set(url.href, { at: now(), read });
    return read;
  }

  const select = 'SELECT account_id, host, client_id, name, redirect_uris, registered, service_client_id FROM identity.mcp_clients';

  async function sweep(accountId: string, host: string): Promise<void> {
    const { rows } = await pool.query<{ client_id: string; service_client_id: string | null }>(
      `SELECT c.client_id, c.service_client_id FROM identity.mcp_clients c
        WHERE c.account_id = $1 AND c.host = $2 AND c.used_at IS NULL AND c.created_at < now() - interval '1 day'
          AND NOT EXISTS (SELECT 1 FROM identity.mcp_sign_ins s WHERE s.host = c.host AND s.client_id = c.client_id)
        ORDER BY c.created_at LIMIT 5`,
      [accountId, host],
    );
    for (const row of rows) {
      try {
        if (row.service_client_id !== null) await options.instances.removeMcpClient(accountId, host, row.client_id);
        await pool.query('DELETE FROM identity.mcp_clients WHERE account_id = $1 AND host = $2 AND client_id = $3 AND used_at IS NULL', [accountId, host, row.client_id]);
      } catch {
      }
    }
  }

  return {
    ours: (clientId) => clientId.startsWith(REGISTERED_PREFIX) || metadataAddress(clientId) !== null,

    async forSignIn(host, clientId, mayAdd) {
      const accountId = await accountOf(host);
      if (accountId === null) return refusal('invalid_request', 'assistants sign in on an app host');
      const address = metadataAddress(clientId);
      if (address === null) {
        const { rows } = await pool.query<Row>(`${select} WHERE account_id = $1 AND host = $2 AND client_id = $3 AND registered`, [accountId, host, clientId]);
        return rows[0] ? clientOf(rows[0]) : refusal('invalid_client', 'the client is not registered here; register it again');
      }
      const known = await pool.query('SELECT 1 FROM identity.mcp_clients WHERE account_id = $1 AND host = $2 AND client_id = $3', [accountId, host, clientId]);
      if (known.rowCount === 0 && !mayAdd()) return { refused: { error: 'slow_down', description: 'too many new assistants here; try again in a minute', status: 429 } };
      if (known.rowCount === 0) await sweep(accountId, host);
      const read = await readDocument(address);
      if ('refused' in read) return read;
      const { rows } = await pool.query<Row>(
        `INSERT INTO identity.mcp_clients (account_id, host, client_id, name, redirect_uris, registered) VALUES ($1, $2, $3, $4, $5, false)
         ON CONFLICT (account_id, host, client_id) DO UPDATE SET name = EXCLUDED.name, redirect_uris = EXCLUDED.redirect_uris
         RETURNING account_id, host, client_id, name, redirect_uris, registered, service_client_id`,
        [accountId, host, clientId, read.name, read.redirectUris],
      );
      const row = rows[0];
      if (!row) throw new Error('the MCP client was not kept');
      return clientOf(row);
    },

    async kept(host, clientId) {
      const accountId = await accountOf(host);
      if (accountId === null) return null;
      const { rows } = await pool.query<Row>(`${select} WHERE account_id = $1 AND host = $2 AND client_id = $3`, [accountId, host, clientId]);
      if (!rows[0]) return null;
      await pool.query('UPDATE identity.mcp_clients SET used_at = now() WHERE account_id = $1 AND host = $2 AND client_id = $3', [accountId, host, clientId]);
      return clientOf(rows[0]);
    },

    async standsIn(clientId) {
      const { rowCount } = await pool.query('SELECT 1 FROM identity.mcp_clients WHERE service_client_id = $1', [clientId]);
      return (rowCount ?? 0) > 0;
    },

    async began({ id, host, clientId, redirectUri, authRequest, state }) {
      await pool.query("DELETE FROM identity.mcp_sign_ins WHERE host = $1 AND created_at < now() - interval '1 hour'", [host]);
      await pool.query('INSERT INTO identity.mcp_sign_ins (id, host, client_id, redirect_uri, auth_request, client_state) VALUES ($1, $2, $3, $4, $5, $6)', [
        id,
        host,
        clientId,
        redirectUri,
        authRequest,
        state ?? null,
      ]);
    },

    async describe(clientId) {
      const address = metadataAddress(clientId);
      if (address === null) return refusal('invalid_client', 'the client is not registered here; register it again');
      return readDocument(address);
    },

    async standIn(host, frontClientId, name, redirectUri) {
      const accountId = await accountOf(host);
      if (accountId === null) return null;
      await pool.query(
        `INSERT INTO identity.mcp_clients (account_id, host, client_id, name, redirect_uris, registered, front_client_id) VALUES ($1, $2, $3, $4, $5, true, $6)
         ON CONFLICT (account_id, host, front_client_id) WHERE front_client_id IS NOT NULL DO UPDATE SET name = EXCLUDED.name, redirect_uris = EXCLUDED.redirect_uris`,
        [accountId, host, `${REGISTERED_PREFIX}${randomBytes(24).toString('base64url')}`, name, [redirectUri], frontClientId],
      );
      const { rows } = await pool.query<Row>(`${select} WHERE account_id = $1 AND host = $2 AND front_client_id = $3`, [accountId, host, frontClientId]);
      return rows[0] ? clientOf(rows[0]) : null;
    },

    async landed(id, host, code) {
      await pool.query('UPDATE identity.mcp_sign_ins SET code_sha256 = $3 WHERE id = $1 AND host = $2 AND code_sha256 IS NULL', [id, host, sha256(code)]);
    },

    async redeem({ host, clientId, redirectUri, code }) {
      const { rowCount } = await pool.query(
        "DELETE FROM identity.mcp_sign_ins WHERE code_sha256 = $1 AND host = $2 AND client_id = $3 AND redirect_uri = $4 AND created_at > now() - interval '30 minutes'",
        [sha256(code), host, clientId, redirectUri],
      );
      return (rowCount ?? 0) > 0;
    },

    async byService(serviceClientId) {
      const { rows } = await pool.query<Row>(`${select} WHERE service_client_id = $1`, [serviceClientId]);
      return rows[0] ? clientOf(rows[0]) : null;
    },

    async service(client) {
      if (client.serviceClientId !== null) return client.serviceClientId;
      const made = await options.instances.mcpClient(client.accountId, client.host, client.clientId);
      await pool.query('UPDATE identity.mcp_clients SET service_client_id = $4 WHERE account_id = $1 AND host = $2 AND client_id = $3', [client.accountId, client.host, client.clientId, made]);
      return made;
    },

    async register(host, metadata) {
      const bad = (description: string) => ({ status: 400, body: { error: 'invalid_client_metadata', error_description: description } });
      const accountId = await accountOf(host);
      if (accountId === null) return { status: 404, body: { error: 'not_found', error_description: 'assistants register on an app host' } };
      const doc = typeof metadata === 'object' && metadata !== null && !Array.isArray(metadata) ? (metadata as Record<string, unknown>) : null;
      if (doc === null) return bad('send the client metadata as a JSON object');
      const redirectUris = redirectsOf(doc['redirect_uris']);
      if (redirectUris === null) return { status: 400, body: { error: 'invalid_redirect_uri', error_description: "name 1 to 10 redirect_uris, each https, http on the loopback (localhost, 127.0.0.1) or an app's own scheme" } };
      const grants = Array.isArray(doc['grant_types']) ? doc['grant_types'] : ['authorization_code'];
      if (!grants.every((g) => g === 'authorization_code' || g === 'refresh_token')) return bad('only the authorization_code and refresh_token grants are offered');
      const name = plainName(doc['client_name']) ?? 'An assistant';
      await sweep(accountId, host);
      const clientId = `${REGISTERED_PREFIX}${randomBytes(24).toString('base64url')}`;
      await pool.query('INSERT INTO identity.mcp_clients (account_id, host, client_id, name, redirect_uris, registered) VALUES ($1, $2, $3, $4, $5, true)', [accountId, host, clientId, name, redirectUris]);
      return {
        status: 201,
        body: {
          client_id: clientId,
          client_id_issued_at: Math.floor(now() / 1000),
          client_name: name,
          redirect_uris: redirectUris,
          grant_types: ['authorization_code', 'refresh_token'],
          response_types: ['code'],
          token_endpoint_auth_method: 'none',
        },
      };
    },

    seal({ signIn, host, clientId, redirectUri, state }) {
      const body = Buffer.from(JSON.stringify({ i: signIn, h: host, c: clientId, r: redirectUri, s: state, e: now() + STATE_MS })).toString('base64url');
      return `${body}.${createHmac('sha256', stateKey).update(body).digest('base64url')}`;
    },

    open(sealed, host) {
      const [body = '', mac = ''] = sealed.split('.');
      const expected = createHmac('sha256', stateKey).update(body).digest();
      const given = Buffer.from(mac, 'base64url');
      if (given.length !== expected.length || !timingSafeEqual(given, expected)) return null;
      try {
        const value = JSON.parse(Buffer.from(body, 'base64url').toString('utf8')) as { i?: unknown; h?: unknown; c?: unknown; r?: unknown; s?: unknown; e?: unknown };
        if (value.h !== host || typeof value.i !== 'string' || typeof value.c !== 'string' || typeof value.r !== 'string' || typeof value.e !== 'number' || value.e < now()) return null;
        return { signIn: value.i, clientId: value.c, redirectUri: value.r, state: typeof value.s === 'string' ? value.s : null };
      } catch {
        return null;
      }
    },
  };
}
