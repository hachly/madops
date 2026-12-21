// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import { boot, type Harness } from '../src/index.ts';
import { connectPage, fresh, stored } from './attack-conversations.ts';

const SHOTS = fileURLToPath(new URL('../.check/screens/', import.meta.url));

let h: Harness;
let page = '';
beforeAll(async () => {
  mkdirSync(SHOTS, { recursive: true });
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  page = (await connectPage(h, 'Acme', 'facebook', fresh('Acme Furniture'))).page;
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const WAIT = 20_000;
const T = 300_000;
const digits = (n: number): string => String(10 ** (n - 1) + Math.floor(Math.random() * 9 * 10 ** (n - 1)));

async function writes(from: string, body: string, postId?: string): Promise<{ id: string; body: string; conversationId: string; externalId: string }> {
  expect((await h.fakes.facebook.receive({ account: page, from, body, ...(postId === undefined ? {} : { kind: 'comment' as const, postId }) })).status).toBe(200);
  const [row] = await stored(h, body);
  if (!row) throw new Error(`"${body}" was not kept`);
  return { id: row.id, body, conversationId: row.conversation_id, externalId: row.external_id ?? '' };
}

async function opened(conversationId: string): Promise<BrowserPage> {
  const browser = await h.browser();
  const tab = await browser.page({ as: 'Sam', subAccount: 'Acme' });
  await tab.setViewportSize({ width: 1440, height: 960 });
  await tab.goto(browser.path('Acme', `conversations/${conversationId}`));
  return tab;
}

const said = async (tab: BrowserPage) => {
  const text = async (testId: string) => ((await tab.getByTestId(testId).count()) > 0 ? (await tab.getByTestId(testId).innerText()).replace(/\s+/g, ' ').trim() : null);
  return {
    quote: await text('reply-to-comment'),
    via: await text('private-via-comment'),
    closed: await text('private-closed'),
    button: (await tab.getByTestId('composer-send').innerText()).trim(),
    sends: await tab.getByTestId('composer-send').isEnabled(),
  };
};
const SAYS_NOTHING = { quote: null, via: null, closed: null };
const sentSince = (before: number) => h.fakes.facebook.sent.slice(before).map((s) => [s.reply ?? 'direct', s.body]);

async function sends(tab: BrowserPage, words: string): Promise<void> {
  await tab.getByTestId('composer-body').fill(words);
  await tab.getByTestId('composer-send').click();
  await tab.getByTestId('message').filter({ hasText: words }).waitFor({ state: 'visible', timeout: WAIT });
  await h.engine?.settle();
}

describe("a person's comments and direct messages in one conversation", () => {
  it('each comment keeps Reply, Hide and Open on Facebook; a message goes as a direct message while theirs is recent; Reply quotes a comment and answers it on the post, then the box is private again; ✕ and Escape cancel', async () => {
    const from = digits(16);
    const [postA, postB] = [`${digits(15)}_${digits(16)}`, `${digits(15)}_${digits(16)}`];
    for (const [postId, text] of [[postA, 'Oak tables are back'], [postB, 'Spring sale']] as const) h.fakes.facebook.showPost(postId, { text, url: `https://www.facebook.com/acmefurniture/posts/${postId}` });
    const dm = await writes(from, fresh('Do you deliver to Leeds?'));
    const older = await writes(from, fresh('How much is the oak table?'), postA);
    const newer = await writes(from, fresh('Is the sale on chairs too?'), postB);
    expect([older.conversationId, newer.conversationId]).toEqual([dm.conversationId, dm.conversationId]);
    const tab = await opened(dm.conversationId);
    try {
      const bubbles = tab.getByTestId('message').filter({ has: tab.getByTestId('comment-actions') });
      await bubbles.nth(1).getByTestId('open-on-facebook').waitFor({ state: 'visible', timeout: WAIT });
      const actions = async (n: number) => ({
        reply: await bubbles.nth(n).getByTestId('comment-reply').getAttribute('aria-label'),
        hide: await bubbles.nth(n).getByTestId('hide-comment').getAttribute('aria-label'),
        old: (await bubbles.nth(n).getByTestId('reply-on-post').count()) + (await bubbles.nth(n).getByTestId('reply-privately').count()),
        href: await bubbles.nth(n).getByTestId('open-on-facebook').getAttribute('href'),
        target: await bubbles.nth(n).getByTestId('open-on-facebook').getAttribute('target'),
        rel: (await bubbles.nth(n).getByTestId('open-on-facebook').getAttribute('rel'))?.split(' ').sort(),
      });
      const one = { reply: 'Reply', hide: 'Hide on the post', old: 0, target: '_blank', rel: ['noopener', 'noreferrer'] };
      expect({ count: await bubbles.count(), older: await actions(0), newer: await actions(1) }).toEqual({
        count: 2,
        older: { ...one, href: `https://www.facebook.com/acmefurniture/posts/${postA}?comment_id=${older.externalId}` },
        newer: { ...one, href: `https://www.facebook.com/acmefurniture/posts/${postB}?comment_id=${newer.externalId}` },
      });
      expect(await said(tab)).toEqual({ ...SAYS_NOTHING, button: 'Send', sends: false });
      expect({ channels: await tab.getByTestId('reply-channel').count(), on: await tab.getByTestId('reply-on').getAttribute('data-channel') }).toEqual({ channels: 0, on: 'facebook' });
      if ((await tab.getByTestId('reply-from').count()) > 0) expect((await tab.getByTestId('reply-from').innerText()).trim()).not.toContain('@');
      expect({ toggle: await tab.getByTestId('reply-private').count(), line: await tab.getByTestId('reply-target').count() }).toEqual({ toggle: 0, line: 0 });

      await bubbles.nth(0).getByTestId('comment-reply').focus();
      await tab.keyboard.press('Enter');
      await tab.getByTestId('reply-to').waitFor({ state: 'visible', timeout: WAIT });
      expect({ ...(await said(tab)), thumb: await tab.getByTestId('reply-to').getByTestId('reply-to-post').count() }).toEqual({
        ...SAYS_NOTHING,
        quote: `Replying to their comment “${older.body}”`,
        button: 'Reply on post',
        sends: false,
        thumb: 1,
      });
      let before = h.fakes.facebook.sent.length;
      await tab.getByTestId('reply-to-cancel').click();
      expect(await said(tab)).toEqual({ ...SAYS_NOTHING, button: 'Send', sends: false });
      await bubbles.nth(0).getByTestId('comment-reply').click();
      await tab.getByTestId('reply-to').waitFor({ state: 'visible', timeout: WAIT });
      await tab.getByTestId('composer-body').press('Escape');
      expect({ ...(await said(tab)), sent: sentSince(before) }).toEqual({ ...SAYS_NOTHING, button: 'Send', sends: false, sent: [] });

      await bubbles.nth(0).getByTestId('comment-reply').click();
      await tab.getByTestId('reply-to').waitFor({ state: 'visible', timeout: WAIT });
      const onPost = fresh('It is 1,200 USD');
      before = h.fakes.facebook.sent.length;
      await sends(tab, onPost);
      expect(h.fakes.facebook.sent.slice(before).map((s) => [s.reply, s.to, s.body])).toEqual([['public', older.externalId, onPost]]);
      expect(await said(tab)).toEqual({ ...SAYS_NOTHING, button: 'Send', sends: false });
      await tab.getByTestId('message').filter({ hasText: onPost }).getByTestId('comment-reply-label').waitFor({ state: 'visible', timeout: WAIT });

      const direct = fresh('Yes, we deliver to Leeds');
      before = h.fakes.facebook.sent.length;
      await sends(tab, direct);
      expect(sentSince(before)).toEqual([['direct', direct]]);
    } finally {
      await tab.context().close().catch(() => undefined);
    }
  }, T);

  it("someone who only commented gets the message as their latest comment's private reply; once it is used, Send waits with why, Reply is marked, and a reply on the post still goes", async () => {
    const from = digits(16);
    const postId = `${digits(15)}_${digits(16)}`;
    h.fakes.facebook.showPost(postId, { text: 'Oak tables are back', url: `https://www.facebook.com/acmefurniture/posts/${postId}` });
    const comment = await writes(from, fresh('Do you have it in walnut?'), postId);
    const tab = await opened(comment.conversationId);
    try {
      const reply = tab.getByTestId('comment-reply');
      await tab.getByTestId('private-via-comment').waitFor({ state: 'visible', timeout: WAIT });
      await tab.getByTestId('composer-body').fill(fresh('draft'));
      expect({ ...(await said(tab)), wanted: await reply.getAttribute('data-wanted') }).toEqual({
        ...SAYS_NOTHING,
        via: 'They get this privately in Messenger',
        button: 'Send',
        sends: true,
        wanted: null,
      });
      const privately = fresh('Yes, walnut too: here is the price list');
      let before = h.fakes.facebook.sent.length;
      await sends(tab, privately);
      expect(sentSince(before)).toEqual([['private', privately]]);
      const label = tab.getByTestId('message').filter({ hasText: privately }).getByTestId('comment-reply-label');
      await label.waitFor({ state: 'visible', timeout: WAIT });
      expect({ reply: await label.getAttribute('data-reply'), text: (await label.innerText()).replace(/\s+/g, ' ').trim() }).toEqual({ reply: 'private', text: 'Via comment' });

      await tab.getByTestId('private-closed').waitFor({ state: 'visible', timeout: WAIT });
      await tab.getByTestId('composer-body').fill(fresh('One more thing'));
      expect({ ...(await said(tab)), wanted: await reply.getAttribute('data-wanted') }).toEqual({
        ...SAYS_NOTHING,
        closed: "They haven't messaged you: reply to one of their comments",
        button: 'Send',
        sends: false,
        wanted: 'true',
      });
      before = h.fakes.facebook.sent.length;
      await tab.getByTestId('composer-body').press('Enter');
      await h.engine?.settle();
      expect({ sent: sentSince(before), schedule: await tab.getByTestId('schedule-open').isEnabled() }).toEqual({ sent: [], schedule: false });
      await tab.screenshot({ path: `${SHOTS}comment-reply-closed.png` });

      await reply.click();
      await tab.getByTestId('reply-to').waitFor({ state: 'visible', timeout: WAIT });
      expect({ ...(await said(tab)), wanted: await reply.getAttribute('data-wanted') }).toEqual({
        ...SAYS_NOTHING,
        quote: `Replying to their comment “${comment.body}”`,
        button: 'Reply on post',
        sends: true,
        wanted: null,
      });
      await tab.screenshot({ path: `${SHOTS}comment-reply-on-post.png` });
      const onPost = fresh('Walnut is 1,400 USD');
      before = h.fakes.facebook.sent.length;
      await tab.getByTestId('composer-body').fill(onPost);
      await tab.getByTestId('composer-send').click();
      await tab.getByTestId('message').filter({ hasText: onPost }).waitFor({ state: 'visible', timeout: WAIT });
      await h.engine?.settle();
      expect(sentSince(before)).toEqual([['public', onPost]]);
      await tab.getByTestId('private-closed').waitFor({ state: 'visible', timeout: WAIT });
      expect((await said(tab)).button).toBe('Send');
    } finally {
      await tab.context().close().catch(() => undefined);
    }
  }, T);
});
