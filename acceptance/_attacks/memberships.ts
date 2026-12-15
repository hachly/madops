// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mcpDriver, restDriver, type Driver, type Outcome } from '../../tests/src/drivers.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import { SIGN_IN_PATHS, signIn } from '../../tests/src/sign-in.ts';
import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import { deliver, lastCharge, usd } from '../_support/money.ts';
import { allDay, calendar, workHours } from '../_support/calendars.ts';
import { developerApp, install, scopedKey } from '../_support/platform.ts';
import { acmeHome, bearerIn, emailedToken, firstPage, heading, open, pageOf, project, publish, savePage, section, siteWith, visitorFrom, web } from '../_support/sites.ts';
import * as S from '../contracts/sites.ts';
import * as MD from '../contracts/media.ts';
import { PDF } from '../_support/steps.ts';
import * as AI from '../contracts/ai.ts';
import * as CH from '../contracts/channels.ts';
import * as CT from '../contracts/contacts.ts';
import * as V from '../contracts/conversations.ts';
import {
  ADMIN, ASSIGNED, BIRCH_ADMIN, BRAND, DAY, KIM, M, MISSING, P, PASSWORD, USER, acceptInvite, asKim, refused, buyOffer, call, cast, community, course, done, freeOffer, gold, grant, lessonsOf, member, monthly, named, offer, openPortal,
  portalDriver, portalHost, portalOf, emailedLink, mailsTo, rest, settle, signInWith, undo, userId, visitor, lastEntry, type SignedIn,
} from '../_support/memberships.ts';

const VIDEO = Buffer.concat([Buffer.from([0, 0, 0, 0x18]), Buffer.from('ftypmp42'), Buffer.alloc(256, 7)]).toString('base64');

function refusedAny(expect: Expect, outcome: Outcome, what: string): void {
  expect.ok(!outcome.ok, `${what}: expected a refusal, got ${JSON.stringify(outcome).slice(0, 300)}`);
}

function asMissing(expect: Expect, theirs: Outcome, missing: Outcome, what: string): void {
  expect.ok(!theirs.ok, `${what}: expected a refusal, got ${JSON.stringify(theirs).slice(0, 300)}`);
  expect.equal(theirs, missing, `${what}: exactly as for an id that never existed`);
}

function bearerOn(h: Harness, host: string, token: () => Promise<string>, subAccount: string | null = null): Driver {
  return restDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host, subAccountId: subAccount === null ? null : h.world.subAccount(subAccount).id, token });
}

async function twoOffers(h: Harness, expect: Expect) {
  const d = rest(h, USER);
  const goldVideo = await done(expect, d, M.VideosUpload, { name: named('Gold lesson'), contentType: 'video/mp4', contentBase64: VIDEO }, 'the Gold video');
  const silverVideo = await done(expect, d, M.VideosUpload, { name: named('Silver lesson'), contentType: 'video/mp4', contentBase64: VIDEO }, 'the Silver video');
  await settle(h);
  const goldCourse = await course(h, expect, named('Yoga basics'), [], { modules: [{ name: 'Start', lessons: [{ name: 'Watch', kind: 'video', videoId: goldVideo.id }, { name: 'Read', kind: 'text', body: 'Gold text.' }] }] });
  const silverCourse = await course(h, expect, named('Advanced'), [], { modules: [{ name: 'Start', lessons: [{ name: 'Watch', kind: 'video', videoId: silverVideo.id }, { name: 'Read', kind: 'text', body: 'Silver secret text.' }] }] });
  const studio = await community(h, expect, 'Studio');
  const backRoom = await community(h, expect, 'Back room');
  const gold = await offer(h, expect, named('Gold'), [{ kind: 'course', id: goldCourse.id }, { kind: 'community', id: studio.id }]);
  const silver = await offer(h, expect, named('Silver'), [{ kind: 'course', id: silverCourse.id }, { kind: 'community', id: backRoom.id }]);
  return { goldVideo, silverVideo, goldCourse, silverCourse, studio, backRoom, gold, silver };
}

async function adaStreaming(h: Harness, expect: Expect) {
  const offers = await twoOffers(h, expect);
  const ada = await member(h, expect, 'Ada Lovelace', { offers: [offers.gold.id] });
  const lesson = lessonsOf(offers.goldCourse)[0]?.id ?? MISSING;
  const stream = await done(expect, ada.d, M.VideosStream, { lessonId: lesson }, 'Ada opening the Gold video');
  return { ...offers, ada, lesson, stream };
}

const media = (h: Harness, url: string) => h.fetch(url, { method: 'GET', headers: {} });
const bare = (url: string): string => url.split('?')[0] ?? url;
const prefixOf = (query: string): string => Buffer.from((new URLSearchParams(query).get('URLPrefix') ?? '').replace(/-/g, '+').replace(/_/g, '/'), 'base64').toString('utf8');

async function portalChat(h: Harness, expect: Expect): Promise<string> {
  await openPortal(h, expect);
  const agent = await done(expect, rest(h, ADMIN), AI.AgentCreate, { name: named('Portal agent'), instructions: { prompt: 'Answer politely.' } }, 'making a Live AI agent');
  await done(expect, rest(h, ADMIN), AI.AgentPublish, { id: agent.id }, 'publishing it');
  await done(expect, rest(h, ADMIN), M.PortalAssistantUpdate, { agentId: agent.id }, 'putting it in the portal');
  return (await done(expect, rest(h, ADMIN), M.PortalAssistantGet, {}, "the portal chat's key")).widgetKey;
}

const memberChat = async (m: SignedIn, widgetKey: string) => JSON.stringify(await call(m.d, M.MemberChatRead, { widgetKey }));

async function paidStudio(h: Harness, expect: Expect, price = false) {
  const studio = await community(h, expect, 'Studio', { terms: 'Be kind.' });
  const g = await offer(h, expect, named('Gold'), [{ kind: 'community', id: studio.id }], price ? monthly(29) : {});
  return { studio, gold: g };
}

async function opens(expect: Expect, m: SignedIn, groupId: string): Promise<string> {
  const opened = await done(expect, m.d, M.CommunitiesOpen, { id: groupId }, `${m.contact.firstName ?? 'the Member'} opening the group through the Offer`);
  const channel = opened.channels[0]?.id;
  if (channel === undefined) throw new Error('the group has no channel');
  return channel;
}

async function shutOut(expect: Expect, m: SignedIn, groupId: string, channelId: string, after: string): Promise<void> {
  asMissing(expect, await call(m.d, M.CommunitiesOpen, { id: groupId }), await call(m.d, M.CommunitiesOpen, { id: MISSING }), `opening the group ${after}`);
  refusedAny(expect, await call(m.d, M.PostsCreate, { channelId, body: `Still here ${after}` }), `posting in it ${after}`);
}

async function openFrom(h: Harness, orderId: string): Promise<number> {
  const { rows } = await h.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM membership_entitlements WHERE source_ref = $1 AND ended_at IS NULL', [`order:${orderId}`]);
  return rows[0]?.n ?? -1;
}

async function onceOffer(h: Harness, expect: Expect) {
  await openPortal(h, expect);
  const c = await course(h, expect, named('Refund course'));
  const o = await offer(h, expect, named('Gold once'), [{ kind: 'course', id: c.id }], { plans: [{ amount: usd(5) }] });
  return async (email: string) => {
    const started = await done(expect, rest(h, ADMIN), M.CheckoutStart, { offerId: o.id, customer: { email } }, `a checkout for ${email}`);
    const paid = await call(visitor(h), P.CheckoutComplete, { id: started.checkoutId, card: P.FAKE_CARD });
    if (!paid.ok) throw new Error(`paying the checkout for ${email}: ${JSON.stringify(paid.error)}`);
    return paid.data as { payment: { id: string }; order: { id: string } };
  };
}

const checks: AttackChecks = {
  async "a full refund of a purchase older than the newest 200 ends its Offer"({ h, expect }) {
    const buy = await onceOffer(h, expect);
    const stamp = named('').trim();
    const first = await buy(`first.${stamp}@example.com`);
    await settle(h);
    for (let batch = 0; batch < 20; batch++) await Promise.all(Array.from({ length: 10 }, (_, i) => buy(`buyer${batch * 10 + i}.${stamp}@example.com`)));
    const newest = await buy(`newest.${stamp}@example.com`);
    await settle(h);
    expect.equal([await openFrom(h, first.order.id), await openFrom(h, newest.order.id)], [1, 1], 'both purchases open the course');
    for (const one of [first, newest]) await done(expect, rest(h, ADMIN), P.RefundCreate, { paymentId: one.payment.id, amount: usd(5), reason: 'requested_by_customer' }, 'refunding a purchase in full');
    await settle(h);
    await settle(h);
    expect.equal([await openFrom(h, first.order.id), await openFrom(h, newest.order.id)], [0, 0], 'each full refund ends what its purchase opened, the oldest of 202 too');
  },

  async 'a dispute opened leaves the Offer, and lost ends it as a full refund does'({ h, expect }) {
    const buy = await onceOffer(h, expect);
    const stamp = named('').trim();
    const ann = await buy(`ann.${stamp}@example.com`);
    const charge = lastCharge(h).id;
    await settle(h);
    const read = await rest(h, ADMIN).call('payments.payments.get', { id: ann.payment.id });
    const accountId = read.ok ? ((read.data as { paymentAccountId: string | null }).paymentAccountId ?? '') : '';
    expect.ok(accountId !== '', `her payment names its Payment account (${JSON.stringify(read).slice(0, 200)})`);
    const event = (type: string) => deliver(h, accountId, { type, data: { disputeId: `dp_${stamp}`, paymentId: charge, amountMicros: 5_000_000, currency: 'USD', feeMicros: 0 } });
    expect.ok((await event('dispute.created')).ok, 'the dispute opened is taken');
    await settle(h);
    expect.equal(await openFrom(h, ann.order.id), 1, 'an open dispute leaves the course open');
    expect.ok((await event('dispute.lost')).ok, 'the dispute lost is taken');
    await settle(h);
    await settle(h);
    expect.equal(await openFrom(h, ann.order.id), 0, 'a lost dispute ends it');
  },

  async 'accepting the terms with a first post keeps no paid group after the Offer is revoked'({ h, expect }) {
    const { studio, gold: g } = await paidStudio(h, expect);
    const ada = await member(h, expect, 'Ada Lovelace', { offers: [g.id] });
    const channel = await opens(expect, ada, studio.id);
    await done(expect, ada.d, M.PostsCreate, { channelId: channel, body: 'Hello', acceptTerms: true }, 'Ada posting, accepting the terms');
    await done(expect, rest(h, USER), M.EntitlementsRevoke, { offerId: g.id, contactIds: [ada.contact.id] }, "revoking 'Gold'");
    await shutOut(expect, ada, studio.id, channel, 'after the revoke');
  },

  async 'accepting the terms with a first comment keeps no paid group after the Offer is revoked'({ h, expect }) {
    const { studio, gold: g } = await paidStudio(h, expect);
    const bob = await member(h, expect, 'Bob', { offers: [g.id] });
    const channel = await opens(expect, bob, studio.id);
    const post = await done(expect, bob.d, M.PostsCreate, { channelId: channel, body: 'Welcome, all', acceptTerms: true }, 'Bob posting');
    const ada = await member(h, expect, 'Ada Lovelace', { offers: [g.id] });
    await opens(expect, ada, studio.id);
    await done(expect, ada.d, M.CommentsCreate, { postId: post.id, body: 'Thanks', acceptTerms: true }, "Ada commenting on Bob's post, accepting the terms");
    await done(expect, rest(h, USER), M.EntitlementsRevoke, { offerId: g.id, contactIds: [ada.contact.id] }, "revoking Ada's 'Gold'");
    await shutOut(expect, ada, studio.id, channel, 'after the revoke');
  },

  async 'accepting the terms keeps no paid group after its purchase is refunded'({ h, expect }) {
    const { studio, gold: g } = await paidStudio(h, expect, true);
    const ada = await member(h, expect, 'Ada Lovelace');
    const { paid } = await buyOffer(h, expect, ada, g.id);
    const channel = await opens(expect, ada, studio.id);
    await done(expect, ada.d, M.PostsCreate, { channelId: channel, body: 'Hello', acceptTerms: true }, 'Ada posting, accepting the terms');
    await done(expect, rest(h, ADMIN), P.RefundCreate, { paymentId: paid.payment?.id ?? MISSING }, 'refunding her purchase in full');
    await settle(h);
    await shutOut(expect, ada, studio.id, channel, 'after the refund');
  },

  async 'accepting the terms keeps no paid group for a removed Member invited again'({ h, expect }) {
    const { studio, gold: g } = await paidStudio(h, expect);
    const ada = await member(h, expect, 'Ada Lovelace', { offers: [g.id] });
    const channel = await opens(expect, ada, studio.id);
    await done(expect, ada.d, M.PostsCreate, { channelId: channel, body: 'Hello', acceptTerms: true }, 'Ada posting, accepting the terms');
    await done(expect, rest(h, USER), M.MembersRemove, { contactIds: [ada.contact.id] }, 'removing Ada from the portal');
    const mark = h.fakes.email.sent.length;
    await done(expect, rest(h, USER), M.MembersInvite, { contactIds: [ada.contact.id] }, 'inviting Ada again, with no Offer');
    const again = await acceptInvite(h, expect, ada.contact, mark, 'Acme', 'a new horse battery 43');
    await shutOut(expect, again, studio.id, channel, 'after she is removed and invited again');
  },

  async 'leaving and joining again through the Offer keeps no paid group after it is revoked'({ h, expect }) {
    const room = await community(h, expect, 'Back room');
    const s = await offer(h, expect, named('Silver'), [{ kind: 'community', id: room.id }]);
    const bob = await member(h, expect, 'Bob', { offers: [s.id] });
    const channel = await opens(expect, bob, room.id);
    await done(expect, bob.d, M.CommunitiesLeave, { id: room.id }, 'Bob leaving the group');
    await done(expect, bob.d, M.CommunitiesJoin, { id: room.id }, 'Bob joining it again through Silver');
    await done(expect, rest(h, USER), M.EntitlementsRevoke, { offerId: s.id, contactIds: [bob.contact.id] }, "revoking 'Silver'");
    await shutOut(expect, bob, room.id, channel, 'after the revoke');
  },

  async 'a Member whose Offer is revoked edits none of her posts in the group'({ h, expect }) {
    const { studio, gold: g } = await paidStudio(h, expect);
    const ada = await member(h, expect, 'Ada Lovelace', { offers: [g.id] });
    const channel = await opens(expect, ada, studio.id);
    const mine = await done(expect, ada.d, M.PostsCreate, { channelId: channel, body: 'Hello', acceptTerms: true }, 'Ada posting');
    await done(expect, rest(h, USER), M.EntitlementsRevoke, { offerId: g.id, contactIds: [ada.contact.id] }, "revoking 'Gold'");
    refusedAny(expect, await call(ada.d, M.PostsUpdate, { id: mine.id, body: 'Edited after the revoke' }), 'Ada editing her post after the revoke');
  },

  async "a Member without a course reacts to none of its lessons' comments"({ h, expect }) {
    const { offer: yoga, course: c } = await gold(h, expect);
    const lesson = lessonsOf(c)[0]?.id ?? MISSING;
    const bob = await member(h, expect, 'Bob', { offers: [yoga.id] });
    const comment = await done(expect, bob.d, M.CommentsCreate, { lessonId: lesson, body: 'Lovely lesson' }, 'Bob commenting on a lesson');
    const ada = await member(h, expect, 'Ada Lovelace');
    refusedAny(expect, await call(ada.d, M.ReactionsSet, { postId: comment.id, emoji: '👍' }), "Ada, without the course, reacting to Bob's lesson comment");
    await done(expect, bob.d, M.ReactionsSet, { postId: comment.id, emoji: '👍' }, 'Bob, who holds the course, reacting to it');
  },

  async 'a burst of wrong passwords for one email reaches the password check at most the pause count'({ h, expect }) {
    const ada = await member(h, expect, 'Ada Lovelace');
    const portal = await portalOf(h, expect);
    const email = ada.contact.email ?? '';
    const outs = await Promise.all(Array.from({ length: 25 }, (_, i) => call(visitor(h), M.AuthSignIn, { portal: portal.slug, email, password: `wrong guess ${i}` })));
    expect.ok(outs.every((o) => !o.ok), 'no wrong guess signs in');
    const reached = outs.filter((o) => !o.ok && o.error.code === 'unauthenticated').length;
    expect.ok(reached <= 10, `at most the pause count (10) of 25 guesses sent at once reach the password check: ${reached} did`);
    const right = await call(visitor(h), M.AuthSignIn, { portal: portal.slug, email, password: PASSWORD });
    expect.ok(!right.ok && right.error.code === 'quota_exceeded', `the right password straight after is held too: ${JSON.stringify(right).slice(0, 200)}`);
  },
  async 'a Member token opens nothing on the app host, the MCP address or another Brand portal'({ h, expect }) {
    const ada = await member(h, expect);
    await done(expect, ada.d, M.PortalHome, {}, 'Ada on her own portal host');
    const app = h.world.brand(BRAND).host;
    refusedAny(expect, await call(bearerOn(h, app, ada.token, 'Acme'), M.PortalHome, {}), "Ada's portal token on the Brand's app host");
    refusedAny(expect, await bearerOn(h, app, ada.token, 'Acme').call('contacts.list', {}), "Ada's portal token reading Contacts on the app host");
    const portal = await portalHost(h);
    const mcp = mcpDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host: portal.host, subAccountId: null, token: ada.token });
    refusedAny(expect, await mcp.call(M.PortalHome.name, {}), "Ada's portal token on the MCP address of the portal host");
    const mcpApp = mcpDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host: app, subAccountId: h.world.subAccount('Acme').id, token: ada.token });
    refusedAny(expect, await mcpApp.call('contacts.list', {}), "Ada's portal token on the app host's MCP address");
    const other = h.world.brands.find((b) => b.name !== BRAND);
    if (other) {
      const theirs = await h.portal(other.name);
      refusedAny(expect, await call(bearerOn(h, theirs.host, ada.token), M.PortalHome, {}), `Ada's token on ${other.name}'s portal host`);
    }
  },

  async "staff keys, App credentials and the editor's credential open nothing on a portal host"({ h, expect }) {
    await openPortal(h, expect);
    const portal = await portalHost(h);
    const key = await scopedKey(h, expect, { memberships: ['view', 'create', 'edit', 'delete', 'manage-settings'], contacts: ['view'] });
    const dev = await developerApp(h, expect, named('Portal probe'), ['contacts.view']);
    const app = await install(h, expect, rest(h, ADMIN), dev.developerApp.id, { scopes: ['contacts.view'] });
    const site = await acmeHome(h, expect);
    const editor = await done(expect, rest(h, USER), S.EditorOpen, { projectId: site.id, pageId: site.pages[0]?.id ?? MISSING }, 'Sam opening the editor');
    for (const [what, secret] of [['a psk_ key', key.secret], ['a psa_ App credential', app.token], ["the editor's pss_ credential", editor.token]] as const) {
      const d = bearerOn(h, portal.host, () => Promise.resolve(secret));
      refusedAny(expect, await call(d, M.PortalHome, {}), `${what} asking for a Member's home on the portal host`);
      refusedAny(expect, await call(d, M.PortalGet, {}), `${what} reading the portal's settings on the portal host`);
      refusedAny(expect, await call(d, M.MembersList, {}), `${what} listing Members on the portal host`);
    }
  },

  async 'an unknown subject, a removed Member and a Member who deleted their account are refused'({ h, expect }) {
    await openPortal(h, expect);
    const stranger = await portalDriver(h, `portal-member-${MISSING}`);
    refusedAny(expect, await call(stranger.d, M.PortalHome, {}), 'a token for a subject no Member holds');
    const ada = await member(h, expect);
    await done(expect, rest(h, ADMIN), M.MembersRemove, { contactIds: [ada.contact.id] }, 'removing Ada');
    refusedAny(expect, await call(ada.d, M.PortalHome, {}), 'a removed Member');
    const bob = await member(h, expect, 'Bob');
    await done(expect, bob.d, M.MembersDeleteSelf, { password: PASSWORD }, 'Bob deleting his account');
    refusedAny(expect, await call(bob.d, M.PortalHome, {}), 'a Member who deleted their account');
    const portal = await portalOf(h, expect);
    refusedAny(expect, await signInWith(h, portal.slug, bob.contact.email ?? '', PASSWORD), 'Bob signing in again');
  },

  async "a second Contact holding a Member's email takes nothing of the Member's sign-in"({ h, expect }) {
    const ada = await member(h, expect);
    const portal = await portalOf(h, expect);
    const email = ada.contact.email ?? '';
    const twin = await cast(h, expect, 'Ada Lovelace');
    expect.ok(twin.id !== ada.contact.id && twin.email === ada.contact.email, "a second Contact in Acme with Ada's email");
    const mark = h.fakes.email.sent.length;
    const invited = await call(rest(h, ADMIN), M.MembersInvite, { contactIds: [twin.id] });
    expect.ok(invited.ok || invited.error.code !== 'internal', `inviting the second Contact answers cleanly, got ${JSON.stringify(invited)}`);
    if (invited.ok) {
      await settle(h);
      const link = emailedLink(h, email, mark);
      if (link !== null) {
        const opened = await call(visitor(h), M.AuthSignIn, { portal: portal.slug, link, newPassword: 'another horse battery 77' });
        expect.ok(opened.ok || opened.error.code !== 'internal', `opening the second invite answers cleanly, got ${JSON.stringify(opened)}`);
        if (opened.ok) expect.ok((opened.data as { subject?: string }).subject !== ada.subject, "the second Contact never gets Ada's sign-in subject");
      }
    }
    const again = await signInWith(h, portal.slug, email, PASSWORD);
    expect.ok(again.ok && (again.data as { contactId?: string }).contactId === ada.contact.id, `Ada's own password still signs Ada in, got ${JSON.stringify(again)}`);
    expect.ok((await signInWith(h, portal.slug, email, 'another horse battery 77')).ok === false, "the second Contact's password never signs in as Ada");
  },

  async 'a revoked Offer closes at once for a token issued before'({ h, expect }) {
    const { gold, goldCourse } = await twoOffers(h, expect);
    const ada = await member(h, expect, 'Ada Lovelace', { offers: [gold.id] });
    const fixed = await ada.token();
    const pinned = bearerOn(h, (await portalHost(h)).host, () => Promise.resolve(fixed));
    const lesson = lessonsOf(goldCourse)[1]?.id ?? MISSING;
    await done(expect, pinned, M.LessonsGet, { id: lesson }, 'Ada opening a Gold lesson');
    await done(expect, rest(h, USER), M.EntitlementsRevoke, { offerId: gold.id, contactIds: [ada.contact.id] }, "revoking 'Gold'");
    asMissing(expect, await call(pinned, M.LessonsGet, { id: lesson }), await call(pinned, M.LessonsGet, { id: MISSING }), 'the same token opening the lesson after the revoke');
  },

  async 'a Sub-Account-Id header moves a Member to no other Sub-account'({ h, expect }) {
    const ada = await member(h, expect);
    await openPortal(h, expect, {}, 'Birch');
    const birch = await portalOf(h, expect, 'Birch');
    const crossed = bearerOn(h, (await portalHost(h)).host, ada.token, 'Birch');
    const home = await call(crossed, M.PortalHome, {});
    expect.ok(!home.ok || ((home.data as { member?: { contactId?: string } }).member?.contactId === ada.contact.id && !JSON.stringify(home.data).includes(birch.portalId)), "naming Birch answers Ada's own home or nothing, never Birch's");
    refusedAny(expect, await call(crossed, M.MembersList, {}), "listing Birch's Members");
  },

  async 'a Member calls no staff tool, and a visitor no Member tool'({ h, expect }) {
    const ada = await member(h, expect);
    for (const [tool, input] of [[M.MembersList.name, {}], [M.PortalUpdate.name, { parts: { files: false } }], ['contacts.list', {}], [M.EntitlementsGrant.name, { offerId: MISSING, contactIds: [ada.contact.id] }]] as const) {
      refusedAny(expect, await ada.d.call(tool, input), `Ada calling ${tool}`);
    }
    for (const [tool, input] of [[M.PortalHome.name, {}], [M.LessonsGet.name, { id: MISSING }], [M.ProgressUpdate.name, { lessonId: MISSING, completed: true }], [M.CatalogueList.name, {}]] as const) {
      refusedAny(expect, await visitor(h).call(tool, input), `a visitor calling ${tool}`);
    }
  },

  async "an app user's session, though her Contact is a Member, opens nothing of the Client portal, and a Member's token no project's backend"({ h, expect }) {
    const { gold: g, goldCourse } = await twoOffers(h, expect);
    const ada = await member(h, expect, 'Ada Lovelace', { offers: [g.id] });
    const app = await project(h, expect, 'website', 'Bookings app');
    await done(expect, rest(h, USER), S.TablesDefine, { projectId: app.id, tables: [{ name: 'notes', fields: [{ name: 'note', type: 'text' }], access: 'app-users' }], linkToContacts: true }, "defining 'notes' for the app's users");
    await publish(h, expect, app);
    const email = ada.contact.email ?? '';
    const mark = h.fakes.email.sent.length;
    await done(expect, visitor(h), S.AppSignUp, { projectId: app.id, email, password: 'another horse battery 42' }, 'Ada signing up to the app with her email');
    await settle(h);
    const confirmed = await done(expect, visitor(h), S.AppConfirm, { token: emailedToken(h, email, mark) }, 'Ada confirming her app account');
    const token = confirmed.sessionToken;
    const user = { driver: bearerIn(h, token) };
    await done(expect, user.driver, S.RowsWrite, { projectId: app.id, table: 'notes', rows: [{ values: { note: 'mine' } }] }, "Ada's app user writing a note");
    const portal = await portalHost(h);
    const lesson = lessonsOf(goldCourse)[1]?.id ?? MISSING;
    for (const [where, d] of [['the app host', user.driver], ['the portal host', bearerOn(h, portal.host, () => Promise.resolve(token))]] as const) {
      refusedAny(expect, await call(d, M.PortalHome, {}), `Ada's app user session asking for her portal home on ${where}`);
      refusedAny(expect, await call(d, M.LessonsGet, { id: lesson }), `Ada's app user session opening a Gold lesson on ${where}`);
      refusedAny(expect, await call(d, M.EntitlementsList, { contactId: ada.contact.id }), `Ada's app user session listing her entitlements on ${where}`);
    }
    for (const [where, d] of [['the portal host', ada.d], ['the app host', bearerOn(h, h.world.brand(BRAND).host, ada.token, 'Acme')]] as const) {
      const rows = await call(d, S.RowsList, { projectId: app.id, table: 'notes' });
      expect.ok(!rows.ok || !JSON.stringify(rows.data).includes('mine'), `Ada's portal token reads none of the app users' notes on ${where}`);
      refusedAny(expect, await call(d, S.RowsWrite, { projectId: app.id, table: 'notes', rows: [{ values: { note: 'as a Member' } }] }), `Ada's portal token writing a note for the app's users on ${where}`);
    }
  },

  async 'a Member opens only what her entitlements open, and nothing of another Member'({ h, expect }) {
    const o = await twoOffers(h, expect);
    const ada = await member(h, expect, 'Ada Lovelace', { offers: [o.gold.id] });
    const bob = await member(h, expect, 'Bob', { offers: [o.silver.id] });
    const [silverWatch, silverRead] = lessonsOf(o.silverCourse).map((l) => l.id);
    const missing = (tool: string, input: Record<string, unknown>) => ada.d.call(tool, input);
    asMissing(expect, await missing(M.LessonsGet.name, { id: silverRead ?? MISSING }), await missing(M.LessonsGet.name, { id: MISSING }), 'a Silver lesson');
    asMissing(expect, await missing(M.VideosStream.name, { lessonId: silverWatch ?? MISSING }), await missing(M.VideosStream.name, { lessonId: MISSING }), 'a Silver video');
    asMissing(expect, await missing(M.CommunitiesOpen.name, { id: o.backRoom.id }), await missing(M.CommunitiesOpen.name, { id: MISSING }), "Silver's community");
    asMissing(expect, await missing(M.PostsCreate.name, { channelId: o.backRoom.channels[0]?.id ?? MISSING, body: 'hello', acceptTerms: true }), await missing(M.PostsCreate.name, { channelId: MISSING, body: 'hello', acceptTerms: true }), "posting in Silver's community");
    asMissing(expect, await missing(M.ProgressUpdate.name, { lessonId: silverRead ?? MISSING, completed: true }), await missing(M.ProgressUpdate.name, { lessonId: MISSING, completed: true }), 'completing a Silver lesson');
    const others = await call(ada.d, M.EntitlementsList, { contactId: bob.contact.id });
    expect.ok(!others.ok || !JSON.stringify(others.data).includes(o.silver.id), "Ada reading Bob's entitlements sees none of them");
    const progress = await call(ada.d, M.ProgressGet, { contactId: bob.contact.id });
    expect.ok(!progress.ok || (progress.data as { contactId?: string }).contactId !== bob.contact.id, "Ada reading Bob's progress gets none of it");
  },

  async "a member page shows what was published: a draft saved after reaches no Member, and an unpublished page's link opens nothing"({ h, expect }) {
    const { gold: g } = await twoOffers(h, expect);
    const ada = await member(h, expect, 'Ada Lovelace', { offers: [g.id] });
    const site = await acmeHome(h, expect);
    const page = site.pages[0]?.id ?? MISSING;
    const say = (text: string) => web([section(heading(text))]);
    await done(expect, rest(h, USER), S.PageUpdate, { projectId: site.id, pageId: page, document: say('Published recipe') }, 'the recipe as published');
    const made = await done(expect, rest(h, USER), M.PagesCreate, { name: named('Recipes'), projectId: site.id, pageId: page, offerIds: [g.id] }, "the member page 'Recipes'");
    await done(expect, rest(h, USER), M.PagesPublish, { id: made.id }, "publishing 'Recipes'");
    const first = await done(expect, ada.d, M.PagesOpen, { id: made.id }, "Ada opening 'Recipes'");
    expect.ok((await (await media(h, first.url)).text()).includes('Published recipe'), 'Ada sees the published recipe');
    await done(expect, rest(h, USER), S.PageUpdate, { projectId: site.id, pageId: page, document: say('Unfinished draft, not for Members') }, 'Sam saving a draft over the page, not publishing it');
    const again = await done(expect, ada.d, M.PagesOpen, { id: made.id }, "Ada opening 'Recipes' again");
    const shown = await (await media(h, again.url)).text();
    expect.ok(!shown.includes('Unfinished draft'), 'the saved draft reaches no Member before the page is published again');
    await done(expect, rest(h, USER), M.PagesUnpublish, { id: made.id }, "unpublishing 'Recipes'");
    const late = await media(h, first.url);
    expect.ok(late.status !== 200 || !(await late.text()).includes('recipe'), `the link Ada got before opens nothing once the page is unpublished (status ${late.status})`);
  },

  async "a stream's signed prefix is the video's own folder, ending in /, on our media domain"({ h, expect }) {
    const { stream } = await adaStreaming(h, expect);
    const prefix = prefixOf(stream.query);
    expect.ok(prefix.endsWith('/'), `the signed prefix ends in / so no sibling path shares it, got ${prefix}`);
    expect.ok(new URL(stream.url).host !== h.world.brand(BRAND).host && stream.url.startsWith(prefix), 'the playlist sits under the prefix, on our media domain, not a Brand host');
    const ok = await media(h, `${bare(stream.url)}?${stream.query}`);
    expect.equal(ok.status, 200, 'the playlist plays with the signature');
  },

  async "a stream's signature opens no other video, by sibling path, dot segments or encodings"({ h, expect }) {
    const { stream, silverVideo } = await adaStreaming(h, expect);
    const preview = await done(expect, rest(h, USER), M.VideosPreview, { id: silverVideo.id }, "staff's preview of the Silver video (to learn its path)");
    const prefix = prefixOf(stream.query);
    const theirs = new URL(preview.url);
    const theirPath = theirs.pathname;
    const origin = new URL(stream.url).origin;
    expect.equal((await media(h, stream.url)).status, 200, 'the playlist plays with its own signature');
    const prefixPath = new URL(prefix).pathname;
    const sibling = prefixPath.replace(/\/$/, '') + '-other/master.m3u8';
    const tries = [
      `${origin}${theirPath}`,
      `${origin}${prefixPath}..%2F..%2F${theirPath.split('/').slice(-3).join('/')}`,
      `${origin}${prefixPath}%2e%2e/%2e%2e/${theirPath.split('/').slice(-3).join('/')}`,
      `${origin}${prefixPath}%252e%252e/%252e%252e/${theirPath.split('/').slice(-3).join('/')}`,
      `${origin}${sibling}`,
    ];
    for (const url of tries) {
      const response = await media(h, `${url}?${stream.query}`);
      expect.ok(response.status === 403 || response.status === 404 || response.status === 400, `${url} with Ada's signature serves nothing (got ${response.status})`);
    }
  },

  async 'the upload itself sits outside every signed prefix, and a signature lapses'({ h, expect }) {
    const { stream } = await adaStreaming(h, expect);
    const prefix = prefixOf(stream.query);
    const source = prefix.replace(/hls\/$/, 'source');
    const upload = await media(h, `${source}?${stream.query}`);
    expect.ok(upload.status === 403 || upload.status === 404, `the uploaded original is never served under the stream's signature (got ${upload.status})`);
    expect.equal((await media(h, stream.url)).status, 200, 'the playlist plays while the signature holds');
    await h.clock.advance(new Date(stream.expiresAt).getTime() - h.clock.now() + 60_000);
    const late = await media(h, `${bare(stream.url)}?${stream.query}`);
    expect.equal(late.status, 403, 'a lapsed signature serves nothing');
  },

  async 'no stream after the Offer is revoked, and a player session works only for its own Member and video'({ h, expect }) {
    const { stream, ada, lesson, gold, goldVideo, silverVideo } = await adaStreaming(h, expect);
    const bob = await member(h, expect, 'Bob', { offers: [gold.id] });
    const event = { kind: 'progress' as const, positionSeconds: 1 };
    refusedAny(expect, await call(bob.d, M.VideosEvents, { videoId: goldVideo.id, session: stream.session, events: [event] }), "Bob sending watch events on Ada's player session");
    refusedAny(expect, await call(ada.d, M.VideosEvents, { videoId: silverVideo.id, session: stream.session, events: [event] }), "Ada's session sending events for another video");
    await done(expect, rest(h, USER), M.EntitlementsRevoke, { offerId: gold.id, contactIds: [ada.contact.id] }, "revoking Ada's 'Gold'");
    asMissing(expect, await call(ada.d, M.VideosStream, { lessonId: lesson }), await call(ada.d, M.VideosStream, { lessonId: MISSING }), 'a stream asked for after the revoke');
    void grant;
  },

  async "a Member's portal chat is theirs alone: another Member, another Sub-account's widget and a visitor reach none of it"({ h, expect }) {
    const key = await portalChat(h, expect);
    const ada = await member(h, expect, 'Ada Lovelace');
    const bob = await member(h, expect, 'Bob', { open: false });
    const secret = `My policy number is P-${Date.now().toString(36)}`;
    await done(expect, ada.d, M.MemberChatWrite, { widgetKey: key, body: secret }, 'Ada writing in the portal chat');
    await settle(h);
    expect.ok((await memberChat(ada, key)).includes(secret), 'Ada reads what she wrote');
    expect.ok(!(await memberChat(bob, key)).includes(secret), "Bob, on the same key, reads nothing of Ada's chat");
    await done(expect, bob.d, M.MemberChatWrite, { widgetKey: key, body: 'Bob here' }, 'Bob writing');
    expect.ok(!(await memberChat(ada, key)).includes('Bob here'), "nor does Ada read Bob's");
    const birch = await done(expect, rest(h, BIRCH_ADMIN, 'Birch'), S.WidgetCreate, { name: named('Birch support'), allowedHosts: [] }, "Birch's chat widget");
    const wrote = await call(ada.d, M.MemberChatWrite, { widgetKey: birch.widgetKey, body: 'into Birch' });
    asMissing(expect, wrote, await call(ada.d, M.MemberChatWrite, { widgetKey: 'wdg_000000000000000000000000', body: 'into Birch' }), "Ada writing on Birch's widget");
    const inBirch = await done(expect, rest(h, BIRCH_ADMIN, 'Birch'), V.ConversationList, { filter: { channelAccountId: birch.channelAccountId }, limit: 100 }, "Birch's conversations");
    expect.equal(inBirch.conversations.length, 0, 'and nothing reaches Birch');
    const opened = await done(expect, visitor(h), CH.VisitorOpen, { widgetKey: key, pageUrl: 'https://portal.example/' }, 'a visitor opening the portal chat');
    for (const token of [opened.visitorToken, 'v'.repeat(32)]) {
      const read = JSON.stringify(await call(visitor(h), CH.VisitorRead, { widgetKey: key, visitorToken: token }));
      expect.ok(!read.includes(secret) && !read.includes('Bob here'), 'a visitor token reads no Member chat');
    }
    refusedAny(expect, await call(visitor(h), M.MemberChatRead, { widgetKey: key }), 'a visitor calling the Member read');
    refusedAny(expect, await call(rest(h, USER), M.MemberChatWrite, { widgetKey: key, body: 'staff as a Member' }), 'staff writing as a Member');
  },

  async "a visitor who types a Member's email in the portal chat never gets the replies meant for that Member"({ h, expect }) {
    const key = await portalChat(h, expect);
    const ada = await member(h, expect, 'Ada Lovelace');
    await done(expect, ada.d, M.MemberChatWrite, { widgetKey: key, body: 'What do I owe this month?' }, 'Ada asking as a signed-in Member');
    await settle(h);
    const stranger = visitor(h);
    const opened = await done(expect, stranger, CH.VisitorOpen, { widgetKey: key, pageUrl: 'https://portal.example/' }, 'a stranger opening the portal chat');
    await done(expect, stranger, CH.VisitorDetails, { widgetKey: key, visitorToken: opened.visitorToken, name: 'Ada Lovelace', email: ada.contact.email ?? '' }, "the stranger giving Ada's email");
    await done(expect, stranger, CH.VisitorWrite, { widgetKey: key, visitorToken: opened.visitorToken, body: 'Hello again' }, 'the stranger writing');
    await settle(h);
    const convos = (await done(expect, rest(h, ADMIN), V.ConversationList, { filter: { contactId: ada.contact.id, channel: 'live-chat' }, limit: 20 }, "Ada's live chats")).conversations;
    let answered = false;
    for (const c of convos) {
      const history = JSON.stringify(await done(expect, rest(h, ADMIN), V.MessageList, { conversationId: c.id }, 'its history'));
      if (!history.includes('What do I owe this month?')) continue;
      await done(expect, rest(h, ADMIN), V.Send, { conversationId: c.id, body: 'You owe 480 USD this month.' }, "staff answering Ada's question");
      answered = true;
      break;
    }
    expect.ok(answered, "staff find Ada's question in her conversation");
    await settle(h);
    const theirs = JSON.stringify(await call(stranger, CH.VisitorRead, { widgetKey: key, visitorToken: opened.visitorToken }));
    expect.ok(!theirs.includes('480 USD') && !theirs.includes('What do I owe'), `the stranger reads none of it (${theirs.slice(0, 300)})`);
    const hers = await memberChat(ada, key);
    expect.ok(hers.includes('480 USD'), `Ada reads the answer (${hers.slice(0, 300)})`);
  },

  async "a player session issued before the Offer was revoked records nothing after it"({ h, expect }) {
    const { stream, ada, gold, goldVideo, goldCourse } = await adaStreaming(h, expect);
    await done(expect, rest(h, USER), M.EntitlementsRevoke, { offerId: gold.id, contactIds: [ada.contact.id] }, "revoking Ada's 'Gold'");
    const late = await call(ada.d, M.VideosEvents, { videoId: goldVideo.id, session: stream.session, events: [{ kind: 'play', positionSeconds: 0 }, { kind: 'ended', positionSeconds: 3600 }] });
    expect.ok(!late.ok, `Ada's old player session after the revoke records nothing, got ${JSON.stringify(late).slice(0, 200)}`);
    const progress = await done(expect, rest(h, USER), M.ProgressGet, { contactId: ada.contact.id, courseId: goldCourse.id }, "reading Ada's progress");
    expect.ok(!progress.courses.some((c) => c.completed > 0), 'no lesson of the closed course is marked done for her');
  },
  async "the staff screens' reads answer what their writes set"({ h, expect }) {
    const d = rest(h, USER);
    const first = await done(expect, d, M.CertificateTemplatesUpdate, { name: named('Graduate'), title: 'Graduate', body: 'Well done, {{ contact.firstName }}.' }, 'a first template');
    const second = await done(expect, d, M.CertificateTemplatesUpdate, { name: named('Teacher'), title: 'Teacher', body: 'Ready to teach.' }, 'a second template');
    const templates = expect.done<{ templates: { id: string; title: string }[] }>(await d.call('memberships.certificates.templates.list', {}), 'listing the templates');
    expect.equal(templates.templates.filter((t) => [first.id, second.id].includes(t.id)).map((t) => [t.id, t.title]), [[first.id, 'Graduate'], [second.id, 'Teacher']], 'both templates, oldest first');
    const birchTemplates = expect.done<{ templates: { id: string }[] }>(await rest(h, BIRCH_ADMIN, 'Birch').call('memberships.certificates.templates.list', {}), "Birch listing its templates");
    expect.ok(!birchTemplates.templates.some((t) => t.id === first.id || t.id === second.id), "Birch's list holds none of Acme's");

    const rules = expect.done(await d.call('memberships.points.rules.update', { post: 7, comment: 3 }), 'setting the points rules');
    expect.equal(expect.done(await d.call('memberships.points.rules.get', {}), 'reading the points rules'), rules, 'the points rules as set');

    const studio = await community(h, expect, named('Studio'));
    const moderation = expect.done<{ rules: unknown }>(await d.call('memberships.moderation.rules.update', { communityId: studio.id, rules: [{ id: 'spam', kind: 'words', words: ['casino'] }] }), 'a moderation rule');
    const welcome = expect.done<{ on: boolean; message: string; hostId: string | null; steps: unknown }>(await d.call('memberships.welcome.update', { communityId: studio.id, on: true, message: 'Welcome to the Studio!' }), 'the welcome');
    const group = expect.done<{ rules: unknown; welcome: unknown }>(await d.call('memberships.communities.get', { id: studio.id }), 'reading the group');
    expect.equal(group.rules, moderation.rules, 'the group answers its moderation rules');
    expect.equal(group.welcome, { on: welcome.on, message: welcome.message, hostId: welcome.hostId, steps: welcome.steps }, 'and its welcome');

    const live = await done(expect, d, M.LiveStart, { title: named('Morning class'), communityId: studio.id }, 'a live session in the group');
    const listed = async (input: Record<string, unknown>) => expect.done<{ sessions: { id: string; status: string }[] }>(await d.call('memberships.live.list', input), `listing live sessions ${JSON.stringify(input)}`).sessions.map((s) => [s.id, s.status]);
    expect.equal(await listed({ communityId: studio.id }), [[live.id, 'live']], 'the session live now');
    await done(expect, d, M.LiveEnd, { id: live.id }, 'ending it');
    expect.equal(await listed({ communityId: studio.id }), [], 'none live once it ended');
    expect.equal(await listed({ communityId: studio.id, includeEnded: true }), [[live.id, 'ended']], 'the ended one with includeEnded');
    const birch = rest(h, BIRCH_ADMIN, 'Birch');
    asMissing(expect, await birch.call('memberships.live.list', { communityId: studio.id }), await birch.call('memberships.live.list', { communityId: MISSING }), "Birch listing the sessions of Acme's group");

    await openPortal(h, expect, {}, 'Birch');
    const app0 = expect.done<{ name: string | null; builds: unknown[] }>(await birch.call('memberships.app.branded.get', {}), "reading Birch's branded app");
    const name = named('Birch Studio');
    await done(expect, birch, M.BrandedAppConfigure, { name, developerAccount: { platform: 'ios', owner: 'Birch Studio LLC' } }, "naming Birch's app, with its own App Store account");
    const one = await done(expect, birch, M.BrandedAppBuild, { platform: 'ios' }, 'a first build');
    const two = await done(expect, birch, M.BrandedAppBuild, { platform: 'ios' }, 'a second build');
    const app = expect.done<{ name: string | null; developerAccounts: { platform: string; owner: string }[]; builds: { id: string }[] }>(await birch.call('memberships.app.branded.get', {}), "reading Birch's branded app again");
    expect.equal([app.name, app.developerAccounts.map((a) => [a.platform, a.owner]), app.builds.map((b) => b.id).filter((id) => id === one.id || id === two.id)], [name, [['ios', 'Birch Studio LLC']], [two.id, one.id]], 'the app as set, its builds newest first');
    expect.ok(app0.builds.every((b) => (b as { id: string }).id !== one.id), 'no build before');
    const acme = expect.done<{ name: string | null }>(await rest(h, ADMIN).call('memberships.app.branded.get', {}), "reading Acme's branded app");
    expect.ok(acme.name !== name, "Acme's app is not Birch's");
  },

  async "a quiz attempt is listed only to staff who see its Member"({ h, expect }) {
    const made = await course(h, expect, named('Quiz course'), ['Quiz'], { publish: false });
    const quiz = lessonsOf(made)[0]?.id ?? MISSING;
    const questions = [{ id: 'q1', text: 'One?', choices: ['Right', 'Wrong'], answer: 0 }];
    await done(expect, rest(h, USER), M.AssessmentsUpdate, { lessonId: quiz, quiz: { questions, passPercent: 50, retakes: 1 } }, 'the quiz');
    await done(expect, rest(h, USER), M.CoursesPublish, { id: made.id }, 'publishing the course');
    const g = await offer(h, expect, named('Quiz offer'), [{ kind: 'course', id: made.id }]);
    const ada = await member(h, expect, 'Ada Lovelace', { offers: [g.id] });
    const attempt = await done(expect, ada.d, M.AssessmentsSubmit, { lessonId: quiz, answers: { q1: 0 } }, 'Ada answering the quiz');
    type Listed = { attempts: { id: string; contactId: string; courseId: string; kind: string; status: string; submission: { answers: Record<string, number> | null } }[] };
    const sams = expect.done<Listed>(await rest(h, USER).call('memberships.attempts.list', { courseId: made.id }), 'Sam listing the attempts');
    const row = sams.attempts.find((a) => a.id === attempt.id);
    expect.equal([row?.contactId, row?.courseId, row?.kind, row?.status, row?.submission.answers], [ada.contact.id, made.id, 'quiz', 'marked', { q1: 0 }], "Sam sees Ada's attempt with her answers");
    await asKim(h, ASSIGNED, async (kim) => {
      const kims = expect.done<Listed>(await kim.call('memberships.attempts.list', { courseId: made.id }), 'Kim listing the attempts');
      expect.ok(!kims.attempts.some((a) => a.contactId === ada.contact.id), "Kim gets none of Ada's");
      asMissing(expect, await kim.call('memberships.attempts.list', { contactId: ada.contact.id }), await kim.call('memberships.attempts.list', { contactId: MISSING }), "Kim asking for Ada's attempts");
    });
  },

  async "a page lesson names only a member page of its own Sub-account"({ h, expect }) {
    const birchPage = await done(expect, rest(h, BIRCH_ADMIN, 'Birch'), M.PagesCreate, { name: named('Birch recipes') }, "Birch's member page");
    const site = await acmeHome(h, expect);
    const sitesPage = site.pages[0]?.id ?? MISSING;
    const d = rest(h, USER);
    const made = await course(h, expect, named('Bonus course'), ['Welcome'], { publish: false });
    const moduleId = made.modules[0]?.id ?? MISSING;
    for (const [what, pageId] of [["Birch's member page", birchPage.id], ["a Sites page of Acme's", sitesPage]] as const) {
      refused(expect, await call(d, M.CoursesCreate, { name: named('Bonus'), modules: [{ name: 'Start', lessons: [{ name: 'Bonus', kind: 'page', pageId }] }] }), 'invalid_input', `a course whose page lesson shows ${what}`, 'modules.0.lessons.0.pageId');
      refused(expect, await call(d, M.CoursesUpdate, { id: made.id, operations: [{ op: 'add-lesson', moduleId, name: 'Bonus', kind: 'page', pageId }] }), 'invalid_input', `adding a page lesson showing ${what}`, 'operations.0.pageId');
    }
    const own = await done(expect, d, M.PagesCreate, { name: named('Recipes') }, "Acme's member page");
    const withPage = await done(expect, d, M.CoursesUpdate, { id: made.id, operations: [{ op: 'add-lesson', moduleId, name: 'Recipes', kind: 'page', pageId: own.id }] }, "adding a lesson showing Acme's member page");
    expect.ok(lessonsOf(withPage).some((l) => l.pageId === own.id), "the lesson shows Acme's member page");
  },
  async "a lesson's page and file links reach only a Member it opens to, and expire"({ h, expect }) {
    const words = `Bonus breathing plan ${Math.random().toString(36).slice(2, 8)}`;
    const site = await acmeHome(h, expect);
    const page = firstPage(site);
    await savePage(h, expect, site, page.id, { document: web([section(heading('Bonus'), heading(words))]) });
    const memberPage = await done(expect, rest(h, USER), M.PagesCreate, { name: named('Bonus'), projectId: site.id, pageId: page.id }, "the member page 'Bonus'");
    await done(expect, rest(h, USER), M.PagesPublish, { id: memberPage.id }, 'publishing it');
    const sheet = await done(expect, rest(h, USER), MD.MediaUpload, { name: 'worksheet.pdf', contentType: 'application/pdf', contentBase64: PDF }, 'uploading the worksheet');
    const yoga = await course(h, expect, named('Yoga basics'), [], { modules: [{ name: 'Start', lessons: [{ name: 'Bonus', kind: 'page', pageId: memberPage.id }, { name: 'Worksheet', kind: 'file', fileIds: [sheet.id] }] }] });
    const [bonus, worksheet] = lessonsOf(yoga).map((l) => l.id);
    const g = await offer(h, expect, named('Gold'), [{ kind: 'course', id: yoga.id }]);
    const ada = await member(h, expect, 'Ada Lovelace', { offers: [g.id] });
    const bob = await member(h, expect, 'Bob', { open: false });
    type Opened = { page: { url: string; expiresAt: string } | null; files: { id: string; url: string; expiresAt: string }[] };
    const opened = async (m: SignedIn, id: string, what: string) => expect.done<Opened>(await m.d.call('memberships.lessons.get', { id }), what);
    const asPage = await opened(ada, bonus ?? MISSING, "Ada opening the 'Bonus' lesson");
    const pageLink = asPage.page?.url ?? '';
    const shownPage = await media(h, pageLink);
    expect.ok(shownPage.status === 200 && (await shownPage.text()).includes(words), "the lesson's link shows the member page as published");
    const asFile = await opened(ada, worksheet ?? MISSING, "Ada opening the 'Worksheet' lesson");
    expect.equal(asFile.files.map((f) => f.id), [sheet.id], 'the lesson names its file');
    const fileLink = asFile.files[0]?.url ?? '';
    expect.equal((await media(h, fileLink)).status, 200, "the file's link serves it");
    for (const id of [bonus, worksheet]) {
      const theirs = await bob.d.call('memberships.lessons.get', { id: id ?? MISSING });
      expect.ok(!theirs.ok, `Bob, holding no Offer, is refused the lesson ${id}`);
      expect.ok(!JSON.stringify(theirs).includes(pageLink) && !JSON.stringify(theirs).includes(fileLink), 'and gets no link');
    }
    const latest = Math.max(Date.parse(asPage.page?.expiresAt ?? ''), Date.parse(asFile.files[0]?.expiresAt ?? ''));
    expect.ok(Number.isFinite(latest) && latest > h.clock.now(), 'both links say when they expire');
    await h.clock.advance(latest - h.clock.now() + 60_000);
    expect.ok((await media(h, pageLink)).status !== 200, "the page's link no longer opens once it expired");
    expect.ok((await media(h, fileLink)).status !== 200, "the file's link no longer opens once it expired");
    await done(expect, rest(h, USER), M.PagesUnpublish, { id: memberPage.id }, 'unpublishing the member page');
    expect.equal((await opened(ada, bonus ?? MISSING, "Ada opening 'Bonus' again")).page, null, 'an unpublished member page gives the lesson no page');
  },
  async "a Member reads other Members' names, never their email or phone"({ h, expect }) {
    const studio = await community(h, expect, named('Studio'), { joinPolicy: 'open' });
    const channel = studio.channels[0]?.id ?? MISSING;
    const ada = await member(h, expect, 'Ada Lovelace');
    const bob = await member(h, expect, 'Bob', { open: false });
    const nellEmail = `nell.${Math.random().toString(36).slice(2, 8)}@example.com`;
    const nellContact = await done(expect, rest(h, ADMIN), CT.ContactCreate, { email: nellEmail }, 'Nell, with only an email');
    const mark = h.fakes.email.sent.length;
    await done(expect, rest(h, ADMIN), M.MembersInvite, { contactIds: [nellContact.id] }, 'inviting Nell');
    const nell = await acceptInvite(h, expect, nellContact, mark);
    for (const m of [ada, bob, nell]) await done(expect, m.d, M.CommunitiesJoin, { id: studio.id }, 'joining Studio');
    await done(expect, bob.d, M.PostsCreate, { channelId: channel, body: 'Morning, everyone', acceptTerms: true }, 'Bob posting');
    await done(expect, nell.d, M.PostsCreate, { channelId: channel, body: 'Hello from Nell', acceptTerms: true }, 'Nell posting');
    await done(expect, bob.d, M.DmsSend, { toContactId: ada.contact.id, body: 'See you at class?' }, 'Bob writing to Ada');
    type Author = { author: { name: string | null } | null; body: string };
    const posts = expect.done<{ posts: Author[] }>(await ada.d.call('memberships.posts.list', { channelId: channel }), 'Ada reading Studio');
    const byBody = (body: string) => posts.posts.find((p) => p.body === body)?.author?.name;
    expect.equal(byBody('Morning, everyone'), [bob.contact.firstName, bob.contact.lastName].filter(Boolean).join(' '), "Bob's post names him");
    expect.equal(byBody('Hello from Nell'), null, 'Nell, who has no name, is named by none, never her email');
    const board = expect.done<{ leaders: { contactId: string; name: string | null }[] }>(await ada.d.call('memberships.leaderboards.get', { communityId: studio.id }), 'Ada reading the leaderboard');
    expect.equal(board.leaders.find((l) => l.contactId === nell.contact.id)?.name ?? null, null, 'the leaderboard names Nell by none');
    const dms = expect.done(await ada.d.call('memberships.dms.list', {}), "Ada reading her messages");
    const read = JSON.stringify([posts, board, dms]);
    for (const secret of [bob.contact.email, bob.contact.phone, nellEmail]) {
      if (secret) expect.ok(!read.includes(secret), `nothing Ada reads holds ${secret}`);
    }
    expect.ok(read.includes('See you at class?'), "Ada's messages hold Bob's");
  },

  async 'live event attendees watch while the host and community participants can present'({ h, expect }) {
    const group = await community(h, expect, named('Studio'), { joinPolicy: 'open' });
    const ada = await member(h, expect, 'Ada Lovelace');
    await done(expect, ada.d, M.CommunitiesJoin, { id: group.id }, 'Ada joining Studio');
    const host = rest(h, USER);
    const staff = rest(h, KIM);
    const hostIdentity = `user:${userId(h, USER)}`;
    const staffIdentity = `user:${userId(h, KIM)}`;
    const memberIdentity = `member:${ada.contact.id}`;
    const event = await done(expect, host, M.EventsCreate, {
      name: named('Studio showcase'), communityId: group.id, timeZone: 'Europe/London',
      startsAt: new Date(h.clock.now() + 3_600_000).toISOString(), endsAt: new Date(h.clock.now() + 7_200_000).toISOString(),
    }, 'creating a community event');
    const show = await done(expect, host, M.LiveStart, { title: 'Studio showcase', communityId: group.id, eventId: event.id }, 'Sam starting the event');
    const firstGrant = h.fakes.rooms.grant(show.joinToken);
    expect.equal([firstGrant?.identity, firstGrant?.access], [hostIdentity, 'full'], 'the host can present from the start');

    async function joined(sessionId: string, d: Driver, label: string) {
      const reply = expect.done<{ joinToken: string; watchOnly: boolean }>(await d.call('memberships.live.join', { id: sessionId }), label);
      const token = h.fakes.rooms.grant(reply.joinToken);
      return [token?.room, token?.identity, token?.access, reply.watchOnly];
    }
    const eventJoins = [
      await joined(show.id, ada.d, 'Ada joining the event from the portal'),
      await joined(show.id, staff, 'Kim joining the event as staff'),
      await joined(show.id, host, 'Sam rejoining as the original host'),
    ];
    expect.equal(eventJoins, [
      [firstGrant?.room, memberIdentity, 'watch', true],
      [firstGrant?.room, staffIdentity, 'watch', true],
      [firstGrant?.room, hostIdentity, 'full', false],
    ], 'the room grant and REST controls agree for each admitted participant');
    await done(expect, host, M.LiveEnd, { id: show.id }, 'Sam ending the event');

    const groupLive = await done(expect, host, M.LiveStart, { title: 'Studio practice', communityId: group.id }, 'Sam starting a community-only session');
    const groupRoom = h.fakes.rooms.grant(groupLive.joinToken)?.room;
    expect.ok(Boolean(groupRoom) && groupRoom !== firstGrant?.room, 'the community opened its own room');
    expect.equal(await joined(groupLive.id, ada.d, 'Ada joining the community discussion'), [groupRoom, memberIdentity, 'full', false], 'the Member can join the conversation with audio and video');
  },

  async "a live session's room reaches only the group's Members"({ h, expect }) {
    const studio = await community(h, expect, named('Studio'), { joinPolicy: 'open' });
    const ada = await member(h, expect, 'Ada Lovelace');
    const bob = await member(h, expect, 'Bob', { open: false });
    await done(expect, ada.d, M.CommunitiesJoin, { id: studio.id }, 'Ada joining Studio');
    const starts = new Date(h.clock.now() + 60 * 60_000).toISOString();
    const ends = new Date(h.clock.now() + 2 * 60 * 60_000).toISOString();
    const event = await done(expect, rest(h, USER), M.EventsCreate, { name: named('Morning class'), communityId: studio.id, startsAt: starts, endsAt: ends, timeZone: 'Europe/London' }, 'an event in Studio');
    const live = await done(expect, rest(h, USER), M.LiveStart, { title: 'Morning class', communityId: studio.id, eventId: event.id, record: true }, 'Sam going live, recorded');
    const opened = expect.done<{ liveSession: { id: string; recording: boolean } | null }>(await ada.d.call('memberships.communities.open', { id: studio.id }), 'Ada opening Studio');
    expect.equal([opened.liveSession?.id, opened.liveSession?.recording], [live.id, true], 'Studio shows the session live now');
    const events = expect.done<{ events: { id: string; liveSession: { id: string } | null }[] }>(await ada.d.call('memberships.events.list', { communityId: studio.id }), 'Ada listing the events');
    expect.equal(events.events.find((e) => e.id === event.id)?.liveSession?.id, live.id, 'its event shows the session too');
    const joined = expect.done<{ roomUrl: string; joinToken: string; recordingNotice: boolean }>(await ada.d.call('memberships.live.join', { id: live.id }), 'Ada joining');
    expect.ok(joined.roomUrl.length > 0 && joined.joinToken.length > 0 && joined.recordingNotice, "she gets the room's address and a token, told it records");
    const theirs = await bob.d.call('memberships.live.join', { id: live.id });
    expect.ok(!theirs.ok && !JSON.stringify(theirs).includes(joined.roomUrl) && !JSON.stringify(theirs).includes('joinToken'), 'Bob, outside the group, is refused with no room or token');
    const bobs = await bob.d.call('memberships.communities.open', { id: studio.id });
    expect.ok(!bobs.ok || (bobs.data as { liveSession?: unknown }).liveSession == null, 'and Studio shows him no session');
  },

  async "a Member's sign-in on the portal host keeps no session from a callback it never asked for"({ h, expect }) {
    const ada = await member(h, expect, 'Ada Lovelace');
    const slug = (await portalOf(h, expect)).slug;
    const at = await portalHost(h);
    const { page, states } = await onPortalHost(h, at.host);
    const sessions = async () => (await page.evaluate(() => Object.keys((globalThis as unknown as { sessionStorage: Record<string, string> }).sessionStorage))).filter((key) => key === 'madops.session' || key.startsWith('madops.member.'));
    const toSignIn = async (what: string): Promise<string> => {
      const shown = await page.locator('[data-testid="member-email"]').waitFor({ state: 'visible', timeout: 150_000 }).then(() => true, () => false);
      const url = new URL(page.url());
      expect.ok(shown && url.pathname === `/portal/${slug}/sign-in`, `${what}: the portal's own sign-in page shows (at ${url.pathname}${url.search})`);
      const request = url.searchParams.get('authRequest') ?? '';
      const waits = request === '' ? null : await signIn(h).authRequest(at.host, request);
      expect.equal(waits, { clientId: at.clientId, redirectUri: `https://${at.host}/sign-in/callback` }, `${what}: with the sign-in service's request for the portal's own client`);
      return request;
    };

    await page.goto(`https://${at.host}/portal/${slug}/sign-in`);
    const first = await toSignIn('opening the portal sign-in');
    await page.fill('[data-testid="member-email"]', ada.contact.email ?? '');
    await page.fill('[data-testid="member-password"]', 'not her password');
    await page.click('[data-testid="member-sign-in-submit"]');
    expect.ok(await page.locator('[data-testid="member-sign-in-problem"]').waitFor({ state: 'visible', timeout: 30_000 }).then(() => true, () => false), 'a wrong password is refused on the page');
    expect.ok((await signIn(h).authRequest(at.host, first)) !== null, 'and finishes nothing: the request still waits');
    expect.equal(await sessions(), [], 'no session is kept');

    const refusedCallback = async (query: string, what: string) => {
      await page.goto(`https://${at.host}/sign-in/callback?${query}`);
      const problem = await page.locator('[data-testid="sign-in-problem"]').waitFor({ state: 'visible', timeout: 30_000 }).then(() => true, () => false);
      expect.ok(problem, `${what}: refused`);
      const again = problem ? await page.getByRole('link', { name: 'Start again' }).getAttribute('href', { timeout: 5_000 }).catch(() => null) : null;
      expect.equal(again, `/portal/${slug}`, `${what}: "start again" leads back to the portal`);
      expect.equal(await sessions(), [], `${what}: no session is kept, neither a Member's nor staff's`);
    };
    await refusedCallback(new URLSearchParams({ code: 'forged-code', state: 'never-sent' }).toString(), 'a callback with a state this tab never sent');

    await page.getByRole('link', { name: 'Start again' }).click();
    const second = await toSignIn('starting again');
    expect.ok(second !== first, 'starting again asks the sign-in service anew');
    const state = states.at(-1) ?? '';
    expect.ok(state !== '', "the tab sent a state with the portal's request");
    await refusedCallback(new URLSearchParams({ code: 'a-code-the-service-never-gave', state }).toString(), "a callback with this tab's state and a code the sign-in service never gave");
    expect.ok((await signIn(h).authRequest(at.host, second)) !== null, 'and the request still waits');
  },

  async "a Member following her emailed invite signs in on the portal host it links to"({ h, expect }) {
    await openPortal(h, expect);
    const slug = (await portalOf(h, expect)).slug;
    const at = await portalHost(h);
    const info = expect.done<{ clients: { web: string | null; cli: string | null; portal: string | null } }>(await signIn(h).page(at.host).call('auth.sign-in.get', {}), "reading the portal host's sign-in");
    expect.equal(info.clients, { web: null, cli: null, portal: at.clientId }, 'the portal host names the portal client alone');
    const contact = await cast(h, expect, 'Ada Lovelace');
    const mark = h.fakes.email.sent.length;
    await done(expect, rest(h, ADMIN), M.MembersInvite, { contactIds: [contact.id] }, 'inviting Ada');
    await settle(h);
    const mail = mailsTo(h, contact.email ?? '', mark).at(-1);
    const link = /https:\/\/[^\s"'<>]+[?&]link=[A-Za-z0-9_-]+/.exec(`${mail?.text ?? ''} ${mail?.html ?? ''}`)?.[0] ?? '';
    expect.equal(link === '' ? null : new URL(link).host, at.host, `the invite links to the portal host (${link || 'no link'})`);

    const signedIn = async (page: BrowserPage, what: string) => {
      const home = await page.locator('[data-testid="member-home"]').waitFor({ state: 'visible', timeout: 150_000 }).then(() => true, () => false);
      expect.ok(home && new URL(page.url()).pathname === `/portal/${slug}`, `${what}: she lands on the portal's home, signed in (at ${new URL(page.url()).pathname})`);
      const kept = await page.evaluate(() => Object.keys((globalThis as unknown as { sessionStorage: Record<string, string> }).sessionStorage));
      expect.ok(kept.includes(`madops.member.${slug}`) && !kept.includes('madops.session'), `${what}: the session is kept for this portal alone (${kept.join(', ')})`);
    };
    const { page } = await onPortalHost(h, at.host);
    await page.goto(link || `https://${at.host}/portal/${slug}`);
    const choosing = await page.locator('[data-testid="member-new-password"]').waitFor({ state: 'visible', timeout: 150_000 }).then(() => true, () => false);
    expect.ok(choosing, 'the invite asks her to choose a password');
    await page.fill('[data-testid="member-new-password"]', PASSWORD);
    await page.click('[data-testid="member-sign-in-submit"]');
    await signedIn(page, 'following the invite');

    const { page: later } = await onPortalHost(h, at.host);
    await later.goto(`https://${at.host}/portal/${slug}/sign-in`);
    expect.ok(await later.locator('[data-testid="member-email"]').waitFor({ state: 'visible', timeout: 150_000 }).then(() => true, () => false), "a new tab shows the portal's sign-in page");
    await later.fill('[data-testid="member-email"]', contact.email ?? '');
    await later.fill('[data-testid="member-password"]', PASSWORD);
    await later.click('[data-testid="member-sign-in-submit"]');
    await signedIn(later, 'signing in with her email and password');
  },

  async 'a deleted Offer opens nothing until undo puts it back'({ h, expect }) {
    const { offer: g, course: yoga } = await gold(h, expect);
    const ada = await member(h, expect, 'Ada Lovelace', { offers: [g.id] });
    const bob = await member(h, expect, 'Bob', { open: false });
    const lesson = lessonsOf(yoga)[0]?.id ?? MISSING;
    const opens = async () => (await call(ada.d, M.LessonsGet, { id: lesson })).ok;
    expect.ok(await opens(), "Ada opens Gold's course before");
    const birch = rest(h, BIRCH_ADMIN, 'Birch');
    const theirs = await birch.call('memberships.offers.delete', { id: g.id });
    expect.ok(!theirs.ok, "Birch's Admin deleting Acme's Offer is refused");
    expect.equal(theirs, await birch.call('memberships.offers.delete', { id: MISSING }), 'exactly as for an Offer that does not exist');
    expect.ok(await opens(), 'and Ada still opens the course');

    const admin = rest(h, ADMIN);
    const deleted = expect.done<{ id: string; deletedAt: string; holders: number; warning: string | null }>(await admin.call('memberships.offers.delete', { id: g.id }), 'deleting Gold');
    expect.equal([deleted.id, deleted.holders], [g.id, 1], 'the answer names its one holder');
    expect.ok(/1/.test(deleted.warning ?? ''), `with a warning naming the count (${deleted.warning ?? 'none'})`);
    expect.ok(!(await admin.call('memberships.offers.get', { id: g.id })).ok, 'Gold no longer reads');
    expect.ok(!expect.done<{ offers: { id: string }[] }>(await admin.call('memberships.offers.list', {}), 'listing the Offers').offers.some((o) => o.id === g.id), 'nor lists');
    const catalogue = await ada.d.call('memberships.catalogue.list', {});
    expect.ok(!catalogue.ok || !(catalogue.data as { offers: { id: string }[] }).offers.some((o) => o.id === g.id), "nor shows in Ada's catalogue");
    const granted = await admin.call('memberships.entitlements.grant', { offerId: g.id, contactIds: [bob.contact.id] });
    expect.ok(!granted.ok && granted.error.code === 'not_found', `granting it to Bob answers as for a missing Offer (${JSON.stringify(granted).slice(0, 200)})`);
    expect.ok(!(await opens()), 'Ada loses the course at once');

    await undo(h, expect, g.id, ADMIN);
    expect.ok((await admin.call('memberships.offers.get', { id: g.id })).ok, 'undo puts Gold back');
    expect.ok(await opens(), 'and Ada opens the course again');
  },

  async "a trashed or draft Offer sells nothing in Payments' catalogue until undo or publishing puts it back"({ h, expect }) {
    const yoga = await course(h, expect, named('Yoga basics'));
    const name = named('Gold');
    const g = await offer(h, expect, name, [{ kind: 'course', id: yoga.id }], monthly(49));
    const admin = rest(h, ADMIN);
    type Product = { id: string; name: string; prices: { id: string; active: boolean }[]; deletedAt: string | null };
    const found = expect.done<{ products: Product[] }>(await admin.call('payments.products.list', { query: name }), "finding Gold's product in Payments").products.find((p) => p.name === name);
    expect.ok(found !== undefined, "publishing Gold put its product in Payments' catalogue");
    const productId = found?.id ?? MISSING;
    const selling = (p: Product | undefined) => (p?.prices ?? []).filter((x) => x.active).map((x) => x.id);
    const priceIds = selling(found);
    expect.equal(priceIds.length, 1, 'its one plan sells there');
    const priceId = priceIds[0] ?? MISSING;
    const read = async () => admin.call('payments.products.get', { id: productId });
    const link = async () => admin.call('payments.links.create', { items: [{ priceId, quantity: 1 }] });
    expect.done(await link(), 'a payment link sells its price while Gold is published');

    await done(expect, admin, M.OffersPublish, { id: g.id, published: false }, 'taking Gold back to draft');
    expect.equal(selling(expect.done<Product>(await read(), "reading Gold's product")), [], "a draft's prices stop selling in Payments");
    await done(expect, admin, M.OffersPublish, { id: g.id }, 'publishing Gold again');
    expect.equal(selling(expect.done<Product>(await read(), "reading Gold's product")), priceIds, 'published again, the same price sells again');

    expect.done(await admin.call('memberships.offers.delete', { id: g.id }), 'deleting Gold');
    const gone = await read();
    expect.ok(!gone.ok && gone.error.code === 'not_found', `its product no longer reads in Payments (${JSON.stringify(gone).slice(0, 200)})`);
    const trash = expect.done<{ products: Product[] }>(await admin.call('payments.products.list', { query: name, trash: true }), "listing Payments' trash");
    expect.ok(trash.products.some((p) => p.id === productId && p.deletedAt !== null), "it is in Payments' trash");
    const sold = await link();
    expect.ok(!sold.ok, `no payment link sells its price (${JSON.stringify(sold).slice(0, 200)})`);

    await undo(h, expect, g.id, ADMIN);
    const back = expect.done<Product>(await read(), "reading Gold's product after undo");
    expect.equal([back.deletedAt, selling(back)], [null, priceIds], 'undo puts its product back with its price on sale');
    expect.done(await link(), 'and a payment link sells it again');
  },

  async "a trashed Offer stays open to a subscriber until his paid period ends and renews no more"({ h, expect }) {
    await openPortal(h, expect);
    const yoga = await course(h, expect, named('Yoga basics'));
    const g = await offer(h, expect, named('Gold'), [{ kind: 'course', id: yoga.id }], monthly(30));
    const bob = await member(h, expect, 'Bob', { open: false });
    await buyOffer(h, expect, bob, g.id);
    const ada = await member(h, expect, 'Ada Lovelace', { offers: [g.id], open: false });
    const lesson = lessonsOf(yoga)[0]?.id ?? MISSING;
    const opens = async (m: SignedIn) => (await call(m.d, M.LessonsGet, { id: lesson })).ok;
    expect.ok((await opens(bob)) && (await opens(ada)), "Bob, paying monthly, and Ada, granted it, open Gold's course");
    const admin = rest(h, ADMIN);
    type Sub = { id: string; status: string; currentPeriodEnd: string; cancelAtPeriodEnd: boolean };
    const subscription = async () => expect.done<{ subscriptions: Sub[] }>(await admin.call('payments.subscriptions.list', { contactId: bob.contact.id }), "reading Bob's subscription").subscriptions[0];
    const before = await subscription();
    expect.ok(before !== undefined && before.status === 'active' && !before.cancelAtPeriodEnd, `Bob's subscription runs (${JSON.stringify(before)})`);
    const periodEnd = new Date(before?.currentPeriodEnd ?? 0).getTime();
    type Deleted = { holders: number; keptUntilPaid?: number; subscriptionsCancelled?: number; warning: string | null };
    const remove = async (what: string) => {
      const deleted = expect.done<Deleted>(await admin.call('memberships.offers.delete', { id: g.id }), what);
      expect.equal([deleted.holders, deleted.keptUntilPaid, deleted.subscriptionsCancelled], [2, 1, 1], `${what}: two held it, one keeps it until his paid period ends, and one subscription is cancelled then`);
      expect.ok(await opens(bob), `${what}: Bob keeps the course, he paid for this period`);
      expect.ok(!(await opens(ada)), `${what}: Ada, granted it by hand, loses it at once`);
      const after = await subscription();
      expect.equal([after?.status, after?.cancelAtPeriodEnd, after?.currentPeriodEnd], ['active', true, before?.currentPeriodEnd], `${what}: his subscription ends with the period he paid, renewing no more`);
    };

    await remove('deleting Gold');
    await undo(h, expect, g.id, ADMIN);
    expect.ok((await admin.call('memberships.offers.get', { id: g.id })).ok, 'undo before the period ends puts Gold back');
    const renewing = await subscription();
    expect.equal([renewing?.status, renewing?.cancelAtPeriodEnd], ['active', false], "and Bob's subscription renewing again");
    expect.ok((await opens(bob)) && (await opens(ada)), 'Bob and Ada open the course again');

    await remove('deleting Gold again');
    const entry = await lastEntry(h, g.id);
    await h.clock.advance(periodEnd - h.clock.now() + 60 * 60_000);
    expect.ok(!(await opens(bob)), 'once the period he paid has ended, Bob loses the course');
    const ended = await subscription();
    expect.ok(ended?.status === 'cancelled' && ended.currentPeriodEnd === before?.currentPeriodEnd, `and his subscription ended without renewing (${JSON.stringify(ended)})`);
    const undone = await admin.call('activity-log.undo', { entryId: entry.id });
    expect.ok(!undone.ok && undone.error.code === 'invalid_input', `undo cannot renew a subscription that has ended: refused (${JSON.stringify(undone).slice(0, 200)})`);
    expect.ok(!(await admin.call('memberships.offers.get', { id: g.id })).ok, 'Gold stays in the trash');
  },

  async "a member page's link shows that page alone, never another page of its project"({ h, expect }) {
    const secret = `Silver only ${named('notes')}`;
    const site = await siteWith(h, expect, named('Member area'), ['/', '/silver-lesson']);
    const home = pageOf(site, '/');
    const silverPage = pageOf(site, '/silver-lesson');
    await savePage(h, expect, site, home.id, { document: web([section(heading('Gold welcome'))]) });
    await savePage(h, expect, site, silverPage.id, { document: web([section(heading(secret))]) });
    const gold = await freeOffer(h, expect, 'Gold');
    const silver = await freeOffer(h, expect, 'Silver');
    const d = rest(h, USER);
    const goldPage = await done(expect, d, M.PagesCreate, { name: named('Gold page'), projectId: site.id, pageId: home.id, offerIds: [gold.id] }, 'the Gold member page');
    const silverMember = await done(expect, d, M.PagesCreate, { name: named('Silver page'), projectId: site.id, pageId: silverPage.id, offerIds: [silver.id] }, 'the Silver member page');
    await done(expect, d, M.PagesPublish, { id: goldPage.id }, 'publishing the Gold page');
    await done(expect, d, M.PagesPublish, { id: silverMember.id }, 'publishing the Silver page');
    const ada = await member(h, expect, 'Ada Lovelace', { offers: [gold.id] });
    refusedAny(expect, await call(ada.d, M.PagesOpen, { id: silverMember.id }), 'Ada opening the Silver page');
    const link = await done(expect, ada.d, M.PagesOpen, { id: goldPage.id }, 'Ada opening the Gold page');
    const shown = await open(h, link.url);
    expect.ok(shown.status === 200 && shown.body.includes('Gold welcome'), `her link shows the Gold page (${shown.status})`);
    for (const path of ['/silver-lesson', '/silver-lesson/']) {
      const url = new URL(link.url);
      url.pathname = path;
      const other = await open(h, url.href);
      expect.ok(other.status === 404 && !other.body.includes(secret), `${path} on her link's host is not found and shows nothing of the Silver page (${other.status})`);
    }
  },

  async 'a live room names only the people its session admits, by name alone'({ h, expect }) {
    const group = await community(h, expect, 'Studio', { joinPolicy: 'open' });
    const ada = await member(h, expect, 'Ada Lovelace');
    const bob = await member(h, expect, 'Bob', { open: false });
    for (const m of [ada, bob]) await done(expect, m.d, M.CommunitiesJoin, { id: group.id }, `${m.contact.firstName ?? 'a Member'} joining 'Studio'`);
    const cy = await member(h, expect, 'Cy', { open: false });
    const outsider = await cast(h, expect, 'Ada L.');
    const zygmunt = await cast(h, expect, 'Zygmunt');
    const session = await done(expect, rest(h, KIM), M.LiveStart, { title: 'Sunday stretch', communityId: group.id }, "Kim going live for 'Studio'");
    const kim = `user:${userId(h, KIM)}`;
    const identities = [`member:${ada.contact.id}`, `member:${bob.contact.id}`, kim, `member:${cy.contact.id}`, `member:${outsider.id}`, `member:${zygmunt.id}`, `user:${MISSING}`, 'room-guest-1'];
    const asked = expect.done<{ people: { identity: string; name: string | null }[] }>(await ada.d.call('memberships.live.names', { id: session.id, identities }), "Ada's room naming the people in it");
    const names = Object.fromEntries(asked.people.map((p) => [p.identity, p.name]));
    const full = (c: { firstName: string | null; lastName: string | null }) => [c.firstName, c.lastName].filter((x) => x).join(' ');
    expect.equal([names[`member:${ada.contact.id}`], names[`member:${bob.contact.id}`]], [full(ada.contact), full(bob.contact)], 'the Members in the room are named by their first and last name');
    expect.ok(typeof names[kim] === 'string' && names[kim] !== '', `Kim, staff of Acme, is named (${names[kim] ?? 'null'})`);
    expect.equal(identities.slice(3).map((i) => names[i] ?? null), [null, null, null, null, null], 'Cy outside the group, a Contact who is no Member, a Contact of Birch and any other identity answer null');
    expect.ok(!JSON.stringify(asked).includes('@'), 'no email is named');
    const theirs = await cy.d.call('memberships.live.names', { id: session.id, identities });
    expect.ok(!theirs.ok, `Cy, whom the session does not admit, is named no one (${JSON.stringify(theirs).slice(0, 200)})`);
  },

  async "a portal sends at most five links a day per email and an hour per address, answering every ask alike"({ h, expect }) {
    const ada = await member(h, expect, 'Ada Lovelace');
    const bob = await member(h, expect, 'Bob', { open: false });
    const slug = (await portalOf(h, expect)).slug;
    const tag = Math.floor(Math.random() * 200) + 20;
    const from = (n: number) => visitorFrom(h, { address: `198.51.${tag}.${n}`, country: 'GB', city: 'London', userAgent: 'Mozilla/5.0 (Macintosh) Chrome/130.0' }).driver;
    const ask = async (n: number, tool: 'memberships.auth.magic-link' | 'memberships.auth.reset-password', email: string) => {
      const out = await from(n).call(tool, { portal: slug, email });
      await settle(h);
      return out.ok ? { ok: true, data: out.data } : out;
    };
    const stranger = (n: number) => `nobody.${tag}.${n}.${Math.random().toString(36).slice(2, 7)}@example.com`;

    const adaEmail = ada.contact.email ?? '';
    const mark = h.fakes.email.sent.length;
    const answers: unknown[] = [];
    for (let n = 1; n <= 7; n++) {
      answers.push(await ask(n, n % 2 === 1 ? 'memberships.auth.magic-link' : 'memberships.auth.reset-password', adaEmail));
      await h.clock.advance(61_000);
    }
    const none = await ask(50, 'memberships.auth.magic-link', stranger(50));
    expect.equal(mailsTo(h, adaEmail, mark).length, 5, 'seven asks for Ada send her five links');
    for (const [i, answer] of answers.entries()) expect.equal(answer, none, `ask ${i + 1} answers exactly as for an email no Member has`);

    const bobEmail = bob.contact.email ?? '';
    for (let n = 0; n < 5; n++) expect.equal(await ask(100, 'memberships.auth.magic-link', stranger(100 + n)), none, `ask ${n + 1} from one address answers alike`);
    const bobMark = h.fakes.email.sent.length;
    expect.equal(await ask(100, 'memberships.auth.magic-link', bobEmail), none, "Bob's ask from that address answers alike");
    expect.equal(mailsTo(h, bobEmail, bobMark).length, 0, 'and sends nothing: the address used up its hour');
    expect.equal(await ask(101, 'memberships.auth.magic-link', bobEmail), none, 'the same ask from another address answers alike');
    expect.equal(mailsTo(h, bobEmail, bobMark).length, 1, 'and sends Bob his link');
  },

  async "the portal home lists the groups a Member may join, never an unlisted or banned one"({ h, expect }) {
    const listed = async (name: string, extra: Parameters<typeof community>[3] = {}) => {
      const made = await community(h, expect, name, extra);
      expect.done(await rest(h, USER).call('memberships.communities.update', { id: made.id, listed: true }), `listing '${name}' in the portal`);
      return made;
    };
    const studio = await listed('Studio', { joinPolicy: 'open', description: 'Morning practice' });
    const circle = await listed('Circle', { joinPolicy: 'request', questions: ['Why do you want to join?'] });
    const hidden = await community(h, expect, 'Back room', { joinPolicy: 'open' });
    const banned = await listed('Loud room', { joinPolicy: 'open' });
    const ada = await member(h, expect, 'Ada Lovelace');
    expect.done(await rest(h, ADMIN).call('memberships.bans.create', { communityId: banned.id, contactId: ada.contact.id }), "banning Ada from 'Loud room'");
    type ToJoin = { id: string; name: string; description: string; joinPolicy: string; joinsAtOnce: boolean; questions: string[]; requested: boolean };
    const toJoin = async (what: string) => expect.done<{ groupsToJoin: ToJoin[] }>(await ada.d.call('memberships.portal.home', {}), what).groupsToJoin;
    const first = await toJoin('Ada opening her portal home');
    const of = (list: ToJoin[], id: string) => list.find((g) => g.id === id);
    expect.equal(of(first, studio.id) && [of(first, studio.id)?.joinPolicy, of(first, studio.id)?.joinsAtOnce, of(first, studio.id)?.requested, of(first, studio.id)?.description], ['open', true, false, 'Morning practice'], "'Studio' is offered, joining at once");
    expect.equal(of(first, circle.id) && [of(first, circle.id)?.joinPolicy, of(first, circle.id)?.joinsAtOnce, of(first, circle.id)?.questions, of(first, circle.id)?.requested], ['request', false, ['Why do you want to join?'], false], "'Circle' is offered with its question");
    expect.ok(!of(first, hidden.id), "an unlisted group is not offered");
    expect.ok(!of(first, banned.id), 'nor one she was banned from');
    expect.done(await ada.d.call('memberships.communities.join', { id: circle.id, answers: ['To practise'] }), "Ada asking to join 'Circle'");
    expect.done(await ada.d.call('memberships.communities.join', { id: studio.id }), "Ada joining 'Studio'");
    const after = await toJoin('Ada opening her portal home again');
    expect.equal(of(after, circle.id)?.requested, true, "'Circle' shows her request waiting");
    expect.ok(!of(after, studio.id), "'Studio', which she joined, leaves the list");
  },

  async "a Member reads free times only of the Calendars her portal shows"({ h, expect }) {
    const zone = 'Europe/London';
    await workHours(h, expect, KIM, allDay(zone));
    const shown = await calendar(h, expect, `Massage ${Date.now().toString(36)}`, { timeZone: zone, durationMinutes: 60, slotIntervalMinutes: 60, assignment: { mode: 'one', userIds: [userId(h, KIM)], bookerPicks: false } });
    const unshown = await calendar(h, expect, `Staff only ${Date.now().toString(36)}`, { timeZone: zone, durationMinutes: 60, slotIntervalMinutes: 60, assignment: { mode: 'one', userIds: [userId(h, KIM)], bookerPicks: false } });
    await openPortal(h, expect, { bookings: true });
    await done(expect, rest(h, ADMIN), M.PortalUpdate, { calendarIds: [shown.id] }, "showing 'Massage' in the portal");
    await done(expect, rest(h, ADMIN), M.PortalPublish, {}, 'publishing the portal');
    const ada = await member(h, expect, 'Ada Lovelace', { open: false });
    const day = (offset: number) => new Date(h.clock.now() + offset * 86_400_000).toISOString().slice(0, 10);
    type Slots = { timeZone: string; slots: { startsAt: string; endsAt: string; label: string; seatsLeft: number | null }[] };
    const read = async (what: string) => expect.done<Slots>(await ada.d.call('memberships.portal.bookings.slots', { calendarId: shown.id, from: day(2), to: day(4), timeZone: 'Europe/Paris' }), what);
    const free = await read("Ada reading 'Massage's free times");
    expect.equal(free.timeZone, 'Europe/Paris', 'in the time zone she asked for');
    const first = free.slots[0];
    expect.ok(first !== undefined && Date.parse(first.endsAt) - Date.parse(first.startsAt) === 60 * 60_000 && first.label !== '', `free hours with their labels (${JSON.stringify(free.slots.slice(0, 2))})`);
    await done(expect, ada.d, M.PortalBookingsCreate, { calendarId: shown.id, startsAt: first?.startsAt ?? '' }, 'Ada booking the first one');
    expect.ok(!(await read('Ada reading them again')).slots.some((x) => x.startsAt === first?.startsAt), 'the booked hour is no longer free');
    const theirs = await ada.d.call('memberships.portal.bookings.slots', { calendarId: unshown.id, from: day(2), to: day(4) });
    expect.ok(!theirs.ok, 'a Calendar the portal does not show is refused');
    expect.equal(theirs, await ada.d.call('memberships.portal.bookings.slots', { calendarId: MISSING, from: day(2), to: day(4) }), 'exactly as one that does not exist');
    refused(expect, await ada.d.call('memberships.portal.bookings.slots', { calendarId: shown.id, from: day(2), to: day(20) }), 'invalid_input', 'asking for more than two weeks at once');
  },

  async "a visitor's ask for a portal link answers alike, operation and all, for a Member's email and a stranger's"({ h, expect }) {
    const ada = await member(h, expect, 'Ada Lovelace');
    const slug = (await portalOf(h, expect)).slug;
    const tag = Math.floor(Math.random() * 200) + 20;
    const from = (n: number) => visitorFrom(h, { address: `203.0.${tag}.${n}`, country: 'GB', city: 'London', userAgent: 'Mozilla/5.0 (Macintosh) Chrome/130.0' }).driver;
    const shown = (out: Outcome) => (out.ok ? { ok: true, data: out.data, operation: out.operation === null ? null : { ...out.operation, id: 'the caller’s' } } : out);
    for (const [n, tool] of [[1, 'memberships.auth.magic-link'], [3, 'memberships.auth.reset-password']] as const) {
      const theirs = shown(await from(n).call(tool, { portal: slug, email: ada.contact.email ?? '' }));
      const nobody = shown(await from(n + 1).call(tool, { portal: slug, email: `nobody.${tag}.${n}@example.com` }));
      expect.equal(theirs, nobody, `${tool}: Ada's email answers exactly as an email no Member has`);
    }
  },
};

async function onPortalHost(h: Harness, host: string): Promise<{ page: BrowserPage; states: string[] }> {
  const browser = await h.browser();
  const page = await browser.page({});
  const states: string[] = [];
  const toApi = (path: string) => path.startsWith('/api/') || path === SIGN_IN_PATHS.authorization || path === SIGN_IN_PATHS.token;
  await page.context().route((url) => url.host === host, async (route) => {
    const request = route.request();
    const url = new URL(request.url());
    if (url.pathname === SIGN_IN_PATHS.authorization) states.push(url.searchParams.get('state') ?? '');
    const headers = new Headers(await request.allHeaders());
    const body = request.postDataBuffer();
    const init = { method: request.method(), headers, ...(body === null ? {} : { body }) };
    let answer: Response;
    if (toApi(url.pathname)) {
      headers.set('host', host);
      headers.set('x-forwarded-for', '203.0.113.9');
      answer = await h.api.fetch(new Request(`https://${host}${url.pathname.replace(/^\/api(?=\/)/, '')}${url.search}`, init));
    } else {
      for (const hop of ['host', 'connection', 'keep-alive', 'transfer-encoding']) headers.delete(hop);
      answer = await fetch(`${browser.origin}${url.pathname}${url.search}`, { ...init, redirect: 'manual' });
    }
    const out = Object.fromEntries(answer.headers);
    delete out['content-encoding'];
    delete out['content-length'];
    const location = answer.headers.get('location');
    if (location !== null && answer.status >= 300 && answer.status < 400 && request.isNavigationRequest()) {
      await route.fulfill({ status: 200, contentType: 'text/html', body: `<!doctype html><script>location.replace(${JSON.stringify(new URL(location, url).href)})</script>` });
      return;
    }
    await route.fulfill({ status: answer.status, headers: out, body: Buffer.from(await answer.arrayBuffer()) });
  });
  return { page, states };
}

export default checks;



void [DAY, freeOffer];
export type { SignedIn };
