// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes } from 'node:crypto';
import type { SendProvider } from '@mados/engine';
import { socialAvailabilityFromEnv, type AdDay, type AdDelivery, type AdLevel, type AdNetwork, type AdRules, type AdSpec, type NetworkAdSet, type NetworkCampaign, type BusinessDetails, type BusinessListings, type ConversionEvent, type HashedPerson, type Listing, type NetworkAd, type NetworkLead, type NetworkPost, type ReviewSite, type SiteReview, type SocialNetwork, type SocialPayload } from '@mados/marketing';
import { createSendContract, type SendBehaviour } from './fakes-send.ts';

export const FAKE_REVIEWS = 'fake-reviews';
export const FAKE_PROFILE = 'fake-profile';
export const FAKE_BY_HAND = 'fake-by-hand';
export const FAKE_LISTINGS = 'fake-listings';

export interface FakeListings {
  port: BusinessListings;
  business(name: string, city: string, figures?: { rating?: number | null; reviewCount?: number; address?: string }): string;
  refOf(name: string, city: string): string;
  setFigures(ref: string, figures: { rating?: number | null; reviewCount?: number }): void;
  unlist(ref: string): void;
  failNext(reason: string): void;
  calls(): { finds: number; reads: number };
  reset(): void;
}

function createListings(): FakeListings {
  const listed = new Map<string, Listing & { city: string; live: boolean }>();
  let made = 0;
  let failure: string | null = null;
  let finds = 0;
  let reads = 0;
  const key = (name: string, city: string) => `${name.trim().toLowerCase()}|${city.trim().toLowerCase()}`;
  const byKey = new Map<string, string>();
  const business: FakeListings['business'] = (name, city, figures = {}) => {
    const ref = `listing-${++made}`;
    listed.set(ref, { ref, name, city, address: figures.address ?? `${made} Main Street, ${city}`, rating: figures.rating === undefined ? 4 : figures.rating, reviewCount: figures.reviewCount ?? 10, live: true });
    byKey.set(key(name, city), ref);
    return ref;
  };
  const seed = () => {
    business('Northwind', 'Nice', { rating: 4.4, reviewCount: 120 });
    business('Fabrikam', 'Nice', { rating: 3.9, reviewCount: 48 });
  };
  seed();
  const failed = (): { ok: false; reason: string } | null => {
    if (failure === null) return null;
    const reason = failure;
    failure = null;
    return { ok: false, reason };
  };
  const out = (l: Listing): Listing => ({ ref: l.ref, name: l.name, address: l.address, rating: l.rating, reviewCount: l.reviewCount });
  return {
    port: {
      name: FAKE_LISTINGS,
      find(name, city) {
        finds++;
        const fail = failed();
        if (fail) return Promise.resolve(fail);
        const ref = byKey.get(key(name, city));
        const found = ref === undefined ? undefined : listed.get(ref);
        return Promise.resolve({ ok: true, listing: found?.live === true ? out(found) : null });
      },
      read(ref) {
        reads++;
        const fail = failed();
        if (fail) return Promise.resolve(fail);
        const found = listed.get(ref);
        return Promise.resolve({ ok: true, listing: found?.live === true ? out(found) : null });
      },
    },
    business,
    refOf(name, city) {
      const ref = byKey.get(key(name, city));
      if (ref === undefined) throw new Error(`fake-listings lists no ${name} in ${city}`);
      return ref;
    },
    setFigures(ref, figures) {
      const found = listed.get(ref);
      if (!found) throw new Error(`fake-listings has no ${ref}`);
      if (figures.rating !== undefined) found.rating = figures.rating;
      if (figures.reviewCount !== undefined) found.reviewCount = figures.reviewCount;
    },
    unlist(ref) {
      const found = listed.get(ref);
      if (found) found.live = false;
    },
    failNext(reason) {
      failure = reason;
    },
    calls: () => ({ finds, reads }),
    reset() {
      listed.clear();
      byKey.clear();
      made = 0;
      failure = null;
      finds = 0;
      reads = 0;
      seed();
    },
  };
}

interface Profile {
  ref: string;
  name: string;
  reviews: SiteReview[];
  reports: { reviewId: string; reason: string }[];
  details: BusinessDetails;
  pendingReview: boolean;
}

export interface FakeReviewSite {
  readonly site: ReviewSite;
  profile(options?: { name?: string; reviews?: readonly Partial<Omit<SiteReview, 'id'>>[]; rights?: readonly string[] }): { ref: string; code: string };
  approve(ref: string, rights?: readonly string[]): { code: string };
  leave(ref: string, review: Partial<Omit<SiteReview, 'id' | 'reply'>>): SiteReview;
  edit(ref: string, reviewId: string, change: { rating?: number; body?: string }): void;
  remove(ref: string, reviewId: string): void;
  revoke(ref: string): void;
  reviews(ref: string): readonly SiteReview[];
  reports(ref: string): readonly { reviewId: string; reason: string }[];
  liveTokens(ref: string): number;
  business(ref: string): BusinessDetails;
  setBusiness(ref: string, details: Partial<BusinessDetails>): void;
  refuseCategory(category: string, reason?: string): void;
  holdForReview(on: boolean): void;
  reset(): void;
}

function createSite(spec: { name: string; label: string; kind: ReviewSite['kind']; closed: boolean; reasons: readonly string[] | null; automatedReplies?: false }, now: () => number): FakeReviewSite {
  const profiles = new Map<string, Profile>();
  const codes = new Map<string, { ref: string; rights: readonly string[] }>();
  const tokens = new Map<string, string>();
  let made = 0;
  let reviewsMade = 0;

  const reviewId = () => `${spec.name}-r${++reviewsMade}-${randomBytes(3).toString('hex')}`;
  const fill = (r: Partial<Omit<SiteReview, 'id'>>): SiteReview => ({
    id: reviewId(),
    rating: r.rating ?? 5,
    body: r.body ?? '',
    author: r.author ?? 'A customer',
    leftAt: r.leftAt ?? new Date(now()).toISOString(),
    reply: r.reply ?? null,
  });
  const refusedCategories = new Map<string, string>();
  let holding = false;
  const freshDetails = (name: string): BusinessDetails => ({ name, categories: ['Cafe'], hours: {}, specialHours: [], description: '', phone: null, website: null, photos: [] });
  const copyDetails = (d: BusinessDetails): BusinessDetails => JSON.parse(JSON.stringify(d)) as BusinessDetails;
  const make = (name?: string, reviews: readonly Partial<Omit<SiteReview, 'id'>>[] = []): Profile => {
    const ref = `${spec.name}-loc-${++made}-${randomBytes(4).toString('hex')}`;
    const profileName = name ?? `Profile ${made}`;
    const profile: Profile = { ref, name: profileName, reviews: reviews.map(fill), reports: [], details: freshDetails(profileName), pendingReview: false };
    profiles.set(ref, profile);
    return profile;
  };
  const issue = (ref: string, rights: readonly string[]) => {
    const code = `${spec.name}-code-${randomBytes(8).toString('hex')}`;
    codes.set(code, { ref, rights });
    return code;
  };
  const byToken = (token: string): Profile | null => {
    const ref = tokens.get(token);
    return ref === undefined ? null : (profiles.get(ref) ?? null);
  };
  const revoked = { ok: false as const, revoked: true as const, reason: 'The business owner removed our access at the site.' };
  const find = (token: string, ref: string, id: string) => {
    const profile = byToken(token);
    if (!profile || profile.ref !== ref) return { profile: null, review: null };
    return { profile, review: profile.reviews.find((r) => r.id === id) ?? null };
  };

  const site: ReviewSite = {
    name: spec.name,
    label: spec.label,
    kind: spec.kind,
    closedToOutsideAgents: spec.closed,
    ...(spec.automatedReplies === false ? { automatedReplies: false as const } : {}),
    signInUrl: `https://${spec.name}.example/oauth/authorize`,
    reportReasons: spec.reasons,
    connect(code) {
      const granted = code === 'review-code' ? { ref: make(undefined, [{ rating: 5, body: 'Great.' }, { rating: 3, body: 'Fine.' }]).ref, rights: ['reviews', 'reply'] } : codes.get(code);
      codes.delete(code);
      if (!granted) return Promise.resolve({ ok: false, reason: 'The code is not valid or was used already.' });
      const profile = profiles.get(granted.ref);
      if (!profile) return Promise.resolve({ ok: false, reason: 'The profile no longer exists.' });
      const token = `tok-${randomBytes(12).toString('hex')}`;
      tokens.set(token, profile.ref);
      return Promise.resolve({
        ok: true,
        location: {
          ref: profile.ref,
          name: profile.name,
          reviewUrl: `https://${spec.name}.example/${profile.ref}/review`,
          reportUrl: spec.reasons === null ? `https://${spec.name}.example/${profile.ref}/report` : null,
        },
        token,
        rights: [...granted.rights],
      });
    },
    reviews(token, ref) {
      const profile = byToken(token);
      if (!profile || profile.ref !== ref) return Promise.resolve(revoked);
      return Promise.resolve({ ok: true, reviews: profile.reviews.map((r) => ({ ...r, reply: r.reply ? { ...r.reply } : null })) });
    },
    reply(token, ref, id, body) {
      const { profile, review } = find(token, ref, id);
      if (!profile) return Promise.resolve(revoked);
      if (!review) return Promise.resolve({ ok: false, gone: true, reason: 'The review no longer exists.' });
      review.reply = { body, at: new Date(now()).toISOString() };
      return Promise.resolve({ ok: true });
    },
    deleteReply(token, ref, id) {
      const { profile, review } = find(token, ref, id);
      if (!profile) return Promise.resolve(revoked);
      if (!review) return Promise.resolve({ ok: false, gone: true, reason: 'The review no longer exists.' });
      review.reply = null;
      return Promise.resolve({ ok: true });
    },
    report(token, ref, id, reason) {
      if (spec.reasons === null) return Promise.resolve({ ok: false, reason: 'This site takes no reports through its API.' });
      const { profile, review } = find(token, ref, id);
      if (!profile) return Promise.resolve(revoked);
      if (!review) return Promise.resolve({ ok: false, gone: true, reason: 'The review no longer exists.' });
      profile.reports.push({ reviewId: id, reason });
      return Promise.resolve({ ok: true });
    },
    revoke(token) {
      tokens.delete(token);
      return Promise.resolve();
    },
    ...(spec.kind === 'business-profile'
      ? {
          profile: {
            get(token: string, ref: string) {
              const profile = byToken(token);
              if (!profile || profile.ref !== ref) return Promise.resolve(revoked);
              return Promise.resolve({ ok: true as const, details: copyDetails(profile.details), pendingReview: profile.pendingReview });
            },
            update(token: string, ref: string, change: Partial<BusinessDetails>) {
              const profile = byToken(token);
              if (!profile || profile.ref !== ref) return Promise.resolve(revoked);
              const bad = (change.categories ?? []).find((c) => refusedCategories.has(c) && !profile.details.categories.includes(c));
              if (bad !== undefined) return Promise.resolve({ ok: false as const, reason: refusedCategories.get(bad) ?? `${bad} is not a category this provider accepts.` });
              profile.details = { ...profile.details, ...copyDetails({ ...profile.details, ...change }) };
              profile.pendingReview = holding;
              return Promise.resolve({ ok: true as const, details: copyDetails(profile.details), pendingReview: profile.pendingReview });
            },
          },
        }
      : {}),
  };

  const must = (ref: string): Profile => {
    const profile = profiles.get(ref);
    if (!profile) throw new Error(`${spec.name} has no profile ${ref}`);
    return profile;
  };

  return {
    site,
    profile(options = {}) {
      const profile = make(options.name, options.reviews ?? []);
      return { ref: profile.ref, code: issue(profile.ref, options.rights ?? ['reviews', 'reply']) };
    },
    approve: (ref, rights = ['reviews', 'reply']) => ({ code: issue(must(ref).ref, rights) }),
    leave(ref, review) {
      const left = fill(review);
      must(ref).reviews.push(left);
      return { ...left };
    },
    edit(ref, id, change) {
      const review = must(ref).reviews.find((r) => r.id === id);
      if (!review) throw new Error(`${spec.name} has no review ${id}`);
      if (change.rating !== undefined) review.rating = change.rating;
      if (change.body !== undefined) review.body = change.body;
    },
    remove(ref, id) {
      const profile = must(ref);
      profile.reviews = profile.reviews.filter((r) => r.id !== id);
    },
    revoke(ref) {
      for (const [token, of] of tokens) if (of === ref) tokens.delete(token);
    },
    reviews: (ref) => must(ref).reviews.map((r) => ({ ...r })),
    reports: (ref) => [...must(ref).reports],
    liveTokens: (ref) => [...tokens.values()].filter((of) => of === ref).length,
    business: (ref) => copyDetails(must(ref).details),
    setBusiness(ref, details) {
      const profile = must(ref);
      profile.details = copyDetails({ ...profile.details, ...details });
    },
    refuseCategory(category, reason) {
      refusedCategories.set(category, reason ?? `${category} is not a category this provider accepts.`);
    },
    holdForReview(on) {
      holding = on;
    },
    reset() {
      profiles.clear();
      codes.clear();
      tokens.clear();
      refusedCategories.clear();
      holding = false;
    },
  };
}

export const LOCAL_GUIDE = 'local-guide';

interface SignInPlaceOf {
  accountId: string;
  subAccountId: string;
}

export interface FakeSignInSite extends FakeReviewSite {
  approveSignIn(link: string, reach: { locations: readonly string[]; leftOut?: readonly { ref: string; why: string }[]; rights?: readonly string[] }): { code: string; state: string };
  expireState(state: string): void;
  expirePending(pending: string): void;
  nextChoice(shape: { omit?: readonly string[]; add?: readonly string[]; rights?: readonly string[]; refuse?: string }): void;
  failRevoke(on: boolean): void;
  chooseCalls(): number;
  revokes(): readonly string[];
  issued(): readonly string[];
  live(): number;
}

function createSignInSite(spec: { name: string; label: string; reasons: readonly string[] }, now: () => number): FakeSignInSite {
  const base = createSite({ name: spec.name, label: spec.label, kind: 'review-site', closed: false, reasons: spec.reasons }, now);
  const states = new Map<string, { place: SignInPlaceOf; spent: boolean }>();
  const codes = new Map<string, { state: string; locations: readonly string[]; leftOut: readonly { ref: string; why: string }[]; rights: readonly string[] }>();
  const waiting = new Map<string, { place: SignInPlaceOf; locations: readonly string[]; rights: readonly string[] }>();
  const tokens = new Map<string, Map<string, string>>();
  const issued: string[] = [];
  const handedBack: string[] = [];
  let shape: { omit?: readonly string[]; add?: readonly string[]; rights?: readonly string[]; refuse?: string } | null = null;
  let revokeFails = false;
  let chooseCalls = 0;

  const same = (a: SignInPlaceOf, b: SignInPlaceOf) => a.accountId === b.accountId && a.subAccountId === b.subAccountId;
  const refuse = (reason: string) => ({ ok: false as const, reason });
  const gone = { ok: false as const, revoked: true as const, reason: 'The business owner removed our access at the site.' };
  const token = () => {
    const made = `lg-${randomBytes(12).toString('hex')}`;
    issued.push(made);
    return made;
  };
  const grant = async (made: string, refs: readonly string[]) => {
    const reached = new Map<string, string>();
    const locations = [];
    for (const ref of refs) {
      const got = await base.site.connect(base.approve(ref).code);
      if (!got.ok) throw new Error(`${spec.name} has no profile ${ref}`);
      reached.set(ref, got.token);
      locations.push(got.location);
    }
    tokens.set(made, reached);
    return locations;
  };
  const inner = (made: string, ref: string) => tokens.get(made)?.get(ref);
  const named = (ref: string) => base.business(ref).name;

  const port = {
    ...base.site,
    signIn: {
      authorize(place: SignInPlaceOf, origin: string | null) {
        const state = `lg-state-${randomBytes(12).toString('hex')}`;
        states.set(state, { place: { accountId: place.accountId, subAccountId: place.subAccountId }, spent: false });
        return `https://${spec.name}.example/oauth/authorize?state=${state}${origin === null ? '' : `&redirect_uri=${encodeURIComponent(`${origin}/reviews/callback/${spec.name}`)}`}`;
      },
      checkState(state: string, place: SignInPlaceOf) {
        const known = states.get(state);
        return known !== undefined && !known.spent && same(known.place, place);
      },
    },
    async connect(code: string, context?: { place: SignInPlaceOf; state: string | null }) {
      const granted = codes.get(code);
      codes.delete(code);
      if (!context || context.state === null) return refuse('The sign-in came back with no state.');
      const known = states.get(context.state);
      const live = known !== undefined && !known.spent && same(known.place, context.place);
      if (known) known.spent = true;
      if (!live) return refuse('The state is not one this site gave for this sign-in, or it was used already.');
      if (!granted) return refuse('The code is not valid or was used already.');
      if (granted.state !== context.state) return refuse('The code was not given for this sign-in.');
      const first = granted.locations[0];
      if (first === undefined) return refuse('This sign-in reaches no location.');
      const leftOut = granted.leftOut.map((l) => ({ name: named(l.ref), why: l.why }));
      if (granted.locations.length === 1) {
        const made = token();
        const [location] = await grant(made, [first]);
        if (!location) return refuse('The profile no longer exists.');
        return { ok: true as const, location, token: made, rights: [...granted.rights], leftOut };
      }
      const pending = `lg-wait-${randomBytes(12).toString('hex')}`;
      waiting.set(pending, { place: context.place, locations: granted.locations, rights: granted.rights });
      const locations = granted.locations.map((ref) => ({ ref, name: named(ref), reviewUrl: `https://${spec.name}.example/${ref}/review`, reportUrl: null }));
      return { ok: true as const, location: locations[0] ?? { ref: first, name: named(first), reviewUrl: '', reportUrl: null }, token: token(), rights: [...granted.rights], locations, pending, leftOut };
    },
    async choose(pending: string, place: SignInPlaceOf, refs: readonly string[]) {
      chooseCalls += 1;
      const next = shape;
      shape = null;
      const waits = waiting.get(pending);
      if (!waits) return refuse('This sign-in no longer waits for a choice; sign in again.');
      if (!same(waits.place, place)) return refuse('This sign-in was started for another business.');
      if (next?.refuse !== undefined) return refuse(next.refuse);
      const stranger = refs.find((ref) => !waits.locations.includes(ref));
      if (stranger !== undefined) return refuse(`${stranger} is not a location this sign-in offered.`);
      waiting.delete(pending);
      const answered = [...refs.filter((ref) => !(next?.omit ?? []).includes(ref)), ...(next?.add ?? [])];
      const made = token();
      const locations = await grant(made, answered);
      return { ok: true as const, locations, token: made, rights: [...(next?.rights ?? waits.rights)] };
    },
    reviews: (made: string, ref: string) => {
      const own = inner(made, ref);
      return own === undefined ? Promise.resolve(gone) : base.site.reviews(own, ref);
    },
    reply: (made: string, ref: string, id: string, body: string) => {
      const own = inner(made, ref);
      return own === undefined ? Promise.resolve(gone) : base.site.reply(own, ref, id, body);
    },
    deleteReply: (made: string, ref: string, id: string) => {
      const own = inner(made, ref);
      return own === undefined ? Promise.resolve(gone) : base.site.deleteReply(own, ref, id);
    },
    report: (made: string, ref: string, id: string, reason: string) => {
      const own = inner(made, ref);
      return own === undefined ? Promise.resolve(gone) : base.site.report(own, ref, id, reason);
    },
    async revoke(made: string) {
      if (revokeFails) throw new Error(`${spec.label} could not be reached.`);
      handedBack.push(made);
      for (const own of tokens.get(made)?.values() ?? []) await base.site.revoke(own);
      tokens.delete(made);
    },
  };
  const site: ReviewSite = port;

  return {
    ...base,
    site,
    approveSignIn(link, reach) {
      const state = new URL(link).searchParams.get('state');
      if (state === null || !states.has(state)) throw new Error(`${spec.name} gave no sign-in link ${link}`);
      const code = `${spec.name}-code-${randomBytes(8).toString('hex')}`;
      codes.set(code, { state, locations: [...reach.locations], leftOut: [...(reach.leftOut ?? [])], rights: reach.rights ?? ['reviews', 'reply'] });
      return { code, state };
    },
    expireState(state) {
      states.delete(state);
    },
    expirePending(pending) {
      waiting.delete(pending);
    },
    nextChoice(next) {
      shape = next;
    },
    failRevoke(on) {
      revokeFails = on;
    },
    chooseCalls: () => chooseCalls,
    revokes: () => [...handedBack],
    issued: () => [...issued],
    live: () => tokens.size,
    reset() {
      base.reset();
      states.clear();
      codes.clear();
      waiting.clear();
      tokens.clear();
      issued.length = 0;
      handedBack.length = 0;
      shape = null;
      revokeFails = false;
      chooseCalls = 0;
    },
  };
}

export const FAKE_SOCIAL = 'fake-social';
export const FAKE_PHOTOS = 'fake-photos';
export const FAKE_SHORTS = 'fake-shorts';
export const FAKE_POSTS = 'fake-posts';

interface FakeAccount {
  ref: string;
  name: string;
  posts: (NetworkPost & { payload: SocialPayload | null })[];
  rejectNext: string | null;
}

export interface FakeSocialNetwork {
  readonly network: SocialNetwork;
  account(options?: { name?: string; rights?: readonly string[] }): { ref: string; code: string };
  approve(refs: readonly string[], rights?: readonly string[]): { code: string };
  revoke(ref: string): void;
  postDirectly(ref: string, post: { text: string; figures?: Readonly<Record<string, number>>; publishedAt?: string }): NetworkPost;
  removePost(ref: string, postId: string): void;
  setFigures(ref: string, postId: string, figures: Readonly<Record<string, number>>): void;
  rejectNext(ref: string, reason: string): void;
  posts(ref: string): readonly (NetworkPost & { payload: SocialPayload | null })[];
  publicAccount(handle: string, figures: Readonly<Record<string, number>>, name?: string): void;
}

function createSocial(
  spec: { name: string; label: string; kind: SocialNetwork['kind']; rules: SocialNetwork['rules']; closed: boolean; draftOnly: boolean; figures: readonly string[]; competitors: boolean },
  now: () => number,
  accounts: Map<string, FakeAccount>,
): FakeSocialNetwork {
  const codes = new Map<string, { refs: readonly string[]; rights: readonly string[] }>();
  const publics = new Map<string, { name: string; figures: Readonly<Record<string, number>> }>();
  const tokens = new Map<string, readonly string[]>();
  let made = 0;
  let posted = 0;
  const make = (name?: string): FakeAccount => {
    const account: FakeAccount = { ref: `${spec.name}-acct-${++made}-${randomBytes(4).toString('hex')}`, name: name ?? `${spec.label} page ${made}`, posts: [], rejectNext: null };
    accounts.set(account.ref, account);
    return account;
  };
  const issue = (refs: readonly string[], rights: readonly string[]) => {
    const code = `${spec.name}-code-${randomBytes(8).toString('hex')}`;
    codes.set(code, { refs, rights });
    return code;
  };
  const holds = (token: string, ref: string) => tokens.get(token)?.includes(ref) === true;
  const revoked = { ok: false as const, revoked: true as const, reason: 'The account owner removed our access at the network.' };
  const url = (ref: string, id: string) => `https://${spec.name}.example/${ref}/posts/${id}`;
  const must = (ref: string): FakeAccount => {
    const a = accounts.get(ref);
    if (!a || !a.ref.startsWith(spec.name)) throw new Error(`${spec.name} has no account ${ref}`);
    return a;
  };
  const network: SocialNetwork = {
    name: spec.name,
    label: spec.label,
    kind: spec.kind,
    signInUrl: `https://${spec.name}.example/oauth/authorize`,
    rules: spec.rules,
    closedToOutsideAgents: spec.closed,
    outsideAgentsDraftOnly: spec.draftOnly,
    connect(code) {
      const granted = code === 'social-code' ? { refs: [make().ref], rights: ['publish', 'read'] } : codes.get(code);
      codes.delete(code);
      if (!granted) return Promise.resolve({ ok: false, reason: 'The code is not valid or was used already.' });
      const token = `stok-${randomBytes(12).toString('hex')}`;
      tokens.set(token, granted.refs);
      return Promise.resolve({ ok: true, accounts: granted.refs.map((ref) => ({ ref, name: must(ref).name })), token, rights: [...granted.rights] });
    },
    remove(token, ref, postId) {
      if (!holds(token, ref)) return Promise.resolve(revoked);
      const a = must(ref);
      const before = a.posts.length;
      a.posts = a.posts.filter((p) => p.id !== postId);
      return Promise.resolve(before === a.posts.length ? { ok: false, gone: true, reason: 'No such post.' } : { ok: true });
    },
    posts(token, ref) {
      if (!holds(token, ref)) return Promise.resolve(revoked);
      return Promise.resolve({ ok: true, posts: [...must(ref).posts].reverse().map((p) => ({ id: p.id, text: p.text, url: p.url, publishedAt: p.publishedAt, figures: { ...p.figures } })) });
    },
    postUrl: url,
    revoke(token) {
      tokens.delete(token);
      return Promise.resolve();
    },
    figures: spec.figures,
    competitors: spec.competitors,
    publicAccount(token, handle) {
      if (!tokens.has(token)) return Promise.resolve(revoked);
      if (!spec.competitors) return Promise.resolve({ ok: false, reason: `${spec.label}'s terms do not let an app read other accounts.` });
      const found = publics.get(handle.replace(/^@/, '').toLowerCase());
      return Promise.resolve(found ? { ok: true, name: found.name, figures: { ...found.figures } } : { ok: false, reason: `${spec.label} has no public account @${handle.replace(/^@/, '')}.` });
    },
  };
  return {
    network,
    account(options = {}) {
      const a = make(options.name);
      return { ref: a.ref, code: issue([a.ref], options.rights ?? ['publish', 'read']) };
    },
    approve: (refs, rights = ['publish', 'read']) => ({ code: issue(refs.map((r) => must(r).ref), rights) }),
    revoke(ref) {
      for (const [token, refs] of tokens) if (refs.includes(ref)) tokens.delete(token);
    },
    postDirectly(ref, post) {
      const p = { id: `${spec.name}-p${++posted}`, text: post.text, url: '', publishedAt: post.publishedAt ?? new Date(now()).toISOString(), figures: { ...(post.figures ?? {}) }, payload: null };
      p.url = url(ref, p.id);
      must(ref).posts.push(p);
      return { id: p.id, text: p.text, url: p.url, publishedAt: p.publishedAt, figures: { ...p.figures } };
    },
    removePost(ref, postId) {
      const a = must(ref);
      a.posts = a.posts.filter((p) => p.id !== postId);
    },
    setFigures(ref, postId, figures) {
      const p = must(ref).posts.find((x) => x.id === postId);
      if (!p) throw new Error(`${spec.name} has no post ${postId}`);
      p.figures = { ...figures };
    },
    rejectNext(ref, reason) {
      must(ref).rejectNext = reason;
    },
    posts: (ref) => must(ref).posts.map((p) => ({ ...p })),
    publicAccount(handle, figures, name) {
      const key = handle.replace(/^@/, '').toLowerCase();
      publics.set(key, { name: name ?? `@${key}`, figures: { ...figures } });
    },
    ...{
      publish(ref: string, payload: SocialPayload): { id: string } {
        const a = must(ref);
        if (a.rejectNext !== null) {
          const reason = a.rejectNext;
          a.rejectNext = null;
          throw Object.assign(new Error(reason), { code: 'rejected' });
        }
        if (![...tokens.values()].some((refs) => refs.includes(ref))) throw Object.assign(new Error('The account owner removed our access at the network.'), { code: 'revoked' });
        const p = { id: `${spec.name}-p${++posted}`, text: payload.text, url: '', publishedAt: new Date(now()).toISOString(), figures: {}, payload };
        p.url = url(ref, p.id);
        a.posts.push(p);
        return { id: p.id };
      },
    },
  };
}

export const FAKE_ADS = 'fake-ads';
export const FAKE_CLOSED_ADS = 'fake-closed-ads';

interface FakeAdState extends NetworkAd {
  accountRef: string;
  spec: AdSpec;
  publishedTimes: number;
  adSetRef: string;
}

interface FakeAdAccount {
  ref: string;
  currency: string;
  ads: FakeAdState[];
  campaigns: NetworkCampaign[];
  adSets: NetworkAdSet[];
  audiences: { ref: string; name: string; people: HashedPerson[] }[];
  conversions: ConversionEvent[];
  leads: Map<string, NetworkLead[]>;
  clicks: Map<string, string>;
}

export interface FakeAdNetwork {
  network: AdNetwork;
  code(options?: { accounts?: number; rights?: readonly string[]; refs?: readonly string[]; currency?: string }): { code: string; refs: string[] };
  ads(accountRef: string): FakeAdState[];
  campaigns(accountRef: string): NetworkCampaign[];
  adSets(accountRef: string): NetworkAdSet[];
  audiences(accountRef: string): { ref: string; name: string; people: HashedPerson[] }[];
  conversions(accountRef: string): ConversionEvent[];
  makeAd(accountRef: string, ad: { name: string; objective?: string; budgetMicros?: number; status?: AdDelivery; startsAt?: string; endsAt?: string | null }): string;
  changeLevel(accountRef: string, level: 'campaign' | 'ad-set', ref: string, change: { name?: string; budgetMicros?: number; bidding?: NetworkCampaign['bidding']; cpcBidMicros?: number | null; status?: AdDelivery; endsAt?: string | null }): void;
  changeAd(accountRef: string, ref: string, change: { name?: string; budgetMicros?: number; status?: AdDelivery; reason?: string | null; endsAt?: string | null }): void;
  setDays(accountRef: string, ref: string, days: readonly AdDay[]): void;
  rejectNext(reason: string): void;
  loseNext(options?: { made?: boolean; lagReads?: number }): void;
  revoke(accountRef?: string): void;
  rejectOlderThan(days: number): void;
  timeoutNext(): void;
  answer(accountRef: string, adRef: string, answers: Readonly<Record<string, string>>, consent?: { wording: string; accepted: boolean } | null, id?: string): string;
  click(accountRef: string, adRef: string): string;
  reset(): void;
}

const AD_RULES: AdRules = {
  placements: ['feed', 'stories'],
  objectives: ['traffic', 'leads', 'sales', 'awareness'],
  leadObjectives: ['leads'],
  maxHeadline: 40,
  maxText: 500,
  minDailyBudgetMicros: 1_000_000,
  minAudience: 100,
};

const FULL_AD_RULES: AdRules = {
  ...AD_RULES,
  budgetLevels: ['campaign', 'ad-set'],
  specialAdCategories: ['housing', 'employment', 'credit'],
  targeting: ['countries', 'age', 'genders', 'languages', 'places', 'interests', 'keywords'],
  conversionLocations: ['website', 'instant-form'],
  placementChoices: ['feed', 'stories', 'reels'],
  descriptions: { min: 0, max: 3, maxLength: 60 },
  carousel: { min: 2, max: 10 },
  instagram: true,
};

const TARGETS: Record<'places' | 'languages' | 'interests', { ref: string; name: string; kind: string | null; detail: string | null }[]> = {
  places: [
    { ref: 'place-manchester', name: 'Manchester', kind: 'city', detail: 'England, United Kingdom' },
    { ref: 'place-leeds', name: 'Leeds', kind: 'city', detail: 'England, United Kingdom' },
    { ref: 'place-brooklyn', name: 'Brooklyn', kind: 'city', detail: 'New York, United States' },
    { ref: 'place-ontario', name: 'Ontario', kind: 'region', detail: 'Canada' },
  ],
  languages: [
    { ref: 'lang-en', name: 'English', kind: null, detail: null },
    { ref: 'lang-es', name: 'Spanish', kind: null, detail: null },
  ],
  interests: [
    { ref: 'int-cycling', name: 'Cycling', kind: 'interest', detail: 'Sports and outdoors' },
    { ref: 'int-dentistry', name: 'Dentistry', kind: 'interest', detail: 'Health' },
    { ref: 'int-home', name: 'Home improvement', kind: 'interest', detail: 'Home and garden' },
  ],
};

function createAds(spec: { name: string; label: string; closed: boolean }, now: () => number): FakeAdNetwork {
  const accounts = new Map<string, FakeAdAccount>();
  const codes = new Map<string, { refs: string[]; rights: readonly string[] }>();
  const tokens = new Map<string, string[]>();
  let made = 0;
  let rejectNext: string | null = null;
  let olderThan: number | null = null;
  let timeoutNext = false;
  let loseNext: { made: boolean; lagReads: number } | null = null;
  let hidden: { refs: Set<string>; reads: number } | null = null;
  const must = (ref: string): FakeAdAccount => {
    const a = accounts.get(ref);
    if (!a) throw new Error(`${spec.name} has no ad account ${ref}`);
    return a;
  };
  const allowed = (token: string, ref: string) => (tokens.get(token) ?? []).includes(ref);
  const revoked = { ok: false as const, reason: 'The ad account owner removed our access at the network.', revoked: true as const };
  const newAccount = (currency = 'USD'): string => {
    const ref = `${spec.name}-act${++made}`;
    accounts.set(ref, { ref, currency, ads: [], campaigns: [], adSets: [], audiences: [], conversions: [], leads: new Map(), clicks: new Map() });
    return ref;
  };
  const code: FakeAdNetwork['code'] = (options = {}) => {
    const refs = options.refs === undefined ? Array.from({ length: options.accounts ?? 2 }, () => newAccount(options.currency)) : options.refs.map((ref) => must(ref).ref);
    const c = `${spec.name}-code-${randomBytes(6).toString('hex')}`;
    codes.set(c, { refs, rights: options.rights ?? ['ads', 'leads'] });
    return { code: c, refs };
  };
  const out = (a: FakeAdState): NetworkAd => ({ ref: a.ref, key: a.key, name: a.name, objective: a.objective, status: a.status, reason: a.reason, budget: { ...a.budget }, startsAt: a.startsAt, endsAt: a.endsAt, updatedAt: a.updatedAt, days: a.days.map((d) => ({ ...d })), leadFormRef: a.leadFormRef, adSetRef: a.adSetRef });
  const touch = () => new Date(now() + (++made % 1000)).toISOString();
  const mirror = (a: FakeAdAccount) => {
    for (const ad of a.ads) {
      const set = a.adSets.find((s) => s.ref === ad.adSetRef);
      const campaign = a.campaigns.find((c) => c.ref === set?.campaignRef);
      const budget = campaign?.budget ?? set?.budget ?? null;
      if (budget) ad.budget = { ...budget };
      if (set) {
        ad.startsAt = set.startsAt;
        ad.endsAt = set.endsAt;
      }
    }
  };
  const levelsFor = (a: FakeAdAccount, ad: Pick<AdSpec, 'key' | 'name' | 'objective' | 'budget' | 'startsAt' | 'endsAt'> & Partial<Pick<AdSpec, 'campaign' | 'adSet' | 'budgetAt' | 'targeting'>>, status: AdDelivery): string => {
    const onSet = ad.budgetAt === 'ad-set';
    const given = ad.adSet?.ref ?? null;
    if (given !== null && a.adSets.some((s) => s.ref === given)) return given;
    let campaignRef = ad.campaign?.ref ?? null;
    if (campaignRef === null || !a.campaigns.some((c) => c.ref === campaignRef)) {
      campaignRef = `${spec.name}-cmp${++made}`;
      a.campaigns.push({ ...(ad.campaign?.bidding ? { bidding: ad.campaign.bidding } : {}), ...(ad.campaign?.negativeKeywords ? { negativeKeywords: [...ad.campaign.negativeKeywords] } : {}), ref: campaignRef, key: ad.campaign?.key ?? (ad.key === '' ? null : ad.key), name: ad.campaign?.name ?? ad.name, objective: ad.objective, status, reason: null, budget: onSet ? null : { ...ad.budget }, updatedAt: touch() });
    }
    const setRef = `${spec.name}-set${++made}`;
    const keywords = ad.targeting?.keywords?.map((k) => typeof k === 'string' ? { text: k, matchType: 'broad' as const, negative: false } : { ...k });
    a.adSets.push({ ...(ad.campaign?.bidding?.strategy === 'manual_cpc' ? { cpcBidMicros: ad.adSet?.cpcBidMicros ?? null } : {}), ...(keywords ? { keywords } : {}), ref: setRef, key: ad.adSet?.key ?? (ad.key === '' ? null : ad.key), campaignRef, name: ad.adSet?.name ?? ad.name, status, reason: null, startsAt: ad.startsAt, endsAt: ad.endsAt, updatedAt: touch(), ...(onSet ? { budget: { ...ad.budget } } : {}) });
    return setRef;
  };
  const levelOf = (a: FakeAdAccount, level: AdLevel, ref: string): { status: AdDelivery; updatedAt: string; name: string } | undefined =>
    level === 'campaign' ? a.campaigns.find((c) => c.ref === ref) : level === 'ad-set' ? a.adSets.find((s) => s.ref === ref) : a.ads.find((x) => x.ref === ref);
  const network: AdNetwork = {
    name: spec.name,
    label: spec.label,
    signInUrl: `https://${spec.name}.example/oauth`,
    closedToOutsideAgents: spec.closed,
    rules: spec.closed ? AD_RULES : FULL_AD_RULES,
    connect(c) {
      const granted = c === 'ads-code' ? { refs: [newAccount(), newAccount()], rights: ['ads', 'leads'] } : codes.get(c);
      if (!granted) return Promise.resolve({ ok: false, reason: 'That sign-in code is not valid.' });
      const token = `${spec.name}-tok-${randomBytes(8).toString('hex')}`;
      tokens.set(token, granted.refs);
      return Promise.resolve({
        ok: true,
        accounts: granted.refs.map((ref, i) => ({ ref, name: `Ad account ${ref.split('act')[1] ?? i}`, currency: must(ref).currency, timeZone: 'America/New_York' })),
        pages: [{ ref: `${spec.name}-page-${granted.refs[0] ?? 'x'}`, name: 'Acme Page' }],
        token,
        rights: granted.rights,
      });
    },
    revoke(token) {
      tokens.delete(token);
      return Promise.resolve();
    },
    publish(token, accountRef, ad) {
      if (!allowed(token, accountRef)) return Promise.resolve(revoked);
      const a = must(accountRef);
      const lose = loseNext;
      loseNext = null;
      const lost = { ok: false as const, reason: `${spec.label} did not answer in time.`, unsure: 'ad' as const };
      if (lose !== null && !lose.made) return Promise.resolve(lost);
      const before = new Set([...a.campaigns.map((c) => c.ref), ...a.adSets.map((x) => x.ref)]);
      const ref = `${spec.name}-ad${++made}`;
      const reason = rejectNext;
      rejectNext = null;
      const status: AdDelivery = reason !== null ? 'rejected' : 'in-review';
      const adSetRef = levelsFor(a, ad, 'active');
      const set = a.adSets.find((s) => s.ref === adSetRef);
      a.ads.push({
        adSetRef,
        ref,
        key: ad.key,
        accountRef,
        spec: ad,
        name: ad.name,
        objective: ad.objective,
        status,
        reason,
        budget: { ...ad.budget },
        startsAt: ad.startsAt,
        endsAt: ad.endsAt,
        updatedAt: touch(),
        days: [],
        leadFormRef: ad.leadFormRef ?? (ad.leadForm === null ? null : `${ref}-form`),
        publishedTimes: 1,
      });
      mirror(a);
      if (lose !== null) {
        const fresh = [ref, ...[...a.campaigns.map((c) => c.ref), ...a.adSets.map((x) => x.ref)].filter((r) => !before.has(r))];
        hidden = { refs: new Set(fresh), reads: lose.lagReads };
        return Promise.resolve(lost);
      }
      return Promise.resolve({ ok: true, ref, status, reason, leadFormRef: ad.leadFormRef ?? (ad.leadForm === null ? null : `${ref}-form`), campaignRef: set?.campaignRef ?? '', adSetRef });
    },
    update(token, accountRef, ref, change, level = 'ad') {
      if (!allowed(token, accountRef)) return Promise.resolve(revoked);
      const a = must(accountRef);
      if (level === 'ad') {
        const ad = a.ads.find((x) => x.ref === ref);
        if (!ad) return Promise.resolve({ ok: false, reason: 'No such ad.', gone: true });
        if (change.name !== undefined) ad.name = change.name;
        if (change.creatives !== undefined) ad.spec = { ...ad.spec, creatives: change.creatives };
        ad.updatedAt = touch();
        const set = a.adSets.find((s) => s.ref === ad.adSetRef);
        const campaign = a.campaigns.find((c) => c.ref === set?.campaignRef);
        if (change.budget !== undefined && campaign?.budget) campaign.budget = { ...change.budget };
        else if (change.budget !== undefined && set) set.budget = { ...change.budget };
        if (change.endsAt !== undefined && set) set.endsAt = change.endsAt;
      } else if (level === 'campaign') {
        const campaign = a.campaigns.find((c) => c.ref === ref);
        if (!campaign) return Promise.resolve({ ok: false, reason: 'No such campaign.', gone: true });
        if (change.bidding !== undefined) campaign.bidding = change.bidding;
        if (change.name !== undefined) campaign.name = change.name;
        if (change.budget !== undefined) campaign.budget = { ...change.budget };
        campaign.updatedAt = touch();
      } else {
        const set = a.adSets.find((s) => s.ref === ref);
        if (!set) return Promise.resolve({ ok: false, reason: 'No such ad set.', gone: true });
        if (change.cpcBidMicros !== undefined) set.cpcBidMicros = change.cpcBidMicros;
        if (change.name !== undefined) set.name = change.name;
        if (change.endsAt !== undefined) set.endsAt = change.endsAt;
        if (change.budget !== undefined) set.budget = { ...change.budget };
        set.updatedAt = touch();
      }
      mirror(a);
      return Promise.resolve({ ok: true });
    },
    setStatus(token, accountRef, ref, status, level = 'ad') {
      if (!allowed(token, accountRef)) return Promise.resolve(revoked);
      const held = levelOf(must(accountRef), level, ref);
      if (!held) return Promise.resolve({ ok: false, reason: `No such ${level}.`, gone: true });
      held.status = status;
      held.updatedAt = touch();
      return Promise.resolve({ ok: true });
    },
    remove(token, accountRef, ref, level = 'ad') {
      if (!allowed(token, accountRef)) return Promise.resolve(revoked);
      const a = must(accountRef);
      const at = touch();
      const sets = level === 'campaign' ? a.adSets.filter((s) => s.campaignRef === ref) : level === 'ad-set' ? a.adSets.filter((s) => s.ref === ref) : [];
      for (const c of a.campaigns) if (level === 'campaign' && c.ref === ref) Object.assign(c, { status: 'ended', reason: null, updatedAt: at });
      for (const s of sets) Object.assign(s, { status: 'ended', reason: null, updatedAt: at });
      for (const ad of a.ads) if ((level === 'ad' && ad.ref === ref) || sets.some((s) => s.ref === ad.adSetRef)) Object.assign(ad, { status: 'ended', reason: null, updatedAt: at });
      return Promise.resolve({ ok: true });
    },
    removeAudience(token, accountRef, ref) {
      if (!allowed(token, accountRef)) return Promise.resolve(revoked);
      const a = must(accountRef);
      a.audiences = a.audiences.filter((x) => x.ref !== ref);
      return Promise.resolve({ ok: true });
    },
    ads(token, accountRef) {
      if (!allowed(token, accountRef)) return Promise.resolve(revoked);
      const a = must(accountRef);
      mirror(a);
      const lagging = hidden !== null && hidden.reads > 0 ? hidden.refs : new Set<string>();
      if (hidden !== null && hidden.reads > 0) hidden.reads--;
      const shown = a.ads.filter((x) => !lagging.has(x.ref)).map(out);
      for (const ad of a.ads) if (ad.status === 'in-review' && !lagging.has(ad.ref)) ad.status = 'active';
      return Promise.resolve({
        ok: true,
        ads: shown,
        campaigns: a.campaigns.filter((c) => !lagging.has(c.ref)).map((c) => ({ ...c, budget: c.budget === null ? null : { ...c.budget } })),
        adSets: a.adSets.filter((x) => !lagging.has(x.ref)).map((x) => ({ ...x })),
      });
    },
    ...(spec.closed
      ? {}
      : {
          searchTargeting(token: string, accountRef: string, kind: 'places' | 'languages' | 'interests', query: string) {
            if (!allowed(token, accountRef)) return Promise.resolve(revoked);
            const words = query.toLowerCase();
            return Promise.resolve({ ok: true as const, results: TARGETS[kind].filter((t) => t.name.toLowerCase().includes(words)) });
          },
          datasets(token: string, accountRef: string) {
            if (!allowed(token, accountRef)) return Promise.resolve(revoked);
            return Promise.resolve({ ok: true as const, datasets: [{ ref: `${accountRef}-pixel`, name: 'Website visits', kind: 'pixel' }] });
          },
          createSourceAudience(token: string, accountRef: string, name: string, source: { kind: 'website' | 'page' | 'lead-form'; ref: string; days: number }) {
            if (!allowed(token, accountRef)) return Promise.resolve(revoked);
            const ref = `${spec.name}-aud${++made}`;
            must(accountRef).audiences.push({ ref, name: `${name} (${source.kind}, ${source.days} days)`, people: [] });
            return Promise.resolve({ ok: true as const, ref });
          },
          leadForms(token: string, accountRef: string, pageRef: string) {
            if (!allowed(token, accountRef)) return Promise.resolve(revoked);
            const made = must(accountRef)
              .ads.filter((x) => x.leadFormRef !== null && (x.spec.pageRef === null || x.spec.pageRef === pageRef))
              .map((x) => ({ ref: x.leadFormRef ?? '', name: x.spec.leadForm?.name ?? 'Lead form', status: 'active' }));
            return Promise.resolve({ ok: true as const, forms: [{ ref: `${pageRef}-form-made-there`, name: 'Contact us', status: 'active' }, ...made] });
          },
        }),
    createAudience(token, accountRef, name, people) {
      if (!allowed(token, accountRef)) return Promise.resolve(revoked);
      if (people.length < AD_RULES.minAudience) return Promise.resolve({ ok: false, reason: `An audience needs at least ${AD_RULES.minAudience} people; this one has ${people.length}.` });
      const ref = `${spec.name}-aud${++made}`;
      must(accountRef).audiences.push({ ref, name, people: people.map((p) => ({ ...p })) });
      return Promise.resolve({ ok: true, ref });
    },
    replaceAudience(token, accountRef, ref, people, leaving) {
      if (!allowed(token, accountRef)) return Promise.resolve(revoked);
      const aud = must(accountRef).audiences.find((x) => x.ref === ref);
      if (!aud) return Promise.resolve({ ok: false, reason: 'No such audience.', gone: true });
      const same = (a: HashedPerson, b: HashedPerson) => a.emailSha256 === b.emailSha256 && a.phoneSha256 === b.phoneSha256;
      if (people.length === 0 && leaving.length === 0) return Promise.resolve({ ok: false, reason: 'An audience cannot be replaced with nobody.' });
      aud.people = people.length === 0 ? aud.people.filter((p) => !leaving.some((l) => same(l, p))) : people.map((p) => ({ ...p }));
      return Promise.resolve({ ok: true });
    },
    lookalike(token, accountRef, sourceRef, country, percent) {
      if (!allowed(token, accountRef)) return Promise.resolve(revoked);
      const source = must(accountRef).audiences.find((x) => x.ref === sourceRef);
      if (!source) return Promise.resolve({ ok: false, reason: 'No such audience.' });
      const ref = `${spec.name}-look${++made}`;
      must(accountRef).audiences.push({ ref, name: `Lookalike ${percent}% ${country} of ${source.name}`, people: [] });
      return Promise.resolve({ ok: true, ref });
    },
    sendConversion(token, accountRef, event) {
      if (!allowed(token, accountRef)) return Promise.resolve(revoked);
      const a = must(accountRef);
      if (olderThan !== null && now() - Date.parse(event.at) > olderThan * 86_400_000) return Promise.resolve({ ok: false, reason: `Events older than ${olderThan} days are not accepted.` });
      if (!a.conversions.some((c) => c.eventId === event.eventId)) a.conversions.push({ ...event, person: { ...event.person } });
      if (timeoutNext) {
        timeoutNext = false;
        return Promise.resolve({ ok: false, reason: 'The network timed out.', retry: true });
      }
      return Promise.resolve({ ok: true });
    },
    leads(token, accountRef, formRef) {
      if (!allowed(token, accountRef)) return Promise.resolve(revoked);
      return Promise.resolve({ ok: true, leads: (must(accountRef).leads.get(formRef) ?? []).map((l) => ({ ...l, answers: { ...l.answers } })) });
    },
    clicks(token, accountRef, clickIds) {
      if (!allowed(token, accountRef)) return Promise.resolve(revoked);
      const given = must(accountRef).clicks;
      const ads: Record<string, string> = {};
      for (const id of clickIds) {
        const ref = given.get(id);
        if (ref !== undefined) ads[id] = ref;
      }
      return Promise.resolve({ ok: true, ads });
    },
  };
  return {
    network,
    code,
    ads: (ref) => {
      mirror(must(ref));
      return must(ref).ads.map((a) => ({ ...a, days: [...a.days] }));
    },
    campaigns: (ref) => must(ref).campaigns.map((c) => ({ ...c, budget: c.budget === null ? null : { ...c.budget } })),
    adSets: (ref) => must(ref).adSets.map((s) => ({ ...s })),
    audiences: (ref) => must(ref).audiences.map((a) => ({ ...a, people: [...a.people] })),
    conversions: (ref) => [...must(ref).conversions],
    makeAd(accountRef, ad) {
      const a = must(accountRef);
      const ref = `${spec.name}-ad${++made}`;
      const startsAt = ad.startsAt ?? new Date(now()).toISOString();
      const budget = { kind: 'daily' as const, amountMicros: ad.budgetMicros ?? 10_000_000, currency: a.currency };
      const adSetRef = levelsFor(a, { key: '', name: ad.name, objective: ad.objective ?? 'traffic', budget, startsAt, endsAt: ad.endsAt ?? null }, ad.status ?? 'active');
      a.ads.push({
        ref,
        adSetRef,
        accountRef,
        key: null,
        spec: { key: '', name: ad.name, objective: ad.objective ?? 'traffic', pageRef: null, budget, startsAt, endsAt: ad.endsAt ?? null, audienceRef: null, creatives: {}, leadForm: null, campaign: { key: '', ref: null, name: ad.name }, adSet: { key: '', ref: adSetRef, name: ad.name } },
        name: ad.name,
        objective: ad.objective ?? 'traffic',
        status: ad.status ?? 'active',
        reason: null,
        budget,
        startsAt,
        endsAt: ad.endsAt ?? null,
        updatedAt: touch(),
        days: [],
        leadFormRef: null,
        publishedTimes: 0,
      });
      return ref;
    },
    changeAd(accountRef, ref, change) {
      const ad = must(accountRef).ads.find((x) => x.ref === ref);
      if (!ad) throw new Error(`${spec.name} has no ad ${ref}`);
      const a = must(accountRef);
      if (change.name !== undefined) ad.name = change.name;
      if (change.status !== undefined) ad.status = change.status;
      if (change.reason !== undefined) ad.reason = change.reason;
      ad.updatedAt = touch();
      const set = a.adSets.find((s) => s.ref === ad.adSetRef);
      const campaign = a.campaigns.find((c) => c.ref === set?.campaignRef);
      const holder = campaign?.budget ? campaign : set;
      if (change.budgetMicros !== undefined && holder) {
        holder.budget = { kind: holder.budget?.kind ?? 'daily', currency: holder.budget?.currency ?? a.currency, amountMicros: change.budgetMicros };
        holder.updatedAt = touch();
      }
      if (change.endsAt !== undefined && set) {
        set.endsAt = change.endsAt;
        set.updatedAt = touch();
      }
      mirror(a);
    },
    changeLevel(accountRef, level, ref, change) {
      const a = must(accountRef);
      const held = level === 'campaign' ? a.campaigns.find((c) => c.ref === ref) : a.adSets.find((s) => s.ref === ref);
      if (!held) throw new Error(`${spec.name} has no ${level} ${ref}`);
      if (change.bidding !== undefined && 'objective' in held) held.bidding = change.bidding;
      if (change.cpcBidMicros !== undefined && 'campaignRef' in held) held.cpcBidMicros = change.cpcBidMicros;
      if (change.name !== undefined) held.name = change.name;
      if (change.status !== undefined) held.status = change.status;
      if (change.budgetMicros !== undefined) held.budget = { kind: held.budget?.kind ?? 'daily', currency: held.budget?.currency ?? a.currency, amountMicros: change.budgetMicros };
      if ('endsAt' in held && change.endsAt !== undefined) held.endsAt = change.endsAt;
      held.updatedAt = touch();
      mirror(a);
    },
    setDays(accountRef, ref, days) {
      const ad = must(accountRef).ads.find((x) => x.ref === ref);
      if (!ad) throw new Error(`${spec.name} has no ad ${ref}`);
      ad.days = days.map((d) => ({ ...d }));
    },
    loseNext(options = {}) {
      loseNext = { made: options.made !== false, lagReads: options.lagReads ?? 0 };
    },
    rejectNext(reason) {
      rejectNext = reason;
    },
    revoke(accountRef) {
      if (accountRef === undefined) tokens.clear();
      else for (const [token, refs] of tokens) tokens.set(token, refs.filter((ref) => ref !== accountRef));
    },
    rejectOlderThan(days) {
      olderThan = days;
    },
    timeoutNext() {
      timeoutNext = true;
    },
    answer(accountRef, adRef, answers, consent = null, id) {
      const a = must(accountRef);
      const ad = a.ads.find((x) => x.ref === adRef);
      const formRef = ad?.leadFormRef ?? `${adRef}-form`;
      const lead: NetworkLead = { id: id ?? `${spec.name}-lead${++made}`, formRef, adRef, at: new Date(now()).toISOString(), answers: { ...answers }, consent };
      a.leads.set(formRef, [...(a.leads.get(formRef) ?? []), lead]);
      return lead.id;
    },
    click(accountRef, adRef) {
      const a = must(accountRef);
      if (!a.ads.some((x) => x.ref === adRef)) throw new Error(`${spec.name} has no ad ${adRef}`);
      const id = `${spec.name}-click-${randomBytes(8).toString('hex')}`;
      a.clicks.set(id, adRef);
      return id;
    },
    reset() {
      accounts.clear();
      codes.clear();
      tokens.clear();
      rejectNext = null;
      olderThan = null;
      timeoutNext = false;
      loseNext = null;
      hidden = null;
    },
  };
}

export interface FakeMarketing {
  reviews: FakeReviewSite;
  profile: FakeReviewSite;
  byHand: FakeReviewSite;
  reviewSites(): ReviewSite[];
  social: FakeSocialNetwork;
  photos: FakeSocialNetwork;
  shorts: FakeSocialNetwork;
  posts: FakeSocialNetwork;
  socialNetworks(): SocialNetwork[];
  available: { names: readonly string[] | null };
  socialProvider: SendProvider;
  behaveNext(behaviour: SendBehaviour): void;
  listings: FakeListings;
  ads: FakeAdNetwork;
  closedAds: FakeAdNetwork;
  adNetworks(): AdNetwork[];
  guide: FakeSignInSite;
  reset(): void;
}

export function createFakeMarketing(now: () => number): FakeMarketing {
  const reviews = createSite({ name: FAKE_REVIEWS, label: 'Fake Reviews', kind: 'review-site', closed: false, reasons: ['spam', 'off-topic', 'conflict-of-interest', 'offensive'] }, now);
  const profile = createSite({ name: FAKE_PROFILE, label: 'Fake Business Profile', kind: 'business-profile', closed: true, reasons: null }, now);
  const byHand = createSite({ name: FAKE_BY_HAND, label: 'Fake Hand Replies', kind: 'review-site', closed: false, reasons: ['spam', 'off-topic'], automatedReplies: false }, now);
  const accounts = new Map<string, FakeAccount>();
  const base = { maxBytes: null, needsMedia: false };
  const all = ['impressions', 'reach', 'engagement', 'comments', 'clicks'];
  const social = createSocial({ name: FAKE_SOCIAL, label: 'Fake Social', kind: 'page', rules: { ...base, maxText: 280, maxImages: 4, maxVideos: 1, maxVideoSeconds: 140, firstComment: false }, closed: false, draftOnly: false, figures: all, competitors: true }, now, accounts);
  const photos = createSocial({ name: FAKE_PHOTOS, label: 'Fake Photos', kind: 'profile', rules: { ...base, maxText: 2200, maxImages: 10, maxVideos: 1, maxVideoSeconds: 180, firstComment: true }, closed: false, draftOnly: false, figures: ['reach', 'engagement', 'comments'], competitors: false }, now, accounts);
  const shorts = createSocial({ name: FAKE_SHORTS, label: 'Fake Shorts', kind: 'short-video', rules: { maxBytes: null, needsMedia: true, maxText: 2200, maxImages: 0, maxVideos: 1, maxVideoSeconds: 600, firstComment: false }, closed: false, draftOnly: true, figures: ['impressions', 'engagement'], competitors: false }, now, accounts);
  const posts = createSocial({ name: FAKE_POSTS, label: 'Fake Business Profile', kind: 'business-profile', rules: { ...base, maxText: 1500, maxImages: 1, maxVideos: 0, maxVideoSeconds: null, firstComment: false }, closed: true, draftOnly: false, figures: ['impressions', 'clicks'], competitors: false }, now, accounts);
  const byName = new Map([social, photos, shorts, posts].map((n) => [n.network.name, n]));
  const listings = createListings();
  const ads = createAds({ name: FAKE_ADS, label: 'Fake Ads', closed: false }, now);
  const closedAds = createAds({ name: FAKE_CLOSED_ADS, label: 'Fake Closed Ads', closed: true }, now);
  const contract = createSendContract();
  const sent = new Map<string, string>();
  const inner = contract.provider((request) => {
    const payload = JSON.parse(request.body) as SocialPayload;
    const fake = byName.get(payload.network) as (FakeSocialNetwork & { publish(ref: string, p: SocialPayload): { id: string } }) | undefined;
    if (!fake || request.account === undefined) return Promise.reject(Object.assign(new Error('No such network or account.'), { code: 'unknown_account' }));
    try {
      const out = fake.publish(request.account, payload);
      sent.set(request.ref, out.id);
      return Promise.resolve(out);
    } catch (error) {
      return Promise.reject(error instanceof Error ? error : new Error(String(error)));
    }
  });
  const socialProvider: SendProvider = {
    send: (request, options) => inner.send(request, options),
    lookup(ref) {
      const id = sent.get(ref);
      return Promise.resolve(id === undefined ? false : { providerId: id });
    },
  };
  const guide = createSignInSite({ name: LOCAL_GUIDE, label: 'Local Guide', reasons: ['spam', 'off-topic'] }, now);
  const available = { names: socialAvailabilityFromEnv(process.env) };
  return {
    reviews,
    profile,
    byHand,
    reviewSites: () => [reviews.site, profile.site, byHand.site, guide.site],
    social,
    photos,
    shorts,
    posts,
    socialNetworks: () => [social.network, photos.network, shorts.network, posts.network],
    available,
    socialProvider,
    behaveNext: (behaviour) => contract.behaveNext(behaviour),
    listings,
    ads,
    closedAds,
    adNetworks: () => [ads.network, closedAds.network],
    guide,
    reset() {
      listings.reset();
      ads.reset();
      closedAds.reset();
      reviews.reset();
      profile.reset();
      byHand.reset();
      accounts.clear();
      sent.clear();
      guide.reset();
      available.names = socialAvailabilityFromEnv(process.env);
    },
  };
}
