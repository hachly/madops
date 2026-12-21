// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash, randomBytes } from 'node:crypto';
import { newId } from '@mados/shared';
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';
import { boot, cliDriver, restDriver, type Harness, type Outcome } from '../src/index.ts';
import { virtualAuthenticator } from '../src/passkeys.ts';
import { signIn } from '../src/sign-in.ts';

const reads = ['cloud.accounts.list', 'cloud.accounts.get', 'cloud.stuck.list', 'cloud.partners.list'];
const email = 'operator@staff.example';
const operator = newId();
const other = newId();
const subject = newId();
const redirect = 'http://127.0.0.1/callback';

function ok<T>(outcome: Outcome): T {
  if (!outcome.ok) throw new Error(JSON.stringify(outcome.error));
  return outcome.data as T;
}

describe.each([false, true])('staff MCP enabled %s', (enabled) => {
  let h: Harness;
  let host: string;
  let account: string;
  let clientId: string;
  const key = virtualAuthenticator();

  beforeAll(async () => {
    vi.stubEnv('MADOS_STAFF_MCP', enabled ? '1' : undefined);
    try {
      h = await boot();
    } finally {
      vi.unstubAllEnvs();
    }
    const staff = h.world.install;
    if (!staff) throw new Error('No install Account');
    host = staff.host;
    account = staff.accountId;
    const db = h.pools.migrator;
    for (const id of [operator, other]) {
      await db.query("INSERT INTO users(account_id,id,email,reach,name) VALUES ($1,$2,$3,'all','Operator')", [account, id, id === operator ? email : 'other@staff.example']);
      await db.query("INSERT INTO account_user_roles(account_id,user_id,built_in) VALUES ($1,$2,'owner')", [account, id]);
    }
    await db.query('INSERT INTO identity.subjects(account_id,user_id,subject) VALUES ($1,$2,$3)', [account, operator, subject]);
    const service = signIn(h);
    expect(await service.addPasskey(host, email, key.register(host, service.passkeyChallenge(host)))).toBe(true);
    clientId = (await service.registerClient(host, [redirect])).clientId;
    await db.query(`INSERT INTO identity.mcp_clients(account_id,host,client_id,name,redirect_uris,registered,service_client_id)
      VALUES ($1,$2,'assistant','Success',ARRAY[$3],true,$4)`, [account, host, redirect, clientId]);
  }, 600_000);

  afterAll(async () => { await h?.close(); });

  async function rpc(token: string, name?: string, args: object = {}, at = host, query = '') {
    const response = await h.fetch(`https://${at}/mcp${query}`, {
      method: 'POST', headers: { host: at, authorization: `Bearer ${token}`, 'content-type': 'application/json' },
      body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: name ? 'tools/call' : 'tools/list', params: { name, arguments: args } }),
    });
    const body = await response.json() as { result?: { tools?: { name: string }[]; isError?: boolean; structuredContent?: object } };
    return { status: response.status, ...body.result };
  }

  async function consent() {
    const service = signIn(h);
    const verifier = randomBytes(32).toString('base64url');
    const query = new URLSearchParams({ client_id: clientId, redirect_uri: redirect, response_type: 'code', code_challenge_method: 'S256',
      code_challenge: createHash('sha256').update(verifier).digest('base64url'), scope: 'openid' });
    const response = await service.authorize(new Request(`https://${host}/oauth/v2/authorize?${query.toString()}`), host);
    const authRequest = new URL(response.headers.get('location') ?? '', `https://${host}`).searchParams.get('authRequest');
    expect(authRequest).toBeTruthy();
    const signed = await service.page(host).call('auth.sessions.create', { authRequest, email, passkey: key.assert(host, service.passkeyChallenge(host)) });
    return { signed, verifier };
  }

  const issue = async (id: string) => (await h.provider.issue({ host, clientId: id, subject, audience: [id, 'mados-install-staff'] })).accessToken;

  async function connect() {
    const { signed, verifier } = await consent();
    if (!enabled) {
      expect(signed).toMatchObject({ ok: false, error: { code: 'unauthenticated' } });
      return;
    }
    const { connectTicket: ticket } = ok<{ connectTicket: string }>(signed);
    expect(signed).toMatchObject({ data: { needs: 'consent', accountKind: 'install' } });
    const approve = (input: object) => signIn(h).page(host).call('auth.connect.approve', { ticket, ...input });
    expect((await approve({ access: 'full', accountScope: true })).ok).toBe(false);
    const { grantId, callbackUrl } = ok<{ grantId: string; callbackUrl: string }>(await approve({}));
    expect((await approve({})).ok).toBe(false);
    const body = new URLSearchParams({ grant_type: 'authorization_code', client_id: clientId, redirect_uri: redirect,
      code: new URL(callbackUrl).searchParams.get('code') ?? '', code_verifier: verifier });
    const response = await signIn(h).token(new Request(`https://${host}/oauth/v2/token`, { method: 'POST', body }), host);
    const { access_token: token } = await response.json() as { access_token: string };
    expect(token).toBeTruthy();
    return { token, grantId };
  }

  it('requires staff consent and confines the resulting bearer on every MCP surface', async () => {
    expect((await rpc(await issue(clientId))).status).toBe(401);
    const connected = await connect();
    if (!connected) return;
    const { token, grantId } = connected;
    const noAudience = await h.provider.issue({ host, clientId, subject, audience: ['mados-install-staff'] });
    expect((await rpc(noAudience.accessToken)).status).toBe(401);
    for (const query of ['', '?tools=lean', '?tools=code', '?tools=chatgpt']) {
      expect((await rpc(token, undefined, {}, host, query)).tools?.map((t) => t.name).sort()).toEqual(reads.map((n) => n.replaceAll('.', '_')).sort());
    }
    const accountId = h.world.account('Harbor').id;
    for (const name of reads) {
      const input = name === 'cloud.accounts.get' ? { accountId } : name === 'cloud.partners.list' ? { from: '2026-01-01T00:00:00Z', to: '2027-01-01T00:00:00Z' } : {};
      expect(await rpc(token, name.replaceAll('.', '_'), input)).toMatchObject({ status: 200, isError: false });
    }
    const log = await h.pools.migrator.query<{ action: string }>(`SELECT action FROM activity_log WHERE account_id=$1 AND sub_account_id IS NULL
      AND principal_kind='connected-assistant' AND principal_id=$2 AND on_behalf_of=$3`, [account, grantId, operator]);
    expect(log.rows.map((r) => r.action).sort()).toEqual([...reads].sort());
    for (const name of ['operators_list', 'accounts_list', 'contacts_list', 'cloud_billing_read', 'approvals_decide', 'wallet_promotional_grant', 'grants_revoke', 'tools_call', 'actions_search', 'actions_run_read', 'actions_run_write', 'execute', 'search']) {
      expect(await rpc(token, name, { action: 'operators.list', input: {}, code: 'async () => madOS.operators.list({})' }, host, '?tools=code'), name).toMatchObject({ isError: true, structuredContent: { error: { code: 'unknown_tool' } } });
    }
    const driver = (bearer: string, cli = false) => (cli ? cliDriver : restDriver)({
      registry: h.registry, client: h.client, fetch: h.fetch, host, subAccountId: null, token: () => Promise.resolve(bearer),
    });
    for (const cli of [false, true]) {
      const human = await issue(cli ? 'mados-install-cli' : 'mados-install-web');
      expect((await rpc(human)).status).toBe(401);
      ok(await driver(human, cli).call('cloud.accounts.list', {}));
      expect(await driver(token, cli).call('cloud.accounts.list', {})).toMatchObject({ ok: false, status: 404 });
    }
    const customer = h.world.brand('Harbor Digital');
    if (!customer.portalHost) throw new Error('Missing portal');
    for (const at of [customer.host, customer.portalHost]) expect((await rpc(token, undefined, {}, at)).status).toBe(401);
    const owner = 'Owner of Harbor';
    const customerClient = newId();
    ok(await h.as(owner, { subAccount: null }).driver('rest').call('grants.create', { clientId: customerClient, accountScope: true, access: 'full' }));
    const customerToken = async (id: string) => (await h.provider.issue({ host: customer.host, clientId: id, subject: h.world.user(owner).subject, audience: [id] })).accessToken;
    const customerBearer = await customerToken(customerClient);
    expect((await rpc(customerBearer, undefined, {}, customer.host)).status).toBe(200);
    expect((await rpc(customerBearer, 'cloud_accounts_list', {}, customer.host)).isError).toBe(true);
    expect((await rpc(customerBearer)).status).toBe(401);
    expect((await rpc(customerBearer, undefined, {}, customer.portalHost)).status).toBe(401);
    expect((await rpc('mfa_' + randomBytes(32).toString('hex'))).status).toBe(401);
    expect((await rpc(await issue(customerClient))).status).toBe(401);
    expect((await rpc(await customerToken(clientId), undefined, {}, customer.host)).status).toBe(401);

    const app = await h.pools.app.connect();
    try {
      await app.query('BEGIN');
      await app.query("SELECT tenancy.enter($1,NULL,'connected-assistant',$2,$3), set_config('mados.request_host',$4,true)", [account, grantId, operator, host]);
      await app.query('SELECT tenancy.claim_grant($1,$2::text[])', [grantId, reads]);
      await expect(app.query('SELECT * FROM cloud_accounts(NULL,NULL,NULL,1)')).rejects.toMatchObject({ code: '42501' });
    } finally {
      await app.query('ROLLBACK');
      app.release();
    }
    const db = h.pools.migrator;
    const original = (await db.query<{ data: Record<string, unknown> }>('SELECT data FROM platform_objects WHERE id=$1', [grantId])).rows[0]?.data;
    expect(original).toMatchObject({ tools: reads, sponsorId: operator, accountScope: true, subAccountIds: [] });
    for (const patch of [{ tools: [...reads, 'operators.list'] }, { tools: null, access: 'full' }, { sponsorId: newId() }, { expiresAt: '2020-01-01T00:00:00Z' }, { heldSince: new Date() }]) {
      await db.query('UPDATE platform_objects SET data=$2 WHERE id=$1', [grantId, { ...original, ...patch }]);
      expect((await rpc(token)).status, JSON.stringify(patch)).toBe(401);
    }
    const tenant = { accountId: account, subAccountId: null, principal: { kind: 'connected-assistant' as const, id: grantId, onBehalfOf: operator }, permissionVersion: 1 };
    await db.query('UPDATE platform_objects SET data=$2 WHERE id=$1', [grantId, { ...original, tools: ['grants.get'] }]);
    expect(await h.runtime.run('grants.get', { id: grantId }, { tenant, surface: 'mcp' })).toMatchObject({ ok: false });
    await db.query('UPDATE platform_objects SET data=$2 WHERE id=$1', [grantId, original]);
    expect((await rpc(token)).status).toBe(200);
    const chain = newId();
    const web = newId();
    for (const [id, client] of [[chain, 'assistant'], [web, 'mados-install-web']]) {
      await db.query(`INSERT INTO identity.refresh_chains (account_id,id,host,client_id,subject,started_at,handle_sha256,sealed)
        VALUES ($1,$2,$3,$4,$5,now(),$6,'fixture')`, [account, id, host, client, subject, randomBytes(32).toString('hex')]);
    }
    const holder = driver(await issue('mados-install-web'));
    expect(await holder.call('grants.list', {})).toMatchObject({ ok: true, data: { grants: [{ id: grantId }] } });
    expect((await h.staffOperator({ userId: other }).driver('internal').call('grants.revoke', { id: grantId })).ok).toBe(false);
    ok(await holder.call('grants.revoke', { id: grantId }));
    expect((await rpc(token, 'cloud_accounts_list')).status).toBe(401);
    expect((await db.query('SELECT id FROM identity.refresh_chains WHERE id IN ($1,$2) AND ended_at IS NULL', [chain, web])).rows).toEqual([{ id: web }]);
    await db.query("INSERT INTO platform_objects (account_id, id, user_id, kind, data) VALUES ($1,$2,$3,'grant',$4)", [account, newId(), operator, original]);
    expect((await rpc(await issue(clientId))).status).toBe(401);
  });

  if (!enabled) return;

  it('ends an approved session when the Operator is deactivated', async () => {
    const connection = await connect();
    if (!connection) throw new Error('Missing connection');
    expect((await rpc(connection.token)).status).toBe(200);
    await h.pools.migrator.query('UPDATE users SET deactivated_at=now() WHERE id=$1', [operator]);
    expect((await rpc(connection.token, 'cloud_accounts_list')).status).toBe(401);
    await h.pools.migrator.query('UPDATE users SET deactivated_at=NULL WHERE id=$1', [operator]);
    expect((await rpc(connection.token)).status).toBe(401);
  });

  it('rejects a fresh bearer once consent expires', async () => {
    const connection = await connect();
    if (!connection) throw new Error('Missing connection');
    expect((await rpc(connection.token)).status).toBe(200);
    await h.clock.advance(366 * 86_400_000);
    expect((await rpc(await issue(clientId))).status).toBe(401);
  });
});
