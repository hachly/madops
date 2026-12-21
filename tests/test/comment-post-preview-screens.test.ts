// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Route } from '@playwright/test';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import { boot, type Harness } from '../src/index.ts';
import { OWNER, connectPage, fresh, ok, rest, stored } from './attack-conversations.ts';

let h: Harness;
const accounts = { facebook: '', instagram: '' };
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  accounts.facebook = (await connectPage(h, 'Acme', 'facebook', fresh('Acme Furniture'))).page;
  accounts.instagram = (await connectPage(h, 'Acme', 'instagram', fresh('acme.furniture'))).page;
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const USER = 'Sam';
const WAIT = 20_000;
const T = 240_000;
const PIXEL = { contentType: 'image/png', contentBase64: 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==' };
const digits = (n: number): string => String(10 ** (n - 1) + Math.floor(Math.random() * 9 * 10 ** (n - 1)));
const pagePost = (): string => `${digits(15)}_${digits(16)}`;
const person = (): string => `person-${fresh('p').slice(-8)}`;

async function commentOn(network: 'facebook' | 'instagram', postId: string, from = person()): Promise<{ id: string; body: string; conversationId: string }> {
  const body = fresh('How much is the oak table?');
  expect((await h.fakes[network].receive({ account: accounts[network], from, body, kind: 'comment', postId })).status).toBe(200);
  const [row] = await stored(h, body);
  if (!row) throw new Error('the comment was not kept');
  return { id: row.id, body, conversationId: row.conversation_id };
}

async function opened(conversationId: string, hold = false): Promise<{ page: BrowserPage; release: () => void }> {
  const browser = await h.browser();
  const page = await browser.page({ as: USER, subAccount: 'Acme' });
  await page.setViewportSize({ width: 1440, height: 960 });
  for (const network of ['facebook', 'instagram'] as const) {
    await page.route(`https://${network}-pictures.fakes.test/**`, (route: Route) => {
      const picture = h.fakes[network].picture(new URL(route.request().url()).pathname.split('/').pop() ?? '');
      return picture ? route.fulfill({ status: 200, body: picture.bytes, contentType: picture.contentType }) : route.fulfill({ status: 404 });
    });
  }
  await page.context().route(/^https:\/\/www\.(facebook|instagram)\.com\//, (route: Route) => route.fulfill({ status: 200, contentType: 'text/html', body: '<!doctype html><title>post</title>' }));
  let release = (): void => undefined;
  if (hold) {
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    await page.route(/\/social-comments\/post\/get(\?|$)/, async (route: Route) => {
      await held;
      await route.fallback();
    });
  }
  await page.goto(browser.path('Acme', `conversations/${conversationId}`));
  return { page, release };
}

const visible = (page: BrowserPage, testId: string, ms = WAIT) => page.getByTestId(testId).first().waitFor({ state: 'visible', timeout: ms }).then(() => true, () => false);
const height = async (page: BrowserPage, testId: string) => (await page.getByTestId(testId).first().boundingBox())?.height ?? -1;

describe('a comment on a post in the thread', () => {
  it("quotes its post under 'Comment on a post': the picture and the first line, opening the post on Facebook in a new tab; the placeholder before it is the same size, so nothing moves", async () => {
    const postId = pagePost();
    const url = `https://www.facebook.com/acmefurniture/posts/${postId}`;
    h.fakes.facebook.showPost(postId, { text: 'Our oak table is back in stock.\nSolid oak, made to order in six weeks.\nCome and see it in the showroom this weekend.', picture: PIXEL, url });
    const comment = await commentOn('facebook', postId);
    const { page, release } = await opened(comment.conversationId, true);
    try {
      expect(await visible(page, 'comment-post-loading')).toBe(true);
      const bubble = page.getByTestId('message').filter({ has: page.getByTestId('comment-post-loading') });
      const before = { placeholder: await height(page, 'comment-post-loading'), bubble: (await bubble.boundingBox())?.height ?? -1 };
      release();
      expect(await visible(page, 'comment-post')).toBe(true);
      const card = page.getByTestId('comment-post');
      const after = { placeholder: await height(page, 'comment-post'), bubble: (await page.getByTestId('message').filter({ has: card }).boundingBox())?.height ?? -1 };
      expect(after).toEqual(before);
      const text = await page.getByTestId('comment-post-text').boundingBox();
      const shown = {
        href: await card.getAttribute('href'),
        target: await card.getAttribute('target'),
        rel: (await card.getAttribute('rel'))?.split(' ').sort(),
        oneLine: text !== null && text.height > 12 && text.height < 22,
        picture: await page.getByTestId('comment-post-image').evaluate((img) => {
          const shownImg = img as unknown as { complete: boolean; naturalWidth: number };
          return shownImg.complete && shownImg.naturalWidth > 0;
        }),
        labelFirst: (await card.innerText()).trimStart().startsWith('Comment on a post'),
        quoteFirst: await card.evaluate((el) => {
          const node = el as unknown as { parentElement: { firstElementChild: unknown } | null };
          return node.parentElement?.firstElementChild === el;
        }),
        name: await card.getAttribute('aria-label'),
      };
      expect(shown).toEqual({ href: url, target: '_blank', rel: ['noopener', 'noreferrer'], oneLine: true, picture: true, labelFirst: true, quoteFirst: true, name: 'Open the post on Facebook' });
      expect(await card.innerText()).toContain('Our oak table is back in stock.');
      const [tab] = await Promise.all([page.context().waitForEvent('page'), card.click()]);
      await tab.waitForURL(url, { timeout: WAIT });
      expect(tab.url()).toBe(url);
    } finally {
      await page.context().close().catch(() => undefined);
    }
  }, T);

  it('a post the network no longer gives shows Open post alone where its address is known (a Facebook Page post), and nothing on Instagram', async () => {
    const postId = pagePost();
    const onFacebook = await commentOn('facebook', postId);
    const onInstagram = await commentOn('instagram', digits(17));
    const facebook = await opened(onFacebook.conversationId);
    try {
      expect(await visible(facebook.page, 'comment-post-link')).toBe(true);
      const alone = facebook.page.getByTestId('comment-post-link');
      const link = { href: await alone.getAttribute('href'), target: await alone.getAttribute('target'), text: (await alone.innerText()).trim() };
      expect({ link, cards: await facebook.page.getByTestId('comment-post').count() }).toEqual({ link: { href: `https://www.facebook.com/${postId}`, target: '_blank', text: 'Open post' }, cards: 0 });
    } finally {
      await facebook.page.context().close().catch(() => undefined);
    }
    const instagram = await opened(onInstagram.conversationId);
    try {
      expect(await visible(instagram.page, 'comment-actions')).toBe(true);
      await instagram.page.getByTestId('comment-post-loading').waitFor({ state: 'detached', timeout: WAIT });
      expect({ cards: await instagram.page.getByTestId('comment-post').count(), links: await instagram.page.getByTestId('comment-post-link').count() }).toEqual({ cards: 0, links: 0 });
    } finally {
      await instagram.page.context().close().catch(() => undefined);
    }
  }, T);
});

describe('replies to a comment', () => {
  it("a public reply quotes the comment it answers, and a private one carries a small 'Via comment' in its corner, after a reload too", async () => {
    const postId = pagePost();
    const url = `https://www.facebook.com/acmefurniture/posts/${postId}`;
    h.fakes.facebook.showPost(postId, { text: 'Spring sale', url });
    const comment = await commentOn('facebook', postId);
    const owner = rest(h, OWNER, 'Acme');
    ok(await owner.call('conversations.send', { conversationId: comment.conversationId, body: fresh('It is 20 USD'), reply: 'public' }), 'replying on the post');
    const privately = ok<{ conversationId: string }>(await owner.call('conversations.send', { conversationId: comment.conversationId, body: fresh('I sent you the details'), reply: 'private' }), 'replying privately');
    await h.engine?.settle();
    expect(privately.conversationId).toBe(comment.conversationId);
    const label = async (page: BrowserPage, reply: 'public' | 'private') => {
      const shown = page.locator(`[data-testid="comment-reply-label"][data-reply="${reply}"]`);
      return { reply: await shown.getAttribute('data-reply'), text: (await shown.innerText()).replace(/\s+/g, ' ').trim() };
    };
    const { page } = await opened(comment.conversationId);
    try {
      for (const reload of [false, true]) {
        if (reload) await page.reload();
        await page.locator('[data-testid="comment-reply-label"][data-reply="public"]').filter({ hasText: comment.body }).waitFor({ state: 'visible', timeout: WAIT });
        const shown = { public: await label(page, 'public'), private: await label(page, 'private') };
        expect({ ...shown, public: { ...shown.public, quotes: shown.public.text.endsWith(comment.body) } }).toEqual({
          public: { reply: 'public', text: shown.public.text, quotes: true },
          private: { reply: 'private', text: 'Via comment' },
        });
      }
    } finally {
      await page.context().close().catch(() => undefined);
    }
  }, T);

  it("to someone who only commented, the reply box says a message goes as the comment's private reply in Messenger (or Instagram Direct), its button plain 'Send'; Reply quotes the comment with its post's picture, 'Reply on post', and the reply sent is labelled on the post", async () => {
    const postId = pagePost();
    h.fakes.facebook.showPost(postId, { text: 'Spring sale', picture: PIXEL });
    const comment = await commentOn('facebook', postId);
    const said = async (page: BrowserPage) => {
      const text = async (testId: string) => ((await page.getByTestId(testId).count()) > 0 ? (await page.getByTestId(testId).innerText()).replace(/\s+/g, ' ').trim() : null);
      return { quote: await text('reply-to-comment'), via: await text('private-via-comment'), button: (await page.getByTestId('composer-send').innerText()).trim() };
    };
    const { page } = await opened(comment.conversationId);
    try {
      expect(await visible(page, 'private-via-comment')).toBe(true);
      expect(await said(page)).toEqual({ quote: null, via: 'They get this privately in Messenger', button: 'Send' });
      await page.getByTestId('comment-reply').click();
      expect(await visible(page, 'reply-to')).toBe(true);
      expect(await said(page)).toEqual({ quote: `Replying to their comment “${comment.body}”`, via: null, button: 'Reply on post' });
      const thumb = page.getByTestId('reply-to').getByTestId('reply-to-post').locator('img');
      await thumb.waitFor({ state: 'visible', timeout: WAIT });
      expect(await thumb.evaluate((img) => {
        const shown = img as unknown as { complete: boolean; naturalWidth: number };
        return shown.complete && shown.naturalWidth > 0;
      })).toBe(true);
      const words = fresh('It is 20 USD');
      const before = h.fakes.facebook.sent.length;
      await page.getByTestId('composer-body').fill(words);
      await page.getByTestId('composer-send').click();
      await page.getByTestId('message').filter({ hasText: words }).getByTestId('comment-reply-label').filter({ hasText: comment.body }).waitFor({ state: 'visible', timeout: WAIT });
      await h.engine?.settle();
      expect(h.fakes.facebook.sent.slice(before).map((s) => [s.reply, s.body])).toEqual([['public', words]]);
      expect(await said(page)).toEqual({ quote: null, via: 'They get this privately in Messenger', button: 'Send' });
    } finally {
      await page.context().close().catch(() => undefined);
    }
    const onInstagram = await commentOn('instagram', digits(17));
    const instagram = await opened(onInstagram.conversationId);
    try {
      expect(await visible(instagram.page, 'private-via-comment')).toBe(true);
      expect(await said(instagram.page)).toEqual({ quote: null, via: 'They get this privately in Instagram Direct', button: 'Send' });
    } finally {
      await instagram.page.context().close().catch(() => undefined);
    }
  }, T);
});
