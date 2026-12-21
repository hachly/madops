// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createTenantDatabase } from '@mados/db';
import type { LookupResult, SendProvider, SendResult } from '@mados/engine';
import { SOCIAL_SEND_SEAM, accountReferences, referenceHolders, liveSocial, relaySocialNetwork, relaySocialSend, socialNetworkName, socialSeam, webFeeds, type SocialNetwork, type SocialSignIn } from '@mados/marketing';
import { createSignIn } from '@mados/networks';
import { randomBytes } from 'node:crypto';
import { servedSendProvider } from '@mados/engine';
import { relaySignIn } from '@mados/relay';
import type { FakeProviders } from '../fakes.ts';
import { MEDIA_HOST } from '../fakes-social-apis.ts';
import { postgresFileStore } from '@mados/records';
import { defineHarnessModule, type ObjectMakerContext, type RustSeam } from './define.ts';
import { moduleTools } from '../rust-tools.ts';
import { bridged } from '../rust-server.ts';
import type { FakeHttp } from '../fakes-http.ts';
import { signInConfirmation } from '../seed.ts';
import pg from 'pg';

const idOf = (data: Record<string, unknown>): string => {
  const id = data['id'];
  if (typeof id !== 'string') throw new Error(`no id in ${JSON.stringify(data)}`);
  return id;
};

async function account(call: ObjectMakerContext['call']): Promise<string> {
  const made = (await call('social-accounts.connect', { network: 'fake-social', code: 'social-code' })) as { account?: { id?: unknown } | null };
  const id = made.account?.id;
  if (typeof id !== 'string') throw new Error(`social-accounts.connect connected no account: ${JSON.stringify(made)}`);
  return id;
}

const EXAMPLE_FEED_HOST = 'blog.example.com';
const EXAMPLE_FEED =
  '<?xml version="1.0"?><rss version="2.0"><channel><title>Example blog</title><link>https://blog.example.com</link>' +
  '<item><guid>first</guid><title>First post</title><link>https://blog.example.com/first</link></item></channel></rss>';

async function adAccount(call: ObjectMakerContext['call']): Promise<string> {
  const made = (await call('ad-accounts.connect', { network: 'fake-ads', code: 'ads-code' })) as { adAccount?: { id?: unknown } | null };
  const id = made.adAccount?.id;
  if (typeof id !== 'string') throw new Error(`ad-accounts.connect connected no ad account: ${JSON.stringify(made)}`);
  return id;
}

async function draftAd(call: ObjectMakerContext['call'], now: () => number, leads = false): Promise<string> {
  const creative = { headline: 'Spring offer', text: 'Twenty percent off this week.', link: 'https://acme.example/spring' };
  return idOf(
    await call('ads.create', {
      adAccountId: await adAccount(call),
      name: `An ad the checks made ${Date.now()}`,
      objective: leads ? 'leads' : 'traffic',
      budget: { kind: 'daily', amountMicros: 20_000_000 },
      startsAt: new Date(now() + 86_400_000).toISOString(),
      endsAt: new Date(now() + 8 * 86_400_000).toISOString(),
      creatives: { feed: creative, stories: creative },
      ...(leads ? { leadForm: { name: 'Spring offer form', questions: ['full_name', 'email', 'phone_number'] } } : {}),
    }),
  );
}

async function ownUser(call: ObjectMakerContext['call']): Promise<string> {
  const session = (await call('session.get', {})) as { user?: { id?: unknown } | null };
  const id = session.user?.id;
  if (typeof id !== 'string') throw new Error(`session.get named no User: ${JSON.stringify(session)}`);
  return id;
}

const withStates = new WeakMap<object, boolean>();

export function relaySocialStates(fakes: FakeProviders, on: boolean): void {
  withStates.set(fakes.relay, on);
}

function relayedSocial(
  fakes: FakeProviders,
  now: () => number,
  handle: (subAccountId: string, network: string, ref: string) => Promise<string | null>,
  holders: (network: string, handle: string) => Promise<number>,
): { networks: SocialNetwork[]; send: SendProvider } {
  const asked = relaySignIn(fakes.relay.connector);
  const ended = (of: string) => asked.status({ handle: of }).then((status) => status.state === 'ended');
  fakes.relay.serve(SOCIAL_SEND_SEAM, servedSendProvider(fakes.marketing.socialProvider));
  const networks = fakes.marketing.socialNetworks().map((fake): SocialNetwork => {
    fakes.relay.serve(socialSeam(fake.name), fake);
    fakes.relay.signsInTo(socialNetworkName(fake.name), {
      label: fake.label,
      async exchange(code) {
        const got = await fake.connect(code);
        return got.ok ? { subject: { name: got.accounts[0]?.name ?? fake.label }, accounts: got.accounts.map((a) => ({ ...a })), rights: [...got.rights], token: got.token } : { refused: got.reason };
      },
      revoke: (token) => fake.revoke(token),
    });
    const through = relaySocialNetwork(fakes.relay.connector, fake, {
      relay: { finish: (code, state) => asked.finish({ code, state }), disconnect: (of) => asked.disconnect({ handle: of }), ended, holders },
    });
    const states = createSignIn({ key: randomBytes(32), hookBase: 'https://hooks.harness.example', now, purpose: 'social', path: '/social/callback', confirmation: null });
    const signIn: SocialSignIn = {
      async authorize(place, origin) {
        const state = states.state(place, fake.name, origin);
        const { url } = await asked.start({ network: socialNetworkName(fake.name), subAccountId: place.subAccountId, returnTo: `https://hooks.harness.example/social/callback/${fake.name}`, state });
        return `${url}?state=${encodeURIComponent(state)}`;
      },
      checkState: (state, place) => states.check(state, place, fake.name),
    };
    const network: SocialNetwork = {
      ...through,
      async connect(code, context) {
        if (!context) return { ok: false, reason: 'The sign-in named no Sub-account.' };
        if (withStates.get(fakes.relay) === true) return through.connect(code, context);
        const state = context.state ?? 'harness-sign-in';
        const { url } = await asked.start({ network: socialNetworkName(fake.name), subAccountId: context.place.subAccountId, returnTo: `https://hooks.harness.example/social/callback/${fake.name}`, state });
        const back = await fakes.relay.fetch(new Request(`${url}?code=${encodeURIComponent(code)}`));
        const returned = new URL(back.headers.get('location') ?? 'https://none.invalid/');
        const relayCode = returned.searchParams.get('code');
        if (relayCode === null) return { ok: false, reason: returned.searchParams.get('error_description') ?? 'The sign-in was not finished at the relay.' };
        return through.connect(relayCode, { ...context, state });
      },
    };
    Object.defineProperty(network, 'signIn', { get: () => (withStates.get(fakes.relay) === true ? signIn : undefined), enumerable: true, configurable: true });
    return network;
  });
  return { networks, send: relaySocialSend(fakes.relay.connector, { handle }) };
}

function factsOf(target: object): Record<string, unknown> {
  const facts: Record<string, unknown> = {};
  const methods: string[] = [];
  for (const [key, value] of Object.entries(target as Record<string, unknown>)) {
    if (typeof value === 'function') methods.push(key);
    else if (value !== null && typeof value === 'object' && !Array.isArray(value) && Object.values(value).some((v) => typeof v === 'function')) {
      for (const [inner, member] of Object.entries(value as Record<string, unknown>)) if (typeof member === 'function') methods.push(`${key}.${inner}`);
    } else if (value !== undefined) facts[key] = value;
  }
  return { ...facts, methods };
}

function bridgeToRust(rust: RustSeam, groups: Record<string, () => readonly object[]>, http: Record<string, FakeHttp>, rest: { available: () => unknown; options: () => unknown; feeds: (url: string) => Promise<unknown> }): void {
  const named = (group: unknown, name: unknown): Record<string, unknown> => {
    const list = groups[String(group)];
    const found = list?.().find((n) => (n as { name?: unknown }).name === name);
    if (!found) throw new Error(`the harness has no ${String(group)} named ${String(name)}`);
    return found as Record<string, unknown>;
  };
  rust.bridge('fakes/marketing/networks/list', bridged((group) => (groups[String(group)]?.() ?? []).map(factsOf)));
  rust.bridge(
    'fakes/marketing/networks/call',
    bridged((group, name, method, ...args) => {
      const target = named(group, name);
      const [head = '', tail] = String(method).split('.');
      const owner = (tail === undefined ? target : target[head]) as Record<string, unknown> | undefined;
      const run = owner?.[tail ?? head];
      if (typeof run !== 'function') throw new Error(`${String(name)} has no method ${String(method)}`);
      return (run as (...a: unknown[]) => unknown).apply(owner, args);
    }),
  );
  rust.bridge('fakes/marketing/networks/available', bridged(() => rest.available()));
  rust.bridge('fakes/marketing/options', bridged(() => rest.options()));
  rust.bridge('fakes/marketing/feeds/read', bridged((url) => rest.feeds(String(url))));
  const net = (which: unknown): FakeHttp => {
    const found = http[String(which)];
    if (!found) throw new Error(`the harness has no network ${String(which)}`);
    return found;
  };
  rust.bridge('fakes/marketing/http/lookup', bridged((which, host) => net(which).lookup(String(host))));
  rust.bridge(
    'fakes/marketing/http/send',
    bridged(async (which, address, asked) => {
      const a = asked as { url: string; method: string; headers: [string, string][]; body: string | null };
      const request = new Request(a.url, { method: a.method, headers: a.headers, ...(a.body === null ? {} : { body: Buffer.from(a.body, 'base64') }) });
      const response = await net(which).send(String(address), request);
      const body = Buffer.from(await response.arrayBuffer()).toString('base64');
      return { status: response.status, statusText: response.statusText, headers: [...response.headers], body };
    }),
  );
}


export default defineHarnessModule({
  name: 'marketing',
  after: ['records'],
  compose({ db, fakes, now, onError, pools, records, linkKey, options, rust }) {
    if (!records) throw new Error('Marketing composes after Records, whose file store and links video testimonials use');
    const sidePool = new pg.Pool({ ...(pools.app.options.connectionString === undefined ? {} : { connectionString: pools.app.options.connectionString }), max: 2 });
    sidePool.on('error', () => undefined);
    const signInOptions = {
      system: pools.migrator,
      db,
      side: createTenantDatabase(sidePool),
      signInKey: Buffer.concat([linkKey, Buffer.from('social-sign-in')]),
      signInConfirmation: signInConfirmation(pools.migrator),
      hookBase: 'https://hooks.mados.test',
      now,
      onError: (error: unknown) => onError('marketing.social', error),
    };
    const { app } = fakes.metaAds.graph;
    const verifiedMedia = [`https://${MEDIA_HOST}`];
    const live = liveSocial({
      ...signInOptions,
      apps: fakes.socialApis.apps,
      ...(options.googleAds !== false ? { adApps: { google: fakes.socialApis.apps.googleAds } } : {}),
      network: fakes.http,
      verifiedMedia,
      files: postgresFileStore(pools.migrator),
      links: records.links,
    });
    const liveNames = new Set(live.networks.map((n) => n.name));
    const relayed = options.relay?.social
      ? relayedSocial(fakes, now, async (subAccountId, network, ref) => (await accountReferences(pools.migrator, db)(subAccountId, network, ref))?.reference ?? null, referenceHolders(pools.migrator, db))
      : null;
    const fakeNetworks = relayed?.networks ?? fakes.marketing.socialNetworks();
    const fakeSend = relayed?.send ?? fakes.marketing.socialProvider;
    const liveSend: SendProvider = {
      send: (request, { timeoutMs, mayWrite }) => rust.server().hook('marketing', 'social-send', { request, timeoutMs, mayWrite: mayWrite() }) as Promise<SendResult>,
      lookup: (ref) => rust.server().hook('marketing', 'social-lookup', ref) as Promise<LookupResult>,
    };
    const social: SendProvider = {
      ...(live.provider.timeoutMs === undefined ? {} : { timeoutMs: live.provider.timeoutMs }),
      send(request, sendOptions) {
        let network: unknown = null;
        try {
          network = (JSON.parse(request.body) as { network?: unknown }).network;
        } catch {
        }
        return typeof network === 'string' && liveNames.has(network) ? liveSend.send(request, sendOptions) : fakeSend.send(request, sendOptions);
      },
      async lookup(ref) {
        const found = await liveSend.lookup(ref);
        return found === false ? fakeSend.lookup(ref) : found;
      },
    };
    const audienceTags = new Map<string, string>();
    const feeds = webFeeds(fakes.http);
    const confirm = signInOptions.signInConfirmation;
    rust.bridge('fakes/marketing/confirmation', (ask) => confirm(ask as Parameters<typeof confirm>[0]));
    bridgeToRust(
      rust,
      {
        reviewSites: () => (options.reviewSites === 'none' ? [] : fakes.marketing.reviewSites()),
        social: () => fakeNetworks,
        ads: () => fakes.marketing.adNetworks(),
        listings: () => [fakes.marketing.listings.port],
      },
      { http: fakes.http, 'meta-http': fakes.metaAds.http },
      {
        available: () => fakes.marketing.available.names,
        options: () => ({
          apps: fakes.socialApis.apps,
          hookBase: signInOptions.hookBase,
          verifiedMedia,
          reviewSites: options.reviewSites ?? null,
          googleAds: options.googleAds !== false,
          relaySocial: options.relay?.social === true,
          metaAds: { appId: app.appId, appSecret: app.appSecret },
        }),
        feeds: (url) => feeds.read(url),
      },
    );
    const siteReview = async (call: (tool: string, input: unknown) => Promise<Record<string, unknown>>, site: 'fake-reviews' | 'fake-profile'): Promise<string> => {
      const connected = (await call('review-sources.connect', { site, code: 'review-code' }))['source'] as { id?: string } | undefined;
      const listed = (await call('reviews.list', { site }))['reviews'] as { id: string; sourceId?: string; report?: { status?: string } | null }[] | undefined;
      const review = (listed ?? []).find((r) => r.sourceId === connected?.id && (r.report?.status ?? 'none') === 'none');
      if (!review) throw new Error(`${site} has no review to report after connecting: ${JSON.stringify(listed)}`);
      return review.id;
    };
    return {
      tools: moduleTools('marketing'),
      exampleFills: {
        'reviews.report': async ({ call }) => ({ id: await siteReview(call, 'fake-reviews') }),
        'ad-leads.webhook.prepare': async ({ call }) => {
          const network = 'google-ads';
          const { code } = fakes.socialApis.googleAds.account();
          const { signInUrl } = await call('ad-accounts.connect', { network });
          const state = new URL(String(signInUrl)).searchParams.get('state');
          const { adAccount } = await call('ad-accounts.connect', { network, state, code });
          return { adAccountId: idOf(adAccount as Record<string, unknown>) };
        },
      },
      close: () => sidePool.end(),
      sendProviders: { social },
      makers: {
        'reviews.report:report': async ({ call }) => {
          const id = await siteReview(call, 'fake-profile');
          await call('reviews.report', { id, reason: 'spam' });
          return id;
        },
        'social.posts:post': async ({ call }) => idOf(await call('social.posts.create', { accountIds: [await account(call)], text: 'A post the checks made.' })),
        'campaigns:campaign': async ({ call }) =>
          idOf(await call('social.posts.create', { accountIds: [await account(call)], text: 'A planned post.', scheduledAt: new Date(now() + 86_400_000).toISOString() })),
        'campaigns.approval:approval': async ({ call, tool }) => {
          const post = idOf(await call('social.posts.create', { accountIds: [await account(call)], text: 'A post for the client to approve.' }));
          if (tool === 'campaigns.approval.decide') await call('campaigns.approval.request', { id: post, approverIds: [await ownUser(call)] });
          return post;
        },
        'campaigns.approval:approver': async ({ call }) => ownUser(call),
        'campaigns.review-links:reviewLink': async ({ call, tool }) => {
          const post = idOf(await call('social.posts.create', { accountIds: [await account(call)], text: 'A post for an outside reviewer.' }));
          if (tool !== 'campaigns.review-links.revoke') return post;
          return idOf(await call('campaigns.review-links.create', { id: post, email: `reviewer-${Date.now()}-${Math.random().toString(36).slice(2, 8)}@example.com` }));
        },
        'social.queues:account': async ({ call }) => account(call),
        'email-campaigns:template': async ({ call }) =>
          idOf(await call('email-templates.create', { name: `Newsletter ${Date.now()}`, subject: 'News for {{contact.first_name|there}}', document: [{ type: 'text', props: { text: 'Hello {{contact.first_name|there}}' } }] })),
        'email-campaigns:campaign': async ({ call }) => {
          await call('sending-businesses.update', { postalAddress: { lines: ['1 Harbor Street'], city: 'Washington', region: 'DC', postalCode: '20001', country: 'US' } }).catch(() => undefined);
          const stamp = `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
          const template = idOf(await call('email-templates.create', { name: `Send check ${stamp}`, subject: 'News', document: [{ type: 'text', props: { text: 'Hello {{contact.first_name|there}}' } }] }));
          const contact = idOf(await call('contacts.create', { firstName: 'Reader', email: `reader-${stamp}@example.com` }));
          return idOf(await call('email-campaigns.create', { templateId: template, audience: { contactIds: [contact] } }));
        },
        'email-campaigns.rss:template': async ({ call, fakes: f }) => {
          f.http.route(EXAMPLE_FEED_HOST, [{ status: 200, body: EXAMPLE_FEED, headers: { 'content-type': 'application/rss+xml' } }]);
          await call('sending-businesses.update', { postalAddress: { lines: ['1 Harbor Street'], city: 'Washington', region: 'DC', postalCode: '20001', country: 'US' } }).catch(() => undefined);
          return idOf(await call('email-templates.create', { name: `Digest ${Date.now()}-${Math.random().toString(36).slice(2, 8)}`, subject: 'New on the blog', document: [{ type: 'html', props: { html: '{{rss.items.html}}' } }] }));
        },
        'social.insights:account': async ({ call }) => account(call),
        'social.feeds:account': async ({ call, fakes: f }) => {
          f.http.route(EXAMPLE_FEED_HOST, [{ status: 200, body: EXAMPLE_FEED, headers: { 'content-type': 'application/rss+xml' } }]);
          return account(call);
        },
        'review-requests:contact': async ({ call }) => {
          const { sources } = (await call('review-sources.list', { status: 'connected' })) as { sources?: unknown[] };
          if ((sources ?? []).length === 0) await call('review-sources.connect', { site: 'fake-reviews', code: 'review-code' });
          const n = String(Math.floor(Math.random() * 10_000)).padStart(4, '0');
          return idOf(await call('contacts.create', { firstName: 'Reviewer', phone: `+1202555${n}`, email: `reviewer-${Date.now()}-${n}@example.com` }));
        },
        'business-profile:setup': async ({ call }) => {
          const { sources } = (await call('review-sources.list', { status: 'connected' })) as { sources?: { site?: string }[] };
          if (!(sources ?? []).some((s) => s.site === 'fake-profile')) await call('review-sources.connect', { site: 'fake-profile', code: 'review-code' });
          return '';
        },
        'testimonials:contact': async ({ call }) => {
          const n = String(Math.floor(Math.random() * 10_000)).padStart(4, '0');
          return idOf(await call('contacts.create', { firstName: 'Witness', lastName: 'Example', phone: `+1202556${n}`, email: `witness-${Date.now()}-${n}@example.com` }));
        },
        'testimonials:testimonial': async ({ call }) => {
          const n = `${Date.now()}-${Math.floor(Math.random() * 10_000)}`;
          const contact = idOf(await call('contacts.create', { firstName: 'Witness', email: `witness-${n}@example.com` }));
          const asked = (await call('testimonials.request', { contactId: contact, channel: 'email' })) as { testimonial?: { id?: unknown } };
          const id = asked.testimonial?.id;
          if (typeof id !== 'string') throw new Error(`testimonials.request asked nothing: ${JSON.stringify(asked)}`);
          return id;
        },
        'ads:ad': async ({ call, tool }) => {
          const id = await draftAd(call, now);
          if (tool === 'ads.pause') await call('ads.publish', { id });
          return id;
        },
        'ad-campaigns:adCampaign': async ({ call, tool }) => {
          const id = await draftAd(call, now);
          if (tool === 'ad-campaigns.pause') await call('ads.publish', { id });
          const made = (await call('ads.get', { id })) as { adCampaignId?: unknown };
          if (typeof made.adCampaignId !== 'string') throw new Error(`the ad has no Ad campaign: ${JSON.stringify(made)}`);
          return made.adCampaignId;
        },
        'ad-sets:adSet': async ({ call, tool }) => {
          const id = await draftAd(call, now);
          if (tool === 'ad-sets.pause') await call('ads.publish', { id });
          const made = (await call('ads.get', { id })) as { adSetId?: unknown };
          if (typeof made.adSetId !== 'string') throw new Error(`the ad has no Ad set: ${JSON.stringify(made)}`);
          return made.adSetId;
        },
        'ad-audiences:smartList': async ({ call, subAccountId }) => {
          const place = subAccountId ?? '';
          let tag = audienceTags.get(place);
          if (tag === undefined) {
            tag = `audience-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
            for (let i = 0; i < 100; i++) await call('contacts.create', { firstName: `Member${i}`, email: `member-${tag}-${i}@example.com`, tags: [tag] });
            audienceTags.set(place, tag);
          }
          return idOf(await call('records.smart-lists.save', { kind: 'contact', name: `Audience ${Date.now()}-${Math.random().toString(36).slice(2, 8)}`, filter: { field: 'tags', op: 'is', value: tag } }));
        },
        'ad-leads:ad': async ({ call }) => {
          const id = await draftAd(call, now, true);
          await call('ads.publish', { id });
          return id;
        },
        'review-widgets.summary:summary': async ({ call }) => {
          await call('reviews.create', { rating: 5, body: 'Lovely service and fresh bread.', author: 'Checks' });
          return idOf(await call('review-widgets.create', { name: `Summary check ${Date.now()}`, aiSummary: true }));
        },
        'review-pages:setup': async ({ call }) => {
          const { sources } = (await call('review-sources.list', { status: 'connected' })) as { sources?: unknown[] };
          if ((sources ?? []).length === 0) await call('review-sources.connect', { site: 'fake-reviews', code: 'review-code' });
          return '';
        },
        'reviews.summary:setup': async ({ call }) => {
          await call('reviews.create', { rating: 4, body: 'Friendly staff and a short wait.', author: 'Ana Lopez' });
          return '';
        },
      },
    };
  },
});
