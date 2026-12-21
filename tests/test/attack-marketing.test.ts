// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it, type TestContext } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { attackCheck } from '../src/acceptance/attacks.ts';
import type { Driver, Outcome } from '../src/drivers.ts';
import { boot, type Harness } from '../src/index.ts';
import { acceptanceExpect } from './attack-acceptance.ts';
import { code, ok, rest } from './attack-records.ts';

let h: Harness;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const SAM = 'Sam';
const KIM = 'Kim';
const ADMIN = 'Acme Admin';
const OWNER = 'Acme Owner';
const BIRCH_ADMIN = 'Birch Admin';
const MISSING = '0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b';
const DAY = 86_400_000;
let n = 0;
const fresh = (name: string) => `${name} ${Date.now().toString(36)}${++n}`;

function needs(ctx: TestContext, ...tools: string[]): void {
  const missing = tools.filter((tool) => !h.registry.get(tool));
  if (missing.length) ctx.skip(`not built yet: ${missing.join(', ')}`);
}

interface Account { id: string; name: string }
interface Post { id: string; status: string; approval: string; contentVersion: number }

async function page(subAccount = 'Acme', who = subAccount === 'Acme' ? ADMIN : `${subAccount} Admin`): Promise<{ account: Account; ref: string }> {
  const fake = h.fakes.marketing.social;
  const made = fake.account();
  const out = ok<{ accounts: Account[] }>(await rest(h, who, subAccount).call('social-accounts.connect', { network: 'fake-social', code: made.code }), 'connecting a page');
  const account = out.accounts[0];
  if (!account) throw new Error('no account connected');
  return { account, ref: made.ref };
}

async function post(subAccount = 'Acme', who = subAccount === 'Acme' ? SAM : `${subAccount} Admin`): Promise<Post> {
  const { account } = await page(subAccount);
  return ok<Post>(await rest(h, who, subAccount).call('social.posts.create', { accountIds: [account.id], text: fresh('A post') }), 'drafting a post');
}

const getPost = async (id: string, who = SAM, subAccount = 'Acme') => ok<Post>(await rest(h, who, subAccount).call('social.posts.get', { id }), 'reading the post');
const visitor = (subAccount = 'Acme'): Driver => h.anonymous('Harbor Digital', subAccount).driver('rest');
const tokenOf = (url: string) => decodeURIComponent(new URL(url).pathname.split('/').filter(Boolean).at(-1) ?? '');

async function reviewLink(p: Post, email = `reviewer.${Date.now().toString(36)}${++n}@example.com`): Promise<{ id: string; token: string }> {
  const link = ok<{ id: string; url: string }>(await rest(h, SAM).call('campaigns.review-links.create', { id: p.id, email }), 'making a review link');
  return { id: link.id, token: tokenOf(link.url) };
}

function sameAsMissing(a: Outcome, b: Outcome, what: string): void {
  expect(code(a), what).toBe('not_found');
  expect(a, `${what}: exactly as for an id that never existed`).toEqual(b);
}

describe('review links', () => {
  it('a link that decided once cannot decide again the other way', async (ctx) => {
    needs(ctx, 'campaigns.review-links.create', 'campaigns.approval.decide');
    const p = await post();
    const { token } = await reviewLink(p);
    ok(await visitor().call('campaigns.approval.decide', { id: p.id, decision: 'approve', link: token }), 'the reviewer approving');
    const again = await visitor().call('campaigns.approval.decide', { id: p.id, decision: 'reject', link: token, comment: 'changed my mind' });
    expect(code(again), 'the same link rejecting afterwards').toBe('invalid_input');
    expect((await getPost(p.id)).approval, 'the post stays approved').toBe('approved');
  });

  it("a link opens and decides only its own Campaign, never another Sub-account's", async (ctx) => {
    needs(ctx, 'campaigns.review-links.create', 'campaigns.review-links.open', 'campaigns.approval.decide');
    const p = await post();
    const birch = await post('Birch');
    ok(await rest(h, BIRCH_ADMIN, 'Birch').call('campaigns.approval.request', { id: birch.id, approverIds: [h.world.user(BIRCH_ADMIN).id] }), "Birch's post waiting for approval");
    const { token } = await reviewLink(p);
    for (const d of [visitor(), visitor('Birch')]) {
      sameAsMissing(await d.call('campaigns.approval.decide', { id: birch.id, decision: 'approve', link: token }), await d.call('campaigns.approval.decide', { id: MISSING, decision: 'approve', link: token }), "Acme's link deciding Birch's post");
    }
    expect((await getPost(birch.id, BIRCH_ADMIN, 'Birch')).approval, "Birch's post is untouched").toBe('requested');
  });

  it('an expired link neither opens nor decides, and after its grace it is unknown', async (ctx) => {
    needs(ctx, 'campaigns.review-links.create', 'campaigns.review-links.open', 'campaigns.approval.decide', 'social-accounts.disconnect');
    const p = await post();
    const { token } = await reviewLink(p);
    const accounts = ok<{ accounts: { id: string; status: string }[] }>(await rest(h, ADMIN).call('social-accounts.list', {}), 'accounts');
    for (const a of accounts.accounts) if (a.status === 'connected') ok(await rest(h, ADMIN).call('social-accounts.disconnect', { id: a.id }), 'stopping reads');
    await h.clock.advance(7 * DAY + 60_000);
    expect(code(await visitor().call('campaigns.review-links.open', { link: token })), 'opening just past 7 days').toBe('forbidden');
    expect(code(await visitor().call('campaigns.approval.decide', { id: p.id, decision: 'approve', link: token })), 'deciding just past 7 days').toBe('forbidden');
    await h.clock.advance(31 * DAY);
    const late = await visitor().call('campaigns.review-links.open', { link: token });
    expect(late.ok, 'a link 38 days old opens nothing').toBe(false);
    expect((await getPost(p.id)).approval, 'nothing was approved').toBe('requested');
  });

  it('an undone review link stops working at once', async (ctx) => {
    needs(ctx, 'campaigns.review-links.create', 'campaigns.review-links.open', 'activity-log.undo');
    const p = await post();
    const link = await reviewLink(p);
    const entry = (await h.pools.migrator.query<{ id: string }>('SELECT entry_id AS id FROM activity_log_lines WHERE record_id = $1 ORDER BY entry_id DESC LIMIT 1', [link.id])).rows[0];
    ok(await rest(h, SAM).call('activity-log.undo', { entryId: entry?.id ?? MISSING }), 'undoing the link');
    const opened = await visitor().call('campaigns.review-links.open', { link: link.token });
    expect(opened.ok, 'the undone link opens nothing').toBe(false);
  });

  it('a review-link token is no invite token, and an invite token no review-link token', async (ctx) => {
    needs(ctx, 'campaigns.review-links.create', 'campaigns.review-links.open', 'social-accounts.invites.create', 'social-accounts.invites.open');
    const p = await post();
    const { token: linkToken } = await reviewLink(p);
    const invite = ok<{ url: string }>(await rest(h, ADMIN).call('social-accounts.invites.create', { email: `client.${Date.now().toString(36)}@example.com` }), 'an invite');
    const inviteToken = tokenOf(invite.url);
    expect((await visitor().call('social-accounts.invites.open', { invite: linkToken })).ok, 'a review link opening the invite page').toBe(false);
    expect((await visitor().call('social-accounts.invites.connect', { invite: linkToken, network: 'fake-social', code: h.fakes.marketing.social.account().code })).ok, 'a review link connecting accounts').toBe(false);
    expect((await visitor().call('campaigns.review-links.open', { link: inviteToken })).ok, 'an invite opening a Campaign').toBe(false);
    expect((await visitor().call('campaigns.approval.decide', { id: p.id, decision: 'approve', link: inviteToken })).ok, 'an invite deciding a Campaign').toBe(false);
  });
});

describe('agents never decide', () => {
  it('no agent decides an approval, even acting for a named approver', async (ctx) => {
    needs(ctx, 'campaigns.approval.request', 'campaigns.approval.decide');
    const p = await post();
    ok(await rest(h, SAM).call('campaigns.approval.request', { id: p.id, approverIds: [h.world.user(SAM).id, h.world.user(OWNER).id] }), 'asking Sam and the Owner');
    const agents: [string, Driver][] = [
      ['a Connected assistant for Sam', h.assistant(SAM, { subAccount: 'Acme' }).driver('mcp')],
      ['the in-app assistant for Sam', h.inAppAssistant(SAM, { subAccount: 'Acme' }).driver('internal')],
      ['a Routine for Sam', h.routine(SAM, { subAccount: 'Acme' }).driver('internal')],
    ];
    for (const [who, d] of agents) {
      const out = await d.call('campaigns.approval.decide', { id: p.id, decision: 'approve' });
      expect(out.ok, `${who} approving`).toBe(false);
    }
    expect((await getPost(p.id)).approval, 'the post still waits for a person').toBe('requested');
  });

  it('no agent makes a review link, so none can decide as an outside reviewer', async (ctx) => {
    needs(ctx, 'campaigns.review-links.create');
    const p = await post();
    const out = await h.assistant(SAM, { subAccount: 'Acme' }).driver('mcp').call('campaigns.review-links.create', { id: p.id, email: 'agent@example.com' });
    expect(out.ok, 'the assistant making a review link').toBe(false);
    expect((await getPost(p.id)).approval, 'nothing was sent for approval').toBe('none');
  });

  it('a User the request does not name cannot decide it', async (ctx) => {
    needs(ctx, 'campaigns.approval.request', 'campaigns.approval.decide');
    const p = await post();
    ok(await rest(h, SAM).call('campaigns.approval.request', { id: p.id, approverIds: [h.world.user(OWNER).id] }), "asking Acme's Owner");
    expect(code(await rest(h, KIM).call('campaigns.approval.decide', { id: p.id, decision: 'approve' })), 'Kim approving').toBe('forbidden');
    expect((await getPost(p.id)).approval, 'the post still waits').toBe('requested');
  });
});

describe('social account tokens stay sealed', () => {
  it('no answer, Activity log line, outbox event or table holds a network token in clear', async (ctx) => {
    needs(ctx, 'social-accounts.connect', 'social-accounts.list', 'social-accounts.invites.create', 'social-accounts.invites.connect');
    const { account } = await page();
    const listed = await rest(h, ADMIN).call('social-accounts.list', {});
    const got = await rest(h, ADMIN).call('social-accounts.get', { id: account.id });
    expect(JSON.stringify([listed, got]).includes('stok-'), 'the reads hold no token').toBe(false);
    const invite = ok<{ url: string }>(await rest(h, ADMIN).call('social-accounts.invites.create', { email: `client.${Date.now().toString(36)}@example.com` }), 'an invite');
    const connected = await visitor().call('social-accounts.invites.connect', { invite: tokenOf(invite.url), network: 'fake-social', code: h.fakes.marketing.social.account().code });
    expect(JSON.stringify(connected).includes('stok-'), "the client's answer holds no token").toBe(false);
    const q = async (sql: string) => Number((await h.pools.migrator.query<{ n: string }>(sql)).rows[0]?.n ?? 0);
    expect(await q("SELECT count(*) AS n FROM social_accounts s WHERE s::text LIKE '%stok-%'"), 'social_accounts').toBe(0);
    expect(await q("SELECT count(*) AS n FROM activity_log_lines l WHERE coalesce(l.before::text, '') || coalesce(l.after::text, '') LIKE '%stok-%'"), 'the Activity log').toBe(0);
    expect(await q("SELECT count(*) AS n FROM outbox_events e WHERE e.data::text LIKE '%stok-%'"), 'the outbox').toBe(0);
    expect(await q("SELECT count(*) AS n FROM secrets.secrets s WHERE s::text LIKE '%stok-%'"), 'the secrets store, sealed').toBe(0);
  });
});

describe('isolation across Sub-accounts', () => {
  it("Birch reaches none of Acme's posts, accounts, templates, approvals or links, each answered as missing", async (ctx) => {
    needs(ctx, 'social.posts.update', 'social.posts.publish', 'social.posts.delete', 'campaigns.reschedule', 'social-accounts.disconnect', 'campaign-templates.use', 'campaigns.approval.request', 'campaigns.review-links.create');
    const { account } = await page();
    const p = ok<Post>(await rest(h, SAM).call('social.posts.create', { accountIds: [account.id], text: fresh('Acme only') }), 'an Acme post');
    const template = ok<{ id: string }>(await rest(h, SAM).call('campaign-templates.create', { name: fresh('Acme template'), definition: { text: 'Acme words' } }), 'an Acme template');
    const birch = rest(h, BIRCH_ADMIN, 'Birch');
    const at = new Date(h.clock.now() + DAY).toISOString();
    const pairs: [string, Record<string, unknown>, Record<string, unknown>][] = [
      ['social.posts.get', { id: p.id }, { id: MISSING }],
      ['social.posts.update', { id: p.id, text: 'Birch was here' }, { id: MISSING, text: 'Birch was here' }],
      ['social.posts.validate', { id: p.id }, { id: MISSING }],
      ['social.posts.schedule', { id: p.id, at }, { id: MISSING, at }],
      ['social.posts.publish', { id: p.id }, { id: MISSING }],
      ['social.posts.delete', { id: p.id }, { id: MISSING }],
      ['campaigns.get', { id: p.id }, { id: MISSING }],
      ['campaigns.reschedule', { id: p.id, scheduledAt: at }, { id: MISSING, scheduledAt: at }],
      ['campaigns.approval.request', { id: p.id, approverIds: [h.world.user(BIRCH_ADMIN).id] }, { id: MISSING, approverIds: [h.world.user(BIRCH_ADMIN).id] }],
      ['campaigns.review-links.create', { id: p.id, email: 'x@example.com' }, { id: MISSING, email: 'x@example.com' }],
      ['social-accounts.get', { id: account.id }, { id: MISSING }],
      ['social-accounts.disconnect', { id: account.id }, { id: MISSING }],
      ['social.posts.sync', { accountId: account.id }, { accountId: MISSING }],
      ['social-accounts.groups.update', { name: fresh('Birch group'), accountIds: [account.id] }, { name: fresh('Birch group'), accountIds: [MISSING] }],
      ['campaign-templates.get', { id: template.id }, { id: MISSING }],
      ['campaign-templates.use', { id: template.id }, { id: MISSING }],
      ['campaign-templates.update', { id: template.id, definition: { text: 'Birch' } }, { id: MISSING, definition: { text: 'Birch' } }],
      ['campaign-templates.delete', { id: template.id }, { id: MISSING }],
    ];
    for (const [tool, theirs, missing] of pairs) {
      if (!h.registry.get(tool)) continue;
      sameAsMissing(await birch.call(tool, theirs), await birch.call(tool, missing), `Birch's ${tool} on Acme's object`);
    }
    const after = await getPost(p.id);
    expect([after.status, after.approval], "Acme's post is untouched").toEqual(['draft', 'none']);
  });
});

describe('isolation of email Campaigns, queues and feeds', () => {
  it("Birch reaches none of Acme's email Campaigns, queues or feeds, each answered as missing", async (ctx) => {
    needs(ctx, 'email-campaigns.create', 'email-campaigns.schedule', 'email-campaigns.results.get', 'social.queues.create', 'social.feeds.create');
    const { account } = await page();
    const template = ok<{ id: string }>(await rest(h, SAM).call('email-templates.create', { name: fresh('Acme news'), subject: 'News', document: [{ type: 'text', props: { text: 'Our news.' } }] }), 'an Acme Email template');
    const campaign = ok<{ id: string; status: string }>(await rest(h, SAM).call('email-campaigns.create', { templateId: template.id, subject: 'Acme only' }), 'an Acme email Campaign');
    const queue = ok<{ id: string }>(await rest(h, SAM).call('social.queues.create', { name: fresh('Acme tips'), accountIds: [account.id], slots: [{ weekday: 1, time: '10:00' }], posts: [{ text: 'A tip.' }] }), 'an Acme queue');
    const host = `acme-feed-${Date.now().toString(36)}${++n}.example`;
    h.fakes.http.serve(host, () => ({ status: 200, headers: { 'content-type': 'application/rss+xml' }, body: `<?xml version="1.0"?><rss version="2.0"><channel><title>Acme</title><link>https://${host}</link></channel></rss>` }));
    const feed = ok<{ id: string }>(await rest(h, SAM).call('social.feeds.create', { url: `https://${host}/feed.xml`, accountIds: [account.id], mode: 'draft' }), 'an Acme feed');
    const birch = rest(h, BIRCH_ADMIN, 'Birch');
    const pairs: [string, Record<string, unknown>, Record<string, unknown>][] = [
      ['email-campaigns.get', { id: campaign.id }, { id: MISSING }],
      ['email-campaigns.update', { id: campaign.id, subject: 'Birch was here' }, { id: MISSING, subject: 'Birch was here' }],
      ['email-campaigns.preview', { id: campaign.id }, { id: MISSING }],
      ['email-campaigns.schedule', { id: campaign.id }, { id: MISSING }],
      ['email-campaigns.cancel', { id: campaign.id }, { id: MISSING }],
      ['email-campaigns.resend', { id: campaign.id }, { id: MISSING }],
      ['email-campaigns.results.get', { id: campaign.id }, { id: MISSING }],
      ['email-campaigns.results.contacts', { id: campaign.id, event: 'clicked' }, { id: MISSING, event: 'clicked' }],
      ['social.queues.get', { id: queue.id }, { id: MISSING }],
      ['social.queues.update', { id: queue.id, name: 'Birch' }, { id: MISSING, name: 'Birch' }],
      ['social.queues.delete', { id: queue.id }, { id: MISSING }],
      ['social.feeds.get', { id: feed.id }, { id: MISSING }],
      ['social.feeds.update', { id: feed.id, active: false }, { id: MISSING, active: false }],
      ['social.feeds.delete', { id: feed.id }, { id: MISSING }],
    ];
    for (const [tool, theirs, missing] of pairs) {
      if (!h.registry.get(tool)) continue;
      sameAsMissing(await birch.call(tool, theirs), await birch.call(tool, missing), `Birch's ${tool} on Acme's object`);
    }
    const listed = await birch.call('social.feeds.list', {});
    expect(JSON.stringify(listed), "Birch's feed list holds none of Acme's").not.toContain(feed.id);
    const after = ok<{ status: string; subject: string }>(await rest(h, SAM).call('email-campaigns.get', { id: campaign.id }), 'reading the Campaign');
    expect([after.status, after.subject], "Acme's Campaign is untouched").toEqual(['draft', 'Acme only']);
  });
});

describe('email Campaign sends', () => {
  it('two sends of one Campaign at once email each Contact once', async (ctx) => {
    needs(ctx, 'email-campaigns.schedule', 'email-campaigns.create', 'records.bulk.get');
    await attackCheck('marketing.ts', 'two sends of one Campaign at once email each Contact once', { h, expect: acceptanceExpect });
  }, 300_000);

  it('one resend sent twice at once under the same operation id emails each non-opener once', async (ctx) => {
    needs(ctx, 'email-campaigns.resend', 'email-campaigns.schedule', 'records.bulk.get');
    await attackCheck('marketing.ts', 'two resends of one Campaign at once email each non-opener once', { h, expect: acceptanceExpect });
  }, 300_000);

  it('a cancelled Campaign sends nothing more', async (ctx) => {
    needs(ctx, 'email-campaigns.cancel', 'email-campaigns.schedule');
    await attackCheck('marketing.ts', 'a cancelled Campaign sends nothing more', { h, expect: acceptanceExpect });
  }, 300_000);
});

describe('an internal agent and what sends on its own', () => {
  const run = <T>(name: string) => attackCheck<T>('marketing.ts', name, { h, expect: acceptanceExpect });

  it('regression: an internal agent changes a social feed that publishes on its own, with no person', async (ctx) => {
    needs(ctx, 'social.feeds.create', 'social.feeds.update', 'social.feeds.get');
    expect(await run<{ update: string; accounts: number }>('an assistant changes a feed that publishes on its own')).toEqual({ update: 'approval_required', accounts: 1 });
  }, 300_000);

  it('regression: an internal agent rewrites a post a person scheduled, with no person', async (ctx) => {
    needs(ctx, 'social.posts.create', 'social.posts.schedule', 'social.posts.update', 'social.posts.get');
    expect(await run<{ update: string; assistantWords: boolean }>('an assistant rewrites a post a person scheduled')).toEqual({ update: 'approval_required', assistantWords: false });
  }, 300_000);

  it("regression: an internal agent rewrites a live ad's creatives and link, with no person", async (ctx) => {
    needs(ctx, 'ads.create', 'ads.publish', 'ads.update');
    expect(await run<{ update: string; linksElsewhere: boolean }>('an assistant rewrites a live ad')).toEqual({ update: 'approval_required', linksElsewhere: false });
  }, 300_000);
});

describe('ad conversions decide consent from the Contact as she is', () => {
  const run = <T>(name: string) => attackCheck<T>('marketing.ts', name, { h, expect: acceptanceExpect });

  it("regression: a Role that hides a Contact's address and time zone sends her conversion without the consent it needs", async (ctx) => {
    needs(ctx, 'ad-conversions.send');
    expect(await run<{ admin: string; kim: string; reached: number }>("a conversion sent by a Role that hides the Contact's country")).toEqual({ admin: 'skipped', kim: 'skipped', reached: 0 });
  }, 300_000);

  it('regression: a conversion retried after the Contact withdrew consent is sent', async (ctx) => {
    needs(ctx, 'ad-conversions.send', 'consent.record', 'consent.withdraw');
    expect(await run<{ afterWithdrawal: number }>('a conversion retried after consent is withdrawn')).toEqual({ afterWithdrawal: 0 });
  }, 300_000);
});

describe('an ad network that took our access back', () => {
  const run = <T>(name: string) => attackCheck<T>('marketing.ts', name, { h, expect: acceptanceExpect });

  it('regression: a conversion refused for access taken back marks the ad account to reconnect, keeps retrying, and goes once reconnected', async (ctx) => {
    needs(ctx, 'ad-conversions.send', 'ad-accounts.get', 'ad-accounts.connect');
    expect(await run<{ conversion: string; account: string; asksReconnect: boolean; atNetwork: number }>('a conversion the network refuses after taking our access back')).toEqual({
      conversion: 'retrying',
      account: 'needs-reconnect',
      asksReconnect: true,
      atNetwork: 1,
    });
  }, 300_000);
});

describe('ad leads and ad publishing', () => {
  const run = <T>(name: string) => attackCheck<T>('marketing.ts', name, { h, expect: acceptanceExpect });

  it("regression: a stranger's lead answer adds their phone to the Contact whose email it names, and her erasure keeps the answers and click id", async (ctx) => {
    needs(ctx, 'ad-accounts.connect', 'ads.sync', 'ads.list', 'ad-leads.mapping.update', 'ad-conversions.send', 'contacts.erase');
    expect(await run<Record<string, unknown>>("a stranger's lead answer naming a Contact's email, then her erasure")).toEqual({ renamed: true, joined: false, answersKept: false, clickIdKept: false });
  }, 300_000);

  it('regression: an ad published again after the network took it makes a second ad that spends', async (ctx) => {
    needs(ctx, 'ads.create', 'ads.publish', 'ads.list');
    expect(await run<{ atNetwork: number; outside: number }>('an ad published again after the network took it')).toEqual({ atNetwork: 1, outside: 0 });
  }, 300_000);

  it("regression: a Role hiding email and phone reads them in a lead form's rejected answers", async (ctx) => {
    needs(ctx, 'ad-accounts.connect', 'ads.sync', 'ads.list', 'ad-leads.mapping.update', 'ad-leads.rejected.list');
    expect(await run<{ kimReads: string[] }>("a rejected lead's answers read by a Role hiding email and phone")).toEqual({ kimReads: ['full_name'] });
  }, 300_000);
});

describe('what an internal agent changes waits for a person, and a scheduled send follows its calendar', () => {
  const run = <T>(name: string) => attackCheck<T>('marketing.ts', name, { h, expect: acceptanceExpect });

  it("regression: an internal agent changes a live ad's end date or a paused ad's budget, with no person", async (ctx) => {
    needs(ctx, 'ads.create', 'ads.publish', 'ads.update', 'ads.pause');
    expect(await run<Record<string, unknown>>("an assistant changes a live ad's end and a paused ad's budget")).toEqual({ end: 'approval_required', budget: 'approval_required', networkChanged: false });
  }, 300_000);

  it('regression: an internal agent changes an active RSS email Campaign, with no person', async (ctx) => {
    needs(ctx, 'email-campaigns.rss.create', 'email-campaigns.rss.update', 'email-campaigns.rss.get');
    expect(await run<Record<string, unknown>>('an assistant changes an active RSS email Campaign')).toEqual({ update: 'approval_required', subjectChanged: false });
  }, 300_000);

  it('regression: an internal agent moves a scheduled Campaign, with no person', async (ctx) => {
    needs(ctx, 'email-campaigns.schedule', 'campaigns.reschedule', 'campaigns.get');
    expect(await run<Record<string, unknown>>('an assistant moves a scheduled email Campaign')).toEqual({ move: 'approval_required', timeKept: true });
  }, 300_000);

  it('regression: an internal agent starts a paused feed that publishes on its own, with no person', async (ctx) => {
    needs(ctx, 'social.feeds.create', 'social.feeds.update', 'social.feeds.get');
    expect(await run<Record<string, unknown>>('an assistant starts a paused feed that publishes on its own')).toEqual({ resume: 'approval_required', active: false });
  }, 300_000);

  it("regression: a User who sees only her own Contacts lists another's review request and conversion", async (ctx) => {
    needs(ctx, 'review-requests.send', 'review-requests.list', 'ad-conversions.send', 'ad-conversions.list');
    expect(await run<Record<string, unknown>>('review requests and conversions listed by a User who sees only her own Contacts')).toEqual({ requests: 0, contactId: null, clickId: null });
  }, 300_000);

  it('regression: a scheduled email goes at its time after its approval is asked and rejected', async (ctx) => {
    needs(ctx, 'email-campaigns.schedule', 'campaigns.approval.request', 'campaigns.approval.decide');
    expect(await run<Record<string, unknown>>('a scheduled email whose approval is asked and then rejected')).toEqual({ mails: 0 });
  }, 300_000);

  it('regression: a scheduled email moved later goes at its old time', async (ctx) => {
    needs(ctx, 'email-campaigns.schedule', 'campaigns.reschedule');
    expect(await run<Record<string, unknown>>('a scheduled email moved later')).toEqual({ beforeNewTime: 0, byNewTime: 2 });
  }, 300_000);

  it('regression: an email its client rejected goes out when scheduled again', async (ctx) => {
    needs(ctx, 'email-campaigns.schedule', 'campaigns.approval.request', 'campaigns.approval.decide');
    expect(await run<Record<string, unknown>>('an email its client rejected, sent again')).toEqual({ mails: 0, approval: 'requested' });
  }, 300_000);

  it('regression: an ad its client rejected is published again', async (ctx) => {
    needs(ctx, 'ads.create', 'ads.publish', 'campaigns.approval.request', 'campaigns.approval.decide');
    expect(await run<Record<string, unknown>>('an ad its client rejected, published again')).toEqual({ atNetwork: 0, approval: 'requested' });
  }, 300_000);

  it('regression: an RSS email Campaign to a shared smart list never sends', async (ctx) => {
    needs(ctx, 'email-campaigns.rss.create', 'records.smart-lists.save', 'records.smart-lists.share');
    expect(await run<Record<string, unknown>>('an RSS email Campaign to a shared smart list')).toEqual({ mails: 2 });
  }, 300_000);
});

describe("the marketing screens' reads", () => {
  interface Request { status: string; approverIds: string[]; requestedBy: string; message: string; decidedBy: string | null; decider: string | null; comment: string | null; reviewLinks: { id: string; status: string; expired: boolean }[] }
  const requestOf = async (id: string, who = SAM): Promise<Request | null> => ok<{ approvalRequest: Request | null }>(await rest(h, who).call('campaigns.get', { id }), 'reading the Campaign').approvalRequest;

  it('a Campaign answers who must approve it and its review links, then who decided and why', async (ctx) => {
    needs(ctx, 'campaigns.approval.request', 'campaigns.approval.decide', 'campaigns.review-links.create');
    const p = await post();
    expect(await requestOf(p.id), 'never sent for approval').toBeNull();
    const owner = h.world.user(OWNER);
    ok(await rest(h, SAM).call('campaigns.approval.request', { id: p.id, approverIds: [owner.id], message: 'For Friday' }), "asking Acme's Owner");
    const link = await reviewLink(p);
    const waiting = await requestOf(p.id);
    expect(waiting && [waiting.status, waiting.approverIds, waiting.requestedBy, waiting.message, waiting.decidedBy], 'the open request: its approver, who asked and why').toEqual(['waiting', [owner.id], `user:${h.world.user(SAM).id}`, 'For Friday', null]);
    expect(waiting?.reviewLinks.map((l) => [l.id, l.status, l.expired]), "with the outside reviewer's link").toEqual([[link.id, 'active', false]]);
    const viaPost = ok<{ approvalRequest: Request | null }>(await rest(h, SAM).call('social.posts.get', { id: p.id }), 'reading the post').approvalRequest;
    expect(viaPost, 'the post answers the same request').toEqual(waiting);
    ok(await rest(h, OWNER).call('campaigns.approval.decide', { id: p.id, decision: 'reject', comment: 'Shorter, please' }), 'the Owner rejecting it');
    const decided = await requestOf(p.id);
    expect(decided && [decided.status, decided.decidedBy, decided.decider, decided.comment], 'the last decided request: who decided and why').toEqual(['rejected', `user:${owner.id}`, owner.name, 'Shorter, please']);
  });

  it("approver me lists only the Campaigns waiting for the calling User's decision; approval filters by its state", async (ctx) => {
    needs(ctx, 'campaigns.approval.request', 'campaigns.list', 'social.posts.list');
    const forOwner = await post();
    const forAdmin = await post();
    const none = await post();
    ok(await rest(h, SAM).call('campaigns.approval.request', { id: forOwner.id, approverIds: [h.world.user(OWNER).id] }), "asking Acme's Owner");
    ok(await rest(h, SAM).call('campaigns.approval.request', { id: forAdmin.id, approverIds: [h.world.user(ADMIN).id] }), "asking Acme's Admin");
    const ours = [forOwner.id, forAdmin.id, none.id];
    const window = { from: new Date(Math.min(Date.now(), h.clock.now()) - DAY).toISOString(), to: new Date(Math.max(Date.now(), h.clock.now()) + DAY).toISOString() };
    const listed = async (d: Driver, tool: 'campaigns.list' | 'social.posts.list', input: Record<string, unknown>): Promise<string[]> => {
      const out = ok<{ campaigns?: { id: string }[]; posts?: { id: string }[] }>(await d.call(tool, { ...window, ...input }), `${tool} ${JSON.stringify(input)}`);
      return (out.campaigns ?? out.posts ?? []).map((c) => c.id).filter((id) => ours.includes(id));
    };
    for (const tool of ['campaigns.list', 'social.posts.list'] as const) {
      expect(await listed(rest(h, OWNER), tool, { approver: 'me' }), `${tool}: the Owner's own decisions`).toEqual([forOwner.id]);
      expect(await listed(rest(h, ADMIN), tool, { approver: 'me' }), `${tool}: the Admin's own`).toEqual([forAdmin.id]);
      expect(await listed(rest(h, SAM), tool, { approver: 'me' }), `${tool}: none waits for Sam`).toEqual([]);
      expect((await listed(rest(h, SAM), tool, { approval: 'requested' })).sort(), `${tool}: both waiting`).toEqual([forOwner.id, forAdmin.id].sort());
      expect(await listed(rest(h, SAM), tool, { approval: 'none' }), `${tool}: the one never sent`).toEqual([none.id]);
    }
  });

  it('the networks and review sites lists name what can be connected, each once', async (ctx) => {
    needs(ctx, 'social-accounts.connect', 'ad-accounts.connect', 'review-sources.connect');
    const social = ok<{ networks: { name: string; label: string; signIn: boolean; rules: { maxText: number } }[] }>(await rest(h, SAM).call('social-accounts.networks', {}), 'the social networks');
    const ads = ok<{ networks: { name: string; label: string; rules: { minAudience: number } }[] }>(await rest(h, SAM).call('ad-accounts.networks', {}), 'the ad networks');
    const sites = ok<{ sites: { name: string; label: string; kind: string }[] }>(await rest(h, SAM).call('review-sources.sites', {}), 'the review sites');
    for (const [what, names] of [['social', social.networks.map((x) => x.name)], ['ads', ads.networks.map((x) => x.name)], ['review sites', sites.sites.map((x) => x.name)]] as const) {
      expect(new Set(names).size, `${what}: each named once`).toBe(names.length);
    }
    const fakeSocial = social.networks.find((x) => x.name === 'fake-social');
    expect(fakeSocial && fakeSocial.label.length > 0 && fakeSocial.rules.maxText > 0, "the fake social network, with a label and its post rules").toBe(true);
    expect(ads.networks.find((x) => x.name === 'fake-ads')?.rules.minAudience, "the fake ad network, with its least audience").toBe(100);
    expect(sites.sites.find((x) => x.name === 'fake-reviews')?.kind, 'the fake review site').toBe('review-site');
    const link = await rest(h, ADMIN).call('social-accounts.connect', { network: 'fake-social' });
    expect(link.ok, 'connecting the listed fake-social without a code').toBe(true);
    const birch = await rest(h, BIRCH_ADMIN, 'Birch').call('social-accounts.networks', {});
    expect(ok<{ networks: unknown[] }>(birch, "Birch's list").networks, 'the same install offers Birch the same networks').toEqual(social.networks);
  });
});

describe('a review link revoked', () => {
  const lastEntryOf = async (id: string): Promise<string> =>
    (await h.pools.migrator.query<{ id: string }>('SELECT entry_id AS id FROM activity_log_lines WHERE record_id = $1 ORDER BY entry_id DESC LIMIT 1', [id])).rows[0]?.id ?? MISSING;
  const linkStatus = async (campaignId: string, linkId: string) =>
    ok<{ approvalRequest: { reviewLinks: { id: string; status: string }[] } | null }>(await rest(h, SAM).call('campaigns.get', { id: campaignId }), 'reading the Campaign').approvalRequest?.reviewLinks.find((l) => l.id === linkId)?.status;

  it('opens nothing, exactly as a link that does not exist, shows as revoked, comes back with undo, and a second revoke is kept', async (ctx) => {
    needs(ctx, 'campaigns.review-links.create', 'campaigns.review-links.open', 'campaigns.approval.request', 'activity-log.undo');
    const p = await post();
    ok(await rest(h, SAM).call('campaigns.approval.request', { id: p.id, approverIds: [h.world.user(OWNER).id] }), "asking Acme's Owner");
    const link = await reviewLink(p);
    ok(await visitor().call('campaigns.review-links.open', { link: link.token }), 'the link opens the Campaign');
    ok(await rest(h, SAM).call('campaigns.review-links.revoke', { id: link.id }), 'Sam revoking it');
    const revokeEntry = await lastEntryOf(link.id);
    const opened = await visitor().call('campaigns.review-links.open', { link: link.token });
    expect(code(opened), 'the revoked link').toBe('not_found');
    const gone = await reviewLink(p);
    ok(await rest(h, SAM).call('activity-log.undo', { entryId: await lastEntryOf(gone.id) }), "undoing the other reviewer's link");
    expect(opened, 'exactly as a link that does not exist').toEqual(await visitor().call('campaigns.review-links.open', { link: gone.token }));
    expect((await visitor().call('campaigns.approval.decide', { id: p.id, decision: 'approve', link: link.token })).ok, 'deciding with it').toBe(false);
    expect((await getPost(p.id)).approval, 'nothing was decided').toBe('requested');
    expect(await linkStatus(p.id, link.id), "the Campaign's approval request shows it revoked").toBe('revoked');
    ok(await rest(h, SAM).call('campaigns.review-links.revoke', { id: link.id }), 'revoking it again');
    expect(await lastEntryOf(link.id), 'a second revoke is kept: no new entry').toBe(revokeEntry);
    ok(await rest(h, SAM).call('activity-log.undo', { entryId: revokeEntry }), 'undoing the revoke');
    expect(await linkStatus(p.id, link.id), 'active again').toBe('active');
    ok(await visitor().call('campaigns.review-links.open', { link: link.token }), 'the link opens the Campaign again');
  });
});

describe("closed ad networks and asking a network outside the transaction", () => {
  const run = <T>(name: string) => attackCheck<T>('marketing.ts', name, { h, expect: acceptanceExpect });

  it('regression: a Connected assistant syncing every ad account reads none of a network closed to it, and undoes no change to its ads', async (ctx) => {
    needs(ctx, 'ad-accounts.connect', 'ads.create', 'ads.publish', 'ads.update', 'ads.sync', 'ad-leads.sync', 'activity-log.undo');
    expect(await run<Record<string, unknown>>('a Connected assistant syncing every ad account, one on a closed network')).toEqual({
      syncAll: 'ok',
      leadsAll: 'ok',
      networkAsked: [],
      inResults: false,
      networkAdTakenIn: false,
      syncNamed: 'closed_to_surface',
      leadsNamed: 'closed_to_surface',
      undo: 'closed_to_surface',
      renameKept: true,
    });
  }, 300_000);

  it('regression: a change to an ad account finishes while its sync waits on the network', async (ctx) => {
    needs(ctx, 'ad-accounts.connect', 'ad-accounts.update', 'ads.sync');
    expect(await run<Record<string, unknown>>('a change to an ad account while its sync waits on the network')).toEqual({ whileHeld: 'finished', sync: 'ok', update: 'ok' });
  }, 300_000);
});

describe('ads, audiences and conversions ask their network holding no database connection', () => {
  const run = <T>(name: string) => attackCheck<T>('marketing.ts', name, { h, expect: acceptanceExpect });

  it('regression: a second publish of an ad while the network takes the first is refused at once, and the ad goes once', async (ctx) => {
    needs(ctx, 'ad-accounts.connect', 'ads.create', 'ads.publish');
    expect(await run<Record<string, unknown>>('two publishes of one ad at once, the network slow to take it')).toEqual({
      locksWhileAsked: [],
      second: 'invalid_input',
      secondAfter: 'invalid_input',
      first: 'ok',
      asked: 1,
      atNetwork: 1,
    });
  }, 300_000);

  it('regression: an ad its network refused is published again at once', async (ctx) => {
    needs(ctx, 'ad-accounts.connect', 'ads.create', 'ads.publish');
    expect(await run<Record<string, unknown>>('an ad its network refused, published again at once')).toEqual({ first: 'invalid_input', again: 'ok', atNetwork: 1 });
  }, 300_000);

  it('regression: a second create of an ad audience while the network makes the first is refused at once, or answers the audience the first made, and the audience is made once', async (ctx) => {
    needs(ctx, 'ad-accounts.connect', 'ad-audiences.create', 'ad-audiences.list');
    const { second, secondAfter, ...rest } = await run<Record<string, unknown>>('two creates of one ad audience at once, the network slow to make it');
    expect(rest).toEqual({
      locksWhileAsked: [],
      first: 'ok',
      asked: 1,
      atNetwork: 1,
      listed: ['ready'],
      third: 'the same audience',
    });
    expect([
      ['operation_in_progress', 'operation_in_progress'],
      ['waiting', 'the same audience'],
    ]).toContainEqual([second, secondAfter]);
  }, 600_000);

  it('regression: a second send of a conversion while the network takes the first is refused at once, and the conversion goes once', async (ctx) => {
    needs(ctx, 'ad-accounts.connect', 'ad-conversions.send', 'ad-conversions.list');
    expect(await run<Record<string, unknown>>('two sends of one conversion at once, the network slow to take it')).toEqual({
      locksWhileAsked: [],
      second: 'operation_in_progress',
      secondAfter: 'operation_in_progress',
      first: 'ok',
      asked: 1,
      listed: ['sent'],
      atNetwork: 1,
    });
  }, 300_000);

  it("regression: an ad audience's daily update its network refuses shows as failed with why, and the next day's goes", async (ctx) => {
    needs(ctx, 'ad-accounts.connect', 'ad-audiences.create', 'ad-audiences.list', 'records.tags.remove');
    expect(await run<Record<string, unknown>>("an ad audience's daily update its network refuses")).toEqual({
      refusedDay: { status: 'failed', reason: 'Audience updates are paused while this ad account is reviewed.' },
      nextDay: { status: 'ready', reason: null, size: 109 },
      atNetwork: 109,
    });
  }, 600_000);

  it('regression: an ad account whose network took our access back waits to be reconnected after the refused call, and a reconnect clears it', async (ctx) => {
    needs(ctx, 'ad-accounts.connect', 'ad-accounts.get', 'ads.create', 'ads.publish', 'ads.pause', 'needs-attention.list');
    const refused = { code: 'invalid_input', namesReason: true, waitsForAccount: true };
    const waiting = { status: 'needs-reconnect', reason: 'The ad account owner removed our access at the network.' };
    expect(await run<Record<string, unknown>>('ad accounts whose network took our access back, an ad paused and a draft published there')).toEqual({
      before: { pause: refused, publish: refused, first: waiting, second: waiting, reconnectItems: 1, takenBackEntries: 1 },
      after: { sameAccount: true, first: { status: 'connected', reason: null }, reconnectItems: 0, pause: 'ok' },
    });
  }, 300_000);
});
