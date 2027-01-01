// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { sipKeys } from '@mados/ai';
import { WEBHOOK_CHANNEL } from '@mados/engine';
import { type PlatformOptions, webhookProvider, EXAMPLE_SOURCE_KEY, createGrantSeams, createImportSource, createSendLimitSource, type RelayLinkState } from '@mados/platform-module';
import { actingUserOf } from '@mados/shared';
import { createAppSeams } from '../apps.ts';
import { SOCIAL, signIn } from '../sign-in.ts';
import { virtualAuthenticator } from '../passkeys.ts';
import { fakeIdp } from '../fakes-idp.ts';
import { textingNumber } from '../texting-number.ts';
import { defineHarnessModule } from './define.ts';
import { moduleTools } from '../rust-tools.ts';
import type { FakeProviders } from '../fakes.ts';
import { harnessRelayLink, serverRelays } from '../relay-link.ts';
import { type RelayStanding } from '@mados/relay';
import { NEUTRAL_DOMAIN } from './brands.ts';
import { bridged, bridgeMethods, type BridgeHandler } from '../rust-server.ts';

export const SCRIPTS_DOMAIN = 'scripts.harness.example';

const SCRIPT_HOST = 'chat.harbor.example';

const OWNER_PASSWORD = 'harbor-owner-sign-in';

async function relayCode(fakes: FakeProviders, call: (tool: string, input: unknown) => Promise<Record<string, unknown>>): Promise<{ code: string; state: string }> {
  const started = await call('relay-connection.start', {});
  const back = await fakes.relay.fetch(new Request(String(started['address'])));
  const returned = new URL(back.headers.get('location') ?? 'https://none.invalid/');
  return { code: returned.searchParams.get('code') ?? '', state: returned.searchParams.get('state') ?? '' };
}

export default defineHarnessModule({
  name: 'platform',
  after: ['records'],
  compose({ pools, fakes, now, onError, catalog, harness, options, rust }) {
    let imported = 0;
    let ownNumbers = 0;
    let ownTwilio: Record<string, string> | undefined;
    const appSecrets = new Map<string, string>();
    let factorTurn: Promise<unknown> = Promise.resolve();
    const oneFactorAtATime = <T>(work: () => Promise<T>): Promise<T> => {
      const turn = factorTurn.then(work, work);
      factorTurn = turn.catch(() => undefined);
      return turn;
    };
    fakeIdp({ fakes, clock: { now } }, 'login.example.com');
    const connection = async ({ call }: { call: (tool: string, input: unknown) => Promise<Record<string, unknown>> }): Promise<string> => {
      const made = await call('imports.sources.connect', { source: 'hubspot', token: EXAMPLE_SOURCE_KEY });
      return String((made['connection'] as { id: string }).id);
    };
    fakes.importSources.addBusiness('hubspot', { id: 'example-account', name: 'Example account' }, { token: EXAMPLE_SOURCE_KEY });
    fakeIdp({ fakes, clock: { now } }, 'accounts.google.com', { 'code-from-google': { clientId: SOCIAL.google.clientId, claims: { sub: 'example-google-person', email: 'sam@example.com', email_verified: true } } });
    const relayLink = harnessRelayLink({ pools, fakes, options, onError, now });
    const ownAccount = (provider: string, keys: Readonly<Record<string, string>>) => fakes.carrier.ownAccounts.find((a) => a.provider === provider && Object.entries(a.keys).every(([k, v]) => keys[k] === v));
    const ownProviders: NonNullable<PlatformOptions['ownProviders']> = options.providers?.own ?? {
      verify(kind, provider, keys) {
        if (kind === 'email') {
          const name = provider === 'amazon-ses' ? 'ses' : provider === 'mailgun' || provider === 'sendgrid' ? provider : null;
          const example = provider === 'mailgun' && keys['apiKey'] === 'key-0123456789abcdef';
          const ok = example || (name !== null && fakes.ownEmail.accepts(name, keys));
          return Promise.resolve(ok ? { ok: true as const, numbers: [] } : { ok: false as const, reason: 'the keys are not valid, or the account fails its check.' });
        }
        const sip = provider === 'sip' ? sipKeys(keys) : null;
        if (sip !== null && !sip.ok) return Promise.resolve(sip);
        const own = ownAccount(provider, keys);
        if (!own) return Promise.resolve({ ok: false as const, reason: 'the keys are not valid.' });
        if (own.suspended) return Promise.resolve({ ok: false as const, reason: 'the account is suspended.' });
        const goes = (number: string) => (own.here.includes(number) ? 'here' : 'nowhere');
        if (provider === 'twilio') return Promise.resolve({ ok: true as const, numbers: [], events: { ...own.events }, ...{ held: own.numbers.map((number) => ({ number, calls: goes(number), texts: goes(number) })) } });
        const lines = sip === null ? {} : { lines: own.numbers.map((number) => ({ number, abilities: ['voice' as const] })), host: 'sip.rooms.fake' };
        return Promise.resolve({ ok: true as const, numbers: [...own.numbers], events: { ...own.events }, ...lines });
      },
    };
    const passwords: NonNullable<PlatformOptions['passwords']> = {
      checkPassword: (host, email, password) => signIn(harness()).checkPassword(host, email, password),
      addAuthenticator: (host, email) => signIn(harness()).addAuthenticator(host, email),
      addRecoveryCodes: (host, email) => signIn(harness()).addRecoveryCodes(host, email),
      checkSecondFactor: (host, email, code) => signIn(harness()).checkSecondFactor(host, email, code),
      removeAuthenticator: (host, email) => signIn(harness()).removeAuthenticator(host, email),
      removeRecoveryCodes: (host, email) => signIn(harness()).removeRecoveryCodes(host, email),
      removePasskeys: (host, email, which) => signIn(harness()).removePasskeys(host, email, which),
      addIdentityProvider: (host, provider) => signIn(harness()).addIdentityProvider(host, provider),
      signInExternally: (host, provider, code) => signIn(harness()).signInExternally(host, provider, code),
      linkExternal: (host, email, provider, code) => signIn(harness()).linkExternal(host, email, provider, code),
      startExternal: (_host, provider, urls) => Promise.resolve({ url: `${urls.success}${urls.success.includes('?') ? '&' : '?'}id=code-from-${provider}&token=stand-in` }),
      identifyExternally: (host, provider, code) => signIn(harness()).identifyExternally(host, provider, code.replace(/:stand-in$/, '')),
      addPasskey: (host, email, registration) => signIn(harness()).addPasskey(host, email, registration),
      checkPasskey: (host, email, assertion) => signIn(harness()).checkPasskey(host, email, assertion),
      startPasskey: (host, email) => signIn(harness()).startPasskey(host, email),
      startPasskeyCheck: (host, email) => signIn(harness()).startPasskeyCheck(host, email),
      socialProviders: (host) => signIn(harness()).socialProviders(host),
      refuse: (host) => signIn(harness()).refuse(host),
      authRequest: (host, id) => signIn(harness()).authRequest(host, id),
      finishSignIn: (host, id, email) => signIn(harness()).finishSignIn(host, id, email),
      finishSignInVouched: (host, id, email) => signIn(harness()).finishSignInVouched(host, id, email),
      async addPerson(host, email, password) {
        const { rows } = await pools.migrator.query<{ account_id: string }>('SELECT account_id FROM identity.hosts WHERE host = $1 AND removed_at IS NULL', [host]);
        const accountId = rows[0]?.account_id;
        if (accountId === undefined) throw new Error(`the sign-in service serves no host ${host}`);
        signIn(harness()).setPasswordFor(accountId, email, password);
        return { subject: `person-${randomUUID()}` };
      },
      removePerson: (host, email) => signIn(harness()).removePerson(host, email),
      async endSessions() {
        return Promise.resolve();
      },
      setActive: (host, email, active) => signIn(harness()).setActive(host, email, active),
      setName: (host, email, name) => signIn(harness()).setName(host, email, name),
      addPersonOf(accountId, email, password) {
        signIn(harness()).setPasswordFor(accountId, email, password);
        return Promise.resolve({ subject: `person-${randomUUID()}` });
      },
    };
    const appClients: NonNullable<PlatformOptions['appClients']> = {
      put: (client) => signIn(harness()).appClients.put(client),
      remove: (client) => signIn(harness()).appClients.remove(client),
    };
    const add = (route: string, handler: BridgeHandler) => rust.bridge(route, handler);
    bridgeMethods(add, 'fakes/passwords', passwords, Object.keys(passwords));
    bridgeMethods(add, 'fakes/appClients', appClients, ['put', 'remove']);
    bridgeMethods(add, 'fakes/ownProviders', ownProviders, ['verify']);
    add('fakes/ownProviders/pointHere', bridged((provider, keys, numbers) => {
      ownAccount(String(provider), keys as Record<string, string>)?.here.push(...(numbers as string[]));
      return null;
    }));
    if (ownProviders.forget) bridgeMethods(add, 'fakes/ownProviders', ownProviders, ['forget']);
    else add('fakes/ownProviders/forget', bridged(() => null));
    add('fakes/platform/sendEmail', bridged((email) => fakes.email.send(email as Parameters<typeof fakes.email.send>[0])));
    for (const [name, source] of Object.entries(fakes.importSources.sources)) bridgeMethods(add, `fakes/importSources/${name}`, source, ['connect', 'setup', 'page']);
    add('fakes/relayLink/connector', () => Promise.resolve({ url: fakes.relay.url, key: fakes.relay.key }));
    let shared: [RelayLinkState, RelayStanding | null] | null = null;
    add('fakes/relayLink/state', ({ link }) => {
      shared = link as typeof shared;
      return Promise.resolve(null);
    });
    relayLink.current = () => shared?.[0] ?? null;
    relayLink.uses = (provider) => shared !== null && shared[0].providers[provider] !== false;
    relayLink.standingNow = () => shared?.[1] ?? null;
    relayLink.serves = (provider, seam) => relayLink.uses(provider) && relayLink.standingNow()?.seams.includes(seam) === true;
    add('fakes/relayLink/options', () => Promise.resolve({ fixed: relayLink.options.fixed ?? null, defaultUrl: relayLink.options.defaultUrl ?? null, own: relayLink.options.own ?? {}, hookBase: relayLink.options.hookBase ?? null, providers: serverRelays(options.relay) ?? {} }));
    add('fakes/relayLink/firstAccount', async () => ({ id: await relayLink.options.firstAccount() }));
    add(
      'fakes/relayLink/fetch',
      bridged(async (asked) => {
        const { method, url, headers, bodyBase64 } = asked as { method: string; url: string; headers: [string, string][]; bodyBase64?: string };
        const answer = await relayLink.options.fetch(new Request(url, { method, headers, ...(bodyBase64 ? { body: Buffer.from(bodyBase64, 'base64') } : {}) }));
        return { status: answer.status, body: await answer.text() };
      }),
    );
    add('fakes/platform/fallbackDomain', bridged(() => NEUTRAL_DOMAIN));
    add('fakes/scriptFrames/options', bridged(() => ({ domain: SCRIPTS_DOMAIN, scheme: 'http', devAncestors: ['http://127.0.0.1:*', 'http://localhost:*'] })));
    add('fakes/live/tokenSecret', bridged(() => fakes.live.tokenSecret));
    bridgeMethods(add, 'fakes/live/publisher', fakes.live.publisher, ['publish']);
    add(
      'fakes/hooks/fetch',
      bridged(async (url, init) => {
        const given = init as { method: string; headers: Record<string, string>; body: string; timeoutMs: number };
        const response = await fakes.hooks.fetch(String(url), { method: given.method, headers: given.headers, body: given.body, signal: AbortSignal.timeout(given.timeoutMs) });
        const headers: [string, string][] = [];
        response.headers.forEach((value, key) => headers.push([key, value]));
        return { status: response.status, statusText: response.statusText, headers, body: await response.text() };
      }),
    );
    const exportsDone = async (): Promise<void> => {
      for (let i = 0; i < 300; i++) {
        const { rows } = await pools.migrator.query(
          "SELECT 1 FROM platform_objects x WHERE x.kind = 'data-export' AND (x.data->>'status' = 'running' OR EXISTS (SELECT 1 FROM activity_log_open o WHERE o.account_id = x.account_id AND o.entry_id = x.id)) LIMIT 1",
        );
        if (rows.length === 0) return;
        await new Promise((resolve) => setTimeout(resolve, 100));
      }
      throw new Error('a data export did not finish');
    };
    const emailedLink = async (email: string, asked: () => Promise<unknown>): Promise<{ token: string }> => {
      const mark = fakes.email.sent.length;
      await asked();
      for (const end = Date.now() + 15_000; Date.now() < end; await new Promise((done) => setTimeout(done, 100))) {
        const mail = fakes.email.sent.slice(mark).find((m) => m.to.includes(email));
        const url = /https?:\/\/[^\s"'<>]+/.exec(`${mail?.text ?? ''} ${mail?.html ?? ''}`)?.[0];
        const token = url ? new URL(url.replace(/&amp;/g, '&')).searchParams.get('token') : null;
        if (token) return { token };
      }
      throw new Error(`no email with a link reached ${email}`);
    };
    const workToGive = async (): Promise<Record<string, unknown>> => {
      const { world } = harness();
      const [from, to] = [world.user('Sam').id, world.user('Owner of Harbor').id];
      const made = await harness().as('Owner of Harbor', { subAccount: 'Acme' }).driver('rest').call('contacts.create', { firstName: 'Handed on', ownerId: from });
      if (!made.ok) throw new Error(`Sam was given nothing to hand over: ${JSON.stringify(made.error)}`);
      return { userId: from, toUserIds: [to] };
    };
    const grants = createGrantSeams({ migrator: pools.migrator, catalog });
    const apps = createAppSeams({ migrator: pools.migrator, catalog, now });
    return {
      tools: moduleTools('platform'),
      undoStateReaders: {
        'notifications.preferences.set': async (session) => {
          const { rows } = await pools.migrator.query<{ choices: Record<string, unknown> }>(
            `SELECT data->'choices' AS choices FROM platform_objects
             WHERE account_id = $1 AND user_id = $2 AND sub_account_id IS NULL
               AND kind = 'notification-choices' AND deleted_at IS NULL`,
            [session.accountId, actingUserOf(session.principal)],
          );
          return rows[0]?.choices ?? null;
        },
      },
      sendProviders: { [WEBHOOK_CHANNEL]: webhookProvider((url, init) => fakes.hooks.fetch(url, init)) },
      exampleFills: {
        'users.hand-over': workToGive,
        'users.hand-over-here': workToGive,
        'auth.password-reset.complete': async ({ call }) => {
          const email = harness().world.user('Acme Admin').email;
          await harness().clock.advance(61 * 60_000);
          return emailedLink(email, () => call('auth.password-reset.request', { email }));
        },
        'auth.invitations.join': async () => {
          const { world } = harness();
          const [owner, birch] = [world.user('Owner of Harbor'), world.subAccount('Birch')];
          const email = `joins-${randomUUID()}@example.com`;
          const link = await emailedLink(email, () => harness().as('Birch Admin', { subAccount: 'Birch' }).driver('rest').call('users.invite', { email, role: { builtIn: 'user' } }));
          await pools.migrator.query('INSERT INTO user_reach (sub_account_id, account_id, user_id) SELECT id, account_id, $2 FROM sub_accounts WHERE account_id = $1 ON CONFLICT DO NOTHING', [owner.accountId, owner.id]);
          await pools.migrator.query('DELETE FROM user_reach WHERE user_id = $1 AND sub_account_id = $2', [owner.id, birch.id]);
          await pools.migrator.query("UPDATE users SET reach = 'chosen' WHERE id = $1", [owner.id]);
          await pools.migrator.query("UPDATE platform_objects SET data = data || jsonb_build_object('email', $2::text) WHERE kind = 'invitation' AND data->>'email' = $1", [email, owner.email]);
          return link;
        },
        'auth.email-confirmation.complete': async () => {
          const h = harness();
          const user = h.world.user('Owner of Harbor');
          const brand = h.world.brandFor(user, h.world.subAccount('Acme'));
          await pools.migrator.query(
            "INSERT INTO platform_objects (account_id, id, kind, data) VALUES ($1, $2, 'sign-in', jsonb_build_object('what', 'email-unconfirmed', 'userId', $3::text))",
            [user.accountId, randomUUID(), user.id],
          );
          const claims = { u: user.id, b: brand.id, h: brand.host, x: h.clock.now() + 86_400_000 };
          return { token: await rust.server().hook('platform', 'email-confirmation', claims) };
        },
        'auth.first-password.set': async () => {
          const user = harness().world.user('Owner of Harbor');
          await pools.migrator.query(
            "INSERT INTO platform_objects (account_id, id, kind, data) VALUES ($1, $2, 'sign-in', jsonb_build_object('what', 'password-unchosen', 'userId', $3::text))",
            [user.accountId, randomUUID(), user.id],
          );
          return { password: OWNER_PASSWORD };
        },
        'relay-connection.finish': ({ call }) => relayCode(fakes, call),
        'own-providers.numbers.choose': async ({ call, fakes: given }) => {
          const number = `+1312555${1000 + ++ownNumbers}`;
          ownTwilio ??= given.carrier.ownAccount('twilio', []);
          given.carrier.ownAccounts.find((own) => own.keys === ownTwilio)?.numbers.push(number);
          const { id } = await call('own-providers.connect', { kind: 'phone', provider: 'twilio', keys: ownTwilio, accepted: { wordingVersion: '2026-11' } });
          return { id, numbers: [number] };
        },
        'needs-attention.dismiss': async ({ subAccountId }) => {
          const id = randomUUID();
          await pools.migrator.query('INSERT INTO platform_attention (account_id, id, sub_account_id, data) VALUES ($1, $2, $3, $4)', [
            harness().world.account('Harbor').id, id, subAccountId,
            { key: `harness:${id}`, kind: 'harness-item', title: 'Something to see to', detail: 'See to it, then put it away.', about: null, deadline: null, fix: { label: 'See to it', tool: null, input: null, url: null }, right: { module: 'tasks', action: 'view' } },
          ]);
          return { id: `attention:${id}` };
        },
        'auth.mfa.remove': () => Promise.resolve({ password: signIn(harness()).setPassword('Owner of Harbor', OWNER_PASSWORD) }),
        'auth.sessions.create': async () => {
          const h = harness();
          await h.clock.advance(61 * 60_000);
          return { email: h.world.user('Owner of Harbor').email, password: signIn(h).setPassword('Owner of Harbor', OWNER_PASSWORD) };
        },
      },
      principals: { grants, credentials: apps.credentials, sources: { apps: apps.apps, operators: apps.operators, sendLimits: createSendLimitSource({ migrator: pools.migrator }), imports: createImportSource({ migrator: pools.migrator }) } },
      makers: {
        'menu:subAccount': () => Promise.resolve(harness().world.subAccount('Acme').id),
        'announcements:announcement': async ({ call }) =>
          String(
            (
              await call('announcements.create', {
                body: 'The office is closed on Friday.',
                audience: { accountStaff: true, subAccountUsers: true, subAccountIds: [harness().world.subAccount('Acme').id], roles: null },
                frequency: 'once',
                publish: true,
              })
            )['id'],
          ),
        'imports:import': async ({ tool, call }) => {
          const [example] = catalog().find((one) => one.name === 'imports.start')?.examples ?? [];
          const file = (example as { file?: { name: string; contentBase64: string } } | undefined)?.file;
          if (!file) throw new Error('imports.start has no example file to import');
          const n = ++imported;
          const contentBase64 = Buffer.concat([Buffer.from(file.contentBase64, 'base64'), Buffer.from('\n'.repeat(n))]).toString('base64');
          const id = String((await call('imports.start', { ...example, file: { name: `history-${n}.json`, contentBase64 } }))['id']);
          if (tool === 'imports.remove') {
            await pools.migrator.query("UPDATE platform_objects SET data = data || jsonb_build_object('status', 'finished', 'finishedAt', $2::text) WHERE id = $1 AND kind = 'import'", [id, new Date(now()).toISOString()]);
          }
          return id;
        },
        'data-exports:dataExport': async ({ call }) => {
          const id = String((await call('data-exports.start', {}))['id']);
          await exportsDone();
          return id;
        },
        'data-exports:setup': async () => {
          await exportsDone();
          return '';
        },
        'relay-connection:setup': async ({ call }) => {
          await call('relay-connection.finish', await relayCode(fakes, call));
          return '';
        },
        'relay-payments:setup': async ({ call }) => {
          await call('relay-connection.finish', await relayCode(fakes, call));
          return '';
        },
        'relay-backups:setup': async ({ call }) => {
          await call('relay-connection.finish', await relayCode(fakes, call));
          return '';
        },
        'imports.sources:connection': connection,
        'imports.sources:source': connection,
        'auth.mfa:setup': async () => {
          await pools.migrator.query(`UPDATE platform_objects SET deleted_at = now() WHERE kind = 'sign-in' AND data->>'what' = 'factor' AND deleted_at IS NULL`);
          return '';
        },
        'auth.mfa:mfa': ({ call }) =>
          oneFactorAtATime(async () => {
            const h = harness();
            const owner = h.world.user('Owner of Harbor');
            await h.clock.advance(16 * 60_000);
            const listed = async () => (await call('auth.mfa.list', {}))['factors'] as { id: string; method: string }[];
            let before = await listed();
            let secret = appSecrets.get(owner.id);
            if (secret === undefined || !before.some((factor) => factor.method === 'authenticator')) {
              if (before.length > 0) {
                await pools.migrator.query(`UPDATE platform_objects SET deleted_at = now() WHERE kind = 'sign-in' AND data->>'what' = 'factor' AND deleted_at IS NULL AND user_id = $1`, [owner.id]);
              }
              const started = await call('auth.mfa.enrol', { method: 'authenticator' });
              secret = String(started['secret']);
              await call('auth.mfa.enrol', { method: 'authenticator', setUp: started['setUp'], code: signIn(h).codeFor(secret) });
              appSecrets.set(owner.id, secret);
              before = await listed();
            }
            const started = await call('auth.mfa.passkey-options', {});
            const { publicKey } = started['options'] as { publicKey: { challenge: string; rp: { id: string; name: string } } };
            const credential = virtualAuthenticator().register(publicKey.rp.id, publicKey.challenge, publicKey.rp.name);
            await call('auth.mfa.enrol', { method: 'passkey', proof: signIn(h).codeFor(secret), passkey: { passkeyId: started['passkeyId'], credential } });
            const made = (await listed()).find((factor) => factor.method === 'passkey' && !before.some((earlier) => earlier.id === factor.id));
            if (!made) throw new Error('auth.mfa.enrol made a passkey that auth.mfa.list does not show');
            return made.id;
          }),
        developerApp: async ({ call }) => {
          const made = await call('developer-apps.create', {
            name: `made app ${Date.now()}`,
            redirectUris: ['https://apps.example/callback'],
            scopes: ['contacts.view', 'contacts.create'],
          });
          return String(made['id']);
        },
        'users.invitations:invitation': async ({ call, subAccountId }) => {
          const made = await call('users.invite', {
            email: `invited-${Date.now()}-${Math.random().toString(36).slice(2, 8)}@example.com`,
            role: { builtIn: 'user' },
            ...(subAccountId === null ? { reach: { all: true } } : {}),
          });
          return String(made['id']);
        },
        'webhooks.dispatch:dispatch': async ({ call }) => {
          const made = await call('webhooks.subscriptions.create', { events: ['contact.created'], url: fakes.hooks.url(`maker ${Date.now()}`) });
          await call('contacts.create', { firstName: 'Hooked', email: `hooked-${Date.now()}-${Math.random().toString(36).slice(2, 8)}@example.com` });
          await rust.server().hook('platform', 'worker');
          const { rows } = await pools.migrator.query<{ id: string }>(
            `SELECT id FROM platform_objects WHERE kind = 'webhook-delivery' AND data->>'subscriptionId' = $1 ORDER BY created_at LIMIT 1`,
            [String((made['subscription'] as { id: string }).id)],
          );
          const id = rows[0]?.id;
          if (!id) throw new Error('the platform worker queued no delivery for the maker subscription');
          return id;
        },
        'notifications.dispatch:dispatch': async (context) => {
          const { call } = context;
          const n = Math.floor(Math.random() * 1000);
          await textingNumber(context, pools.migrator, `Texts ${Date.now()}-${n}`);
          const me = await call('users.update', { phone: `+12025553${String(n).padStart(3, '0')}` });
          const sent = await call('notifications.send', { userIds: [String(me['id'])], kind: 'workflow', title: 'A text', body: 'For the dispatcher', sms: true });
          const id = String(((sent['notifications'] as { id: string }[] | undefined) ?? [])[0]?.id ?? '');
          const { rows } = await pools.migrator.query<{ id: string }>(`SELECT id FROM platform_objects WHERE kind = 'notification-text' AND data->>'notificationId' = $1 LIMIT 1`, [id]);
          const text = rows[0]?.id;
          if (!text) throw new Error(`notifications.send queued no text: ${JSON.stringify(sent)}`);
          return text;
        },
        'scripts:script': async ({ call, tool, subAccountId }) => {
          const source = "mados.slots.add('menu-link', { label: 'Help' })";
          const runsThere = catalog().find((one) => one.name === tool)?.scope !== 'account';
          const reach = runsThere ? { hosts: [SCRIPT_HOST], scopes: ['contacts.view'] } : {};
          const script = await call('scripts.create', { name: 'Checks', source, ...reach });
          await call('scripts.publish', { id: script['id'], source, ...reach });
          if (runsThere) await call('scripts.switches.set', { id: script['id'], ...(subAccountId === null ? { views: 'account' } : { subAccounts: { only: [subAccountId] } }) });
          return String(script['id']);
        },
        'operator-access:acces': async ({ call, tool, subAccountId }) => {
          const h = harness();
          const [driver] = h.operator('Harbor', { approved: false }).drivers;
          if (!driver) throw new Error('the Operator has no driver');
          const subAccountIds = subAccountId === null ? [h.world.subAccount('Acme').id, h.world.subAccount('Birch').id] : [subAccountId];
          const asked = await driver.call('operator-access.request', { subAccountIds, scope: 'read', hours: 4, reason: 'Looking into a support request.' });
          if (!asked.ok) throw new Error(`the Operator's request for access failed: ${JSON.stringify(asked.error)}`);
          const id = String((asked.data as { id: string }).id);
          if (tool === 'operator-access.revoke') await call('operator-access.decide', { id, decision: 'approve' });
          return id;
        },
      },
    };
  },
});
