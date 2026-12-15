// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import type { Driver } from '../src/drivers.ts';
import { boot, type Harness } from '../src/index.ts';
import { ok, rest } from './attack-records.ts';

let h: Harness;
const LONG = 10 * 60_000;
const DAY = 86_400_000;
const SAM = 'Sam';
const ADMIN = 'Acme Admin';
const OWNER = 'Acme Owner';
const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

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
  options?: Record<string, unknown>;
}
interface Post {
  id: string;
  status: string;
  approval: string;
  contentVersion: number;
  text: string;
  notes: string;
  media: Media[];
  firstComment: string | null;
  versions: Record<string, Version>;
}

let photos = { id: '', name: 'Harbourside Ramen' };
let social = { id: '', name: 'Harbourside Ramen Kitchen' };

beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  h.currentStep = 'attack-social-keep-versions';
  const connect = async (network: 'fake-photos' | 'fake-social', name: string) => {
    const fake = network === 'fake-photos' ? h.fakes.marketing.photos : h.fakes.marketing.social;
    const { code } = fake.account({ name });
    const out = ok<{ accounts: { id: string; name: string }[] }>(await rest(h, ADMIN).call('social-accounts.connect', { network, code }), `connecting ${name}`);
    const id = out.accounts[0]?.id;
    if (!id) throw new Error(`no account connected for ${name}`);
    return { id, name };
  };
  photos = await connect('fake-photos', photos.name);
  social = await connect('fake-social', social.name);
}, LONG);
afterAll(async () => {
  await h?.close();
});

const sam = (): Driver => rest(h, SAM);
const cli = (): Driver => h.as(SAM, { subAccount: 'Acme' }).driver('cli');
const read = async (id: string, driver: Driver = sam()) => ok<Post>(await driver.call('social.posts.get', { id }), 'reading the post');

const TEXT = 'Our winter ramen is back from Friday.';
const PHOTO = { url: 'https://images.harboursideramen.example/tonkotsu.jpg', kind: 'image', bytes: 120_000 } as const;
const KITCHEN = { url: 'https://images.harboursideramen.example/kitchen.jpg', kind: 'image', bytes: 98_000 } as const;
const BROTH = { url: 'https://images.harboursideramen.example/broth.mp4', kind: 'video', seconds: 45, bytes: 8_400_000 } as const;
const COMMENT = 'Book a table through the link in our bio.';
const OPTIONS = { altText: 'A bowl of tonkotsu ramen on a wooden table', shareToFeed: true };

function parts(p: Post) {
  const media = (m: Media[] | undefined) => (m ?? []).map((x) => ({ url: x.url, kind: x.kind, seconds: x.seconds, bytes: x.bytes }));
  const version = (v: Version | undefined) => ({ media: media(v?.media), firstComment: v?.firstComment, options: v?.options });
  return { postMedia: media(p.media), postComment: p.firstComment, photos: version(p.versions[photos.id]), social: version(p.versions[social.id]) };
}
const EXPECTED_PARTS = {
  postMedia: [{ ...BROTH }],
  postComment: null,
  photos: { media: [{ ...PHOTO, seconds: null }], firstComment: COMMENT, options: OPTIONS },
  social: { media: [{ ...KITCHEN, seconds: null }], firstComment: undefined, options: undefined },
};

async function approvedPost(): Promise<Post> {
  const made = ok<Post>(
    await cli().call('social.posts.create', {
      accountIds: [photos.id, social.id],
      text: TEXT,
      media: [BROTH],
      versions: { [photos.id]: { media: [PHOTO], firstComment: COMMENT, options: OPTIONS }, [social.id]: { media: [KITCHEN] } },
    }),
    'Sam drafting the post through the CLI',
  );
  ok(await rest(h, ADMIN).call('social.posts.schedule', { id: made.id, at: new Date(h.clock.now() + 3 * DAY).toISOString() }), 'scheduling it three days ahead');
  const asked = ok<{ contentVersion: number }>(await rest(h, ADMIN).call('campaigns.approval.request', { id: made.id, approverIds: [h.world.user(OWNER).id] }), "sending it to Acme's Owner");
  ok(await rest(h, OWNER).call('campaigns.approval.decide', { id: made.id, decision: 'approve', contentVersion: asked.contentVersion }), "Acme's Owner approving it");
  const post = await read(made.id, cli());
  expect({ status: post.status, approval: post.approval, parts: parts(post) }, 'guard: the post is approved and scheduled, holding every part (read through the CLI)').toEqual({ status: 'scheduled', approval: 'approved', parts: EXPECTED_PARTS });
  return post;
}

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
  const dir = join(logs, newest, 'social-keep-versions');
  mkdirSync(dir, { recursive: true });
  return dir;
}

async function settled(id: string, until: (p: Post) => boolean, what: string): Promise<Post> {
  const by = Date.now() + 30_000;
  for (;;) {
    const p = await read(id);
    if (until(p)) return p;
    if (Date.now() > by) throw new Error(`${what}: the post never got there (${JSON.stringify(p)})`);
    await pause(250);
  }
}

type Theme = 'light' | 'dark';
const WIDTHS = { desktop: { width: 1440, height: 1000 }, phone: { width: 390, height: 844 } } as const;

async function composer(id: string, theme: Theme, width: keyof typeof WIDTHS): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ as: SAM, subAccount: 'Acme' });
  await page.setViewportSize(WIDTHS[width]);
  await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)} }))` });
  await page.goto(browser.path('Acme', `marketing/posts/${id}`));
  await page.waitForFunction((t) => (globalThis as unknown as { document: { documentElement: { classList: { contains(c: string): boolean } } } }).document.documentElement.classList.contains(t), theme, { timeout: 30_000 });
  const text = page.getByTestId('post-text');
  for (let i = 0; i < 150 && (await text.inputValue().catch(() => '')) !== TEXT; i++) await page.waitForTimeout(200);
  expect(await text.inputValue(), `guard: the composer loaded the post (${theme}, ${width})`).toBe(TEXT);
  await page.getByTestId(`post-account-${photos.name}`).waitFor({ timeout: 30_000 });
  await page.getByTestId(`post-account-${social.name}`).waitFor({ timeout: 30_000 });
  return page;
}

describe("the composer keeps each account's media, first comment and network settings", () => {
  for (const theme of ['light', 'dark'] as const) {
    for (const width of ['desktop', 'phone'] as const) {
      it(`${theme}, ${width}: a notes-only save keeps every part, the content version and the approval; tailoring the words and turning it off keep the parts`, async () => {
        const post = await approvedPost();
        const page = await composer(post.id, theme, width);
        const dir = shotDir();
        try {
          const note = `Chef asked to keep the bio line (${theme}, ${width}).`;
          await page.getByTestId('post-notes').fill(note);
          await page.getByTestId('post-save').click();
          const noted = await settled(post.id, (p) => p.notes === note, 'the notes-only save');
          await page.waitForTimeout(500);
          await page.screenshot({ path: join(dir, `notes-saved-${theme}-${width}.png`), fullPage: true }).catch(() => undefined);
          console.log(`SOCIAL-KEEP-VERSIONS ${theme} ${width} after notes ${JSON.stringify({ contentVersion: [post.contentVersion, noted.contentVersion], approval: noted.approval, status: noted.status, versions: noted.versions })}`);
          expect(
            { parts: parts(noted), contentVersion: noted.contentVersion, approval: noted.approval, status: noted.status },
            `a notes-only save from the composer changes nothing that goes out (${theme}, ${width})`,
          ).toEqual({ parts: EXPECTED_PARTS, contentVersion: post.contentVersion, approval: 'approved', status: 'scheduled' });
          expect(parts(await read(post.id, cli())), 'the CLI reads the same parts').toEqual(EXPECTED_PARTS);

          const words = 'Our winter ramen is back from Friday. Tag a friend who needs a bowl.';
          await page.getByTestId('post-tailor').click();
          const box = page.getByTestId(`version-${photos.name}`);
          await box.waitFor({ timeout: 30_000 });
          await box.fill(words);
          await page.getByTestId('post-save').click();
          const tailored = await settled(post.id, (p) => p.versions[photos.id]?.text === words, 'the tailored save');
          await page.waitForTimeout(500);
          await page.screenshot({ path: join(dir, `tailored-${theme}-${width}.png`), fullPage: true }).catch(() => undefined);
          console.log(`SOCIAL-KEEP-VERSIONS ${theme} ${width} after tailoring ${JSON.stringify({ contentVersion: tailored.contentVersion, approval: tailored.approval, status: tailored.status, versions: tailored.versions })}`);
          expect(
            { parts: parts(tailored), words: tailored.versions[photos.id]?.text, text: tailored.text, contentVersion: tailored.contentVersion },
            `tailoring Fake Photos' words keeps every version's media, first comment and settings (${theme}, ${width}); the words are one change`,
          ).toEqual({ parts: EXPECTED_PARTS, words, text: TEXT, contentVersion: post.contentVersion + 1 });

          await page.getByTestId('post-tailor').click();
          await page.getByTestId('post-save').click();
          const untailored = await settled(post.id, (p) => Object.values(p.versions).every((v) => v.text === undefined), 'the save with tailoring off');
          await page.waitForTimeout(500);
          await page.screenshot({ path: join(dir, `untailored-${theme}-${width}.png`), fullPage: true }).catch(() => undefined);
          expect(
            { parts: parts(untailored), text: untailored.text, contentVersion: untailored.contentVersion },
            `turning tailoring off drops the versions' words only (${theme}, ${width})`,
          ).toEqual({ parts: EXPECTED_PARTS, text: TEXT, contentVersion: post.contentVersion + 2 });
          expect(parts(await read(post.id, cli())), 'the CLI reads the same parts at the end').toEqual(EXPECTED_PARTS);
        } finally {
          await page.close().catch(() => undefined);
        }
      }, LONG);
    }
  }
});
