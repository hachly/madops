// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Network } from '@mados/code-runtime';
import type { TenantDatabase } from '@mados/db';
import type { SendProvider } from '@mados/engine';
import type { FilePut } from '@mados/record-core';
import type pg from 'pg';
import type { AdNetwork, ReviewSite, SocialNetwork, SocialNetworkShape } from '../providers.ts';
import { googleAds, type GoogleAdsApp } from './google-ads.ts';
import { metaAds, type MetaAdsApp } from './meta-ads.ts';
import { createComments } from './comments.ts';
import { facebook } from './facebook.ts';
import { googleBusiness } from './google-business.ts';
import { googleProfile } from './google-profile.ts';
import { googleReviews } from './google-reviews.ts';
import { createKeeper } from './grants.ts';
import { instagram } from './instagram.ts';
import { linkedin } from './linkedin.ts';
import { pinterest } from './pinterest.ts';
import { threads } from './threads.ts';
import { tiktok } from './tiktok.ts';
import { x } from './x.ts';
import { youtube } from './youtube.ts';
import type { AppCredentials, LiveNetwork } from './live.ts';
import { accountReferences, referenceHolders, socialProvider } from './provider.ts';
import { SOCIAL_SEND_SEAM, relaySocialNetwork, relaySocialSend, socialEither, socialNetworkName, socialSeam } from './relay.ts';
import { stagesOn } from './stages.ts';
import { imageVariants, type FileLinkIssuer } from './variants.ts';
import { createSignIn, relayAuthorize, type SignInConfirmation } from '@mados/networks';
import { handleOf, relaySignIn, type RelayConnector } from '@mados/relay';

export interface SocialApps {
  facebook?: AppCredentials;
  googleBusiness?: AppCredentials;
  instagram?: AppCredentials;
  linkedin?: AppCredentials;
  linkedinPages?: AppCredentials;
  pinterest?: AppCredentials;
  threads?: AppCredentials;
  tiktok?: AppCredentials;
  x?: AppCredentials;
  youtube?: AppCredentials;
}

export function socialAvailabilityFromEnv(env: Readonly<Record<string, string | undefined>>): readonly string[] | null {
  const names = (env['MADOS_SOCIAL_NETWORKS'] ?? '')
    .split(/[\s,;]+/)
    .map((n) => n.toLowerCase())
    .filter((n) => n !== '');
  if (names.length === 0) return null;
  if (!names.every((n) => /^[a-z0-9-]{1,63}$/.test(n))) return [];
  return [...new Set(names)];
}

export interface AdApps {
  meta?: MetaAdsApp;
  google?: GoogleAdsApp;
}

export interface LiveSocialOptions {
  apps: SocialApps;
  adApps?: AdApps;
  system: pg.Pool;
  db: TenantDatabase;
  side: TenantDatabase;
  network: Network;
  signInKey: Buffer;
  signInConfirmation: SignInConfirmation | null;
  hookBase: string;
  verifiedMedia?: readonly string[];
  now: () => number;
  onError?: (error: unknown) => void;
  files?: FilePut;
  links?: FileLinkIssuer;
  relay?: { connector: RelayConnector; serves(seam: string): boolean };
}

export interface LiveSocial {
  networks: readonly SocialNetwork[];
  known: readonly SocialNetworkShape[];
  ads: readonly AdNetwork[];
  reviewSites: readonly ReviewSite[];
  offered(): readonly SocialNetwork[];
  get(name: string): SocialNetwork | undefined;
  provider: SendProvider;
  callback(request: Request): Promise<Response>;
}

export function liveSocial(options: LiveSocialOptions): LiveSocial {
  const keeper = createKeeper({ system: options.system, db: options.side, now: options.now, ...(options.onError ? { onError: options.onError } : {}) });
  const signIn = createSignIn({ key: options.signInKey, hookBase: options.hookBase, now: options.now, confirmation: options.signInConfirmation });
  const variants = options.files && options.links ? imageVariants({ network: options.network, db: options.db, files: options.files, links: options.links }) : undefined;
  const deps = { network: options.network, keeper, signIn, stages: stagesOn(options.system), now: options.now, ...(variants ? { variants } : {}) };
  const none: AppCredentials = { clientId: '', clientSecret: '' };
  const known = [
    facebook(none, deps),
    googleBusiness(none, deps),
    instagram(none, deps),
    linkedin(none, deps, { pages: false }),
    linkedin(none, deps, { pages: true }),
    pinterest(none, deps),
    threads(none, deps),
    tiktok(none, deps, {}),
    x(none, deps),
    youtube(none, deps),
  ].map((n): SocialNetworkShape => ({ name: n.name, label: n.label, kind: n.kind }));
  const live: LiveNetwork[] = [];
  if (options.apps.facebook) live.push(facebook(options.apps.facebook, deps));
  if (options.apps.googleBusiness) live.push(googleBusiness(options.apps.googleBusiness, deps));
  if (options.apps.instagram) live.push(instagram(options.apps.instagram, deps, { facebook: options.apps.facebook ?? null }));
  const linked: LiveNetwork[] = !options.apps.instagram && options.apps.facebook ? [instagram(none, deps, { facebook: options.apps.facebook })] : [];
  if (options.apps.linkedin) live.push(linkedin(options.apps.linkedin, deps, { pages: false }));
  if (options.apps.linkedinPages) live.push(linkedin(options.apps.linkedinPages, deps, { pages: true }));
  if (options.apps.pinterest) live.push(pinterest(options.apps.pinterest, deps));
  if (options.apps.threads) live.push(threads(options.apps.threads, deps));
  if (options.apps.tiktok) live.push(tiktok(options.apps.tiktok, deps, options.verifiedMedia === undefined ? {} : { verifiedMedia: options.verifiedMedia }));
  if (options.apps.x) live.push(x(options.apps.x, deps));
  if (options.apps.youtube) live.push(youtube(options.apps.youtube, deps));
  const adDeps = { network: options.network, keeper, signIn, now: options.now };
  const ads: AdNetwork[] = [];
  if (options.adApps?.meta) ads.push(metaAds(options.adApps.meta, adDeps, options.onError ? { onError: options.onError } : {}));
  if (options.adApps?.google) ads.push(googleAds(options.adApps.google, adDeps));
  const reviewSites: ReviewSite[] = [];
  if (options.apps.googleBusiness) {
    const google = googleReviews(options.apps.googleBusiness, adDeps);
    reviewSites.push({ ...google, profile: googleProfile(google.locations) });
  }
  const comments = createComments({ system: options.system, keeper, ...(options.onError ? { onError: options.onError } : {}) });
  const networks = live.map((n) => comments.wrap(n));
  const own = socialProvider({ system: options.system, db: options.db, keeper, networks: [...live, ...linked], now: options.now, comments, ...(options.onError ? { onError: options.onError } : {}) });
  const { relay } = options;
  const ownByName = new Map(networks.map((n) => [n.name, n]));
  const linkedByName = new Map(linked.map((n) => [n.name, comments.wrap(n)]));
  const portOf = (name: string): SocialNetwork | undefined => ownByName.get(name) ?? linkedByName.get(name);
  if (!relay) return { networks, known, ads, reviewSites, offered: () => networks, get: portOf, provider: own, callback: (request) => signIn.callback(request) };

  const asked = relaySignIn(relay.connector);
  const ended = (handle: string) => asked.status({ handle }).then((status) => status.state === 'ended');
  const holders = referenceHolders(options.system, options.db);
  const shapes: LiveNetwork[] = [
    facebook(options.apps.facebook ?? none, deps),
    instagram(options.apps.instagram ?? none, deps),
    pinterest(options.apps.pinterest ?? none, deps),
    threads(options.apps.threads ?? none, deps),
    tiktok(options.apps.tiktok ?? none, deps, options.verifiedMedia === undefined ? {} : { verifiedMedia: options.verifiedMedia }),
  ];
  const relayed = new Map(
    shapes.map((shape) => [
      shape.name,
      relaySocialNetwork(relay.connector, shape, {
        signIn: {
          authorize: (place, origin) => relayAuthorize(asked, signIn, { place, network: socialNetworkName(shape.name), callback: shape.name, origin }),
          checkState: (state, place) => signIn.check(state, place, shape.name),
        },
        relay: { finish: (code, state) => asked.finish({ code, state }), disconnect: (handle) => asked.disconnect({ handle }), ended, holders },
      }),
    ]),
  );
  const serves = (name: string) => relay.serves(socialSeam(name).name);
  const get = (name: string): SocialNetwork | undefined => {
    const through = relayed.get(name);
    return through ? socialEither(portOf(name), through, serves(name)) : portOf(name);
  };
  const references = accountReferences(options.system, options.db);
  const through = relaySocialSend(relay.connector, { handle: async (subAccountId, network, ref) => (await references(subAccountId, network, ref))?.reference ?? null });
  return {
    networks,
    known,
    ads,
    reviewSites,
    offered: () => [...networks.filter((n) => !relayed.has(n.name)), ...[...relayed.keys()].filter((name) => serves(name) || ownByName.has(name)).flatMap((name) => get(name) ?? [])],
    get,
    provider: {
      ...own,
      async send(request, sendOptions) {
        let network: unknown;
        try {
          ({ network } = JSON.parse(request.body) as { network?: unknown });
        } catch {
        }
        const kept = typeof network === 'string' && relayed.has(network) && request.subAccountId !== undefined && request.account !== undefined ? await references(request.subAccountId, network, request.account) : null;
        return handleOf(kept?.reference) !== null ? through.send(request, sendOptions) : own.send(request, sendOptions);
      },
      async lookup(ref) {
        const found = await own.lookup(ref);
        return found === false && relay.serves(SOCIAL_SEND_SEAM.name) ? through.lookup(ref) : found;
      },
    },
    callback: (request) => signIn.callback(request),
  };
}
