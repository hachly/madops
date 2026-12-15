// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import { boot, type Harness } from '../src/index.ts';
import { ok, rest } from './attack-records.ts';

let h: Harness;
const LONG = 10 * 60_000;
const SAM = 'Sam';
const ADMIN = 'Acme Admin';
const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

type Net = 'fake-social' | 'fake-photos' | 'fake-shorts' | 'fake-posts';
interface Account {
  id: string;
  name: string;
  label: string;
  ref: string;
}
const NAMES: Record<Net, { name: string; label: string }> = {
  'fake-social': { name: 'Harbourside Ramen Kitchen', label: 'Fake Social' },
  'fake-photos': { name: 'Harbourside Ramen', label: 'Fake Photos' },
  'fake-shorts': { name: 'Harbourside Ramen Shorts', label: 'Fake Shorts' },
  'fake-posts': { name: 'Harbourside Ramen, Quay Street', label: 'Fake Business Profile' },
};
const fakeOf = (net: Net) => {
  const f = h.fakes.marketing;
  return net === 'fake-social' ? f.social : net === 'fake-photos' ? f.photos : net === 'fake-shorts' ? f.shorts : f.posts;
};
const acct = {} as Record<Net, Account>;

function words(n: number): string {
  const menu = 'Winter at Harbourside Ramen 🍜 tonkotsu simmered for eighteen hours, miso with charred corn, and a vegan shoyu with roasted mushrooms. ';
  const all = [...menu.repeat(Math.ceil(n / [...menu].length) + 1)].slice(0, n);
  return all.join('');
}
const TEXT = words(300);
const OVER = [...TEXT].slice(280).join('');
const PHOTOS_WORDS = words(600);
const POST_COMMENT = 'Ask for the off-menu chilli oil.';
const PHOTOS_COMMENT = 'Tag us in your bowl photos.';
const img = (name: string) => ({ url: `https://images.harboursideramen.example/${name}.jpg`, kind: 'image' as const, bytes: 110_000 });
const VIDEO = { url: 'https://images.harboursideramen.example/broth.mp4', kind: 'video' as const, seconds: 40, bytes: 7_900_000 };

let allFour = '';
let noMedia = '';

beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  h.currentStep = 'attack-social-previews';
  for (const net of Object.keys(NAMES) as Net[]) {
    const { name, label } = NAMES[net];
    const made = fakeOf(net).account({ name });
    const out = ok<{ accounts: { id: string }[] }>(await rest(h, ADMIN).call('social-accounts.connect', { network: net, code: made.code }), `connecting ${name}`);
    const id = out.accounts[0]?.id;
    if (!id) throw new Error(`no account connected for ${name}`);
    acct[net] = { id, name, label, ref: made.ref };
  }
  allFour = ok<{ id: string }>(
    await rest(h, SAM).call('social.posts.create', {
      accountIds: [acct['fake-social'].id, acct['fake-photos'].id, acct['fake-shorts'].id, acct['fake-posts'].id],
      text: TEXT,
      media: [img('tonkotsu'), img('miso'), VIDEO],
      firstComment: POST_COMMENT,
      versions: { [acct['fake-photos'].id]: { text: PHOTOS_WORDS, media: [img('shoyu')], firstComment: PHOTOS_COMMENT } },
    }),
    'drafting the post for all four accounts',
  ).id;
  noMedia = ok<{ id: string }>(
    await rest(h, SAM).call('social.posts.create', { accountIds: [acct['fake-shorts'].id, acct['fake-photos'].id], text: 'Our new noodle-pulling video drops on Friday.' }),
    'drafting the post with no media for Fake Shorts and Fake Photos',
  ).id;
}, LONG);
afterAll(async () => {
  await h?.close();
});

function shotDir(): string {
  const logs = fileURLToPath(new URL('../../.check/logs/', import.meta.url));
  let newest = '';
  let at = 0;
  try {
    for (const name of readdirSync(logs)) {
      const s = statSync(join(logs, name));
      if (s.isDirectory() && s.mtimeMs > at) {
        at = s.mtimeMs;
        newest = name;
      }
    }
  } catch {
  }
  const dir = join(logs, newest, 'social-previews');
  mkdirSync(dir, { recursive: true });
  return dir;
}

type Theme = 'light' | 'dark';
const WIDTHS = { desktop: { width: 1440, height: 1000 }, phone: { width: 390, height: 844 } } as const;
type Width = keyof typeof WIDTHS;

async function composer(id: string, text: string, theme: Theme, width: Width): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ as: SAM, subAccount: 'Acme' });
  await page.setViewportSize(WIDTHS[width]);
  await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)} }))` });
  await page.goto(browser.path('Acme', `marketing/posts/${id}`));
  await page.waitForFunction((t) => (globalThis as unknown as { document: { documentElement: { classList: { contains(c: string): boolean } } } }).document.documentElement.classList.contains(t), theme, { timeout: 30_000 });
  const box = page.getByTestId('post-text');
  for (let i = 0; i < 150 && (await box.inputValue().catch(() => '')) !== text; i++) await page.waitForTimeout(200);
  expect(await box.inputValue(), `guard: the composer loaded the post (${theme}, ${width})`).toBe(text);
  return page;
}

async function preview(page: BrowserPage, a: Account) {
  const card = page.getByTestId(`post-preview-${a.name}`);
  if (!(await card.isVisible().catch(() => false))) {
    await page.getByTestId('post-preview-account').click();
    await page.getByRole('option', { name: `${a.name} · ${a.label}`, exact: true }).click();
  }
  await card.waitFor({ timeout: 30_000 });
  return card;
}

async function said(page: BrowserPage, a: Account) {
  const card = await preview(page, a);
  const text = async (testId: string) => ((await card.getByTestId(testId).count()) ? ((await card.getByTestId(testId).textContent()) ?? '').replace(/\s+/g, ' ').trim() : null);
  const media = card.locator('li');
  const faded: number[] = [];
  for (let i = 0; i < (await media.count()); i++) {
    const opacity = await media.nth(i).evaluate((el) => Number((globalThis as unknown as { getComputedStyle(e: unknown): { opacity: string } }).getComputedStyle(el).opacity));
    if (opacity < 0.75) faded.push(i);
  }
  const struck = card.getByTestId('post-preview-text').locator('span');
  return {
    words: (await card.getByTestId('post-preview-text').textContent().catch(() => null)) ?? null,
    over: await text('post-preview-over'),
    struck: (await struck.count()) ? await struck.first().textContent() : null,
    mediaLeft: await text('post-preview-media-left'),
    needsMedia: (await card.getByText(/needs (?:a video|an image(?: or a video)?) before this version can be scheduled/).count()) > 0,
    media: await media.count(),
    faded,
    comment: await text('post-preview-comment'),
  };
}

async function shows(page: BrowserPage, a: Account, sign: string): Promise<void> {
  const card = await preview(page, a);
  await card.getByText(sign, { exact: false }).first().waitFor({ timeout: 30_000 });
}

async function fits(page: BrowserPage, width: Width, what: string): Promise<void> {
  const box = await page.getByTestId('post-preview').boundingBox();
  if (!box) throw new Error(`${what}: the preview card is not on the page`);
  expect(box.x >= 0 && box.x + box.width <= WIDTHS[width].width + 1, `${what}: the preview card fits the ${WIDTHS[width].width}px screen (${JSON.stringify(box)})`).toBe(true);
}

async function shot(page: BrowserPage, a: Account, name: string): Promise<void> {
  const card = await preview(page, a);
  await card.scrollIntoViewIfNeeded().catch(() => undefined);
  await page.waitForTimeout(200);
  await page.screenshot({ path: join(shotDir(), `${name}.png`) }).catch(() => undefined);
}

describe("the composer's preview follows each account's network", () => {
  for (const theme of ['light', 'dark'] as const) {
    for (const width of ['desktop', 'phone'] as const) {
      it(`${theme}, ${width}: text over Fake Social's limit, media Fake Shorts and Fake Business Profile do not take, and the first comment are each said for that account only`, async () => {
        const page = await composer(allFour, TEXT, theme, width);
        try {
          expect(await page.getByTestId('post-count').innerText(), '300 Unicode code points, including bowl emoji').toBe('300/280');
          const social = acct['fake-social'];
          const photos = acct['fake-photos'];
          const shorts = acct['fake-shorts'];
          const profile = acct['fake-posts'];
          await shows(page, social, "characters over Fake Social's limit");
          const seen = {
            social: await said(page, social),
            photos: await said(page, photos),
            shorts: await said(page, shorts),
            profile: await said(page, profile),
          };
          console.log(`SOCIAL-PREVIEWS ${theme} ${width} ${JSON.stringify(seen)}`);
          expect(seen.social, `Fake Social: the post's words, the last 20 past 280 struck through and said; its two photos and video all go; no first comment (${theme}, ${width})`).toEqual({
            words: TEXT,
            over: `20 characters over Fake Social's limit of 280 (struck through): this version cannot be scheduled until it is shorter.`,
            struck: OVER,
            mediaLeft: null,
            needsMedia: false,
            media: 3,
            faded: [],
            comment: null,
          });
          expect(seen.photos, `Fake Photos: its own words, its own photo and its own first comment, nothing to fix (${theme}, ${width})`).toEqual({
            words: PHOTOS_WORDS,
            over: null,
            struck: null,
            mediaLeft: null,
            needsMedia: false,
            media: 1,
            faded: [],
            comment: `First comment ${PHOTOS_COMMENT}`,
          });
          expect(seen.shorts, `Fake Shorts: both photos faded as it takes no images, the video goes; no first comment (${theme}, ${width})`).toEqual({
            words: TEXT,
            over: null,
            struck: null,
            mediaLeft: 'Fake Shorts takes no images: remove the faded ones before this version can be scheduled.',
            needsMedia: false,
            media: 3,
            faded: [0, 1],
            comment: null,
          });
          expect(seen.profile, `Fake Business Profile: the second photo and the video faded; no first comment (${theme}, ${width})`).toEqual({
            words: TEXT,
            over: null,
            struck: null,
            mediaLeft: 'Fake Business Profile takes fewer images than this: remove the faded one before this version can be scheduled. Fake Business Profile takes no videos: remove the faded ones before this version can be scheduled.',
            needsMedia: false,
            media: 3,
            faded: [1, 2],
            comment: null,
          });
          if (width === 'phone') await fits(page, width, `${theme}, phone`);
          for (const [key, a] of [['social', social], ['photos', photos], ['shorts', shorts], ['profile', profile]] as const) await shot(page, a, `preview-${key}-${theme}-${width}`);
        } finally {
          await page.close().catch(() => undefined);
        }
      }, LONG);

      it(`${theme}, ${width}: a post with no media says Fake Shorts needs one, and Fake Photos nothing`, async () => {
        const page = await composer(noMedia, 'Our new noodle-pulling video drops on Friday.', theme, width);
        try {
          const shorts = acct['fake-shorts'];
          const photos = acct['fake-photos'];
          await shows(page, shorts, 'Fake Shorts needs a video');
          const seen = { shorts: await said(page, shorts), photos: await said(page, photos) };
          console.log(`SOCIAL-PREVIEWS ${theme} ${width} no media ${JSON.stringify(seen)}`);
          expect({ needsMedia: seen.shorts.needsMedia, over: seen.shorts.over, mediaLeft: seen.shorts.mediaLeft, comment: seen.shorts.comment }, `Fake Shorts says it needs media (${theme}, ${width})`).toEqual({
            needsMedia: true,
            over: null,
            mediaLeft: null,
            comment: null,
          });
          expect({ needsMedia: seen.photos.needsMedia, over: seen.photos.over, mediaLeft: seen.photos.mediaLeft, media: seen.photos.media }, `Fake Photos says nothing of it (${theme}, ${width})`).toEqual({
            needsMedia: false,
            over: null,
            mediaLeft: null,
            media: 0,
          });
          if (width === 'phone') await fits(page, width, `${theme}, phone, no media`);
          await shot(page, shorts, `preview-shorts-no-media-${theme}-${width}`);
        } finally {
          await page.close().catch(() => undefined);
        }
      }, LONG);
    }
  }
});

describe("a post's own first comment, by each account's network", () => {
  const sentTo = (net: Net) => fakeOf(net).posts(acct[net].ref).filter((p) => p.payload !== null);

  it('regression: a post-level first comment goes to Fake Photos only, and Fake Social publishes without it', async () => {
    const social = acct['fake-social'];
    const photos = acct['fake-photos'];
    const post = ok<{ id: string }>(
      await rest(h, SAM).call('social.posts.create', { accountIds: [social.id, photos.id], text: 'Doors open at noon on Saturday.', firstComment: 'Ask for the lunch set.' }),
      'drafting the post with a first comment',
    );
    const checked = ok<{ ok: boolean; problems: { message: string }[] }>(await rest(h, SAM).call('social.posts.validate', { id: post.id }), 'checking the post');
    const published = await rest(h, ADMIN).call('social.posts.publish', { id: post.id });
    const by = Date.now() + 60_000;
    while (published.ok && (sentTo('fake-social').length === 0 || sentTo('fake-photos').length === 0) && Date.now() < by) {
      await h.clock.advance(5_000);
      await pause(200);
    }
    const out = { social: sentTo('fake-social'), photos: sentTo('fake-photos') };
    console.log(`SOCIAL-PREVIEWS first comment ${JSON.stringify({ checked, published: published.ok ? 'ok' : published.error, sent: out })}`);
    expect({
      problems: checked.problems.map((p) => p.message),
      published: published.ok,
      social: out.social.map((p) => p.payload?.firstComment ?? null),
      photos: out.photos.map((p) => p.payload?.firstComment ?? null),
    }).toEqual({ problems: [], published: true, social: [null], photos: ['Ask for the lunch set.'] });
  }, LONG);

  it("a first comment set on Fake Social's own version is still refused, naming the account; Fake Photos' own one is not", async () => {
    const social = acct['fake-social'];
    const photos = acct['fake-photos'];
    const before = sentTo('fake-social').length;
    const post = ok<{ id: string }>(
      await rest(h, SAM).call('social.posts.create', {
        accountIds: [social.id, photos.id],
        text: 'Late-night ramen from Thursday.',
        versions: { [social.id]: { firstComment: 'Reply with your order.' }, [photos.id]: { firstComment: 'Tag a friend.' } },
      }),
      'drafting the post with a first comment on each version',
    );
    const checked = ok<{ ok: boolean; problems: { accountId: string | null; path: string; message: string }[] }>(await rest(h, SAM).call('social.posts.validate', { id: post.id }), 'checking the post');
    const published = await rest(h, ADMIN).call('social.posts.publish', { id: post.id });
    console.log(`SOCIAL-PREVIEWS version comment ${JSON.stringify({ checked, published: published.ok ? 'ok' : published.error })}`);
    expect({ ok: checked.ok, problems: checked.problems, published: published.ok ? 'ok' : published.error.code, sent: sentTo('fake-social').length - before }).toEqual({
      ok: false,
      problems: [{ accountId: social.id, path: `versions.${social.id}.firstComment`, message: `${social.name} (Fake Social) takes no first comment.` }],
      published: 'invalid_input',
      sent: 0,
    });
  }, LONG);

  const commented: Record<string, string> = {};
  for (const theme of ['light', 'dark'] as const) {
    for (const width of ['desktop', 'phone'] as const) {
      it(`${theme}, ${width}: the composer names the chosen accounts whose network takes no first comment, one or several`, async () => {
        const social = acct['fake-social'];
        const photos = acct['fake-photos'];
        commented['two'] ??= ok<{ id: string }>(
          await rest(h, SAM).call('social.posts.create', { accountIds: [photos.id, social.id], text: 'Gyoza night is every Wednesday.', firstComment: 'Which filling should we add next?' }),
          'drafting a post for Fake Photos and Fake Social with a first comment',
        ).id;
        const shown: Record<string, string | null> = {};
        for (const [key, id, text] of [['all four', allFour, TEXT], ['two', commented['two'], 'Gyoza night is every Wednesday.']] as const) {
          const page = await composer(id, text, theme, width);
          try {
            const skips = page.getByTestId('post-comment-skips');
            await skips.waitFor({ timeout: 30_000 }).catch(() => undefined);
            shown[key] = (await skips.count()) ? ((await skips.textContent()) ?? '').trim() : null;
            await skips.scrollIntoViewIfNeeded().catch(() => undefined);
            await page.screenshot({ path: join(shotDir(), `comment-skips-${key.replace(' ', '-')}-${theme}-${width}.png`) }).catch(() => undefined);
          } finally {
            await page.close().catch(() => undefined);
          }
        }
        console.log(`SOCIAL-PREVIEWS comment skips ${theme} ${width} ${JSON.stringify(shown)}`);
        expect(shown, `the composer names the accounts that go without the post's first comment (${theme}, ${width})`).toEqual({
          'all four': `${social.name}, ${acct['fake-shorts'].name}, ${acct['fake-posts'].name} take no first comment, so their posts go without it.`,
          two: `${social.name} takes no first comment, so its post goes without it.`,
        });
      }, LONG);
    }
  }
});
