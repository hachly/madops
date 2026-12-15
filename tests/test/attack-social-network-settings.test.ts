// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import type { Driver, Outcome } from '../src/drivers.ts';
import { boot, type Harness } from '../src/index.ts';
import { ok, rest } from './attack-records.ts';

let h: Harness;
const LONG = 10 * 60_000;
const SAM = 'Sam';
const ADMIN = 'Acme Admin';
const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

type Options = Record<string, string | number | boolean | null>;
interface Media {
  url: string;
  kind: string;
  seconds: number | null;
  bytes: number | null;
}
interface Version {
  text?: string;
  media?: Media[];
  firstComment?: string | null;
  options?: Options;
}
interface Post {
  id: string;
  status: string;
  contentVersion: number;
  text: string;
  notes: string;
  versions: Record<string, Version>;
  targets: { accountId: string; status: string; reason: string | null }[];
}
interface Setting {
  key: string;
  label: string;
  kind: string;
  choices: { value: string; label: string }[];
  maxLength: number | null;
  unset: string;
  unsetValue: boolean | null;
  help: string | null;
  media: string | null;
}
interface Network {
  name: string;
  label: string;
  settings?: Setting[];
}
interface Problem {
  accountId: string | null;
  path: string;
  message: string;
}

const tiktok = { id: '', name: '@marlowlanebakery', ref: '' };
const youtube = { id: '', name: 'Marlow Lane Bakery', ref: '' };
const photos = { id: '', name: 'Marlow Lane Bakes', ref: '' };
let VIDEO = '';

function stateOf(url: unknown): string {
  const state = typeof url === 'string' ? new URL(url).searchParams.get('state') : null;
  if (!state) throw new Error(`the sign-in link carries no state (${String(url)})`);
  return state;
}

beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  h.currentStep = 'attack-social-network-settings';
  const apis = h.fakes.socialApis;
  const live = async (network: 'tiktok' | 'youtube', username: string) => {
    const asked = ok<{ signInUrl: string | null }>(await rest(h, ADMIN).call('social-accounts.connect', { network }), `asking for ${network}'s sign-in link`);
    const made = apis[network].account({ name: username });
    const out = ok<{ accounts: { id: string; name: string }[] }>(await rest(h, ADMIN).call('social-accounts.connect', { network, code: made.code, state: stateOf(asked.signInUrl) }), `connecting ${network}`);
    const account = out.accounts[0];
    if (!account) throw new Error(`connecting ${network} answered no account`);
    return { id: account.id, name: account.name, ref: made.ref };
  };
  Object.assign(tiktok, await live('tiktok', 'marlowlanebakery'));
  Object.assign(youtube, await live('youtube', 'Marlow Lane Bakery'));
  const made = h.fakes.marketing.photos.account({ name: photos.name });
  const out = ok<{ accounts: { id: string; name: string }[] }>(await rest(h, ADMIN).call('social-accounts.connect', { network: 'fake-photos', code: made.code }), 'connecting Fake Photos');
  Object.assign(photos, { id: out.accounts[0]?.id ?? '', name: out.accounts[0]?.name ?? '', ref: made.ref });
  if (tiktok.name !== '@marlowlanebakery' || youtube.name !== 'Marlow Lane Bakery' || photos.name !== 'Marlow Lane Bakes') throw new Error(`guard: the accounts' names (${tiktok.name}, ${youtube.name}, ${photos.name})`);
  VIDEO = apis.media('rye-shaping.mp4', 300 * 1024, 'video/mp4');
}, LONG);
afterAll(async () => {
  await h?.close();
});

const sam = (): Driver => rest(h, SAM);
const cli = (): Driver => h.as(SAM, { subAccount: 'Acme' }).driver('cli');
const read = async (id: string, driver: Driver = sam()) => ok<Post>(await driver.call('social.posts.get', { id }), 'reading the post');
const video = () => ({ url: VIDEO, kind: 'video' as const, seconds: 12, bytes: 300 * 1024 });

function title(n: number): string {
  const points = [...'Shaping our rye sourdough 🍞 by hand at Marlow Lane before dawn, each loaf scored and proved overnight for a deep crust and a gentle tang. '.repeat(3)].slice(0, n);
  if (points.at(-1) === ' ') points[points.length - 1] = 'y';
  return points.join('');
}

interface TikTokSent {
  post_info: Record<string, unknown>;
  source_info: Record<string, unknown>;
}
interface YouTubeSent {
  query: Record<string, string>;
  snippet: Record<string, unknown>;
  status: Record<string, unknown>;
}

function requestsTo(host: string, method: string, path: string) {
  return h.fakes.http.requests.filter((r) => {
    const url = new URL(r.url);
    return r.method === method && url.hostname === host && url.pathname === path;
  });
}

function tiktokInit(text: string): TikTokSent | undefined {
  for (const r of requestsTo('open.tiktokapis.com', 'POST', '/v2/post/publish/video/init/')) {
    const body = JSON.parse(r.body) as TikTokSent;
    const caption = body.post_info['title'];
    if (typeof caption === 'string' && caption.includes(text)) return body;
  }
  return undefined;
}

function youtubeUpload(text: string): YouTubeSent | undefined {
  for (const r of requestsTo('www.googleapis.com', 'POST', '/upload/youtube/v3/videos')) {
    const body = JSON.parse(r.body) as { snippet?: Record<string, unknown>; status?: Record<string, unknown> };
    if (body.snippet?.['description'] === text) return { query: Object.fromEntries(new URL(r.url).searchParams), snippet: body.snippet, status: body.status ?? {} };
  }
  return undefined;
}

async function delivered(arrived: () => boolean, what: string, postId: string, extra: () => Promise<string> = () => Promise.resolve('')): Promise<void> {
  for (let i = 0; i < 16 && !arrived(); i++) {
    await pause(3_000);
    await h.clock.advance(20_000);
  }
  if (!arrived()) {
    const p = await read(postId);
    throw new Error(`${what}: never sent (post ${p.status}, targets ${JSON.stringify(p.targets)}) ${await extra()}`);
  }
}

describe('the tools', () => {
  it("social-accounts.networks answers TikTok's and YouTube's settings over REST and the CLI alike, none for the fake networks, and every choice it offers is one the network's check takes", async () => {
    const answer = ok<{ networks: Network[] }>(await sam().call('social-accounts.networks', {}), 'listing the networks over REST');
    const overCli = ok<{ networks: Network[] }>(await cli().call('social-accounts.networks', {}), 'listing the networks through the CLI');
    const shape = (n: Network | undefined) => (n?.settings ?? null)?.map((s) => ({ key: s.key, kind: s.kind, choices: s.choices.map((c) => c.value), maxLength: s.maxLength, unsetValue: s.unsetValue, media: s.media, saysUnset: s.unset.trim() !== '' }));
    const of = (name: string, a = answer) => a.networks.find((n) => n.name === name);
    console.log(`SOCIAL-SETTINGS networks ${JSON.stringify(answer.networks.map((n) => ({ name: n.name, settings: n.settings })))}`);
    const plain = { choices: [], maxLength: null, unsetValue: null, media: null, saysUnset: true };
    expect(shape(of('tiktok')), "TikTok's settings: who can watch (its four levels), comments, duets and stitches (a video's), the two brand switches, music (photos') and a title").toEqual([
      { ...plain, key: 'privacyLevel', kind: 'choice', choices: ['PUBLIC_TO_EVERYONE', 'MUTUAL_FOLLOW_FRIENDS', 'FOLLOWER_OF_CREATOR', 'SELF_ONLY'] },
      { ...plain, key: 'disableComment', kind: 'switch', unsetValue: false },
      { ...plain, key: 'disableDuet', kind: 'switch', unsetValue: false, media: 'video' },
      { ...plain, key: 'disableStitch', kind: 'switch', unsetValue: false, media: 'video' },
      { ...plain, key: 'brandContentToggle', kind: 'switch', unsetValue: false },
      { ...plain, key: 'brandOrganicToggle', kind: 'switch', unsetValue: false },
      { ...plain, key: 'autoAddMusic', kind: 'switch', unsetValue: false, media: 'image' },
      { ...plain, key: 'title', kind: 'text' },
    ]);
    const categories = ['1', '2', '10', '15', '17', '19', '20', '22', '23', '24', '25', '26', '27', '28', '29'];
    expect(shape(of('youtube')), "YouTube's settings: a title of at most 100, visibility, its 15 assignable categories, made for kids, tags of at most 500 and telling subscribers (told while unset)").toEqual([
      { ...plain, key: 'title', kind: 'text', maxLength: 100 },
      { ...plain, key: 'privacyStatus', kind: 'choice', choices: ['public', 'unlisted', 'private'] },
      { ...plain, key: 'categoryId', kind: 'choice', choices: categories },
      { ...plain, key: 'madeForKids', kind: 'switch', unsetValue: false },
      { ...plain, key: 'tags', kind: 'text', maxLength: 500 },
      { ...plain, key: 'notifySubscribers', kind: 'switch', unsetValue: true },
    ]);
    expect(
      answer.networks.filter((n) => n.name.startsWith('fake-')).map((n) => [n.name, n.settings]),
      'the fake networks declare no settings: an empty list each',
    ).toEqual(answer.networks.filter((n) => n.name.startsWith('fake-')).map((n) => [n.name, []]));
    expect(overCli.networks.map((n) => [n.name, n.settings]), 'the CLI answers the same settings').toEqual(answer.networks.map((n) => [n.name, n.settings]));

    for (const [account, network] of [
      [tiktok, of('tiktok')],
      [youtube, of('youtube')],
    ] as const) {
      const post = ok<Post>(await sam().call('social.posts.create', { accountIds: [account.id], text: `Fresh rye every morning at Marlow Lane (${account.name}).`, media: [video()] }), `drafting a post for ${account.name}`);
      const tried: { key: string; value: string | boolean; problems: string[] }[] = [];
      for (const s of network?.settings ?? []) {
        const values: (string | boolean)[] = s.kind === 'choice' ? s.choices.map((c) => c.value) : s.kind === 'switch' ? [true, false] : ['Rye week at Marlow Lane'];
        for (const value of values) {
          ok(await sam().call('social.posts.update', { id: post.id, versions: { [account.id]: { options: { [s.key]: value } } } }), `setting ${s.key} to ${String(value)}`);
          const checked = ok<{ ok: boolean; problems: Problem[] }>(await sam().call('social.posts.validate', { id: post.id }), `validating ${s.key} ${String(value)}`);
          tried.push({ key: s.key, value, problems: checked.problems.map((p) => `${p.path}: ${p.message}`) });
        }
      }
      expect(tried.filter((t) => t.problems.length > 0), `every setting ${account.name}'s network offers, at each of its values, passes its check`).toEqual([]);
      expect(tried.length, `guard: ${account.name}'s settings were tried`).toBeGreaterThan(5);
    }
  }, LONG);

  it('an explicit YouTube title past 100 characters and a category YouTube does not assign are refused at that setting by validate (REST and the CLI), schedule and publish; nothing is uploaded', async () => {
    const text = 'Inside the Marlow Lane bake house at four in the morning.';
    const long = title(101);
    const post = ok<Post>(
      await cli().call('social.posts.create', { accountIds: [youtube.id], text, media: [video()], versions: { [youtube.id]: { options: { title: long, categoryId: '18' } } } }),
      'an agent drafting the video through the CLI with a 101-character title and category 18 (Short Movies, which YouTube does not assign)',
    );
    expect((await read(post.id)).versions[youtube.id]?.options, 'guard: the draft keeps both settings as given').toEqual({ title: long, categoryId: '18' });
    const titlePath = `versions.${youtube.id}.options.title`;
    const categoryPath = `versions.${youtube.id}.options.categoryId`;
    const want = [
      { accountId: youtube.id, path: titlePath, message: `${youtube.name}: YouTube takes titles up to 100 characters; this one has 101.` },
      { accountId: youtube.id, path: categoryPath, message: expect.stringMatching(/^Marlow Lane Bakery: YouTube's category is one of its own by id: 1 \(Film & Animation\), .*27 \(Education\).*29 \(Nonprofits & Activism\)\.$/) as unknown as string },
    ];
    for (const [surface, driver] of [
      ['REST', sam()],
      ['the CLI', cli()],
    ] as const) {
      const checked = ok<{ ok: boolean; problems: Problem[] }>(await driver.call('social.posts.validate', { id: post.id }), `validating over ${surface}`);
      console.log(`SOCIAL-SETTINGS validate ${surface} ${JSON.stringify(checked)}`);
      expect({ ok: checked.ok, problems: checked.problems }, `validate over ${surface} names the title and the category, each at its setting`).toEqual({ ok: false, problems: want });
    }
    const refusal = (out: Outcome) => (out.ok ? { code: 'ok', paths: [] as string[] } : { code: out.error.code, paths: (out.error.fields ?? []).map((f) => f.path).sort() });
    const at = new Date(h.clock.now() + 86_400_000).toISOString();
    expect(refusal(await sam().call('social.posts.schedule', { id: post.id, at })), 'scheduling it is refused at both settings').toEqual({ code: 'invalid_input', paths: [categoryPath, titlePath] });
    expect(refusal(await sam().call('social.posts.publish', { id: post.id })), 'publishing it is refused at both settings').toEqual({ code: 'invalid_input', paths: [categoryPath, titlePath] });
    await h.clock.advance(60_000);
    await pause(2_000);
    expect(youtubeUpload(text), 'nothing reached YouTube').toBeUndefined();
    expect((await read(post.id)).status, 'the post stays a draft').toBe('draft');
  }, LONG);

  it("published over REST, the settings reach TikTok's init and YouTube's upload as chosen; a category given as a number goes as YouTube's id, a title of exactly 100 characters goes whole, and a post with no title of its own goes with its first line cut to 100", async () => {
    const text = 'Rye week at Marlow Lane: a new loaf every morning, Monday to Saturday.';
    const exact = title(100);
    expect([...exact].length, 'guard: the title is 100 code points').toBe(100);
    const post = ok<Post>(
      await cli().call('social.posts.create', {
        accountIds: [tiktok.id, youtube.id],
        text,
        media: [video()],
        versions: {
          [tiktok.id]: { options: { privacyLevel: 'PUBLIC_TO_EVERYONE', disableComment: false, disableStitch: false, brandContentToggle: true } },
          [youtube.id]: { options: { title: exact, categoryId: 27, privacyStatus: 'private', madeForKids: true, tags: 'sourdough, rye, bakery', notifySubscribers: true } },
        },
      }),
      "an agent drafting the post through the CLI with both networks' settings",
    );
    const firstLine = title(120);
    const untitledText = `${firstLine}\nCome in for a slice.`;
    const untitled = ok<Post>(await cli().call('social.posts.create', { accountIds: [youtube.id], text: untitledText, media: [video()] }), 'an agent drafting a video whose first line has 120 characters and no title of its own');
    for (const p of [post, untitled]) {
      const checked = ok<{ ok: boolean; problems: Problem[] }>(await sam().call('social.posts.validate', { id: p.id }), 'validating');
      expect(checked, 'guard: nothing to fix').toEqual({ ok: true, problems: [] });
      ok(await sam().call('social.posts.publish', { id: p.id }), 'Sam publishing it over REST');
    }
    await delivered(() => tiktokInit(text) !== undefined && youtubeUpload(text) !== undefined && youtubeUpload(untitledText) !== undefined, 'the posts', post.id);
    const tt = tiktokInit(text);
    const yt = youtubeUpload(text);
    const plain = youtubeUpload(untitledText);
    console.log(`SOCIAL-SETTINGS tools sent ${JSON.stringify({ tt, yt, plain })}`);
    expect(tt?.post_info, "TikTok's init: public, comments and stitches allowed as chosen (the creator's own settings turn stitches off), duets as the creator's settings say, branded content").toEqual({
      title: text,
      privacy_level: 'PUBLIC_TO_EVERYONE',
      disable_comment: false,
      disable_duet: false,
      disable_stitch: false,
      brand_content_toggle: true,
      brand_organic_toggle: false,
    });
    expect(tt?.source_info, 'the video TikTok pulls').toEqual({ source: 'PULL_FROM_URL', video_url: VIDEO });
    expect(yt, "YouTube's upload: the 100-character title whole, category 27 as text, private, made for kids, three tags, subscribers told").toEqual({
      query: { uploadType: 'resumable', part: 'snippet,status', notifySubscribers: 'true' },
      snippet: { title: exact, description: text, tags: ['sourdough', 'rye', 'bakery'], categoryId: '27' },
      status: { privacyStatus: 'private', selfDeclaredMadeForKids: true },
    });
    expect(plain, 'with no title of its own the video goes with its first line cut to 100, public, with no category').toEqual({
      query: { uploadType: 'resumable', part: 'snippet,status', notifySubscribers: 'true' },
      snippet: { title: [...firstLine].slice(0, 100).join(''), description: untitledText },
      status: { privacyStatus: 'public', selfDeclaredMadeForKids: false },
    });
  }, LONG);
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
  const dir = join(logs, newest, 'social-network-settings');
  mkdirSync(dir, { recursive: true });
  return dir;
}

type Theme = 'light' | 'dark';
type Width = 'desktop' | 'phone';
const WIDTHS = { desktop: { width: 1440, height: 1000 }, phone: { width: 390, height: 844 } } as const;
const DAYS: Record<`${Theme}-${Width}`, string> = { 'light-desktop': 'Saturday', 'light-phone': 'Sunday', 'dark-desktop': 'Monday', 'dark-phone': 'Tuesday' };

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

async function section(page: BrowserPage, name: string) {
  const found = page.getByTestId(`post-settings-${name}`);
  await found.waitFor({ timeout: 30_000 }).catch(() => undefined);
  return (await found.count()) === 1 ? found : null;
}

async function shownKeys(page: BrowserPage, name: string): Promise<string[]> {
  const ids = await page
    .getByTestId(`post-settings-${name}`)
    .locator('[data-testid^="post-setting-"]')
    .evaluateAll((els) => els.map((e) => (e as unknown as { getAttribute(n: string): string | null }).getAttribute('data-testid') ?? ''));
  return ids.map((t) => /^post-setting-([A-Za-z]+)$/.exec(t)?.[1]).filter((k): k is string => k !== undefined);
}

async function choose(page: BrowserPage, name: string, key: string, option: string): Promise<void> {
  await page.getByTestId(`post-settings-${name}`).getByTestId(`post-setting-${key}-input`).click();
  await page.getByRole('option', { name: option, exact: true }).click();
  await page.getByRole('listbox').waitFor({ state: 'detached', timeout: 10_000 }).catch(() => undefined);
}
const flip = (page: BrowserPage, name: string, key: string) => page.getByTestId(`post-settings-${name}`).getByTestId(`post-setting-${key}-input`).click();
const type = (page: BrowserPage, name: string, key: string, words: string) => page.getByTestId(`post-settings-${name}`).getByTestId(`post-setting-${key}-input`).fill(words);

async function settled(id: string, until: (p: Post) => boolean, what: string): Promise<Post> {
  const by = Date.now() + 30_000;
  for (;;) {
    const p = await read(id);
    if (until(p)) return p;
    if (Date.now() > by) throw new Error(`${what}: the post never got there (${JSON.stringify(p)})`);
    await pause(250);
  }
}

async function save(page: BrowserPage, id: string, note: string): Promise<Post> {
  await page.getByTestId('post-notes').fill(note);
  await page.getByTestId('post-save').click();
  const saved = await settled(id, (p) => p.notes === note, `the save with note '${note}'`);
  for (let i = 0; i < 50 && !(await page.getByTestId('post-save').isEnabled()); i++) await page.waitForTimeout(200);
  await page.waitForTimeout(1_500);
  return saved;
}

type Spot = ReturnType<BrowserPage['locator']>;

const colourOf = (spot: Spot) => spot.evaluate((el) => (globalThis as unknown as { getComputedStyle(e: unknown): { color: string } }).getComputedStyle(el).color);

async function contrastOf(spot: Spot): Promise<number> {
  return spot.first().evaluate((node) => {
    interface Canvas2d {
      fillStyle: string;
      clearRect(x: number, y: number, w: number, h: number): void;
      fillRect(x: number, y: number, w: number, h: number): void;
      getImageData(x: number, y: number, w: number, h: number): { data: ArrayLike<number> };
    }
    interface El {
      parentElement: El | null;
    }
    const el = node as unknown as El;
    const doc = (globalThis as unknown as { document: { createElement(tag: 'canvas'): { getContext(kind: '2d', o: { willReadFrequently: boolean }): Canvas2d | null } } }).document;
    const view = globalThis as unknown as { getComputedStyle(el: El): { color: string; backgroundColor: string } };
    const ctx = doc.createElement('canvas').getContext('2d', { willReadFrequently: true });
    if (!ctx) return -1;
    type Rgba = [number, number, number, number];
    const rgba = (color: string): Rgba => {
      ctx.clearRect(0, 0, 1, 1);
      ctx.fillStyle = '#000';
      ctx.fillStyle = color;
      ctx.fillRect(0, 0, 1, 1);
      const d = ctx.getImageData(0, 0, 1, 1).data;
      return [d[0] ?? 0, d[1] ?? 0, d[2] ?? 0, (d[3] ?? 0) / 255];
    };
    const lum = ([r, g, b]: Rgba) => {
      const f = (v: number) => {
        const s = v / 255;
        return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
      };
      return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b);
    };
    let bg: Rgba = [255, 255, 255, 1];
    for (let n: El | null = el; n; n = n.parentElement) {
      const c = rgba(view.getComputedStyle(n).backgroundColor);
      if (c[3] > 0.5) {
        bg = c;
        break;
      }
    }
    const a = lum(rgba(view.getComputedStyle(el).color));
    const b = lum(bg);
    return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
  });
}

async function fits(page: BrowserPage, width: Width, what: string): Promise<void> {
  const box = await page.getByTestId('post-settings').boundingBox();
  const scroll = await page.evaluate(() => {
    const d = (globalThis as unknown as { document: { documentElement: { scrollWidth: number; clientWidth: number } } }).document.documentElement;
    return { scrollWidth: d.scrollWidth, clientWidth: d.clientWidth };
  });
  expect(
    { inside: box !== null && box.x >= 0 && box.x + box.width <= WIDTHS[width].width + 1, sideways: scroll.scrollWidth > scroll.clientWidth + 1 },
    `${what}: the settings card fits the ${WIDTHS[width].width}px screen and the page does not scroll sideways (${JSON.stringify({ box, scroll })})`,
  ).toEqual({ inside: true, sideways: false });
}

async function shot(page: BrowserPage, name: string, spot: Spot): Promise<void> {
  await spot.first().scrollIntoViewIfNeeded().catch(() => undefined);
  await page.waitForTimeout(200);
  await page.screenshot({ path: join(shotDir(), `${name}.png`) }).catch(() => undefined);
}

const PHOTO = { url: 'https://images.marlowlanebakery.example/rye-crumb.jpg', kind: 'image', bytes: 140_000 } as const;
const COMMENT = 'Order a whole loaf for pick-up through the link in our bio.';
const PHOTO_OPTIONS = { altText: 'A cut rye loaf showing its open crumb', shareToFeed: true };
const TIKTOK_CHOSEN = { privacyLevel: 'MUTUAL_FOLLOW_FRIENDS', disableComment: true, brandOrganicToggle: true, title: 'Rye is back' };
const YOUTUBE_CHOSEN = { title: 'How we shape our rye sourdough', privacyStatus: 'unlisted', categoryId: '26', tags: 'sourdough, rye, bakery', notifySubscribers: false };

const photosVersion = (p: Post) => {
  const v = p.versions[photos.id];
  return { media: (v?.media ?? []).map((m) => ({ url: m.url, kind: m.kind })), firstComment: v?.firstComment, options: v?.options };
};
const PHOTOS_VERSION = { media: [{ url: PHOTO.url, kind: PHOTO.kind }], firstComment: COMMENT, options: PHOTO_OPTIONS };

describe("the composer offers TikTok's and YouTube's settings and keeps only what is chosen", () => {
  for (const theme of ['light', 'dark'] as const) {
    for (const width of ['desktop', 'phone'] as const) {
      it(`${theme}, ${width}: a setting is stored only once chosen, a notes-only save keeps them, and Post now delivers them to TikTok and YouTube`, async () => {
        const text = `Rye sourdough is back on the shelves from ${DAYS[`${theme}-${width}`]}.`;
        const made = ok<Post>(
          await cli().call('social.posts.create', { accountIds: [tiktok.id, youtube.id, photos.id], text, media: [video()], versions: { [photos.id]: { media: [PHOTO], firstComment: COMMENT, options: PHOTO_OPTIONS } } }),
          'Sam drafting the post through the CLI',
        );
        const page = await composer(made.id, text, theme, width);
        try {
          const tt = await section(page, tiktok.name);
          const yt = await section(page, youtube.name);
          expect({ tiktok: tt !== null, youtube: yt !== null, photos: (await page.getByTestId(`post-settings-${photos.name}`).count()) > 0 }, `the composer shows a settings section for TikTok and YouTube, and none for Fake Photos (${theme}, ${width})`).toEqual({
            tiktok: true,
            youtube: true,
            photos: false,
          });
          expect(
            { tiktok: await shownKeys(page, tiktok.name), youtube: await shownKeys(page, youtube.name) },
            'each section shows the settings a video takes (TikTok leaves out music, which only photos take)',
          ).toEqual({
            tiktok: ['privacyLevel', 'disableComment', 'disableDuet', 'disableStitch', 'brandContentToggle', 'brandOrganicToggle', 'title'],
            youtube: ['title', 'privacyStatus', 'categoryId', 'madeForKids', 'tags', 'notifySubscribers'],
          });

          const first = await save(page, made.id, `Check the shelf labels first (${theme}, ${width}).`);
          await flip(page, youtube.name, 'madeForKids');
          await flip(page, youtube.name, 'notifySubscribers');
          await choose(page, youtube.name, 'privacyStatus', 'Private');
          await type(page, tiktok.name, 'title', 'Rye');
          await flip(page, tiktok.name, 'disableComment');
          await page.waitForTimeout(300);
          await flip(page, youtube.name, 'madeForKids');
          await flip(page, youtube.name, 'notifySubscribers');
          await choose(page, youtube.name, 'privacyStatus', 'Not set: Public');
          await type(page, tiktok.name, 'title', '');
          await flip(page, tiktok.name, 'disableComment');
          const roundTrip = await save(page, made.id, `Settings looked at, none kept (${theme}, ${width}).`);
          console.log(`SOCIAL-SETTINGS ${theme} ${width} untouched ${JSON.stringify({ first: [first.contentVersion, first.versions], roundTrip: [roundTrip.contentVersion, roundTrip.versions] })}`);
          expect(
            { tiktok: roundTrip.versions[tiktok.id]?.options, youtube: roundTrip.versions[youtube.id]?.options, photos: photosVersion(roundTrip), contentVersion: [first.contentVersion, roundTrip.contentVersion] },
            'saves with no setting chosen (a note; a switch set and set back, a visibility then Not set, a title typed and cleared) store no setting and leave the content version',
          ).toEqual({ tiktok: undefined, youtube: undefined, photos: PHOTOS_VERSION, contentVersion: [made.contentVersion, made.contentVersion] });

          await choose(page, tiktok.name, 'privacyLevel', 'Friends');
          await flip(page, tiktok.name, 'disableComment');
          await flip(page, tiktok.name, 'brandOrganicToggle');
          await type(page, tiktok.name, 'title', TIKTOK_CHOSEN.title);
          await type(page, youtube.name, 'title', YOUTUBE_CHOSEN.title);
          await choose(page, youtube.name, 'privacyStatus', 'Unlisted');
          await choose(page, youtube.name, 'categoryId', 'Howto & Style');
          await type(page, youtube.name, 'tags', YOUTUBE_CHOSEN.tags);
          await flip(page, youtube.name, 'notifySubscribers');
          expect(await page.getByTestId(`post-settings-${youtube.name}`).getByTestId('post-setting-title-count').textContent(), "YouTube's title counts against its 100").toBe(`${YOUTUBE_CHOSEN.title.length}/100`);
          await shot(page, `chosen-tiktok-${theme}-${width}`, page.getByTestId(`post-settings-${tiktok.name}`));
          await shot(page, `chosen-youtube-${theme}-${width}`, page.getByTestId(`post-settings-${youtube.name}`).getByTestId('post-setting-notifySubscribers'));
          const ytSection = page.getByTestId(`post-settings-${youtube.name}`);
          const reads = {
            heading: await contrastOf(ytSection.locator('h3')),
            label: await contrastOf(ytSection.getByTestId('post-setting-categoryId').locator('label')),
            unset: await contrastOf(page.getByTestId(`post-settings-${tiktok.name}`).getByTestId('post-setting-disableDuet').getByText('Not set:')),
            count: await contrastOf(ytSection.getByTestId('post-setting-title-count')),
          };
          expect(Object.entries(reads).filter(([, c]) => !(c >= 4.5)), `the section's words read on their ground, 4.5:1 or more (${JSON.stringify(reads)}; ${theme}, ${width})`).toEqual([]);
          if (width === 'phone') await fits(page, width, `${theme}, phone`);
          const chosen = await save(page, made.id, `Rye launch settings set (${theme}, ${width}).`);
          console.log(`SOCIAL-SETTINGS ${theme} ${width} chosen ${JSON.stringify({ contentVersion: chosen.contentVersion, versions: chosen.versions })}`);
          expect(
            { tiktok: chosen.versions[tiktok.id]?.options, youtube: chosen.versions[youtube.id]?.options, photos: photosVersion(chosen), contentVersion: chosen.contentVersion },
            `only the settings Sam picked are stored, each as the network names it, Fake Photos' version kept whole, as one change (${theme}, ${width})`,
          ).toEqual({ tiktok: TIKTOK_CHOSEN, youtube: YOUTUBE_CHOSEN, photos: PHOTOS_VERSION, contentVersion: made.contentVersion + 1 });
          const viaCli = await read(made.id, cli());
          expect({ tiktok: viaCli.versions[tiktok.id]?.options, youtube: viaCli.versions[youtube.id]?.options }, 'the CLI reads the same settings').toEqual({ tiktok: TIKTOK_CHOSEN, youtube: YOUTUBE_CHOSEN });

          const noted = await save(page, made.id, `Ask the counter staff to mention rye week (${theme}, ${width}).`);
          expect(
            { tiktok: noted.versions[tiktok.id]?.options, youtube: noted.versions[youtube.id]?.options, photos: photosVersion(noted), contentVersion: noted.contentVersion },
            'a notes-only save keeps every setting and the content version',
          ).toEqual({ tiktok: TIKTOK_CHOSEN, youtube: YOUTUBE_CHOSEN, photos: PHOTOS_VERSION, contentVersion: chosen.contentVersion });

          await page.getByTestId('post-now').click();
          const said = async () => `composer: ${(await page.getByTestId('post-error').textContent().catch(() => null)) ?? ''} ${(await page.getByTestId('post-problems').textContent().catch(() => null)) ?? ''}`;
          await delivered(() => tiktokInit(text) !== undefined && youtubeUpload(text) !== undefined && h.fakes.marketing.photos.posts(photos.ref).some((p) => p.payload?.text === text), 'Post now', made.id, said);
          const toTikTok = tiktokInit(text);
          const toYouTube = youtubeUpload(text);
          const toPhotos = h.fakes.marketing.photos.posts(photos.ref).find((p) => p.payload?.text === text)?.payload;
          console.log(`SOCIAL-SETTINGS ${theme} ${width} sent ${JSON.stringify({ toTikTok, toYouTube, toPhotos })}`);
          expect(toTikTok?.post_info, "TikTok's init: friends, comments off, promoting the business, the title before the words; duets and stitches as the creator's own settings say (stitches off), not branded content").toEqual({
            title: `${TIKTOK_CHOSEN.title}\n\n${text}`,
            privacy_level: 'MUTUAL_FOLLOW_FRIENDS',
            disable_comment: true,
            disable_duet: false,
            disable_stitch: true,
            brand_content_toggle: false,
            brand_organic_toggle: true,
          });
          expect(toYouTube, "YouTube's upload: the title, Howto & Style (26), the tags, unlisted, not made for kids, subscribers not told").toEqual({
            query: { uploadType: 'resumable', part: 'snippet,status', notifySubscribers: 'false' },
            snippet: { title: YOUTUBE_CHOSEN.title, description: text, tags: ['sourdough', 'rye', 'bakery'], categoryId: '26' },
            status: { privacyStatus: 'unlisted', selfDeclaredMadeForKids: false },
          });
          expect({ options: toPhotos?.options, firstComment: toPhotos?.firstComment, media: toPhotos?.media.map((m) => m.url) }, 'Fake Photos gets its own photo, first comment and settings').toEqual({ options: PHOTO_OPTIONS, firstComment: COMMENT, media: [PHOTO.url] });
          await page.waitForTimeout(800);
          await shot(page, `posted-${theme}-${width}`, page.getByTestId(`target-${youtube.name}`));
        } finally {
          await page.close().catch(() => undefined);
        }
      }, LONG);

      it(`${theme}, ${width}: a YouTube title past 100 counts red and, with a category YouTube does not assign, is refused under each setting; Post now uploads nothing; fixed, it saves with no problem`, async () => {
        const text = `Scoring the ${DAYS[`${theme}-${width}`]} rye loaves at Marlow Lane.`;
        const made = ok<Post>(await cli().call('social.posts.create', { accountIds: [youtube.id], text, media: [video()], versions: { [youtube.id]: { options: { categoryId: '44' } } } }), 'an agent drafting the video with category 44 (Trailers, which YouTube does not assign)');
        const page = await composer(made.id, text, theme, width);
        try {
          const yt = await section(page, youtube.name);
          expect(yt !== null, `the composer shows YouTube's settings (${theme}, ${width})`).toBe(true);
          const within = page.getByTestId(`post-settings-${youtube.name}`);
          expect(await within.getByTestId('post-setting-categoryId-input').textContent(), 'the category the agent stored shows as it is').toBe('44');
          const long = title(101);
          await type(page, youtube.name, 'title', long);
          const count = within.getByTestId('post-setting-title-count');
          expect(await count.textContent(), 'the title counts 101 of 100').toBe('101/100');
          const overColour = await colourOf(count);
          const saved = await save(page, made.id, `Check the title with the baker (${theme}, ${width}).`);
          expect(saved.versions[youtube.id]?.options, 'the draft keeps the title typed and the stored category').toEqual({ categoryId: '44', title: long });
          const problem = (key: string) => within.getByTestId(`post-setting-${key}-problem`);
          await problem('title').waitFor({ timeout: 15_000 }).catch(() => undefined);
          const under = {
            title: (await problem('title').count()) ? await problem('title').textContent() : null,
            category: (await problem('categoryId').count()) ? await problem('categoryId').textContent() : null,
          };
          const notice = (await page.getByTestId('post-problems').textContent().catch(() => null)) ?? '';
          console.log(`SOCIAL-SETTINGS ${theme} ${width} problems ${JSON.stringify({ under, notice })}`);
          expect(
            { title: under.title, category: /^YouTube's category is one of its own by id: 1 \(Film & Animation\), .*29 \(Nonprofits & Activism\)\.$/.test(under.category ?? '') },
            `each setting says its problem under it, without the account's name (${theme}, ${width})`,
          ).toEqual({ title: 'YouTube takes titles up to 100 characters; this one has 101.', category: true });
          expect(
            { titleOnce: notice.split(`${youtube.name}: YouTube takes titles up to 100 characters; this one has 101.`).length - 1, doubled: notice.includes(`${youtube.name}: ${youtube.name}:`) },
            'the problems above name the account once each',
          ).toEqual({ titleOnce: 1, doubled: false });
          const reads = { problem: await contrastOf(problem('title')), count: await contrastOf(count) };
          expect(Object.entries(reads).filter(([, c]) => !(c >= 4.5)), `the problem and the red count read on their ground (${JSON.stringify(reads)}; ${theme}, ${width})`).toEqual([]);
          expect(overColour, "the count past 100 is drawn in the problem's colour").toBe(await colourOf(problem('title')));
          if (width === 'phone') await fits(page, width, `${theme}, phone, with problems`);
          await shot(page, `refused-${theme}-${width}`, problem('categoryId'));

          await page.getByTestId('post-now').click();
          await page.waitForTimeout(1_500);
          await h.clock.advance(60_000);
          await pause(2_000);
          expect({ uploaded: youtubeUpload(text) !== undefined, status: (await read(made.id)).status }, 'Post now uploads nothing and the post stays a draft').toEqual({ uploaded: false, status: 'draft' });

          const fixed = title(100);
          await type(page, youtube.name, 'title', fixed);
          expect(await count.textContent(), 'the title counts 100 of 100').toBe('100/100');
          expect(await colourOf(count), 'at 100 the count is no longer in the problem colour').not.toBe(overColour);
          await choose(page, youtube.name, 'categoryId', 'Education');
          const after = await save(page, made.id, `Title and category fixed (${theme}, ${width}).`);
          await page.waitForTimeout(800);
          expect(
            { options: after.versions[youtube.id]?.options, problems: await within.locator('[data-testid$="-problem"]').count(), notice: await page.getByTestId('post-problems').count() },
            'fixed (100 characters, Education), it saves with no problem shown',
          ).toEqual({ options: { categoryId: '27', title: fixed }, problems: 0, notice: 0 });
          await shot(page, `fixed-${theme}-${width}`, within.getByTestId('post-setting-categoryId'));
        } finally {
          await page.close().catch(() => undefined);
        }
      }, LONG);
    }
  }
});
