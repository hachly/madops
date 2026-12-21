// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes, randomUUID } from 'node:crypto';
import { GMAIL_SEND_NETWORK, MAILBOX_SEND_SEAM, SENDING_SEAM, relaySending, signLink, type MailboxService } from '@mados/email';
import { handleOf, relaySignIn } from '@mados/relay';
import { relaySendProvider, sendSeam, sendThrough, servedSendProvider, type SendProvider } from '@mados/engine';
import { createMailSync } from '@mados/mail-sync';
import { defineHarnessModule, type ExampleFill, type ObjectMakerContext } from './define.ts';
import { moduleTools } from '../rust-tools.ts';
import { bridged, bridgeMethods, type BridgeHandler } from '../rust-server.ts';
import { signInConfirmation } from '../seed.ts';

let made = Math.floor(Math.random() * 1_000_000);

const PUSH = 'https://mail-sync.mados.test/push';


const idOf = (data: Record<string, unknown>, field = 'id'): string => {
  const value = data[field];
  if (typeof value !== 'string') throw new Error(`expected a string in ${field}, got ${JSON.stringify(data)}`);
  return value;
};

async function sender({ call, fakes }: ObjectMakerContext): Promise<{ id: string; address: string }> {
  const name = `send${++made}.maker.example`;
  const domain = await call('email-domains.create', { domain: name });
  const records = (domain['records'] as { type: string; host: string; value: string }[] | undefined) ?? [];
  fakes.dns.publish(records.map((r) => ({ type: r.type, host: r.host, value: r.value })));
  await call('email-domains.verify', { id: idOf(domain) });
  const out = await call('email-senders.create', { address: `hello@${name}`, displayName: 'Maker' });
  return { id: idOf(out), address: idOf(out, 'address') };
}

async function verifiedDomain({ call, fakes }: Pick<ObjectMakerContext, 'call' | 'fakes'>): Promise<string> {
  const name = `send${++made}.maker.example`;
  const domain = await call('email-domains.create', { domain: name });
  const records = (domain['records'] as { type: string; host: string; value: string }[] | undefined) ?? [];
  fakes.dns.publish(records.map((r) => ({ type: r.type, host: r.host, value: r.value })));
  await call('email-domains.verify', { id: idOf(domain) });
  return name;
}

async function email(context: ObjectMakerContext): Promise<string> {
  const from = await sender(context);
  const out = await context.call('email.send', { to: `pat${++made}@example.com`, from: from.address, subject: 'Hello', text: 'Hello', purpose: 'informational:receipts' });
  return idOf(out);
}

export default defineHarnessModule({
  name: 'email',
  after: ['contacts'],
  async compose({ pools, sideDb, fakes, now, onError, options, harness, rust }) {
    const providers = fakes.mailProviders;
    providers.google.pushTo(`${PUSH}/gmail`);
    const config = {
      google: {
        clientId: providers.google.clientId,
        clientSecret: providers.google.clientSecret,
        topic: providers.google.topic,
        push: { audience: `${PUSH}/gmail`, serviceAccount: providers.google.pushServiceAccount },
      },
      microsoft: {
        clientId: providers.microsoft.clientId,
        clientSecret: providers.microsoft.clientSecret,
        tenant: providers.microsoft.tenantId,
        notificationUrl: `${PUSH}/graph`,
        lifecycleUrl: `${PUSH}/graph/lifecycle`,
      },
      reconcileEveryMs: 2_000,
      imap: { tlsLoopback: { ca: await fakes.imap.ca(), directPorts: await fakes.imap.directPorts() } },
    };
    let noticeKey = randomBytes(32).toString('base64url');
    let native = false;
    const sync = createMailSync({
      system: pools.migrator,
      db: sideDb,
      fetch: (request) => providers.fetch(request),
      ...config,
      get noticeKey() { return noticeKey; },
      notify: async (body) => {
        await fakes.webhook(sync.name, () => ({ body, headers: { 'content-type': 'application/json' } }));
      },
      now,
      onError: (error) => onError('mail-sync', error),
    });
    providers.bindReceiver(async (request) => {
      const url = new URL(request.url);
      if ((!native && !url.pathname.endsWith('/graph') && !url.searchParams.has('validationToken'))) return sync.receive(request);
      const headers: [string, string][] = [];
      request.headers.forEach((value, name) => headers.push([name, value]));
      const answer = await rust.server().hook('email', 'push', {
        url: request.url, method: request.method, headers, body: Buffer.from(await request.arrayBuffer()).toString('base64'),
      }) as { status: number; headers: [string, string][]; body: string };
      return new Response([204, 205, 304].includes(answer.status) ? null : Buffer.from(answer.body, 'base64'), { headers: answer.headers, status: answer.status });
    });

    const imap = fakes.mailboxService;
    const ours = (ref: string) => ref.startsWith('cred_ms_');
    const held = fakes.mailbox.connections;
    function connected(provider: 'gmail' | 'outlook' | 'imap', signed: { credentialRef: string; address: string }) {
      held.push({ credentialRef: signed.credentialRef, provider, address: signed.address, status: 'connected' });
    }
    function revoked(ref: string) {
      for (const c of held) if (c.credentialRef === ref && c.status === 'connected') c.status = 'revoked';
    }
    function released(ref: string) {
      for (const c of held) if (c.credentialRef === ref) c.status = 'released';
    }
    const mailboxes: MailboxService = {
      name: sync.name,
      async signIn(provider, credentials, place) {
        const signed = await sync.signIn(provider, credentials, place);
        if (signed.ok) connected(provider, signed);
        return signed;
      },
      signingSecret: (ref) => (ours(ref) ? sync.signingSecret(ref) : imap.signingSecret(ref)),
      changes: async (ref, cursor) => {
        if (!ours(ref)) return imap.changes(ref, cursor);
        const changed = await sync.changes(ref, cursor);
        if (!changed.ok && changed.reason === 'revoked') revoked(ref);
        return changed;
      },
      async release(ref) {
        if (!ours(ref)) return imap.release(ref);
        await sync.release(ref);
        released(ref);
      },
      async reconcile() {
        await sync.reconcile();
        await imap.reconcile();
      },
      backlog: (ref) => (ours(ref) ? sync.backlog(ref) : 0),
    };
    const mailboxHookBase = new URL('https://hooks.harness.example');
    const viaRelay = options.relay?.mailboxes === true;
    const asked = relaySignIn(fakes.relay.connector);
    if (viaRelay) {
      fakes.relay.signsInTo(GMAIL_SEND_NETWORK, {
        label: 'Gmail',
        exchange: (code) => {
          const address = /^gmail-send:(\S+@\S+)$/.exec(code)?.[1];
          return Promise.resolve(address === undefined ? { refused: 'Gmail did not accept this sign-in.' } : { subject: { name: address }, accounts: [{ ref: address, name: address }], rights: ['send'], token: address });
        },
      });
      const gone = new Map<string, string>();
      fakes.relay.serve(
        MAILBOX_SEND_SEAM,
        servedSendProvider({
          send(request) {
            fakes.relay.gmailSent.push(request);
            gone.set(request.ref, `gmail-${request.ref}`);
            return Promise.resolve({ status: 'sent', providerId: `gmail-${request.ref}` });
          },
          lookup: (ref) => Promise.resolve(gone.has(ref) ? { providerId: gone.get(ref) ?? '' } : false),
        }),
      );
    }
    const throughRelay = relaySendProvider(fakes.relay.connector, 'mailbox', MAILBOX_SEND_SEAM.handles);
    const fakeSend = fakes.sendProviders()['mailbox'];
    const fallbackLookup = (ref: string) => (viaRelay ? throughRelay : fakeSend)?.lookup(ref) ?? Promise.resolve(false);
    const lookup: SendProvider['lookup'] = async (ref, options) => {
      const found = await sync.lookup(ref, options);
      return found === false ? fallbackLookup(ref) : found;
    };
    const mailboxSend: SendProvider = viaRelay
      ? sendThrough([sync, throughRelay], {
          send: (request, sendOptions) => {
            const handle = handleOf(request.account);
            return handle === null ? sync.send(request, sendOptions) : throughRelay.send({ ...request, account: handle }, sendOptions);
          },
          lookup,
        })
      : sendThrough([sync], {
          send: (request, options) => (request.account !== undefined && ours(request.account) ? sync.send(request, options) : (fakeSend?.send(request, options) ?? Promise.resolve({ status: 'refused', reason: 'No IMAP sending here.' }))),
          lookup,
        });

    const sesSend = options.relay?.email && !options.ses ? fakes.sendProviders()['email'] : undefined;
    if (sesSend) {
      fakes.relay.serve(SENDING_SEAM, fakes.ses);
      fakes.relay.serve(sendSeam('email'), servedSendProvider(sesSend));
      fakes.relay.events(fakes.ses.name);
    }
    const aws = fakes.aws;
    const notify = async (body: string) => {
      const answered = await fakes.webhook(fakes.ses.name, () => ({ body, headers: { 'content-type': 'application/json' } }));
      const notice = JSON.parse(body) as { connection: string; payload: string };
      aws.notices.push({ connection: notice.connection, payload: notice.payload, status: answered.status, answer: answered.body ?? '' });
      return new Response([204, 205, 304].includes(answered.status) ? null : (answered.body ?? null), { status: answered.status });
    };
    if (options.ses) aws.bindEndpoint((url, init) => harness().fetch(url, init));
    const linkKey = randomBytes(32).toString('base64url');
    const recipientToken = (purpose: 'unsubscribe' | 'preferences', subAccountId: string | null): string =>
      signLink(linkKey, { purpose, accountId: harness().world.account('Harbor').id, subAccountId: subAccountId ?? harness().world.subAccount('Acme').id, address: `reader${++made}@example.com`, emailId: null, at: now() });
    const exampleFills: Record<string, ExampleFill> = {
      'email.unsubscribe': ({ subAccountId }) => Promise.resolve({ token: recipientToken('unsubscribe', subAccountId) }),
      'email.preferences.update': ({ subAccountId }) => Promise.resolve({ token: recipientToken('preferences', subAccountId) }),
      'email-senders.create': async (context) => ({ address: `hello@${await verifiedDomain(context)}` }),
      'mailboxes.connect': async ({ call, fakes: given }) => {
        const link = await call('mailboxes.sign-in-link', { provider: 'gmail' });
        const url = link['url'];
        if (typeof url !== 'string') throw new Error(`no Gmail sign-in link: ${JSON.stringify(link)}`);
        return { provider: 'gmail', credentials: { code: given.gmail.consent(`owner${++made}@harbor.example`), state: new URL(url).searchParams.get('state') ?? '' } };
      },
    };
    const sending = sesSend ? relaySending(fakes.relay.connector, { name: fakes.ses.name, signingSecret: (ref) => fakes.ses.signingSecret(ref), domain: false }) : fakes.ses;
    const add = (route: string, handler: BridgeHandler) => rust.bridge(route, handler);
    add('fakes/email/linkKey', bridged(() => linkKey));
    bridgeMethods(add, 'fakes/email/dns', fakes.dns, ['lookup']);
    bridgeMethods(add, 'fakes/email/validation', fakes.validation, ['check']);
    bridgeMethods(add, 'fakes/email/rawStore', fakes.email.rawStore, ['put']);
    add('fakes/email/aws/config', bridged(() => (options.ses ? { settings: aws.settings, hookBase: aws.hookBase } : null)));
    if (options.ses) {
      add('fakes/email/aws/report', bridged((error) => aws.refused.push(String(error))));
      add('fakes/email/aws/notify', bridged(async (body) => (await notify(String(body))).status));
      add('fakes/email/aws/send', bridged((input) => {
        const { body, mayWrite, ...call } = input as Omit<Parameters<typeof aws.transport>[0], 'body' | 'mayWrite'> & { body: string; mayWrite: boolean | null };
        return aws.transport({ ...call, body: Buffer.from(body, 'base64'), ...(mayWrite === null ? {} : { mayWrite: () => mayWrite }) });
      }));
    }
    const given = sending as { name: string; from?: string; domain?: unknown };
    add('fakes/email/sending/describe', bridged(() => ({ name: given.name, from: given.from ?? null, domain: typeof given.domain === 'function' })));
    bridgeMethods(add, 'fakes/email/sending', sending, ['signingSecret', 'domain']);
    add('fakes/mail-sync/config', bridged(() => {
      native = true;
      return config;
    }));
    add('fakes/mail-sync/fetch', bridged(async (input) => {
      const { url, method, headers, body } = input as { url: string; method: string; headers: [string, string][]; body: string | null };
      const response = await providers.fetch(new Request(url, { method, headers, body: body === null ? null : Buffer.from(body, 'base64') }));
      const pairs: [string, string][] = [];
      response.headers.forEach((value, name) => pairs.push([name, value]));
      return { status: response.status, headers: pairs, body: Buffer.from(await response.arrayBuffer()).toString('base64') };
    }));
    const confirmation = signInConfirmation(pools.migrator);
    add('fakes/email/mailboxes/describe', bridged((key) => {
      noticeKey = String(key);
      return { hookBase: mailboxHookBase.origin, viaRelay };
    }));
    add('fakes/email/mailboxes/confirmation', bridged((ask) => confirmation(ask as Parameters<typeof confirmation>[0])));
    add('fakes/email/mailboxes/bound', bridged(() => native));
    add('fakes/email/mailboxes/fallbackLookup', bridged((ref) => fallbackLookup(String(ref))));
    add('fakes/email/mailboxes/authorize', bridged((provider, input) => {
      const name = provider as 'gmail' | 'outlook';
      const url = sync.authorizeUrl(name, input as Parameters<typeof sync.authorizeUrl>[1]);
      return url === null ? null : { url, sendOnly: false, clientId: sync.oauthClientId(name), appName: sync.oauthAppName(name) };
    }));
    bridgeMethods(add, 'fakes/email/mailboxRelay', asked, ['networks', 'start', 'finish', 'status', 'disconnect']);
    bridgeMethods(add, 'fakes/email/mailboxes', { connected, revoked, released, reconcileImap: () => imap.reconcile() }, ['connected', 'revoked', 'released', 'reconcileImap']);
    bridgeMethods(add, 'fakes/email/mailboxes', mailboxes, ['signIn', 'release', 'signingSecret', 'changes', 'reconcile', 'backlog']);
    add('fakes/platformMail/send', bridged((mail) => fakes.email.send(mail as Parameters<typeof fakes.email.send>[0])));
    const emailSend = sesSend ? relaySendProvider(fakes.relay.connector, 'email') : undefined;
    rust.bridge(
      'fakes/email/restart',
      bridged(async () => {
        await sync.stop();
      }),
    );
    return {
      tools: moduleTools('email'),
      async close() {
        await sync.stop();
        providers.bindReceiver(null);
      },
      webhooks: { [fakes.ses.name]: 'email.events.receive', [sync.name]: 'email.events.receive' },
      sendProviders: { mailbox: mailboxSend, ...(emailSend ? { email: emailSend } : {}) },
      exampleFills,
      makers: {
        'email-suppressions:suppression': async ({ subAccountId }) => {
          const id = randomUUID();
          await pools.migrator.query(
            `INSERT INTO email_suppressions (sub_account_id, account_id, id, address, scope, reason, bounce_kind)
             VALUES ($1, $2, $3, $4, 'sending-business', 'bounce', 'permanent-other')`,
            [subAccountId ?? harness().world.subAccount('Acme').id, harness().world.account('Harbor').id, id, `bounced${++made}@example.com`],
          );
          return id;
        },
        'email-validation:setup': async ({ call }) => {
          await call('email-validation.settings.update', { enabled: true });
          return '';
        },
        sender: async (context) => (await sender(context)).id,
        email,
        emailLog: email,
        'email.dispatch:dispatch': email,
        mailboxe: async ({ call, fakes: given }) => {
          const link = await call('mailboxes.sign-in-link', { provider: 'gmail' });
          const url = link['url'];
          if (typeof url !== 'string') throw new Error(`no Gmail sign-in link: ${JSON.stringify(link)}`);
          const state = new URL(url).searchParams.get('state') ?? '';
          const code = given.gmail.consent(`owner${++made}@harbor.example`);
          return idOf(await call('mailboxes.connect', { provider: 'gmail', credentials: { code, state } }));
        },
      },
    };
  },
});
