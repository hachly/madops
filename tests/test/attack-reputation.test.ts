// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it, type TestContext } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { attackCheck } from '../src/acceptance/attacks.ts';
import type { Driver, Outcome } from '../src/drivers.ts';
import { boot, type Harness } from '../src/index.ts';
import { acceptanceExpect } from './attack-acceptance.ts';
import { code, loggedBy, ok, rest } from './attack-records.ts';

let h: Harness;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const SAM = 'Sam';
const ADMIN = 'Acme Admin';
const OWNER = 'Owner of Harbor';
const BIRCH_ADMIN = 'Birch Admin';
const MISSING = '0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b';
let n = 0;
const tag = () => `${Date.now().toString(36)}${++n}`;

function needs(ctx: TestContext, ...tools: string[]): void {
  const missing = tools.filter((tool) => !h.registry.get(tool));
  if (missing.length) ctx.skip(`not built yet: ${missing.join(', ')}`);
}

interface Source { id: string; status: string; reviewUrl: string }
interface Review { id: string; body: string; sourceId: string | null }

const visitor = (subAccount = 'Acme'): Driver => h.anonymous('Harbor Digital', subAccount).driver('rest');

async function connect(subAccount = 'Acme', site = 'fake-reviews', reviews: { rating: number; body: string }[] = [], ownCredentials?: boolean): Promise<{ source: Source; ref: string }> {
  const fake = site === 'fake-profile' ? h.fakes.marketing.profile : h.fakes.marketing.reviews;
  const made = fake.profile({ reviews });
  const who = subAccount === 'Acme' ? ADMIN : `${subAccount} Admin`;
  const out = ok<{ source: Source }>(await rest(h, who, subAccount).call('review-sources.connect', { site, code: made.code, ...(ownCredentials === undefined ? {} : { ownCredentials }) }), `connecting ${site} in ${subAccount}`);
  return { source: out.source, ref: made.ref };
}

async function reviewsOf(sourceId: string, who = SAM, subAccount = 'Acme'): Promise<Review[]> {
  return ok<{ reviews: Review[] }>(await rest(h, who, subAccount).call('reviews.list', { sourceId, limit: 200 }), 'listing reviews').reviews;
}

async function contact(subAccount = 'Acme', who = subAccount === 'Acme' ? OWNER : `${subAccount} Admin`): Promise<{ id: string; phone: string }> {
  const phone = `+1202555${String(1000 + (++n % 9000)).padStart(4, '0')}`;
  const made = ok<{ id: string }>(await rest(h, who, subAccount).call('contacts.create', { firstName: `Guest${tag()}`, phone }), 'a Contact');
  return { id: made.id, phone };
}

function sameAsMissing(a: Outcome, b: Outcome, what: string, as = 'not_found'): void {
  expect(code(a), what).toBe(as);
  expect(a, `${what}: exactly as for an id that never existed`).toEqual(b);
}

describe("the review page's visitors", () => {
  it("a pick of another Sub-account's site, or of a disconnected one, records nothing and answers as a missing site", async (ctx) => {
    needs(ctx, 'review-sources.connect', 'review-sources.disconnect', 'review-pages.get', 'review-pages.click');
    const acme = await connect();
    const birch = await connect('Birch');
    const page = ok<{ slug: string }>(await rest(h, SAM).call('review-pages.get', {}), "Acme's review page");
    sameAsMissing(await visitor().call('review-pages.click', { page: page.slug, sourceId: birch.source.id }), await visitor().call('review-pages.click', { page: page.slug, sourceId: MISSING }), "picking Birch's site on Acme's page");
    ok(await rest(h, ADMIN).call('review-sources.disconnect', { id: acme.source.id }), 'disconnecting a site');
    sameAsMissing(await visitor().call('review-pages.click', { page: page.slug, sourceId: acme.source.id }), await visitor().call('review-pages.click', { page: page.slug, sourceId: MISSING }), 'picking a disconnected site');
  });

  it("another Sub-account's page token never records a pick on Acme's request", async (ctx) => {
    needs(ctx, 'review-sources.connect', 'review-requests.send', 'review-requests.list', 'review-pages.get', 'review-pages.click');
    await attackCheck('reputation.ts', "another Sub-account's page records no pick on Acme's request", { h, expect: acceptanceExpect });
  }, 120_000);

  it('staff and agents cannot record a pick as if they were the visitor', async (ctx) => {
    needs(ctx, 'review-sources.connect', 'review-pages.get', 'review-pages.click');
    const { source } = await connect();
    const page = ok<{ slug: string }>(await rest(h, SAM).call('review-pages.get', {}), "Acme's review page");
    expect((await rest(h, SAM).call('review-pages.click', { page: page.slug, sourceId: source.id })).ok, 'Sam calling the pick').toBe(false);
    expect((await h.assistant(SAM, { subAccount: 'Acme' }).driver('mcp').call('review-pages.click', { page: page.slug, sourceId: source.id })).ok, 'an assistant calling the pick').toBe(false);
  });
});

describe('review requests on the one send path', () => {
  it('a Contact with Do Not Disturb on texts gets no review request', async (ctx) => {
    needs(ctx, 'review-requests.send', 'contacts.dnd.set');
    await attackCheck('reputation.ts', 'Do Not Disturb holds a review request', { h, expect: acceptanceExpect });
  }, 120_000);

  it("an agent's request held by the Send limit goes once a person approves, and only once", async (ctx) => {
    needs(ctx, 'review-requests.send', 'send-limits.set', 'approvals.decide');
    await attackCheck('reputation.ts', "an agent's request held by the Send limit goes once approved, once", { h, expect: acceptanceExpect });
  }, 120_000);
});

describe('business profiles closed to outside agents', () => {
  it("a Connected assistant reads, drafts on, links and reports none of a business profile's reviews, and the list leaves them out", async (ctx) => {
    needs(ctx, 'review-sources.connect', 'reviews.list', 'reviews.get', 'reviews.reply.draft', 'reviews.link-contact');
    const profile = await connect('Acme', 'fake-profile', [{ rating: 1, body: `Closed review ${tag()}` }]);
    const [review] = await reviewsOf(profile.source.id);
    if (!review) throw new Error('no review read in');
    const d = h.assistant(SAM, { subAccount: 'Acme' }).driver('mcp');
    for (const [tool, input] of [
      ['reviews.get', { id: review.id }],
      ['reviews.reply.draft', { id: review.id, body: 'Draft by an agent' }],
      ['reviews.link-contact', { id: review.id, contactId: null }],
      ['reviews.report.update', { id: review.id, status: 'reported-outside' }],
    ] as const) {
      expect(code(await d.call(tool, input)), `${tool} by the assistant`).toBe('closed_to_surface');
    }
    const listed = ok<{ reviews: Review[]; closedSites: string[] }>(await d.call('reviews.list', { limit: 200 }), 'the assistant listing every review');
    expect(listed.reviews.some((r) => r.id === review.id), "the business profile's review is left out").toBe(false);
    expect(listed.closedSites, 'and the list names the closed site').toContain('fake-profile');
  });

  it("the business's own developer credentials open the profile to outside agents", async (ctx) => {
    needs(ctx, 'review-sources.connect', 'reviews.get');
    const profile = await connect('Acme', 'fake-profile', [{ rating: 4, body: `Open review ${tag()}` }], true);
    const [review] = await reviewsOf(profile.source.id);
    const got = await h.assistant(SAM, { subAccount: 'Acme' }).driver('mcp').call('reviews.get', { id: review?.id ?? MISSING });
    expect(got.ok, 'the assistant reads it').toBe(true);
  });
});

describe('review site tokens stay sealed', () => {
  it('no answer, Activity log line, outbox event or table holds a site token in clear, and disconnecting hands it back', async (ctx) => {
    needs(ctx, 'review-sources.connect', 'review-sources.disconnect', 'review-sources.list');
    const { source, ref } = await connect('Acme', 'fake-reviews', [{ rating: 5, body: 'Sealed.' }]);
    const reads = [await rest(h, ADMIN).call('review-sources.list', {}), await rest(h, ADMIN).call('review-sources.get', { id: source.id })];
    expect(JSON.stringify(reads).includes('tok-'), 'the reads hold no token').toBe(false);
    const q = async (sql: string) => Number((await h.pools.migrator.query<{ n: string }>(sql)).rows[0]?.n ?? 0);
    expect(await q("SELECT count(*) AS n FROM review_sources s WHERE s::text LIKE '%tok-%'"), 'review_sources').toBe(0);
    expect(await q("SELECT count(*) AS n FROM activity_log_lines l WHERE coalesce(l.before::text, '') || coalesce(l.after::text, '') LIKE '%\"tok-%'"), 'the Activity log').toBe(0);
    expect(await q("SELECT count(*) AS n FROM outbox_events e WHERE e.data::text LIKE '%\"tok-%'"), 'the outbox').toBe(0);
    expect(await q("SELECT count(*) AS n FROM secrets.secrets s WHERE s::text LIKE '%tok-%'"), 'the secrets store, sealed').toBe(0);
    expect(h.fakes.marketing.reviews.liveTokens(ref), 'the site holds one live token for us').toBe(1);
    ok(await rest(h, ADMIN).call('review-sources.disconnect', { id: source.id }), 'disconnecting');
    expect(h.fakes.marketing.reviews.liveTokens(ref), 'disconnecting hands it back').toBe(0);
  });
});

describe('a review site that took our access back', () => {
  async function takenBack(): Promise<number> {
    const { rows } = await h.pools.admin.query<{ n: string }>("SELECT count(*) AS n FROM activity_log WHERE action = 'review-sources.access-taken-back' AND sub_account_id = $1", [h.world.subAccount('Acme').id]);
    return Number(rows[0]?.n ?? 0);
  }

  async function marked(sourceId: string, before: number) {
    const got = ok<{ status: string }>(await rest(h, ADMIN).call('review-sources.get', { id: sourceId }), 'reading the source');
    const items = ok<{ items: { kind: string }[] }>(await rest(h, ADMIN).call('needs-attention.list', {}), "reading the Admin's Needs attention").items;
    return { status: got.status, asksReconnect: items.some((i) => i.kind === 'review-source-reconnect' && JSON.stringify(i).includes(sourceId)), logged: (await takenBack()) > before };
  }

  it('regression: a reply the site refuses for access taken back marks the source to reconnect at once, with Needs attention and an Activity log entry', async (ctx) => {
    needs(ctx, 'reviews.reply', 'review-sources.get', 'reviews.list', 'needs-attention.list');
    const body = `Slow service ${tag()}`;
    const { source, ref } = await connect('Acme', 'fake-reviews', [{ rating: 2, body }]);
    const review = (await reviewsOf(source.id, ADMIN)).find((r) => r.body === body);
    if (!review) throw new Error('the review was not read in');
    const before = await takenBack();
    h.fakes.marketing.reviews.revoke(ref);
    const reply = await rest(h, ADMIN).call('reviews.reply', { id: review.id, body: 'Sorry about the wait.' });
    expect(reply.ok, 'the reply is refused').toBe(false);
    expect(await marked(source.id, before)).toEqual({ status: 'needs-reconnect', asksReconnect: true, logged: true });
  }, 300_000);

  it('regression: reading the business profile after the site took our access back marks its source to reconnect at once', async (ctx) => {
    needs(ctx, 'business-profile.get', 'review-sources.get', 'needs-attention.list');
    const { source, ref } = await connect('Acme', 'fake-profile');
    const before = await takenBack();
    h.fakes.marketing.profile.revoke(ref);
    const read = await rest(h, ADMIN).call('business-profile.get', { sourceId: source.id });
    expect(read.ok, 'the read fails').toBe(false);
    expect(await marked(source.id, before)).toEqual({ status: 'needs-reconnect', asksReconnect: true, logged: true });
  }, 300_000);
});

describe('isolation across Sub-accounts', () => {
  it("Birch reaches none of Acme's reviews, sources or requests, each answered as missing", async (ctx) => {
    needs(ctx, 'review-sources.connect', 'reviews.create', 'reviews.get', 'reviews.update', 'reviews.reply', 'reviews.report', 'reviews.link-contact');
    const { source } = await connect('Acme', 'fake-reviews', [{ rating: 2, body: `Acme site review ${tag()}` }]);
    const [siteReview] = await reviewsOf(source.id);
    const hand = ok<Review>(await rest(h, SAM).call('reviews.create', { rating: 4, body: 'Acme by hand' }), 'a review added by hand');
    const birch = rest(h, BIRCH_ADMIN, 'Birch');
    const pairs: [string, Record<string, unknown>, Record<string, unknown>][] = [
      ['reviews.get', { id: hand.id }, { id: MISSING }],
      ['reviews.update', { id: hand.id, body: 'Birch' }, { id: MISSING, body: 'Birch' }],
      ['reviews.link-contact', { id: hand.id, contactId: null }, { id: MISSING, contactId: null }],
      ['reviews.reply', { id: siteReview?.id ?? MISSING, body: 'Birch replies' }, { id: MISSING, body: 'Birch replies' }],
      ['reviews.reply.update', { id: siteReview?.id ?? MISSING, body: 'Birch replies' }, { id: MISSING, body: 'Birch replies' }],
      ['reviews.reply.delete', { id: siteReview?.id ?? MISSING }, { id: MISSING }],
      ['reviews.reply.draft', { id: siteReview?.id ?? MISSING, body: 'Birch drafts' }, { id: MISSING, body: 'Birch drafts' }],
      ['reviews.report', { id: siteReview?.id ?? MISSING, reason: 'spam' }, { id: MISSING, reason: 'spam' }],
      ['reviews.report.update', { id: siteReview?.id ?? MISSING, status: 'kept' }, { id: MISSING, status: 'kept' }],
      ['review-sources.get', { id: source.id }, { id: MISSING }],
      ['review-sources.disconnect', { id: source.id }, { id: MISSING }],
    ];
    for (const [tool, theirs, missing] of pairs) {
      if (!h.registry.get(tool)) continue;
      sameAsMissing(await birch.call(tool, theirs), await birch.call(tool, missing), `Birch's ${tool} on Acme's object`);
    }
    const theirs = await birch.call('reviews.delete', { id: hand.id });
    expect(theirs.ok, "Birch deleting Acme's review").toBe(false);
    expect(theirs, 'exactly as for an id that never existed').toEqual(await birch.call('reviews.delete', { id: MISSING }));
    const after = ok<Review>(await rest(h, SAM).call('reviews.get', { id: hand.id }), 'reading the review');
    expect(after.body, "Acme's review is untouched").toBe('Acme by hand');
  });

  it("Acme's tools take none of Birch's Contacts, sources or Users", async (ctx) => {
    needs(ctx, 'reviews.create', 'reviews.link-contact', 'review-requests.settings.update', 'review-requests.list');
    const birchContact = await contact('Birch');
    const { source: birchSource } = await connect('Birch');
    const hand = ok<Review>(await rest(h, SAM).call('reviews.create', { rating: 5, body: 'Linked?' }), 'a review added by hand');
    sameAsMissing(await rest(h, SAM).call('reviews.link-contact', { id: hand.id, contactId: birchContact.id }), await rest(h, SAM).call('reviews.link-contact', { id: hand.id, contactId: MISSING }), "linking an Acme review to Birch's Contact");
    sameAsMissing(await rest(h, SAM).call('reviews.create', { rating: 5, contactId: birchContact.id }), await rest(h, SAM).call('reviews.create', { rating: 5, contactId: MISSING }), "adding a review for Birch's Contact");
    const shares = await rest(h, ADMIN).call('review-requests.settings.update', { shares: { [birchSource.id]: 50 } });
    const missingShare = await rest(h, ADMIN).call('review-requests.settings.update', { shares: { [MISSING]: 50 } });
    expect(shares.ok, "a share for Birch's site is refused").toBe(false);
    const said = (o: Outcome) => (o.ok ? null : [o.error.code, o.error.message, (o.error.fields ?? []).map((f) => f.message)]);
    expect(said(shares), 'exactly as for a missing site').toEqual(said(missingShare));
    const notify = await rest(h, ADMIN).call('review-requests.settings.update', { notifyUserIds: [h.world.user(BIRCH_ADMIN).id] });
    expect(notify.ok, "Birch's Admin as one who hears of Acme's new reviews").toBe(false);
    const listed = ok<{ requests: unknown[] }>(await rest(h, SAM).call('review-requests.list', { contactId: birchContact.id }), "listing requests to Birch's Contact");
    expect(listed.requests, 'none').toEqual([]);
  });
});

describe('a review request setting asked for what already holds', () => {
  it('regression: { cooldownDays: 30 } where no review request settings are saved, 30 being what they read, is kept with no Activity log entry', async (ctx) => {
    needs(ctx, 'review-requests.settings.update', 'review-requests.settings.get');
    const cedar = rest(h, 'Cedar Admin', 'Cedar');
    const saved = await h.pools.admin.query('SELECT 1 FROM reputation_settings WHERE sub_account_id = $1', [h.world.subAccount('Cedar').id]);
    expect(saved.rows.length, 'guard: Cedar has saved no review request settings').toBe(0);
    const reads = ok<{ cooldownDays: number }>(await cedar.call('review-requests.settings.get', {}), "reading Cedar's settings");
    expect(reads.cooldownDays, 'guard: with none saved they read 30 days').toBe(30);
    const { outcome, entries, lines } = await loggedBy(h, 'review-requests.settings.update', () => cedar.call('review-requests.settings.update', { cooldownDays: 30 }));
    expect(outcome.ok, 'it succeeds').toBe(true);
    expect({ entries, lines }, 'what already held is kept: no entry, no line').toEqual({ entries: 0, lines: [] });
  });
});

describe('review widgets', () => {
  interface Widget { id: string; url: string; status: string }
  const widgetToken = (url: string) => decodeURIComponent(new URL(url).pathname.split('/').filter(Boolean).at(-1) ?? '');
  async function widget(sourceIds: string[], publish = true): Promise<Widget> {
    const made = ok<Widget>(await rest(h, SAM).call('review-widgets.create', { name: `Widget ${tag()}`, sourceIds }), 'a widget');
    return publish ? ok<Widget>(await rest(h, SAM).call('review-widgets.update', { id: made.id, status: 'published' }), 'publishing it') : made;
  }

  it('a draft, unpublished or deleted widget shows nothing to a visitor', async (ctx) => {
    needs(ctx, 'review-sources.connect', 'review-widgets.create', 'review-widgets.update', 'review-widgets.delete', 'review-widgets.show');
    const { source } = await connect('Acme', 'fake-reviews', [{ rating: 5, body: `Widget attack ${tag()}` }]);
    const draft = await widget([source.id], false);
    expect(code(await visitor().call('review-widgets.show', { widget: widgetToken(draft.url) })), 'a draft widget').toBe('not_found');
    const live = await widget([source.id]);
    ok(await rest(h, SAM).call('review-widgets.update', { id: live.id, status: 'draft' }), 'taking it back to a draft');
    expect(code(await visitor().call('review-widgets.show', { widget: widgetToken(live.url) })), 'an unpublished widget').toBe('not_found');
    const gone = await widget([source.id]);
    ok(await rest(h, SAM).call('review-widgets.delete', { id: gone.id }), 'deleting it');
    expect(code(await visitor().call('review-widgets.show', { widget: widgetToken(gone.url) })), 'a deleted widget').toBe('not_found');
  });

  it("a widget takes none of Birch's sites, and Birch reaches none of Acme's widgets", async (ctx) => {
    needs(ctx, 'review-sources.connect', 'review-widgets.create', 'review-widgets.update', 'review-widgets.get', 'review-widgets.delete');
    const birch = await connect('Birch');
    sameAsMissing(await rest(h, SAM).call('review-widgets.create', { name: `Mixed ${tag()}`, sourceIds: [birch.source.id] }), await rest(h, SAM).call('review-widgets.create', { name: `Mixed ${tag()}`, sourceIds: [MISSING] }), "an Acme widget of Birch's site");
    const { source } = await connect();
    const mine = await widget([source.id]);
    const b = rest(h, BIRCH_ADMIN, 'Birch');
    for (const [tool, input, missing] of [
      ['review-widgets.get', { id: mine.id }, { id: MISSING }],
      ['review-widgets.update', { id: mine.id, name: 'Birch' }, { id: MISSING, name: 'Birch' }],
      ['review-widgets.delete', { id: mine.id }, { id: MISSING }],
    ] as const) {
      sameAsMissing(await b.call(tool, input), await b.call(tool, missing), `Birch's ${tool} on Acme's widget`);
    }
    const shown = await visitor('Birch').call('review-widgets.show', { widget: widgetToken(mine.url) });
    expect(shown.ok, "Acme's widget token is Acme's, whichever host's visitor asks").toBe(true);
  });
});
