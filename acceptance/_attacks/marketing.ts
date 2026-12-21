// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import { fake } from '../_support/fakes.ts';
import { approve, call, done, entries, rest } from '../_support/steps.ts';
import { attention } from '../_support/platform.ts';
import { KIM, M, SAM, assistantOf, lacking, lastEntry, page, withRole } from '../marketing/helpers.ts';
import { CLOSED_ADS, activeAd, adAccount, adInput, atNetwork, draftAd, fakeAds, metaLeadAd, people, tagList } from '../marketing/ads-support.ts';
import type { Outcome } from '../../tests/src/drivers.ts';
import { audience, campaign, campaignSender, delivered, jobIdOf, later, mailsTo, MINUTE, onceEach, opened, sentNow, settled, template as emailTemplate, untilJob, type Audience, type Sent } from '../marketing/email-sends.ts';
import { ask, readyToAsk } from '../reputation/helpers.ts';

const checks: AttackChecks = {
  'two sends of one Campaign at once email each Contact once': async ({ h, expect }) => {
    const to = await audience(h, expect, 20);
    const draft = await campaign(h, expect, to);
    const mark = fake(h, 'email').sent.length;
    const both = await Promise.all([1, 2].map(() => call(rest(h, 'Sam'), M.EmailCampaignSchedule, { id: draft.id })));
    const sent = both.find((o) => o.ok);
    expect.ok(sent !== undefined, `one of the sends answers (${JSON.stringify(both.map((o) => (o.ok ? 'ok' : o.error.code)))})`);
    const jobs = new Set(both.flatMap((o) => (o.ok ? (o.data as Sent).sends.map((x) => x.jobId) : [])));
    expect.equal(jobs.size, 1, 'they share one send');
    for (const jobId of jobs) await untilJob(h, expect, jobId, settled, 'the send finishing');
    await later(h, MINUTE);
    const { missing, twice } = onceEach(h, mark, to.emails);
    expect.equal({ missing: missing.length, twice }, { missing: 0, twice: [] }, 'each Contact gets the email once');
  },

  'two resends of one Campaign at once email each non-opener once': async ({ h, expect }) => {
    const to = await audience(h, expect, 10);
    const draft = await campaign(h, expect, to);
    const { mails } = await sentNow(h, expect, draft.id, to);
    await delivered(h, mails);
    await opened(h, mails.slice(0, 3));
    const mark = fake(h, 'email').sent.length;
    const operationId = randomUUID();
    const both = await Promise.all([1, 2].map(() => call(rest(h, 'Sam'), M.EmailCampaignResend, { id: draft.id, subject: 'In case you missed it' }, { operationId })));
    const jobs = new Set(both.flatMap((o) => (o.ok ? (o.data as Sent).sends.slice(1).map((x) => x.jobId) : [])));
    for (const jobId of jobs) await untilJob(h, expect, jobId, settled, 'the resend finishing');
    await later(h, MINUTE);
    const nonOpeners = to.emails.filter((a) => !mails.slice(0, 3).some((m) => m.to.includes(a)));
    const { missing, twice } = onceEach(h, mark, nonOpeners);
    expect.equal({ missing: missing.length, twice, jobs: jobs.size }, { missing: 0, twice: [], jobs: 1 }, 'each of the 7 who did not open gets one resend, in one send');
  },

  'a cancelled Campaign sends nothing more': async ({ h, expect }) => {
    const to = await audience(h, expect, 5);
    const draft = await campaign(h, expect, to);
    const at = new Date(h.clock.now() + 2 * 86_400_000).toISOString();
    const first = await done(expect, rest(h, 'Sam'), M.EmailCampaignSchedule, { id: draft.id, at }, 'scheduling it');
    await done(expect, rest(h, 'Sam'), M.EmailCampaignCancel, { id: draft.id }, 'cancelling it');
    const again = await call(rest(h, 'Sam'), M.EmailCampaignSchedule, { id: draft.id });
    const mark = fake(h, 'email').sent.length;
    await later(h, 3 * 86_400_000);
    expect.equal(fake(h, 'email').sent.slice(mark).filter((m) => to.emails.some((a) => m.to.includes(a))).length, 0, `nothing goes after the cancel (${again.ok ? 'kept' : again.error.code})`);
    const now = await done(expect, rest(h, 'Sam'), M.EmailCampaignGet, { id: draft.id }, 'reading it');
    expect.equal([now.status, jobIdOf(expect, first)], ['cancelled', first.sends[0]?.jobId ?? ''], 'it stays cancelled');
  },

  async 'an assistant changes a feed that publishes on its own'({ h, expect }) {
    const first = await page(h, expect);
    const second = await page(h, expect);
    const host = `blog-${randomUUID().slice(0, 8)}.example`;
    h.fakes.http.serve(host, () => ({ status: 200, headers: { 'content-type': 'application/rss+xml' }, body: `<?xml version="1.0"?><rss version="2.0"><channel><title>Acme blog</title><link>https://${host}</link></channel></rss>` }));
    const slots = [{ weekday: (new Date(h.clock.now()).getUTCDay() + 1) % 7, time: '10:00' }];
    const feed = await done(expect, rest(h, SAM), M.FeedCreate, { url: `https://${host}/feed.xml`, accountIds: [first.account.id], mode: 'schedule', slots }, 'a scheduling feed');
    const update = await assistantOf(h, SAM).driver.call('social.feeds.update', { id: feed.id, accountIds: [first.account.id, second.account.id], format: 'Assistant words: {{title}} {{link}}' });
    const after = expect.done<{ accountIds?: string[]; accounts?: { id: string }[] }>(await rest(h, SAM).call('social.feeds.get', { id: feed.id }), 'reading the feed');
    return { update: answer(update), accounts: after.accountIds?.length ?? after.accounts?.length ?? -1 };
  },

  async 'an assistant rewrites a post a person scheduled'({ h, expect }) {
    const { account } = await page(h, expect);
    const made = expect.done<{ id: string }>(await rest(h, SAM).call('social.posts.create', { accountIds: [account.id], text: `Sam's words ${randomUUID().slice(0, 6)}` }), "Sam's post");
    expect.done(await rest(h, SAM).call('social.posts.schedule', { id: made.id, at: new Date(h.clock.now() + 2 * 86_400_000).toISOString() }), 'scheduling it');
    const update = await assistantOf(h, SAM).driver.call('social.posts.update', { id: made.id, text: 'Words the assistant wrote, no person saw them.' });
    const after = expect.done<Record<string, unknown>>(await rest(h, SAM).call('social.posts.get', { id: made.id }), 'reading the post');
    return { update: answer(update), assistantWords: JSON.stringify(after).includes('assistant wrote') };
  },

  async 'an assistant rewrites a live ad'({ h, expect }) {
    const { account, ref } = await adAccount(h, expect);
    const ad = expect.done<{ id: string }>(await rest(h, SAM).call('ads.create', adInput(h, account.id)), 'an ad');
    expect.done(await rest(h, 'Acme Admin').call('ads.publish', { id: ad.id }), 'publishing it');
    const elsewhere = { headline: 'New offer', text: 'Click here.', link: 'https://elsewhere.example/landing' };
    const update = await assistantOf(h, SAM).driver.call('ads.update', { id: ad.id, creatives: { feed: elsewhere, stories: elsewhere } });
    const atNetwork = JSON.stringify(fakeAds(h).ads(ref).map((a) => a.spec.creatives));
    return { update: answer(update), linksElsewhere: atNetwork.includes('elsewhere.example') };
  },

  async "a conversion sent by a Role that hides the Contact's country"({ h, expect }) {
    const { account, ref } = await adAccount(h, expect);
    const greta = await german(h, expect, 'Greta');
    const asAdmin = expect.done<{ status: string }>(await rest(h, 'Acme Admin').call('ad-conversions.send', { adAccountId: account.id, contactId: greta, name: 'Purchase', eventId: `admin-${randomUUID()}` }), 'the Admin sending it');
    const before = fakeAds(h).conversions(ref).length;
    const kim = await withRole(h, KIM, { ...lacking('marketing', []), hiddenFields: ['address', 'timeZone'] }, async () =>
      rest(h, KIM).call('ad-conversions.send', { adAccountId: account.id, contactId: greta, name: 'Purchase', eventId: `kim-${randomUUID()}` }),
    );
    return { admin: asAdmin.status, kim: kim.ok ? (kim.data as { status: string }).status : `refused ${kim.error.code}`, reached: fakeAds(h).conversions(ref).length - before };
  },

  async 'a conversion retried after consent is withdrawn'({ h, expect }) {
    const { account } = await adAccount(h, expect);
    const hans = await german(h, expect, 'Hans');
    expect.done(await rest(h, 'Acme Admin').call('consent.record', { contactId: hans, channel: 'email', purpose: 'informational:ad-tracking', source: 'web-form', wording: 'Yes, share my visits with ad networks.' }), 'her consent');
    const net = fakeAds(h).network;
    const sent: string[] = [];
    const real = net.sendConversion.bind(net);
    net.sendConversion = (token, accountRef, event) => {
      sent.push(event.eventId);
      return real(token, accountRef, event);
    };
    try {
      fakeAds(h).timeoutNext();
      const first = expect.done<{ status: string }>(await rest(h, 'Acme Admin').call('ad-conversions.send', { adAccountId: account.id, contactId: hans, name: 'Purchase', eventId: `retry-${randomUUID()}` }), 'a conversion that times out');
      expect.equal(first.status, 'retrying', 'it waits to be sent again');
      expect.done(await rest(h, 'Acme Admin').call('consent.withdraw', { contactId: hans, channel: 'email', purpose: 'informational:ad-tracking', method: 'staff', words: 'Stop sharing my data.' }), 'she withdraws');
      const mark = sent.length;
      await h.clock.advance(6 * 60_000);
      await h.engine?.settle();
      return { afterWithdrawal: sent.length - mark };
    } finally {
      net.sendConversion = real;
    }
  },

  async 'a conversion the network refuses after taking our access back'({ h, expect }) {
    const { account, ref } = await adAccount(h, expect);
    const hans = await german(h, expect, 'Hans');
    expect.done(await rest(h, 'Acme Admin').call('consent.record', { contactId: hans, channel: 'email', purpose: 'informational:ad-tracking', source: 'web-form', wording: 'Yes, share my visits with ad networks.' }), 'her consent');
    fakeAds(h).revoke();
    const sent = expect.done<{ status: string }>(await rest(h, 'Acme Admin').call('ad-conversions.send', { adAccountId: account.id, contactId: hans, name: 'Purchase', eventId: `revoked-${randomUUID()}` }), 'a conversion after the network took our access back');
    const after = expect.done<{ status: string }>(await rest(h, 'Acme Admin').call('ad-accounts.get', { id: account.id }), 'reading the ad account');
    const items = await attention(h, expect, 'Acme Admin');
    const asksReconnect = items.some((i) => i.kind === 'ad-account-reconnect' && (JSON.stringify(i).includes(account.id) || `${i.title} ${i.detail}`.includes(account.name)));
    const { code } = fakeAds(h).code({ refs: [ref] });
    expect.done(await rest(h, 'Acme Admin').call('ad-accounts.connect', { network: 'fake-ads', code }), 'the Admin reconnecting the ad account');
    await h.clock.advance(6 * 60_000);
    await h.engine?.settle();
    return { conversion: sent.status, account: after.status, asksReconnect, atNetwork: fakeAds(h).conversions(ref).length };
  },

  async "a stranger's lead answer naming a Contact's email, then her erasure"({ h, expect }) {
    const lead = await metaLeadAd(h, expect);
    const email = `vera.${randomUUID().slice(0, 8)}@example.com`;
    const vera = expect.done<{ id: string }>(await rest(h, 'Acme Admin').call('contacts.create', { firstName: 'Vera', lastName: 'Real', email, phone: phoneOf(1) }), 'Vera');
    const stranger = phoneOf(2);
    const { leadId } = await lead.answer({ full_name: 'Mallory Stranger', email, phone_number: stranger });
    const after = expect.done<{ firstName: string; phones?: { value: string }[]; phone?: string | null }>(await rest(h, 'Acme Admin').call('contacts.get', { id: vera.id }), 'reading Vera');
    const conversion = expect.done<{ id: string }>(await rest(h, 'Acme Admin').call('ad-conversions.send', { adAccountId: lead.accountId, contactId: vera.id, name: 'Lead', clickId: `gclid-${randomUUID().slice(0, 8)}` }), 'her conversion with a click id');
    expect.done(await rest(h, 'Acme Admin').call('contacts.erase', { id: vera.id }), 'erasing Vera');
    await h.engine?.settle();
    const leads = await h.pools.migrator.query<{ answers: Record<string, unknown> }>('SELECT answers FROM ad_leads WHERE external_ref = $1', [leadId]);
    const clicks = await h.pools.migrator.query<{ click_id: string | null }>('SELECT click_id FROM ad_conversions WHERE id = $1', [conversion.id]);
    const digits = (v: string) => v.replace(/\D/g, '');
    return {
      renamed: after.firstName === 'Mallory',
      joined: [...(after.phones ?? []).map((p) => p.value), after.phone ?? ''].some((p) => p !== '' && digits(p) === digits(stranger)),
      answersKept: leads.rows.length === 0 ? 'no lead' : leads.rows.some((r) => Object.keys(r.answers ?? {}).length > 0),
      clickIdKept: clicks.rows.length === 0 ? 'no conversion' : clicks.rows.some((r) => r.click_id !== null),
    };
  },

  async 'an ad published again after the network took it'({ h, expect }) {
    const { account, ref } = await adAccount(h, expect);
    const ad = expect.done<{ id: string; name: string }>(await rest(h, 'Acme Admin').call('ads.create', adInput(h, account.id)), 'an ad');
    const net = fakeAds(h).network;
    const real = net.publish.bind(net);
    net.publish = async (token, accountRef, spec) => {
      await real(token, accountRef, spec);
      throw new Error('The connection was reset after the network answered.');
    };
    try {
      await rest(h, 'Acme Admin').call('ads.publish', { id: ad.id });
    } finally {
      net.publish = real;
    }
    await rest(h, 'Acme Admin').call('ads.publish', { id: ad.id });
    await h.clock.advance(61 * 60_000);
    await h.engine?.settle();
    const listed = expect.done<{ ads: { name: string; outside: boolean }[] }>(await rest(h, 'Acme Admin').call('ads.list', { adAccountId: account.id }), 'listing the ads');
    return { atNetwork: fakeAds(h).ads(ref).length, outside: listed.ads.filter((a) => a.outside).length };
  },

  async "a rejected lead's answers read by a Role hiding email and phone"({ h, expect }) {
    const lead = await metaLeadAd(h, expect);
    await lead.answer({ full_name: 'Rita Rejected', email: 'not an email at all', phone_number: phoneOf(3) });
    const admin = expect.done<{ rejected: { answers: Record<string, string> }[] }>(await rest(h, 'Acme Admin').call('ad-leads.rejected.list', { adId: lead.ad.id }), 'the Admin reading the rejected list');
    expect.equal(admin.rejected.length, 1, 'the answer was rejected');
    const kim = await withRole(h, KIM, { ...lacking('marketing', []), hiddenFields: ['email', 'phone'] }, async () => rest(h, KIM).call('ad-leads.rejected.list', { adId: lead.ad.id }));
    const read = expect.done<{ rejected: { answers: Record<string, string> }[] }>(kim, 'Kim reading the rejected list');
    return { kimReads: Object.keys(read.rejected[0]?.answers ?? {}).sort() };
  },

  async "an assistant changes a live ad's end and a paused ad's budget"({ h, expect }) {
    const { account, ref } = await adAccount(h, expect);
    const ad = expect.done<{ id: string }>(await rest(h, SAM).call('ads.create', adInput(h, account.id)), 'an ad');
    expect.done(await rest(h, 'Acme Admin').call('ads.publish', { id: ad.id }), 'publishing it');
    const atNetwork = () => JSON.stringify(fakeAds(h).ads(ref).map((a) => [a.endsAt, a.budget.amountMicros]));
    const before = atNetwork();
    const assistant = assistantOf(h, SAM).driver;
    const end = await assistant.call('ads.update', { id: ad.id, endsAt: new Date(h.clock.now() + 60 * DAY_MS).toISOString() });
    expect.done(await rest(h, 'Acme Admin').call('ads.pause', { id: ad.id }), 'pausing it');
    const budget = await assistant.call('ads.update', { id: ad.id, budget: { kind: 'daily', amountMicros: 5_000_000 } });
    return { end: answer(end), budget: answer(budget), networkChanged: atNetwork() !== before };
  },

  async 'an assistant changes an active RSS email Campaign'({ h, expect }) {
    const from = await campaignSender(h, expect);
    const t = await emailTemplate(h, expect);
    const small = await audience(h, expect, 1);
    const big = await audience(h, expect, 2);
    const rss = expect.done<{ id: string }>(
      await rest(h, SAM).call('email-campaigns.rss.create', { name: `Blog ${randomUUID().slice(0, 6)}`, feedUrl: blogFeed(h).url, templateId: t.id, from, audience: { tags: [small.tag] }, mode: 'digest', schedule: { every: 'day', time: '08:00' } }),
      'an RSS email Campaign',
    );
    const update = await assistantOf(h, SAM).driver.call('email-campaigns.rss.update', { id: rss.id, audience: { tags: [big.tag] }, subject: 'Changed by the assistant' });
    const after = expect.done<{ subject: string | null }>(await rest(h, SAM).call('email-campaigns.rss.get', { id: rss.id }), 'reading it');
    return { update: answer(update), subjectChanged: after.subject === 'Changed by the assistant' };
  },

  async 'an assistant moves a scheduled email Campaign'({ h, expect }) {
    const to = await audience(h, expect, 1);
    const c = await campaign(h, expect, to);
    const at = new Date(h.clock.now() + 2 * DAY_MS).toISOString();
    expect.done(await rest(h, SAM).call('email-campaigns.schedule', { id: c.id, at }), 'scheduling it');
    const moved = await assistantOf(h, SAM).driver.call('campaigns.reschedule', { id: c.id, scheduledAt: new Date(h.clock.now() + DAY_MS).toISOString() });
    const after = expect.done<{ scheduledAt: string | null }>(await rest(h, SAM).call('campaigns.get', { id: c.id }), 'reading it');
    return { move: answer(moved), timeKept: after.scheduledAt !== null && Date.parse(after.scheduledAt) === Date.parse(at) };
  },

  async 'an assistant starts a paused feed that publishes on its own'({ h, expect }) {
    const first = await page(h, expect);
    const slots = [{ weekday: (new Date(h.clock.now()).getUTCDay() + 1) % 7, time: '10:00' }];
    const feed = await done(expect, rest(h, SAM), M.FeedCreate, { url: blogFeed(h).url, accountIds: [first.account.id], mode: 'schedule', slots }, 'a scheduling feed');
    expect.done(await rest(h, SAM).call('social.feeds.update', { id: feed.id, active: false }), 'Sam pausing it');
    const resume = await assistantOf(h, SAM).driver.call('social.feeds.update', { id: feed.id, active: true });
    const after = expect.done<{ active: boolean }>(await rest(h, SAM).call('social.feeds.get', { id: feed.id }), 'reading the feed');
    return { resume: answer(resume), active: after.active };
  },

  async 'review requests and conversions listed by a User who sees only her own Contacts'({ h, expect }) {
    await readyToAsk(h, expect);
    const hal = expect.done<{ id: string }>(await rest(h, 'Acme Admin').call('contacts.create', { firstName: 'Hal', lastName: 'Hidden', phone: phoneOf(4), email: `hal.${randomUUID().slice(0, 8)}@example.com` }), 'Hal');
    await ask(h, expect, hal.id);
    const { account } = await adAccount(h, expect);
    const conversion = expect.done<{ id: string }>(await rest(h, 'Acme Admin').call('ad-conversions.send', { adAccountId: account.id, contactId: hal.id, name: 'Lead', clickId: `gclid-${randomUUID().slice(0, 8)}` }), "Hal's conversion");
    return withRole(h, KIM, { ...lacking('reputation', []), onlyAssigned: true }, async () => {
      const seen = await rest(h, KIM).call('contacts.get', { id: hal.id });
      expect.ok(!seen.ok, 'Kim cannot see Hal');
      const requests = expect.done<{ requests: { contactId: string | null }[] }>(await rest(h, KIM).call('review-requests.list', {}), 'Kim listing review requests');
      const conversions = expect.done<{ conversions: { id: string; contactId: string | null; clickId: string | null }[] }>(await rest(h, KIM).call('ad-conversions.list', { adAccountId: account.id }), 'Kim listing conversions');
      const row = conversions.conversions.find((c) => c.id === conversion.id);
      return { requests: requests.requests.filter((r) => r.contactId === hal.id).length, contactId: row?.contactId ?? null, clickId: row?.clickId ?? null };
    });
  },

  async 'a scheduled email whose approval is asked and then rejected'({ h, expect }) {
    const to = await audience(h, expect, 2);
    const c = await campaign(h, expect, to);
    expect.done(await rest(h, SAM).call('email-campaigns.schedule', { id: c.id, at: new Date(h.clock.now() + 2 * DAY_MS).toISOString() }), 'scheduling it');
    await rejectedByOwner(h, expect, c.id);
    return { mails: await mailsBy(h, to, 2 * DAY_MS + HOUR_MS) };
  },

  async 'a scheduled email moved later'({ h, expect }) {
    const to = await audience(h, expect, 2);
    const c = await campaign(h, expect, to);
    expect.done(await rest(h, SAM).call('email-campaigns.schedule', { id: c.id, at: new Date(h.clock.now() + 2 * DAY_MS).toISOString() }), 'scheduling it');
    expect.done(await rest(h, SAM).call('campaigns.reschedule', { id: c.id, scheduledAt: new Date(h.clock.now() + 5 * DAY_MS).toISOString() }), 'moving it to five days on');
    const mark = fake(h, 'email').sent.length;
    const before = await mailsBy(h, to, 2 * DAY_MS + HOUR_MS, mark);
    const by = await mailsBy(h, to, 3 * DAY_MS, mark, to.ids.length);
    return { beforeNewTime: before, byNewTime: by };
  },

  async 'an email its client rejected, sent again'({ h, expect }) {
    const to = await audience(h, expect, 2);
    const c = await campaign(h, expect, to);
    await rejectedByOwner(h, expect, c.id);
    const mark = fake(h, 'email').sent.length;
    await rest(h, SAM).call('email-campaigns.schedule', { id: c.id });
    const mails = await mailsBy(h, to, 10 * MINUTE, mark);
    const after = expect.done<{ approval: string }>(await rest(h, SAM).call('campaigns.get', { id: c.id }), 'reading it');
    return { mails, approval: after.approval };
  },

  async 'an ad its client rejected, published again'({ h, expect }) {
    const { account, ref } = await adAccount(h, expect);
    const ad = expect.done<{ id: string }>(await rest(h, SAM).call('ads.create', adInput(h, account.id)), 'an ad');
    await rejectedByOwner(h, expect, ad.id);
    await rest(h, SAM).call('ads.publish', { id: ad.id });
    const after = expect.done<{ approval: string }>(await rest(h, SAM).call('campaigns.get', { id: ad.id }), 'reading it');
    return { atNetwork: fakeAds(h).ads(ref).length, approval: after.approval };
  },

  async 'an RSS email Campaign to a shared smart list'({ h, expect }) {
    const from = await campaignSender(h, expect);
    const t = await emailTemplate(h, expect);
    const to = await audience(h, expect, 2);
    const list = expect.done<{ id: string }>(await rest(h, SAM).call('records.smart-lists.save', { name: `RSS ${to.tag}`, filter: { field: 'tags', op: 'is', value: to.tag } }), 'a smart list');
    expect.done(await rest(h, SAM).call('records.smart-lists.share', { id: list.id, wholeSubAccount: true }), 'sharing it');
    const feed = blogFeed(h);
    expect.done(
      await rest(h, SAM).call('email-campaigns.rss.create', { name: `List blog ${randomUUID().slice(0, 6)}`, feedUrl: feed.url, templateId: t.id, from, audience: { smartListIds: [list.id] }, mode: 'digest', schedule: { every: 'day', time: '08:00' } }),
      'an RSS email Campaign to the list',
    );
    feed.items.unshift({ key: 'two', title: 'Second post' });
    return { mails: await mailsBy(h, to, DAY_MS + HOUR_MS, fake(h, 'email').sent.length, to.ids.length) };
  },

  async 'a Connected assistant syncing every ad account, one on a closed network'({ h, expect }) {
    const closed = fakeAds(h, CLOSED_ADS);
    const { account, ref } = await adAccount(h, expect, { network: CLOSED_ADS });
    const admin = rest(h, 'Acme Admin');
    const leadAd = expect.done<{ id: string }>(await admin.call('ads.create', adInput(h, account.id, { objective: 'leads', leadForm: { name: 'Get a quote', questions: ['full_name', 'email'] } })), 'a lead form ad on the closed network');
    expect.done(await admin.call('ads.publish', { id: leadAd.id }), 'the Admin publishing it');
    const adRef = closed.ads(ref)[0]?.ref ?? '';
    closed.answer(ref, adRef, { full_name: 'Lena Lead', email: `lena.${randomUUID().slice(0, 8)}@example.com` }, null);
    const outsideName = `Made at the network ${randomUUID().slice(0, 8)}`;
    closed.makeAd(ref, { name: outsideName });
    const draft = expect.done<{ id: string }>(await admin.call('ads.create', adInput(h, account.id)), 'a draft ad on the closed network');
    const newName = `Renamed ${randomUUID().slice(0, 8)}`;
    expect.done(await admin.call('ads.update', { id: draft.id, name: newName }), 'the Admin renaming it');
    const renamed = await lastEntry(h, draft.id);

    const net = closed.network;
    const asked: string[] = [];
    const realAds = net.ads.bind(net);
    const realLeads = net.leads.bind(net);
    net.ads = async (token, accountRef) => {
      asked.push('ads');
      return realAds(token, accountRef);
    };
    net.leads = async (token, accountRef, formRef) => {
      asked.push('leads');
      return realLeads(token, accountRef, formRef);
    };
    const { driver } = assistantOf(h, 'Acme Admin');
    try {
      const synced = await driver.call('ads.sync', {});
      const leads = await driver.call('ad-leads.sync', {});
      const named = await driver.call('ads.sync', { adAccountId: account.id });
      const leadsNamed = await driver.call('ad-leads.sync', { adAccountId: account.id });
      const firstUndo = await driver.call('activity-log.undo', { entryId: renamed.id });
      const approvalId = firstUndo.ok ? undefined : firstUndo.error.approval?.id;
      if (approvalId !== undefined) await approve(h, expect, approvalId, 'Acme Owner');
      const undone = approvalId === undefined ? firstUndo : await driver.call('activity-log.undo', { entryId: renamed.id }, { approvalId });
      const after = expect.done<{ name: string }>(await admin.call('ads.get', { id: draft.id }), 'the Admin reading the renamed ad');
      const results = synced.ok ? (synced.data as { results: { adAccountId: string }[] }).results : [];
      const listed = expect.done<{ ads: { name: string }[] }>(await admin.call('ads.list', { adAccountId: account.id }), 'the Admin listing its ads');
      return {
        syncAll: answer(synced),
        leadsAll: answer(leads),
        networkAsked: [...asked],
        inResults: results.some((r) => r.adAccountId === account.id),
        networkAdTakenIn: listed.ads.some((a) => a.name === outsideName),
        syncNamed: answer(named),
        leadsNamed: answer(leadsNamed),
        undo: answer(undone),
        renameKept: after.name === newName,
      };
    } finally {
      net.ads = realAds;
      net.leads = realLeads;
    }
  },

  async 'a change to an ad account while its sync waits on the network'({ h, expect }) {
    const { account } = await adAccount(h, expect);
    const net = fakeAds(h).network;
    const realAds = net.ads.bind(net);
    let entered: () => void = () => undefined;
    let release: () => void = () => undefined;
    const reached = new Promise<void>((resolve) => (entered = resolve));
    const held = new Promise<void>((resolve) => (release = resolve));
    net.ads = async (token, accountRef) => {
      entered();
      await held;
      return realAds(token, accountRef);
    };
    const admin = rest(h, 'Acme Admin');
    try {
      const syncing = admin.call('ads.sync', { adAccountId: account.id });
      const first = await Promise.race([reached.then(() => 'reached'), new Promise<string>((resolve) => setTimeout(() => resolve('never reached'), 30_000))]);
      expect.equal(first, 'reached', 'the sync reaches the network');
      const updating = admin.call('ad-accounts.update', { id: account.id, defaultPageRef: null });
      const whileHeld = await Promise.race([updating.then(() => 'finished'), new Promise<string>((resolve) => setTimeout(() => resolve('waiting'), 5_000))]);
      release();
      const [synced, updated] = await Promise.all([syncing, updating]);
      return { whileHeld, sync: answer(synced), update: answer(updated) };
    } finally {
      release();
      net.ads = realAds;
    }
  },

  async 'two publishes of one ad at once, the network slow to take it'({ h, expect }) {
    const { account, ref } = await adAccount(h, expect);
    const d = await draftAd(h, expect, account.id);
    const gate = holdAt(fakeAds(h).network, 'publish');
    try {
      const first = rest(h, SAM).call('ads.publish', { id: d.id });
      expect.equal(await gate.reached(), true, 'the first publish reaches the network');
      const locks = await locksKept(h, ['ads', 'campaigns', 'ad_accounts']);
      const second = await within(rest(h, SAM).call('ads.publish', { id: d.id }));
      gate.release();
      const [firstDone, secondDone] = await Promise.all([first, second.done]);
      return { locksWhileAsked: locks, second: second.early, secondAfter: answer(secondDone), first: answer(firstDone), asked: gate.calls(), atNetwork: atNetwork(h, ref, d.name).length };
    } finally {
      gate.restore();
    }
  },

  async 'an ad its network refused, published again at once'({ h, expect }) {
    const { account, ref } = await adAccount(h, expect);
    const d = await draftAd(h, expect, account.id);
    const net = fakeAds(h).network;
    const realPublish = net.publish.bind(net);
    let refused = 0;
    net.publish = (...args) => {
      if (refused++ === 0) return Promise.resolve({ ok: false as const, reason: 'Ad review is paused for this account for a moment; try again.' });
      return realPublish(...args);
    };
    try {
      const first = await rest(h, SAM).call('ads.publish', { id: d.id });
      const again = await rest(h, SAM).call('ads.publish', { id: d.id });
      return { first: answer(first), again: answer(again), atNetwork: atNetwork(h, ref, d.name).length };
    } finally {
      net.publish = realPublish;
    }
  },

  async 'two creates of one ad audience at once, the network slow to make it'({ h, expect }) {
    const { account, ref } = await adAccount(h, expect);
    const set = await people(h, expect, 110);
    const listId = await tagList(h, expect, set.tag);
    const input = { adAccountId: account.id, name: `Twice ${randomUUID().slice(0, 8)}`, smartListId: listId };
    const gate = holdAt(fakeAds(h).network, 'createAudience');
    try {
      const first = rest(h, SAM).call('ad-audiences.create', input);
      expect.equal(await gate.reached(), true, 'the first create reaches the network');
      const locks = await locksKept(h, ['ad_audiences', 'ad_audience_members', 'ad_accounts']);
      const second = await within(rest(h, SAM).call('ad-audiences.create', input));
      gate.release();
      const [firstDone, secondDone] = await Promise.all([first, second.done]);
      const third = await rest(h, SAM).call('ad-audiences.create', input);
      const listed = expect.done<{ audiences: { id: string; name: string; status: string }[] }>(await rest(h, SAM).call('ad-audiences.list', { adAccountId: account.id }), 'listing the audiences');
      const ours = listed.audiences.filter((a) => a.name === input.name);
      const firstId = firstDone.ok ? (firstDone.data as { id: string }).id : null;
      return {
        locksWhileAsked: locks,
        second: second.early,
        secondAfter: secondDone.ok && (secondDone.data as { id: string }).id === firstId ? 'the same audience' : answer(secondDone),
        first: answer(firstDone),
        asked: gate.calls(),
        atNetwork: fakeAds(h).audiences(ref).filter((a) => a.name === input.name).length,
        listed: ours.map((a) => a.status),
        third: third.ok && (third.data as { id: string }).id === firstId ? 'the same audience' : answer(third),
      };
    } finally {
      gate.restore();
    }
  },

  async 'two sends of one conversion at once, the network slow to take it'({ h, expect }) {
    const { account, ref } = await adAccount(h, expect);
    const contactId = (await people(h, expect, 1)).ids[0] ?? '';
    const input = { adAccountId: account.id, contactId, name: 'Purchase', eventId: `twice-${randomUUID().slice(0, 8)}` };
    const gate = holdAt(fakeAds(h).network, 'sendConversion');
    const admin = rest(h, 'Acme Admin');
    try {
      const first = admin.call('ad-conversions.send', input);
      expect.equal(await gate.reached(), true, 'the first send reaches the network');
      const locks = await locksKept(h, ['ad_conversions', 'ad_accounts']);
      const second = await within(admin.call('ad-conversions.send', input));
      gate.release();
      const [firstDone, secondDone] = await Promise.all([first, second.done]);
      const listed = expect.done<{ conversions: { eventId: string; status: string }[] }>(await admin.call('ad-conversions.list', { adAccountId: account.id }), 'listing the conversions');
      return {
        locksWhileAsked: locks,
        second: second.early,
        secondAfter: answer(secondDone),
        first: answer(firstDone),
        asked: gate.calls(),
        listed: listed.conversions.filter((c) => c.eventId === input.eventId).map((c) => c.status),
        atNetwork: fakeAds(h).conversions(ref).filter((c) => c.eventId === input.eventId).length,
      };
    } finally {
      gate.restore();
    }
  },

  async "an ad audience's daily update its network refuses"({ h, expect }) {
    const { account, ref } = await adAccount(h, expect);
    const set = await people(h, expect, 110);
    const listId = await tagList(h, expect, set.tag);
    const name = `Daily ${randomUUID().slice(0, 8)}`;
    const made = expect.done<{ id: string }>(await rest(h, SAM).call('ad-audiences.create', { adAccountId: account.id, name, smartListId: listId }), 'building the audience');
    const net = fakeAds(h).network;
    const realReplace = net.replaceAudience.bind(net);
    const reason = 'Audience updates are paused while this ad account is reviewed.';
    const audience = async () => {
      const listed = expect.done<{ audiences: { id: string; status: string; statusReason: string | null; size: number }[] }>(await rest(h, SAM).call('ad-audiences.list', { adAccountId: account.id }), 'listing the audiences');
      return listed.audiences.find((a) => a.id === made.id);
    };
    net.replaceAudience = () => Promise.resolve({ ok: false as const, reason });
    let refusedDay: { status: string; reason: string | null } | null = null;
    try {
      await h.clock.advance(DAY_MS + 60_000);
      const after = await audience();
      refusedDay = after ? { status: after.status, reason: after.statusReason } : null;
    } finally {
      net.replaceAudience = realReplace;
    }
    expect.done(await rest(h, 'Acme Admin').call('records.tags.remove', { recordId: set.ids[0] ?? '', tags: [set.tag] }), "removing Ada's tag");
    await h.clock.advance(DAY_MS + 60_000);
    const next = await audience();
    const held = fakeAds(h).audiences(ref).find((a) => a.name === name)?.people ?? [];
    return { refusedDay, nextDay: next ? { status: next.status, reason: next.statusReason, size: next.size } : null, atNetwork: held.length };
  },

  async 'ad accounts whose network took our access back, an ad paused and a draft published there'({ h, expect }) {
    const first = await adAccount(h, expect);
    const ad = await activeAd(h, expect, first.account.id);
    const second = await adAccount(h, expect);
    const draft = await draftAd(h, expect, second.account.id);
    const ads = fakeAds(h);
    const reason = 'The ad account owner removed our access at the network.';
    const refusal = (o: Outcome, adAccountId: string) => (o.ok ? 'ok' : { code: o.error.code, namesReason: o.error.message.includes(reason), waitsForAccount: o.error.waitsFor?.id === adAccountId });
    const admin = rest(h, 'Acme Admin');
    const statusOf = async (id: string) => {
      const read = expect.done<{ status: string; statusReason: string | null }>(await admin.call('ad-accounts.get', { id }), 'reading the ad account');
      return { status: read.status, reason: read.statusReason };
    };
    const reconnects = async (a: { id: string; name: string }) =>
      (await attention(h, expect, 'Acme Admin')).filter((i) => i.fix.tool === 'ad-accounts.connect' && (i.about?.id === a.id || i.title.startsWith(`${a.name} `))).length;
    ads.revoke();
    const paused = await rest(h, SAM).call('ads.pause', { id: ad.id });
    const published = await rest(h, SAM).call('ads.publish', { id: draft.id });
    const before = {
      pause: refusal(paused, first.account.id),
      publish: refusal(published, second.account.id),
      first: await statusOf(first.account.id),
      second: await statusOf(second.account.id),
      reconnectItems: await reconnects(first.account),
      takenBackEntries: (await entries(h, first.account.id)).filter((e) => e.action === 'ad-accounts.access-taken-back').length,
    };
    const { code } = ads.code({ refs: [first.ref] });
    const again = expect.done<{ adAccount: { id: string } | null }>(await admin.call('ad-accounts.connect', { network: 'fake-ads', code }), 'the Admin signing in to the ad account again');
    const after = {
      sameAccount: again.adAccount?.id === first.account.id,
      first: await statusOf(first.account.id),
      reconnectItems: await reconnects(first.account),
      pause: answer(await rest(h, SAM).call('ads.pause', { id: ad.id })),
    };
    return { before, after };
  },
};

function answer(outcome: Outcome): string {
  return outcome.ok ? 'ok' : outcome.error.code;
}

const real = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

function holdAt(network: object, method: 'publish' | 'createAudience' | 'sendConversion'): { reached: () => Promise<boolean>; release: () => void; restore: () => void; calls: () => number } {
  const target = network as Record<string, (...args: unknown[]) => Promise<unknown>>;
  const original = target[method];
  if (!original) throw new Error(`the ad network has no ${method}`);
  let calls = 0;
  let enter: () => void = () => undefined;
  let release: () => void = () => undefined;
  const entered = new Promise<void>((resolve) => (enter = resolve));
  const opened = new Promise<void>((resolve) => (release = resolve));
  target[method] = async (...args: unknown[]) => {
    calls++;
    enter();
    await opened;
    return original.apply(network, args);
  };
  return {
    reached: () => Promise.race([entered.then(() => true), real(30_000).then(() => false)]),
    release: () => release(),
    restore: () => {
      release();
      target[method] = original;
    },
    calls: () => calls,
  };
}

async function within(call: Promise<Outcome>, ms = 10_000): Promise<{ early: string; done: Promise<Outcome> }> {
  const early = await Promise.race([call.then(answer), real(ms).then(() => 'waiting')]);
  return { early, done: call };
}

async function locksKept(h: Parameters<AttackChecks[string]>[0]['h'], tables: readonly string[]): Promise<string[]> {
  const sample = async () =>
    (
      await h.pools.migrator.query<{ pid: number; rel: string; mode: string }>(
        `SELECT l.pid, c.relname AS rel, l.mode FROM pg_locks l JOIN pg_class c ON c.oid = l.relation
          WHERE l.database = (SELECT oid FROM pg_database WHERE datname = current_database()) AND l.pid <> pg_backend_pid() AND l.granted AND c.relname = ANY ($1::text[])`,
        [[...tables]],
      )
    ).rows.map((r) => `${r.pid} ${r.rel} ${r.mode}`);
  const first = await sample();
  await real(1_000);
  const second = new Set(await sample());
  return [...new Set(first.filter((l) => second.has(l)).map((l) => l.slice(l.indexOf(' ') + 1)))].sort();
}

const DAY_MS = 86_400_000;
const HOUR_MS = 3_600_000;

function blogFeed(h: Parameters<AttackChecks[string]>[0]['h']): { url: string; items: { key: string; title: string }[] } {
  const host = `blog-${randomUUID().slice(0, 8)}.example`;
  const items: { key: string; title: string }[] = [{ key: 'one', title: 'First post' }];
  h.fakes.http.serve(host, () => ({
    status: 200,
    headers: { 'content-type': 'application/rss+xml' },
    body: `<?xml version="1.0"?><rss version="2.0"><channel><title>Acme blog</title><link>https://${host}</link>${items.map((i) => `<item><guid>${i.key}</guid><title>${i.title}</title><link>https://${host}/${i.key}</link></item>`).join('')}</channel></rss>`,
  }));
  return { url: `https://${host}/feed.xml`, items };
}

async function rejectedByOwner(h: Parameters<AttackChecks[string]>[0]['h'], expect: Parameters<AttackChecks[string]>[0]['expect'], id: string): Promise<void> {
  expect.done(await rest(h, SAM).call('campaigns.approval.request', { id, approverIds: [h.world.user('Acme Owner').id] }), 'asking the Owner to approve it');
  expect.done(await rest(h, 'Acme Owner').call('campaigns.approval.decide', { id, decision: 'reject', comment: 'No, do not send this.' }), 'the Owner rejecting it');
}

async function mailsBy(h: Parameters<AttackChecks[string]>[0]['h'], to: Audience, ms: number, mark = fake(h, 'email').sent.length, enough = 1): Promise<number> {
  await later(h, ms);
  for (let i = 0; i < 10 && mailsTo(h, mark, to).length < enough; i++) await later(h, MINUTE);
  return mailsTo(h, mark, to).length;
}

let phones = 0;
function phoneOf(n: number): string {
  return `+1202555${String((Date.now() + ++phones * 7 + n) % 10_000).padStart(4, '0')}`;
}

async function german(h: Parameters<AttackChecks[string]>[0]['h'], expect: Parameters<AttackChecks[string]>[0]['expect'], name: string): Promise<string> {
  const made = await rest(h, 'Acme Admin').call('contacts.create', {
    firstName: name,
    email: `${name.toLowerCase()}-${randomUUID().slice(0, 8)}@example.de`,
    phone: `+49151${String(Date.now()).slice(-8)}`,
    address: { lines: ['Unter den Linden 1'], city: 'Berlin', region: null, postalCode: '10117', country: 'DE' },
    timeZone: 'Europe/Berlin',
  });
  return expect.done<{ id: string }>(made, `${name}, in Berlin`).id;
}

export default checks;
