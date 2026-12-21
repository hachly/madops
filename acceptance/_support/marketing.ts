// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { Driver, Outcome } from '../../tests/src/drivers.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import * as M from '../contracts/marketing.ts';
import * as P from '../contracts/platform.ts';
import type { In, Out, z } from '../contracts/shared.ts';
import { attention, about, connect } from './platform.ts';
import { ADMIN, OWNER, R, done, entries, rest, userId, withRole, type RoleSpec } from './steps.ts';

export { M, P };

export const SAM = 'Sam';
export const KIM = 'Kim';
export const LEE = 'Lee';
export const ACME_OWNER = 'Acme Owner';
export const BIRCH_ADMIN = 'Birch Admin';
export { ADMIN, OWNER };

export const REVIEWS = 'fake-reviews';
export const PROFILE = 'fake-profile';
export const SOCIAL = 'fake-social';
export const PHOTOS = 'fake-photos';
export const SHORTS = 'fake-shorts';
export const POSTS = 'fake-posts';

const ACTIONS = ['view', 'create', 'edit', 'delete', 'export', 'send', 'publish', 'manage-settings'] as const;
const NEIGHBOURS = ['contacts', 'notes', 'conversations', 'media', 'workflows', 'reporting', 'marketing', 'reputation'] as const;

export function lacking(module: 'marketing' | 'reputation', actions: readonly string[]): RoleSpec {
  const rights: Record<string, readonly string[]> = {};
  for (const m of NEIGHBOURS) rights[m] = ACTIONS.filter((a) => !(m === module && actions.includes(a)));
  return { rights };
}

export function asLacking<T>(h: Harness, module: 'marketing' | 'reputation', actions: readonly string[], fn: (d: Driver) => Promise<T>, who = SAM): Promise<T> {
  return withRole(h, who, lacking(module, actions), () => fn(rest(h, who)));
}

export function assistantOf(h: Harness, who = SAM): { driver: Driver; grantId: string } {
  const session = h.assistant(who, { subAccount: 'Acme' });
  return { driver: session.driver('mcp'), grantId: session.grant.id };
}

export async function limitedAssistant(h: Harness, expect: Expect, who = SAM): Promise<Driver> {
  return (await connect(h, expect, who, { access: 'full', sendLimit: 'on' })).driver;
}

export async function withSendLimit<T>(h: Harness, expect: Expect, fn: () => Promise<T>): Promise<T> {
  await done(expect, rest(h, ADMIN), P.SendLimitSet, { limit: 'on' }, "turning Acme's Send limit on");
  try {
    return await fn();
  } finally {
    await done(expect, rest(h, ADMIN), P.SendLimitSet, { limit: 'off' }, "turning Acme's Send limit off again");
  }
}

export const SEND_LIMIT_TOOLS = ['send-limits.set'] as const;

export const MINUTE = 60_000;
export const HOUR = 60 * MINUTE;
export const DAY = 24 * HOUR;

export const now = (h: Harness): number => h.clock.now();

export async function pass(h: Harness, ms: number): Promise<void> {
  await h.clock.advance(ms);
}

export const fifteenMinutes = (h: Harness): Promise<void> => pass(h, 15 * MINUTE + 5_000);

export function nextWeek(h: Harness, weekday: number, hour = 9, minute = 0): string {
  const d = new Date(now(h));
  const monday = new Date(Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate() - ((d.getUTCDay() + 6) % 7) + 7));
  const at = new Date(monday.getTime() + ((weekday + 6) % 7) * DAY + hour * HOUR + minute * MINUTE);
  return at.toISOString();
}

export function nextWeekPeriod(h: Harness): { from: string; to: string } {
  const from = new Date(Date.parse(nextWeek(h, 1, 0)));
  return { from: from.toISOString(), to: new Date(from.getTime() + 7 * DAY).toISOString() };
}

export const after = (h: Harness, ms: number): string => new Date(now(h) + ms).toISOString();

export type Source = z.output<typeof M.ReviewSource>;
export type Review = z.output<typeof M.Review>;

export const fakeSite = (h: Harness, site: string = REVIEWS) => (site === PROFILE ? h.fakes.marketing.profile : h.fakes.marketing.reviews);

export const SOURCE_TOOLS = ['review-sources.connect', 'review-sources.list'] as const;

export async function connectSite(
  h: Harness,
  expect: Expect,
  options: { site?: string; reviews?: NonNullable<Parameters<ReturnType<typeof fakeSite>['profile']>[0]>['reviews']; name?: string; rights?: readonly string[]; ownCredentials?: boolean; who?: string; subAccount?: string } = {},
): Promise<{ source: Source; ref: string; imported: number }> {
  const site = options.site ?? REVIEWS;
  const made = fakeSite(h, site).profile({ ...(options.name === undefined ? {} : { name: options.name }), reviews: options.reviews ?? [], ...(options.rights ? { rights: options.rights } : {}) });
  const out = await done(
    expect,
    rest(h, options.who ?? ADMIN, options.subAccount ?? 'Acme'),
    M.SourceConnect,
    { site, code: made.code, ...(options.ownCredentials === undefined ? {} : { ownCredentials: options.ownCredentials }) },
    `connecting a profile on ${site}`,
  );
  if (!out.source) throw new Error(`connecting ${site} answered no source: ${JSON.stringify(out)}`);
  return { source: out.source, ref: made.ref, imported: out.imported };
}

export const REVIEW_TOOLS = ['reviews.list'] as const;

export async function reviewsOf(h: Harness, expect: Expect, input: In<typeof M.ReviewList> = {}, who = SAM, subAccount = 'Acme'): Promise<Review[]> {
  return (await done(expect, rest(h, who, subAccount), M.ReviewList, { limit: 200, ...input }, `listing ${subAccount}'s reviews`)).reviews;
}

export async function reviewByBody(h: Harness, expect: Expect, sourceId: string, body: string, who = SAM): Promise<Review> {
  const found = (await reviewsOf(h, expect, { sourceId, includeRemoved: true }, who)).find((r) => r.body === body);
  if (!found) throw new Error(`no review "${body}" from source ${sourceId}`);
  return found;
}

export async function leftAndRead(h: Harness, expect: Expect, connected: { source: Source; ref: string }, review: { rating: number; body: string; author?: string }, site = REVIEWS): Promise<Review> {
  fakeSite(h, site).leave(connected.ref, review);
  await fifteenMinutes(h);
  return reviewByBody(h, expect, connected.source.id, review.body);
}

export async function handReview(h: Harness, expect: Expect, input: In<typeof M.ReviewCreate>, who = SAM, subAccount = 'Acme'): Promise<Review> {
  return done(expect, rest(h, who, subAccount), M.ReviewCreate, input, 'adding a review by hand');
}

export async function attentionAbout(h: Harness, expect: Expect, words: readonly string[], who = ADMIN): Promise<ReturnType<typeof about>> {
  return about(await attention(h, expect, who), words);
}

export const ATTENTION_TOOLS = ['needs-attention.list'] as const;

export async function reviewPage(h: Harness, expect: Expect, who = SAM): Promise<z.output<typeof M.ReviewPage>> {
  return done(expect, rest(h, who), M.PageGet, {}, 'reading the review page');
}

export function requestSlug(link: string): string {
  const slug = new URL(link).searchParams.get('request');
  if (!slug) throw new Error(`the review link names no request: ${link}`);
  return slug;
}

export function pageSlug(link: string): string {
  const m = /\/reviews\/([^/?#]+)/.exec(new URL(link).pathname);
  if (!m?.[1]) throw new Error(`the review link names no page: ${link}`);
  return m[1];
}

export type Account = z.output<typeof M.SocialAccount>;
export type Post = z.output<typeof M.SocialPost>;

export const fakeNetwork = (h: Harness, network: string = SOCIAL) => {
  const f = h.fakes.marketing;
  return network === PHOTOS ? f.photos : network === SHORTS ? f.shorts : network === POSTS ? f.posts : f.social;
};

export const ACCOUNT_TOOLS = ['social-accounts.connect'] as const;

export async function connectPages(
  h: Harness,
  expect: Expect,
  n = 1,
  network: string = SOCIAL,
  options: { who?: string; subAccount?: string; rights?: readonly string[]; ownCredentials?: boolean } = {},
): Promise<{ accounts: Account[]; refs: string[] }> {
  const fake = fakeNetwork(h, network);
  const refs = Array.from({ length: n }, () => fake.account().ref);
  const { code } = fake.approve(refs, options.rights);
  const out = await done(
    expect,
    rest(h, options.who ?? ADMIN, options.subAccount ?? 'Acme'),
    M.AccountConnect,
    { network, code, ...(options.ownCredentials === undefined ? {} : { ownCredentials: options.ownCredentials }) },
    `connecting ${n} account(s) on ${network}`,
  );
  return { accounts: out.accounts, refs };
}

export async function page(h: Harness, expect: Expect, network: string = SOCIAL, options: Parameters<typeof connectPages>[4] = {}): Promise<{ account: Account; ref: string }> {
  const { accounts, refs } = await connectPages(h, expect, 1, network, options);
  const account = accounts[0];
  const ref = refs[0];
  if (!account || !ref) throw new Error('no account connected');
  return { account, ref };
}

export const POST_TOOLS = ['social.posts.create'] as const;

export async function draft(h: Harness, expect: Expect, input: In<typeof M.PostCreate>, who = SAM, subAccount = 'Acme'): Promise<Post> {
  return done(expect, rest(h, who, subAccount), M.PostCreate, input, 'drafting a post');
}

export async function postOf(h: Harness, expect: Expect, id: string, who = SAM): Promise<Post> {
  return done(expect, rest(h, who), M.PostGet, { id }, 'reading the post');
}

export function sentTo(h: Harness, ref: string, network: string = SOCIAL) {
  return fakeNetwork(h, network).posts(ref).filter((p) => p.payload !== null);
}

export async function calendar(h: Harness, expect: Expect, input: In<typeof M.CampaignList>, who = SAM, subAccount = 'Acme'): Promise<Out<typeof M.CampaignList>> {
  return done(expect, rest(h, who, subAccount), M.CampaignList, input, `opening ${subAccount}'s calendar`);
}

export async function scheduled(h: Harness, expect: Expect, input: In<typeof M.PostCreate>, at: string, who = SAM): Promise<Post> {
  const p = await draft(h, expect, input, who);
  return (await done(expect, rest(h, who), M.PostSchedule, { id: p.id, at }, 'scheduling the post')).post;
}

export async function logText(h: Harness, ids: readonly string[]): Promise<string> {
  return JSON.stringify(await entries(h, ids));
}

export async function eventsAbout(h: Harness, id: string, type: string): Promise<{ data: Record<string, unknown> }[]> {
  const { rows } = await h.pools.migrator.query<{ data: Record<string, unknown> }>(
    "SELECT data FROM outbox_events WHERE kind = 'business' AND event_type = $2 AND data::text LIKE '%' || $1 || '%' ORDER BY seq",
    [id, type],
  );
  return rows;
}

export async function notifiedAbout(h: Harness, expect: Expect, who: string, id: string, subAccount = 'Acme'): Promise<number> {
  const list = await done(expect, rest(h, who, subAccount), R.NotificationList, {}, `reading ${who}'s Notifications`);
  return list.notifications.filter((n) => n.recordId === id).reduce((sum, n) => sum + n.count, 0);
}

export function words(outcome: Outcome): string {
  return outcome.ok ? '' : `${outcome.error.message} ${(outcome.error.fields ?? []).map((f) => `${f.path}: ${f.message}`).join(' ')}`;
}

export const uid = userId;
