// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Network } from '@mados/code-runtime';
import type { SignIn } from '@mados/networks';
import { MAX_CHOSEN_LOCATIONS, type Refusal, type ReviewSite, type SiteLocation, type SiteReview, type SocialSignIn } from '../providers.ts';
import { googleSignIn } from './google.ts';
import { fingerprint, type Keeper } from './grants.ts';
import { Trouble, callerFor, kindOfStatus, num, obj, refusalOf, retryAfter, str, type Answer, type Call } from './http.ts';
import type { AppCredentials } from './live.ts';

export const GOOGLE_REVIEWS = 'google-business';
const LABEL = 'Google Business Profile';
const SIGN_IN = 'google-reviews';
const PENDING = 'google-reviews-pending';
const SCOPE = 'https://www.googleapis.com/auth/business.manage';
const ACCOUNTS = 'https://mybusinessaccountmanagement.googleapis.com/v1';
export const GOOGLE_INFO = 'https://mybusinessbusinessinformation.googleapis.com/v1';
export const GOOGLE_V4 = 'https://mybusiness.googleapis.com/v4';
const REPORT_PAGE = 'https://support.google.com/business/answer/4596773';
const PAGE = 50;
const MAX_PAGES = 400;
const MAX_REPLY_BYTES = 4096;
const STARS: Readonly<Record<string, number>> = { ONE: 1, TWO: 2, THREE: 3, FOUR: 4, FIVE: 5 };

const PENDING_FOR_MS = 86_400_000;

export interface ReviewDeps {
  network: Network;
  keeper: Keeper;
  signIn: SignIn;
  now: () => number;
}

export interface GoogleLocations {
  access(reference: string): Promise<string>;
  location(call: Call, what: string): Promise<Record<string, unknown>>;
}

export interface GoogleReviewSite extends ReviewSite {
  signIn: SocialSignIn;
  choose: NonNullable<ReviewSite['choose']>;
  reviews(token: string, ref: string, since?: string): Promise<{ ok: true; reviews: readonly SiteReview[]; partial?: true; total?: number } | Refusal>;
  locations: GoogleLocations;
}

export function reviewOf(r: Record<string, unknown>): SiteReview | null {
  const id = str(r['reviewId']);
  const rating = STARS[str(r['starRating']) ?? ''];
  const leftAt = str(r['createTime']);
  if (id === undefined || rating === undefined || leftAt === undefined) return null;
  const reviewer = obj(r['reviewer']);
  const answer = obj(r['reviewReply']);
  const said = str(answer['comment']);
  const rejected = str(answer['reviewReplyState']) === 'REJECTED';
  const reply = said === undefined || rejected ? null : { body: said, at: str(answer['updateTime']) ?? leftAt };
  const refused = said !== undefined && rejected ? { body: said, why: str(answer['policyViolation']) ?? '' } : null;
  return { id, rating, body: str(r['comment']) ?? '', author: reviewer['isAnonymous'] === true ? 'A Google user' : (str(reviewer['displayName']) ?? 'A Google user'), leftAt, reply, refused };
}

export function googleReviews(app: AppCredentials, deps: ReviewDeps): GoogleReviewSite {
  const { keeper, signIn, now } = deps;
  const http = callerFor(deps.network, ['oauth2.googleapis.com', 'mybusinessaccountmanagement.googleapis.com', 'mybusinessbusinessinformation.googleapis.com', 'mybusiness.googleapis.com']);

  function failure(answer: Answer, what: string, onLocation: boolean): Trouble {
    const body = obj(answer.json());
    const raw = body['error'];
    const e = obj(raw);
    const reason = typeof raw === 'string' ? raw : (str(e['status']) ?? String(answer.status));
    const said = str(body['error_description']) ?? str(e['message']) ?? `answered ${answer.status}`;
    const extra = { code: reason, retryAfterSeconds: retryAfter(answer) };
    if (reason === 'invalid_grant' || answer.status === 401 || reason === 'UNAUTHENTICATED') return new Trouble('revoked', `${LABEL} no longer accepts this sign-in (${said}). Connect it again.`, extra);
    if (answer.status === 429 || reason === 'RESOURCE_EXHAUSTED') return new Trouble('throttled', `${LABEL}'s rate limit was reached; it goes again later.`, { ...extra, retryAfterSeconds: extra.retryAfterSeconds ?? 120 });
    if (answer.status >= 500) return new Trouble('unavailable', `${LABEL} failed on its side: ${said}`, extra);
    if (onLocation && (answer.status === 403 || answer.status === 404)) {
      return new Trouble('revoked', `The Google account that connected this location no longer manages it, or Google no longer has it (${said}). Connect it again with an account that manages it.`, extra);
    }
    if (answer.status === 404) return new Trouble('gone', 'The review no longer exists.', extra);
    return new Trouble(kindOfStatus(answer.status), `${LABEL} refused ${what}: ${said}`, extra);
  }

  async function ask(c: Call, what: string, onLocation: boolean): Promise<Record<string, unknown>> {
    const answer = await http(c);
    if (answer.status >= 200 && answer.status < 300) return obj(answer.json());
    throw failure(answer, what, onLocation);
  }
  const call = (c: Call, what: string) => ask(c, what, false);
  const bearer = (token: string) => ({ authorization: `Bearer ${token}` });
  const google = googleSignIn({ app, name: SIGN_IN, label: LABEL, scopes: [SCOPE], signIn, keeper, now, call, http });

  async function tokensOf(reference: string) {
    const got = await keeper.tokens(reference, google.policy);
    if (got === 'refreshing') throw new Trouble('unavailable', 'The sign-in is being renewed.');
    return got;
  }

  const locations: GoogleLocations = {
    access: async (reference) => (await tokensOf(reference)).tokens.access,
    location: (c, what) => ask(c, what, true),
  };

  async function all(url: string, field: string, token: string, what: string): Promise<Record<string, unknown>[]> {
    const items: Record<string, unknown>[] = [];
    let page: string | undefined;
    for (let i = 0; i < 50; i++) {
      const at = new URL(url);
      if (page !== undefined) at.searchParams.set('pageToken', page);
      const got = await call({ method: 'GET', url: at.toString(), headers: bearer(token) }, what);
      for (const item of Array.isArray(got[field]) ? got[field] : []) items.push(obj(item));
      page = str(got['nextPageToken']);
      if (page === undefined) break;
    }
    return items;
  }

  async function reach(access: string): Promise<{ subject: string; found: SiteLocation[]; leftOut: { name: string; why: string }[] }> {
    const owners = await all(`${ACCOUNTS}/accounts?pageSize=20`, 'accounts', access, 'reading the business accounts');
    const found: SiteLocation[] = [];
    const leftOut: { name: string; why: string }[] = [];
    for (const owner of owners) {
      const account = str(owner['name']);
      if (account === undefined) continue;
      const query = new URLSearchParams({ readMask: 'name,title,storefrontAddress,metadata', pageSize: '100' }).toString();
      for (const l of await all(`${GOOGLE_INFO}/${account}/locations?${query}`, 'locations', access, "reading the account's locations")) {
        const location = str(l['name']);
        if (location === undefined) continue;
        const town = str(obj(l['storefrontAddress'])['locality']);
        const name = `${str(l['title']) ?? location}${town === undefined ? '' : ` (${town})`}`;
        const metadata = obj(l['metadata']);
        if (metadata['hasVoiceOfMerchant'] !== true) {
          leftOut.push({ name, why: 'Google has not verified this location, or has suspended it, so its reviews cannot be read.' });
          continue;
        }
        const placeId = str(metadata['placeId']);
        const reviewUrl = str(metadata['newReviewUri']) ?? (placeId === undefined ? undefined : `https://search.google.com/local/writereview?placeid=${encodeURIComponent(placeId)}`);
        if (reviewUrl === undefined) {
          leftOut.push({ name, why: 'Google gives no review link for this location.' });
          continue;
        }
        found.push({ ref: `${account}/${location}`, name, reviewUrl, reportUrl: REPORT_PAGE });
      }
    }
    return { subject: owners.map((o) => str(o['name']) ?? '').sort()[0] ?? '', found, leftOut };
  }

  const rightsOf = (scope: string | undefined): string[] => ((scope ?? '').split(' ').includes(SCOPE) ? ['reviews', 'reply'] : []);
  const reviewsUrl = (ref: string, query: Record<string, string>) => `${GOOGLE_V4}/${ref}/reviews?${new URLSearchParams(query).toString()}`;
  const replyUrl = (ref: string, reviewId: string) => `${GOOGLE_V4}/${ref}/reviews/${encodeURIComponent(reviewId)}/reply`;

  const site: GoogleReviewSite = {
    name: GOOGLE_REVIEWS,
    label: LABEL,
    kind: 'business-profile',
    closedToOutsideAgents: true,
    keeps: { refreshDays: 30, disconnectedDays: 29 },
    automatedReplies: false,
    signInUrl: 'https://accounts.google.com/o/oauth2/v2/auth',
    reportReasons: null,
    signIn: {
      authorize: (place, origin) => google.authorize(place, origin),
      checkState: (state, place) => signIn.check(state, place, SIGN_IN),
    },
    locations,

    async connect(code, context) {
      if (!context) return { ok: false, reason: `Connect ${LABEL} through its sign-in link.` };
      try {
        const first = await google.exchange(code, context.state);
        const rights = rightsOf(first.extra?.['scope']);
        const { subject, found, leftOut } = await reach(first.access);
        const only = found[0];
        if (only === undefined) {
          const why = leftOut[0];
          return { ok: false, reason: why === undefined ? 'This Google account manages no business location.' : `This Google account manages no location whose reviews can be read. ${why.name}: ${why.why}` };
        }
        const refresh = await google.lasting(first, context.place, subject);
        if (refresh === null) return { ok: false, reason: `Google did not hand back a lasting sign-in. Remove this app's access in the Google account's security settings, then connect again.` };
        const tokens = { ...first, refresh };
        const appId = fingerprint(app.clientId);
        if (found.length === 1) {
          const token = await keeper.keep(context.place, { network: SIGN_IN, subject, refs: [only.ref], tokens, app: appId });
          return { ok: true, location: only, token, rights, leftOut };
        }
        await keeper.dropOlder(context.place, PENDING, PENDING_FOR_MS);
        const pending = await keeper.keep(context.place, { network: PENDING, subject, refs: ['pending'], tokens, app: appId });
        return { ok: true, location: only, token: pending, locations: found, pending, leftOut, rights };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async choose(pending, place, refs) {
      try {
        if (refs.length > MAX_CHOSEN_LOCATIONS) return { ok: false, reason: `Choose at most ${MAX_CHOSEN_LOCATIONS} locations at once; connect the rest after.` };
        const held = await tokensOf(pending);
        if (held.grant.network !== PENDING || held.grant.place.accountId !== place.accountId || held.grant.place.subAccountId !== place.subAccountId) {
          return { ok: false, reason: 'That sign-in is not waiting here; sign in to Google again.' };
        }
        const { found } = await reach(held.tokens.access);
        const chosen = found.filter((l) => refs.includes(l.ref));
        if (chosen.length === 0 || chosen.length !== new Set(refs).size) return { ok: false, reason: 'Choose among the locations the sign-in listed.' };
        const token = await keeper.keep(place, { network: SIGN_IN, subject: held.grant.subject, refs: chosen.map((l) => l.ref), tokens: held.tokens, app: fingerprint(app.clientId) });
        await keeper.release(pending, (tokens) => google.giveBack(tokens));
        return { ok: true, locations: chosen, token, rights: rightsOf(held.tokens.extra?.['scope']) };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async reviews(reference, ref, since) {
      try {
        const access = await locations.access(reference);
        const until = since === undefined ? Number.NaN : Date.parse(since);
        const partial = Number.isFinite(until);
        const out: SiteReview[] = [];
        let total: number | undefined;
        let page: string | undefined;
        for (let i = 0; ; i++) {
          if (i >= MAX_PAGES) throw new Trouble('unavailable', `${LABEL} holds more reviews for this location than one read takes.`);
          const got = await locations.location(
            { method: 'GET', url: reviewsUrl(ref, { pageSize: String(PAGE), orderBy: 'updateTime desc', ...(page === undefined ? {} : { pageToken: page }) }), headers: bearer(access) },
            "reading the location's reviews",
          );
          total ??= num(got['totalReviewCount']);
          let reachedOlder = false;
          for (const raw of Array.isArray(got['reviews']) ? got['reviews'].map(obj) : []) {
            if (partial && !(Date.parse(str(raw['updateTime']) ?? '') >= until)) {
              reachedOlder = true;
              break;
            }
            const review = reviewOf(raw);
            if (review !== null) out.push(review);
          }
          page = str(got['nextPageToken']);
          if (page === undefined || reachedOlder) break;
        }
        return { ok: true, reviews: out, ...(partial ? { partial: true as const } : {}), ...(total === undefined ? {} : { total }) };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async reply(reference, ref, reviewId, body) {
      if (Buffer.byteLength(body, 'utf8') > MAX_REPLY_BYTES) return { ok: false, reason: `${LABEL} takes replies up to 4,096 bytes; this one is longer. Shorten it.` };
      try {
        const access = await locations.access(reference);
        await call({ method: 'PUT', url: replyUrl(ref, reviewId), headers: bearer(access), json: { comment: body }, timeoutMs: 20_000 }, 'the reply');
        return { ok: true };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    async deleteReply(reference, ref, reviewId) {
      try {
        const access = await locations.access(reference);
        await call({ method: 'DELETE', url: replyUrl(ref, reviewId), headers: bearer(access), timeoutMs: 20_000 }, 'removing the reply');
        return { ok: true };
      } catch (error) {
        return refusalOf(error, LABEL);
      }
    },

    report: () => Promise.resolve({ ok: false, reason: `${LABEL} takes no reports through its API; report the review on Google's own page.` }),

    revoke: (reference) => keeper.release(reference, (tokens) => google.giveBack(tokens)),
  };
  return site;
}
