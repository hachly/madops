// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { BindingFile, Bindings } from '../../tests/src/acceptance/types.ts';
import { aiUsage, charged, newSince, script, settleUsage } from '../_support/ai-gateway.ts';
import { funded } from '../_support/email.ts';
import { withEmptyWallet } from '../_support/wallet.ts';
import {
  BIRCH_ADMIN, DAY, KIM, MISSING, S, USER, VIEW_ONLY, addressOf, approvalOf, asKim, assistant, call, done, forbiddenEach, heading, loggedBy, loggedByAssistant,
  acmeNews, mentions, open, post, refused, rest, sameRefusal, section, text, undoAction, web, without,
} from './helpers.ts';

const BASE = ['sites.projects.create', 'sites.projects.get', 'sites.projects.publish', 'sites.blog.posts.get'];

export const uses: BindingFile['uses'] = {
  'sites.blog.post.ac1': BASE,
  'sites.blog.post.ac2': BASE,
  'sites.blog.post.ac3': BASE,
  'sites.blog.post.ac4': BASE,
  'sites.blog.post.ac5': [...BASE, 'activity-log.undo'],
  'sites.blog.post.ac6': BASE,
  'sites.blog.post.ac7': [...BASE, 'grants.create'],
  'sites.blog.post.ac8': BASE,
  'sites.blog.ai.ac1': [...BASE, 'wallet.usage.list', 'wallet.topups.create'],
  'sites.blog.ai.ac2': [...BASE, 'wallet.usage.list'],
  'sites.blog.ai.ac3': [...BASE, 'wallet.usage.list'],
  'sites.blog.ai.ac4': [...BASE, 'grants.create', 'wallet.usage.list', 'wallet.topups.create'],
  'sites.blog.ai.ac5': [...BASE, 'wallet.topups.create'],
};

function nextMonday(now: number): string {
  for (let d = 1; d <= 8; d++) {
    const day = new Date(now + d * DAY);
    if (day.getUTCDay() === 1) return `${day.toISOString().slice(0, 10)}T09:00:00.000Z`;
  }
  throw new Error('no Monday ahead');
}

const BOOTS = JSON.stringify({ title: 'Caring for leather boots', sections: [{ heading: 'Clean them first', text: 'Wipe off the dirt with a soft brush.' }, { heading: 'Feed the leather', text: 'A little conditioner keeps them supple.' }] });

export default {
  'sites.blog.post.ac1': async ({ h, expect }) => {
    const blog = await acmeNews(h, expect);
    const written = await post(h, expect, blog, 'Spring care');
    const at = nextMonday(h.clock.now());
    const scheduled = await done(expect, rest(h, USER), S.PostPublish, { id: written.id, at }, 'scheduling it for Monday at 09:00');
    expect.equal([scheduled.status, scheduled.scheduledFor], ['scheduled', at], 'it is scheduled');
    await h.clock.advance(Date.parse(at) - h.clock.now() + 60_000);
    const now = await done(expect, rest(h, USER), S.PostGet, { id: written.id }, 'reading it after Monday 09:00');
    expect.equal([now.status, now.publishedAt], ['published', at], 'it publishes on Monday at 09:00');
    expect.ok((await open(h, addressOf(blog))).body.includes('Spring care'), "it shows on the blog's home page");
    expect.ok((await open(h, addressOf(blog, '/blog/category/tips'))).body.includes('Spring care'), "and in 'tips'");
    await loggedBy(h, expect, written.id, USER, 'the publish');
  },
  'sites.blog.post.ac2': async ({ h, expect }) => {
    const blog = await acmeNews(h, expect);
    const written = await post(h, expect, blog, 'Spring care');
    await asKim(h, VIEW_ONLY, async (kim) => forbiddenEach(expect, await call(kim, S.PostPublish, { id: written.id }), 'publishing a post'));
  },
  'sites.blog.post.ac3': async ({ h, expect }) => {
    const blog = await acmeNews(h, expect);
    const written = await post(h, expect, blog, 'Spring care');
    const message = refused(expect, await call(rest(h, USER), S.PostPublish, { id: written.id, at: new Date(h.clock.now() - DAY).toISOString() }), 'invalid_input', 'scheduling it for yesterday', 'at');
    mentions(expect, message, ['future'], 'a scheduled time must be in the future');
  },
  'sites.blog.post.ac4': async ({ h, expect }) => {
    const blog = await acmeNews(h, expect);
    const rows = Array.from({ length: 10 }, (_, i) => `${i === 3 || i === 7 ? '' : `Post ${i + 1}`},Body of post ${i + 1}`);
    const csv = Buffer.from(['title,body', ...rows].join('\n')).toString('base64');
    const out = await done(expect, rest(h, USER), S.PostImport, { projectId: blog.id, csvBase64: csv }, 'importing the CSV');
    expect.equal(out.posts.length, 8, '8 posts are added');
    expect.ok(out.posts.every((p) => p.status === 'draft'), 'as drafts');
    expect.equal(out.rejected.map((r) => r.row).sort((a, b) => a - b), [4, 8], 'the 2 without a title are listed');
    expect.ok(out.rejected.every((r) => /title/i.test(r.reason)), 'with the reason');
  },
  'sites.blog.post.ac5': async ({ h, expect }) => {
    const blog = await acmeNews(h, expect);
    const live = await done(expect, rest(h, USER), S.PostPublish, { id: (await post(h, expect, blog, 'Spring care')).id }, 'publishing it');
    await done(expect, rest(h, USER), S.PostDelete, { id: live.id }, 'deleting it');
    await undoAction(h, expect, live.id, S.PostDelete.name);
    const back = await done(expect, rest(h, USER), S.PostGet, { id: live.id }, 'reading it again');
    expect.equal([back.status, back.url], ['published', live.url], 'it returns at the same address, published as before');
    expect.ok((await open(h, back.url ?? addressOf(blog, `/blog/${back.slug}`))).body.includes('Spring care'), 'and serves there');
  },
  'sites.blog.post.ac6': async ({ h, expect }) => {
    const blog = await acmeNews(h, expect);
    const live = await done(expect, rest(h, USER), S.PostPublish, { id: (await post(h, expect, blog, 'Spring care')).id }, 'publishing it');
    await done(expect, rest(h, KIM), S.PostUpdate, { id: live.id, document: web([section(heading('Spring care'), text("Kim's new advice"))]) }, 'Kim editing it');
    expect.ok(!(await open(h, live.url ?? '')).body.includes("Kim's new advice"), 'the live post is unchanged');
    const now = await done(expect, rest(h, USER), S.PostGet, { id: live.id }, 'reading the draft');
    expect.ok(now.changed && JSON.stringify(now.document).includes("Kim's new advice"), "the draft keeps Kim's edit");
  },
  'sites.blog.post.ac7': async ({ h, expect }) => {
    const blog = await acmeNews(h, expect);
    const { grant, driver } = await assistant(h, expect);
    const written = await done(expect, driver, S.PostCreate, { projectId: blog.id, title: 'Spring care', document: web([section(text('Brush your boots.'))]) }, 'the assistant writing it');
    const live = await done(expect, driver, S.PostPublish, { id: written.id }, 'the assistant publishing it');
    expect.equal(live.status, 'published', 'the post is live');
    expect.ok((await open(h, live.url ?? '')).body.includes('Brush your boots.'), 'and serves');
    await loggedByAssistant(h, expect, written.id, grant.id, USER, 'the publish');
  },
  'sites.blog.post.ac8': async ({ h, expect }) => {
    const blog = await acmeNews(h, expect);
    const written = await post(h, expect, blog, 'Spring care');
    const birch = rest(h, BIRCH_ADMIN, 'Birch');
    sameRefusal(expect, await call(birch, S.PostGet, { id: written.id }), await call(birch, S.PostGet, { id: MISSING }), "the Admin of Birch opening Acme's post");
  },

  'sites.blog.ai.ac1': async ({ h, expect }) => {
    await funded(h, expect);
    const blog = await acmeNews(h, expect);
    const quote = await done(expect, rest(h, USER), S.PostGenerate, { projectId: blog.id, topic: 'Caring for leather boots', tone: 'friendly' }, 'asking the cost first');
    expect.equal(quote.posts.length, 0, 'nothing is drafted before the cost is shown');
    const before = await aiUsage(h, expect);
    script(h, [{ text: BOOTS }]);
    const out = await done(expect, rest(h, USER), S.PostGenerate, { projectId: blog.id, topic: 'Caring for leather boots', tone: 'friendly', confirm: true }, 'drafting the post');
    const draft = out.posts[0];
    expect.ok(draft !== undefined && draft.status === 'draft' && draft.title.length > 0, 'an unpublished draft with a title appears');
    expect.ok(JSON.stringify(draft?.document).includes('Clean them first') && JSON.stringify(draft?.document).includes('Wipe off the dirt'), 'with headings and text');
    await settleUsage();
    const spent = charged(newSince(await aiUsage(h, expect), before)).reduce((sum, u) => sum + (u.charge?.amountMicros ?? 0), 0);
    expect.ok(spent > 0 && spent <= quote.cost.amountMicros, "the cost shown first is charged to Acme's Wallet");
  },
  'sites.blog.ai.ac2': async ({ h, expect }) => {
    const blog = await acmeNews(h, expect);
    await withEmptyWallet(h, async () => {
      const message = refused(expect, await call(rest(h, USER), S.PostGenerate, { projectId: blog.id, topic: 'Boots', confirm: true }), 'quota_exceeded', 'drafting with an empty Wallet');
      mentions(expect, message, ['wallet'], 'the message says the Wallet is too low');
      expect.ok(/top up|fund/i.test(message), `with a way to fund it: ${message}`);
    });
  },
  'sites.blog.ai.ac3': async ({ h, expect }) => {
    await funded(h, expect);
    const blog = await acmeNews(h, expect);
    const before = await aiUsage(h, expect);
    await asKim(h, without('create'), async (kim) => forbiddenEach(expect, await call(kim, S.PostGenerate, { projectId: blog.id, topic: 'Boots', confirm: true }), 'asking for a post'));
    await settleUsage();
    expect.equal(newSince(await aiUsage(h, expect), before).length, 0, 'nothing is charged');
  },
  'sites.blog.ai.ac4': async ({ h, expect }) => {
    await funded(h, expect);
    const blog = await acmeNews(h, expect);
    const { driver } = await assistant(h, expect, { spendingCap: { amountMicros: 10_000, currency: 'USD' } });
    const before = await aiUsage(h, expect);
    approvalOf(expect, await call(driver, S.PostGenerate, { projectId: blog.id, topic: 'Boots', count: 30, confirm: true }), 'the assistant asking for 30 drafts');
    await settleUsage();
    expect.equal(newSince(await aiUsage(h, expect), before).length, 0, 'nothing is charged until someone approves');
  },
  'sites.blog.ai.ac5': async ({ h, expect }) => {
    await funded(h, expect);
    const blog = await acmeNews(h, expect);
    const routine = h.routine(USER, { subAccount: 'Acme', tools: ['sites.blog.posts.generate'] }).driver('internal');
    script(h, [{ text: BOOTS }]);
    const out = await done(expect, routine, S.PostGenerate, { projectId: blog.id, topic: 'Weekly tips', confirm: true }, 'the weekly Routine drafting a post');
    expect.ok(out.posts.length === 1 && out.posts[0]?.status === 'draft', 'a draft appears and stays unpublished');
  },
} satisfies Bindings;
