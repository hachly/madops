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
import { asRole, entryOf, ok, rest } from './attack-records.ts';

let h: Harness;
const LONG = 10 * 60_000;
const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;
const SAM = 'Sam';
const ADMIN = 'Acme Admin';
const GHOST = '0193f7a2-5c1e-7d40-9b8a-3e6f1c2d4b5a';
const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

interface Payload {
  network: string;
  text: string;
  link: string | null;
  firstComment: string | null;
  options?: Readonly<Record<string, unknown>>;
}
interface Version {
  text?: string;
  firstComment?: string | null;
  options?: Record<string, unknown>;
}
interface Post {
  id: string;
  status: string;
  text: string;
  firstComment: string | null;
  accountIds: string[];
  versions: Record<string, Version>;
  tags: string[];
  notes: string;
  targets: { accountId: string; status: string; reason: string | null }[];
}
interface Row {
  row: number;
  status: string;
  postId: string | null;
  at: string | null;
  reason: string | null;
  accountIds: string[];
  words: string;
  tailored: string[];
}
interface Imported {
  preview: boolean;
  scheduled: number;
  drafted: number;
  rejected: number;
  rows: Row[];
  rejectedCsv: string | null;
  ignoredColumns: string[];
}
interface Template {
  filename: string;
  contentType: string;
  csv: string;
  columns: { header: string; means: string; network: string | null }[];
}
interface Value {
  id: string;
  name: string;
  value: string;
}
interface Account {
  id: string;
  name: string;
  ref: string;
}

const social: Account = { id: '', name: 'Harbourside Ramen Kitchen', ref: '' };
const photos: Account = { id: '', name: 'Harbourside Ramen', ref: '' };
const shorts: Account = { id: '', name: 'Harbourside Ramen Shorts', ref: '' };
const youtube: Account = { id: '', name: 'Harbourside Ramen TV', ref: '' };
const birch: Account = { id: '', name: 'Birch Bakery Photos', ref: '' };
let VIDEO = '';

const sam = (): Driver => rest(h, SAM);
const admin = (): Driver => rest(h, ADMIN);
const cli = (): Driver => h.as(SAM, { subAccount: 'Acme' }).driver('cli');
const read = async (id: string, driver: Driver = sam()) => ok<Post>(await driver.call('social.posts.get', { id }), 'reading the post');
const field = (v: Value | string) => `{{custom_values.${typeof v === 'string' ? v : v.id}}}`;
const at = (hours: number) => new Date(h.clock.now() + hours * HOUR).toISOString();
const q = (s: string) => `"${s.replace(/"/g, '""')}"`;
const csvOf = (rows: readonly (readonly string[])[]) => `${rows.map((r) => r.map(q).join(',')).join('\n')}\n`;
const sorted = (ids: readonly string[]) => [...ids].sort();

async function customValue(name: string, value: string): Promise<Value> {
  const made = ok<Value>(await admin().call('custom-values.create', { name, value }), `the Acme Admin adding the custom value ${name}`);
  return { id: made.id, name, value };
}

function stateOf(url: unknown): string {
  const state = typeof url === 'string' ? new URL(url).searchParams.get('state') : null;
  if (!state) throw new Error(`the sign-in link carries no state (${String(url)})`);
  return state;
}

type FakeName = 'fake-social' | 'fake-photos' | 'fake-shorts';
const fakeOf = (network: FakeName) => (network === 'fake-social' ? h.fakes.marketing.social : network === 'fake-photos' ? h.fakes.marketing.photos : h.fakes.marketing.shorts);

async function connectFake(target: Account, network: FakeName, who = ADMIN, subAccount = 'Acme'): Promise<void> {
  const made = fakeOf(network).account({ name: target.name });
  const out = ok<{ accounts: { id: string; name: string }[] }>(await rest(h, who, subAccount).call('social-accounts.connect', { network, code: made.code }), `connecting ${target.name}`);
  const account = out.accounts[0];
  if (!account || account.name !== target.name) throw new Error(`guard: connecting ${target.name} answered ${JSON.stringify(out.accounts)}`);
  Object.assign(target, { id: account.id, ref: made.ref });
}

beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  h.currentStep = 'attack-social-csv-networks';
  await connectFake(social, 'fake-social');
  await connectFake(photos, 'fake-photos');
  await connectFake(shorts, 'fake-shorts');
  const apis = h.fakes.socialApis;
  const asked = ok<{ signInUrl: string | null }>(await admin().call('social-accounts.connect', { network: 'youtube' }), "asking for YouTube's sign-in link");
  const made = apis.youtube.account({ name: youtube.name });
  const out = ok<{ accounts: { id: string; name: string }[] }>(await admin().call('social-accounts.connect', { network: 'youtube', code: made.code, state: stateOf(asked.signInUrl) }), 'connecting YouTube');
  const account = out.accounts[0];
  if (!account || account.name !== youtube.name) throw new Error(`guard: connecting YouTube answered ${JSON.stringify(out.accounts)}`);
  Object.assign(youtube, { id: account.id, ref: made.ref });
  await connectFake(birch, 'fake-photos', 'Birch Admin', 'Birch');
  VIDEO = apis.media('broth-from-scratch.mp4', 300 * 1024, 'video/mp4');
  const zone = ok<{ value: string }>(await admin().call('settings.get', { key: 'general.time-zone' }), "reading Acme's time zone");
  expect(zone.value, "guard: Acme's time zone, which the template's example time is in").toBe('UTC');
}, LONG);
afterAll(async () => {
  await h?.close();
});

function sentTo(a: Account, network: FakeName, start: string): Payload[] {
  return fakeOf(network)
    .posts(a.ref)
    .flatMap((p) => (p.payload !== null && p.payload.text.startsWith(start) ? [p.payload as Payload] : []));
}
const shown = (p: Payload) => ({ text: p.text, firstComment: p.firstComment });

function anywhere(start: string): Payload[] {
  return [...sentTo(social, 'fake-social', start), ...sentTo(photos, 'fake-photos', start), ...sentTo(shorts, 'fake-shorts', start), ...sentTo(birch, 'fake-photos', start)];
}

interface YouTubeSent {
  query: Record<string, string>;
  snippet: Record<string, unknown>;
  status: Record<string, unknown>;
}

function youtubeUpload(text: string): YouTubeSent | undefined {
  for (const r of h.fakes.http.requests) {
    const url = new URL(r.url);
    if (r.method !== 'POST' || url.hostname !== 'www.googleapis.com' || url.pathname !== '/upload/youtube/v3/videos') continue;
    const body = JSON.parse(r.body) as { snippet?: Record<string, unknown>; status?: Record<string, unknown> };
    if (body.snippet?.['description'] === text) return { query: Object.fromEntries(url.searchParams), snippet: body.snippet, status: body.status ?? {} };
  }
  return undefined;
}

async function until(arrived: () => boolean, what: string, postId: string | null, step = 20_000, wait = 700): Promise<void> {
  for (let i = 0; i < 45 && !arrived(); i++) {
    await pause(wait);
    await h.clock.advance(step);
  }
  if (!arrived()) throw new Error(`${what}: never happened${postId === null ? '' : ` (post ${JSON.stringify(await read(postId))})`}`);
}

async function aWhile(): Promise<void> {
  for (let i = 0; i < 6; i++) {
    await pause(500);
    await h.clock.advance(20_000);
  }
}

interface Attention {
  kind: string;
  detail: string;
  about: { kind: string; id: string } | null;
  fix: { tool: string | null };
}

async function attentionOn(postId: string): Promise<Attention[]> {
  let found: Attention[] = [];
  for (let i = 0; i < 20 && found.length === 0; i++) {
    if (i > 0) {
      await pause(500);
      await h.engine?.settle();
    }
    const listed = ok<{ items: Attention[] }>(await admin().call('needs-attention.list', {}), 'reading Needs attention');
    found = listed.items.filter((item) => item.about?.id === postId);
  }
  return found;
}

const importing = async (csv: string, driver: Driver = sam(), extra: Record<string, unknown> = {}) => ok<Imported>(await driver.call('social.posts.import', { csv, ...extra }), 'importing the file');
const rowsOf = (out: Imported) => out.rows.map((r) => ({ row: r.row, status: r.status, reason: r.reason }));
function code(out: Outcome): string {
  return out.ok ? 'ok' : out.error.code;
}

const HEADERS = [
  'text',
  'time',
  'accounts',
  'media',
  'link',
  'first comment',
  'tags',
  'notes',
  'Fake Social text',
  'Fake Social media',
  'Fake Photos text',
  'Fake Photos media',
  'Fake Photos first comment',
  'Fake Shorts text',
  'Fake Shorts media',
  'YouTube text',
  'YouTube media',
  'YouTube first comment',
  'YouTube Title',
  'YouTube Visibility',
  'YouTube Category',
  'YouTube Made for kids',
  'YouTube Tags',
  'YouTube Tell subscribers',
];

describe('the template', () => {
  it("social.posts.import.template answers the columns for Acme's connected networks alone, a first comment only where a network takes one, YouTube's settings with the values each takes, and an example row a week ahead naming Acme's accounts, over REST and the CLI alike; Birch's names Birch's alone", async () => {
    const overRest = ok<Template>(await sam().call('social.posts.import.template', {}), 'Sam downloading the template over REST');
    const overCli = ok<Template>(await cli().call('social.posts.import.template', {}), 'Sam downloading the template through the CLI');
    const inBirch = ok<Template>(await rest(h, 'Birch Admin', 'Birch').call('social.posts.import.template', {}), "Birch's Admin downloading Birch's template");
    console.log(`SOCIAL-CSV template ${JSON.stringify({ overRest, inBirch })}`);
    const [header, example] = overRest.csv.trimEnd().split('\n');
    const week = new Date(h.clock.now() + 7 * DAY).toISOString().slice(0, 10);
    const means = (header: string) => overRest.columns.find((c) => c.header === header)?.means ?? '';
    expect(
      { filename: overRest.filename, contentType: overRest.contentType, header: header?.split(','), headers: overRest.columns.map((c) => c.header), networks: [...new Set(overRest.columns.map((c) => c.network))] },
      "the post's own columns, then each of Acme's networks: Fake Social's text and media (no first comment), Fake Photos' with its first comment, Fake Shorts', YouTube's and its six settings by label; nothing of Birch's",
    ).toEqual({ filename: 'social-posts-template.csv', contentType: 'text/csv', header: HEADERS, headers: HEADERS, networks: [null, 'fake-social', 'fake-photos', 'fake-shorts', 'youtube'] });
    expect(
      {
        title: means('YouTube Title').includes('at most 100 characters'),
        visibility: means('YouTube Visibility').includes('one of Public, Unlisted, Private'),
        category: means('YouTube Category').includes('Howto & Style'),
        kids: means('YouTube Made for kids').includes('yes or no'),
        social: means('Fake Social text').includes('280'),
      },
      `each setting says the values it takes; a network text its limit (${JSON.stringify(overRest.columns)})`,
    ).toEqual({ title: true, visibility: true, category: true, kids: true, social: true });
    expect(example ?? '', "the example row: a week ahead at 09:00 in Acme's zone, naming Acme's four accounts, none of Birch's").toContain(`${week} 09:00,${social.name}; ${photos.name}; ${shorts.name}; ${youtube.name},`);
    expect(example ?? '', "guard: no Birch account in Acme's example").not.toContain(birch.name);
    expect(overCli, 'the CLI answers the same').toEqual(overRest);
    expect(
      { headers: inBirch.columns.map((c) => c.header), example: inBirch.csv.trimEnd().split('\n')[1]?.includes(birch.name) ?? false, acme: [social.name, photos.name, shorts.name, youtube.name].filter((n) => inBirch.csv.includes(n)) },
      "Birch's template: the post's own columns and Fake Photos' alone, its example naming Birch's profile and none of Acme's accounts",
    ).toEqual({ headers: [...HEADERS.slice(0, 8), 'Fake Photos text', 'Fake Photos media', 'Fake Photos first comment'], example: true, acme: [] });

    const back = await importing(overRest.csv, sam(), { preview: true });
    expect({ ignored: back.ignoredColumns, accounts: sorted(back.rows[0]?.accountIds ?? []) }, 'the template imported unchanged leaves no column out, and its row goes to the four accounts').toEqual({
      ignored: [],
      accounts: sorted([social.id, photos.id, shorts.id, youtube.id]),
    });
  }, LONG);

  it('a Role that may view Marketing gets the template but no import; a Role without Marketing gets neither', async () => {
    const csv = csvOf([
      ['text', 'time', 'accounts'],
      ['Kim tries a lunch post', at(30), social.name],
    ]);
    const viewing = await asRole(h, 'Kim', { rights: { marketing: ['view'] } }, async () => ({
      template: code(await rest(h, 'Kim').call('social.posts.import.template', {})),
      import: code(await rest(h, 'Kim').call('social.posts.import', { csv })),
    }));
    const drafting = await asRole(h, 'Kim', { rights: { marketing: ['view', 'create', 'edit'] } }, async () => code(await rest(h, 'Kim').call('social.posts.import', { csv })));
    const none = await asRole(h, 'Kim', { rights: { contacts: ['view'] } }, async () => code(await rest(h, 'Kim').call('social.posts.import.template', {})));
    console.log(`SOCIAL-CSV rights ${JSON.stringify({ viewing, drafting, none })}`);
    expect({ viewing, drafting, none }, 'view: the template, no import; create and edit but no publish: no import; no Marketing: no template').toEqual({
      viewing: { template: 'ok', import: 'forbidden' },
      drafting: 'forbidden',
      none: 'forbidden',
    });
    const listed = ok<{ posts: Post[] }>(await sam().call('social.posts.list', { accountId: social.id, limit: 100 }), "listing the page's posts");
    expect(listed.posts.filter((p) => p.text.startsWith('Kim tries')), 'no post was made').toEqual([]);
  }, LONG);
});

const LONG_WORDS =
  'Our tonkotsu broth simmers for eighteen hours: pork bones, a little chicken, kombu and dried shiitake, skimmed every hour so it stays clean while it turns milky. We finish each bowl with chashu, a soft egg, spring onions, nori and black garlic oil. Walk-ins welcome from noon, last orders at ten.';

describe("each network's own columns", () => {
  it("a row's own words over Fake Social's 280 go when a Fake Social text column gives the page words of its own; Fake Photos takes the row's words with its own first comment; the row's tags (a repeat kept once) and notes are kept", async () => {
    expect([...LONG_WORDS].length, "guard: the row's own words are over Fake Social's 280").toBeGreaterThan(280);
    const page = 'Eighteen-hour tonkotsu from noon at Harbourside, last orders at ten.';
    const comment = 'Ask for extra black garlic oil at the counter.';
    const csv = csvOf([
      ['text', 'time', 'accounts', 'tags', 'notes', 'Fake Social text', 'Fake Photos first comment'],
      [LONG_WORDS, at(2), `${social.name}; ${photos.name}`, 'broth; broth; winter', 'Chef Kenji wrote this one.', page, comment],
    ]);
    const out = await importing(csv);
    console.log(`SOCIAL-CSV own columns ${JSON.stringify(out)}`);
    const row = out.rows[0];
    expect(
      { scheduled: out.scheduled, rejected: out.rejected, status: row?.status, accounts: sorted(row?.accountIds ?? []), tailored: sorted(row?.tailored ?? []), words: row?.words, ignored: out.ignoredColumns },
      'the row is scheduled to both, each given its own version, its words the first 140 characters, no column left out',
    ).toEqual({ scheduled: 1, rejected: 0, status: 'scheduled', accounts: sorted([social.id, photos.id]), tailored: sorted([social.id, photos.id]), words: [...LONG_WORDS].slice(0, 140).join(''), ignored: [] });
    const post = await read(row?.postId ?? '');
    expect(
      { text: post.text, social: post.versions[social.id]?.text, comment: post.versions[photos.id]?.firstComment, tags: post.tags, notes: post.notes },
      "the post keeps the row's words, Fake Social's own words, Fake Photos' own first comment, the tags once each and the notes",
    ).toEqual({ text: LONG_WORDS, social: page, comment, tags: ['broth', 'winter'], notes: 'Chef Kenji wrote this one.' });
    await until(() => sentTo(social, 'fake-social', 'Eighteen-hour').length > 0 && sentTo(photos, 'fake-photos', 'Our tonkotsu broth').length > 0, 'the row going out', post.id, 10 * MINUTE);
    expect(
      { social: sentTo(social, 'fake-social', 'Eighteen-hour').map(shown), photos: sentTo(photos, 'fake-photos', 'Our tonkotsu broth').map(shown), shortsAndBirch: [...sentTo(shorts, 'fake-shorts', 'Our tonkotsu'), ...sentTo(birch, 'fake-photos', 'Our tonkotsu')] },
      "Fake Social got its own words; Fake Photos the row's words and its own first comment; nothing went anywhere else",
    ).toEqual({ social: [{ text: page, firstComment: null }], photos: [{ text: LONG_WORDS, firstComment: comment }], shortsAndBirch: [] });
  }, LONG);

  it("YouTube's title (a custom value in it, filled), visibility and category by their labels, made for kids and telling subscribers reach YouTube's upload as chosen; a value YouTube does not take rejects its row naming the column", async () => {
    const broth = await customValue('Broth of the month', 'Tonkotsu');
    const text = 'Bone broth from scratch at Harbourside, start to finish.';
    const csv = csvOf([
      ['text', 'time', 'accounts', 'media', 'YouTube Title', 'YouTube Visibility', 'YouTube Category', 'YouTube Made for kids', 'YouTube Tell subscribers'],
      [text, at(1), youtube.id, VIDEO, `${field(broth)} from scratch`, 'Unlisted', 'Howto & Style', 'no', 'off'],
      ['Gyoza folding, the long version.', at(1), youtube.id, VIDEO, '', 'Secret', '', 'maybe', ''],
    ]);
    const out = await importing(csv);
    console.log(`SOCIAL-CSV youtube ${JSON.stringify(out)}`);
    expect(rowsOf(out), "row 2 scheduled; row 3 rejected naming YouTube's visibility and made for kids with what each takes").toEqual([
      { row: 2, status: 'scheduled', reason: null },
      { row: 3, status: 'rejected', reason: 'YouTube Visibility: "Secret" is not one of Public, Unlisted, Private. YouTube Made for kids: write yes or no, not "maybe".' },
    ]);
    const post = await read(out.rows[0]?.postId ?? '');
    await h.clock.advance(HOUR);
    expect(post.versions[youtube.id]?.options, "the post keeps YouTube's settings by YouTube's own values").toEqual({ title: `${field(broth)} from scratch`, privacyStatus: 'unlisted', categoryId: '26', madeForKids: false, notifySubscribers: false });
    await until(() => youtubeUpload(text) !== undefined, "the video reaching YouTube's upload", post.id, 20_000, 3_000);
    expect(youtubeUpload(text), "YouTube's upload: the title filled, Howto & Style's id, unlisted, not made for kids, subscribers not told").toEqual({
      query: { uploadType: 'resumable', part: 'snippet,status', notifySubscribers: 'false' },
      snippet: { title: 'Tonkotsu from scratch', description: text, categoryId: '26' },
      status: { privacyStatus: 'unlisted', selfDeclaredMadeForKids: false },
    });
    expect(youtubeUpload('Gyoza folding, the long version.'), 'the rejected row never reached YouTube').toBeUndefined();
  }, LONG);
});

describe('a file with some bad rows', () => {
  let rejected = '';

  it("schedules the good row and rejects each bad one with its reason; Birch's account is no account here, by id or by name; nothing of the bad rows reaches any network or Birch", async () => {
    const csv = csvOf([
      ['text', 'time', 'accounts', 'media', 'Fake Social first comment', 'Mood'],
      ['Lunch sets from noon, eight pounds.', at(3), social.name, '', '', 'happy'],
      ['Gyoza night is back on Thursday.', at(3), social.name, '', 'Bring a friend!', ''],
      ['Our new noodle bar opens in Birch.', at(3), birch.id, '', '', ''],
      ['Our new noodle bar opens in Birch soon.', at(3), birch.name, '', '', ''],
      ['Fresh menu photos.', at(3), photos.name, 'ftp://cdn.harboursideramen.example/menu.jpg', '', ''],
      ['', at(3), `${social.name}; ${photos.name}`, '', '', ''],
      ['New year noodles.', '2020-01-01 09:00', photos.name, '', '', ''],
      ['@harbourside +44 20 7946 0958 for tables tonight.', 'tonight at eight', photos.name, '', '', ''],
    ]);
    const out = await importing(csv);
    rejected = out.rejectedCsv ?? '';
    console.log(`SOCIAL-CSV bad rows ${JSON.stringify(out)}`);
    expect(
      { scheduled: out.scheduled, rejected: out.rejected, rows: out.rows.map((r) => ({ row: r.row, status: r.status, reason: r.reason, accounts: r.accountIds.length, words: r.words })), ignored: out.ignoredColumns },
      'row 2 scheduled; each other row rejected with why: a first comment Fake Social takes none of, Birch\'s account by id and by name, a media cell with no https address, no words, a past and an unreadable time; Mood left out',
    ).toEqual({
      scheduled: 1,
      rejected: 7,
      rows: [
        { row: 2, status: 'scheduled', reason: null, accounts: 1, words: 'Lunch sets from noon, eight pounds.' },
        { row: 3, status: 'rejected', reason: `${social.name} (Fake Social) takes no first comment.`, accounts: 1, words: 'Gyoza night is back on Thursday.' },
        { row: 4, status: 'rejected', reason: `No social account here is named "${birch.id}".`, accounts: 0, words: 'Our new noodle bar opens in Birch.' },
        { row: 5, status: 'rejected', reason: `No social account here is named "${birch.name}".`, accounts: 0, words: 'Our new noodle bar opens in Birch soon.' },
        { row: 6, status: 'rejected', reason: 'media: "ftp://cdn.harboursideramen.example/menu.jpg" is not an https address of an image or a video.', accounts: 1, words: 'Fresh menu photos.' },
        { row: 7, status: 'rejected', reason: `${social.name}: a post needs words or media. ${photos.name}: a post needs words or media.`, accounts: 2, words: '' },
        { row: 8, status: 'rejected', reason: '2020-01-01 09:00 has passed; choose a later time.', accounts: 1, words: 'New year noodles.' },
        { row: 9, status: 'rejected', reason: '"tonight at eight" is not a time we can read; write 2027-01-18 09:00, or a time with its offset.', accounts: 1, words: '@harbourside +44 20 7946 0958 for tables tonight.' },
      ],
      ignored: ['Mood'],
    });
    const lines = rejected.trimEnd().split('\n');
    expect({ header: lines[0], rows: lines.length - 1 }, 'the rejected rows file: the header with a reason column, and the seven rows').toEqual({ header: 'text,time,accounts,media,Fake Social first comment,Mood,reason', rows: 7 });
    await until(() => sentTo(social, 'fake-social', 'Lunch sets from noon').length > 0, 'row 2 going out', out.rows[0]?.postId ?? null, 10 * MINUTE);
    await aWhile();
    expect(
      ['Gyoza night is back', 'Our new noodle bar', 'Fresh menu photos', 'New year noodles', '@harbourside'].flatMap((w) => anywhere(w).map((p) => p.text)),
      'none of the rejected rows reached any network, Birch included',
    ).toEqual([]);
  }, LONG);

  it('the rejected rows file, fixed and imported again, schedules each fixed row; an @ handle and a +44 number at the start of the words lose the apostrophe the file put before them', async () => {
    expect(rejected, 'guard: the test above left the rejected rows file').not.toBe('');
    const lines = rejected.trimEnd().split('\n');
    const handle = lines.find((l) => l.includes('harbourside +44')) ?? '';
    expect(handle.startsWith("'@harbourside"), `guard: the file made the @ cell inert for spreadsheets (${handle})`).toBe(true);
    const fixed = [lines[0] ?? '', handle.replace('tonight at eight', at(4).replace('T', ' ').slice(0, 16))].join('\n');
    const out = await importing(`${fixed}\n`);
    console.log(`SOCIAL-CSV fixed ${JSON.stringify(out)}`);
    const post = await read(out.rows[0]?.postId ?? '');
    expect({ rows: rowsOf(out), text: post.text }, 'the fixed row is scheduled with its words as written, no apostrophe before the @').toEqual({
      rows: [{ row: 2, status: 'scheduled', reason: null }],
      text: '@harbourside +44 20 7946 0958 for tables tonight.',
    });
  }, LONG);
});

describe('duplicates', () => {
  it('two columns holding the same network\'s words (Fake Social text and fake-social text) are refused naming both; an account named twice in a row, by name and by id, gets one post sent once', async () => {
    const twice = await sam().call('social.posts.import', {
      csv: csvOf([
        ['text', 'time', 'accounts', 'Fake Social text', 'fake-social text'],
        ['Ramen club', at(5), social.name, 'Ramen club on the page', 'Ramen club, the page again'],
      ]),
    });
    expect(twice.ok ? 'ok' : { code: twice.error.code, message: twice.error.message }, 'refused, naming both columns').toEqual({
      code: 'invalid_input',
      message: 'The columns "Fake Social text" and "fake-social text" both hold Fake Social\'s text; keep one.',
    });
    const out = await importing(
      csvOf([
        ['text', 'time', 'accounts'],
        ['Shoyu Saturday: one bowl, one post.', at(1), `${social.name}; ${social.id} | ${social.name.toUpperCase()}`],
      ]),
    );
    expect({ rows: rowsOf(out), accounts: out.rows[0]?.accountIds }, 'one post to the page').toEqual({ rows: [{ row: 2, status: 'scheduled', reason: null }], accounts: [social.id] });
    const post = await read(out.rows[0]?.postId ?? '');
    expect(post.targets.map((t) => t.accountId), 'one send').toEqual([social.id]);
    await until(() => sentTo(social, 'fake-social', 'Shoyu Saturday').length > 0, 'the post going out', post.id, 10 * MINUTE);
    await aWhile();
    expect(sentTo(social, 'fake-social', 'Shoyu Saturday').map((p) => p.text), 'the page got it once').toEqual(['Shoyu Saturday: one bowl, one post.']);
  }, LONG);
});

describe('custom values in imported posts', () => {
  it("a custom value named only in a network's own column is filled as it goes; deleted after the import, the post fails naming it by its name, with its Needs attention item, and nothing is sent", async () => {
    const dish = await customValue('Dish of the week', 'spicy miso ramen with charred corn');
    const doomed = await customValue('Late menu', 'karaage and highballs until midnight');
    const csv = csvOf([
      ['text', 'time', 'accounts', 'Fake Social text'],
      ['This week at Harbourside.', at(1), `${social.name}; ${photos.name}`, `This week on the page: ${field(dish)}.`],
      ['Late nights at Harbourside.', at(2), social.name, `Late nights: ${field(doomed)}.`],
    ]);
    const out = await importing(csv);
    expect(rowsOf(out), 'both rows scheduled').toEqual([
      { row: 2, status: 'scheduled', reason: null },
      { row: 3, status: 'scheduled', reason: null },
    ]);
    ok(await admin().call('custom-values.delete', { id: doomed.id }), 'the Acme Admin deleting the Late menu');
    await until(() => sentTo(social, 'fake-social', 'This week on the page').length > 0 && sentTo(photos, 'fake-photos', 'This week at Harbourside').length > 0, 'row 2 going out', out.rows[0]?.postId ?? null, 10 * MINUTE);
    expect(
      { social: sentTo(social, 'fake-social', 'This week on the page').map(shown), photos: sentTo(photos, 'fake-photos', 'This week at Harbourside').map(shown) },
      "Fake Social got its own words with the Dish of the week filled; Fake Photos the row's words",
    ).toEqual({ social: [{ text: `This week on the page: ${dish.value}.`, firstComment: null }], photos: [{ text: 'This week at Harbourside.', firstComment: null }] });

    const lateId = out.rows[1]?.postId ?? '';
    await h.clock.advance(HOUR);
    let late = await read(lateId);
    for (let i = 0; i < 45 && late.targets[0]?.status !== 'failed'; i++) {
      await pause(700);
      await h.clock.advance(20_000);
      late = await read(lateId);
    }
    const items = await attentionOn(lateId);
    console.log(`SOCIAL-CSV deleted value ${JSON.stringify({ targets: late.targets, items })}`);
    expect(
      { status: late.targets[0]?.status, names: late.targets[0]?.reason?.includes(`"${doomed.name}"`) ?? false, attention: items.map((i) => ({ kind: i.kind, fix: i.fix.tool })), sent: anywhere('Late nights') },
      'the post fails, its reason naming the Late menu by its name, with its item; nothing was sent',
    ).toEqual({ status: 'failed', names: true, attention: [{ kind: 'social-post-failed', fix: 'social.posts.publish' }], sent: [] });
  }, LONG);

  it("a custom value never held in a network's own column rejects its row naming it; a network's own words are counted filled against its limit", async () => {
    const story = await customValue(
      'Kitchen story',
      'Our broth simmers from dawn; the noodles are pulled at ten, the gyoza folded by hand at eleven, and every bowl is finished with a soft egg, spring onions, a sheet of nori and a spoon of chilli oil from our own kitchen by the harbour, every single day. Come early for a seat by the window.',
    );
    const words = `From our kitchen: ${field(story)}`;
    expect({ written: [...words].length < 280, filled: [...words.replace(field(story), story.value)].length > 280 }, "guard: the page's words are under 280 written and over it filled").toEqual({ written: true, filled: true });
    const out = await importing(
      csvOf([
        ['text', 'time', 'accounts', 'Fake Photos first comment', 'Fake Social text'],
        ['Tonight at Harbourside.', at(3), photos.name, `Ask for the ${field(GHOST)}.`, ''],
        ['A story from our kitchen.', at(3), `${social.name}; ${photos.name}`, '', words],
      ]),
    );
    console.log(`SOCIAL-CSV values rejected ${JSON.stringify(out.rows)}`);
    expect(
      out.rows.map((r) => ({ row: r.row, status: r.status, names: r.row === 2 ? (r.reason?.includes(field(GHOST)) ?? false) : (r.reason?.includes('280') ?? false) })),
      "row 2 rejected naming the custom value not here; row 3 rejected naming Fake Social's 280",
    ).toEqual([
      { row: 2, status: 'rejected', names: true },
      { row: 3, status: 'rejected', names: true },
    ]);
  }, LONG);
});

describe('agents', () => {
  it("a Connected assistant's import keeps the rows to Fake Shorts drafts naming the rule and asks a person once for the Fake Social row alone; approved, that row is scheduled; one undo trashes all three and nothing goes", async () => {
    const agent = h.assistant(SAM, { subAccount: 'Acme' }).driver('mcp');
    const clip = 'https://cdn.harboursideramen.example/noodle-pull.mp4';
    const csv = csvOf([
      ['text', 'time', 'accounts', 'media'],
      ['Noodle pulling at noon, come and watch.', at(6), social.name, ''],
      ['Noodle pulling, the short.', at(6), shorts.name, clip],
      ['Noodle pulling everywhere.', at(6), `${social.name}; ${shorts.name}`, clip],
    ]);
    const asked = await agent.call('social.posts.import', { csv });
    const approvalId = asked.ok || asked.error.code !== 'approval_required' ? '' : (asked.error.approval?.id ?? '');
    console.log(`SOCIAL-CSV agent asked ${JSON.stringify(asked)}`);
    expect(
      asked.ok ? 'ok' : { code: asked.error.code, words: asked.error.message.replace(/ at \S+Z/g, ' at <time>') },
      'it asks a person once, naming row 2 alone (the rows to Fake Shorts are drafts for a person anyway)',
    ).toEqual({ code: 'approval_required', words: `Scheduling 1 social post from a file to ${social.name}: row 2 at <time>.` });
    const request = ok<{ count: number | null }>(await admin().call('approvals.get', { id: approvalId }), 'reading the request');
    expect(request.count, 'the request counts the one post').toBe(1);
    ok(await admin().call('approvals.decide', { id: approvalId, decision: 'approve' }), 'the Acme Admin approving');
    const done = ok<Imported>(await agent.call('social.posts.import', { csv }, { approvalId }), 'the approved import running');
    console.log(`SOCIAL-CSV agent done ${JSON.stringify(done)}`);
    const rule = 'Fake Shorts let outside agents only draft posts: the post stays a draft for a person to publish.';
    expect({ scheduled: done.scheduled, drafted: done.drafted, rows: rowsOf(done) }, 'row 2 scheduled; rows 3 and 4 drafts, each naming the rule').toEqual({
      scheduled: 1,
      drafted: 2,
      rows: [
        { row: 2, status: 'scheduled', reason: null },
        { row: 3, status: 'drafted', reason: rule },
        { row: 4, status: 'drafted', reason: rule },
      ],
    });
    const ids = done.rows.map((r) => r.postId ?? '');
    expect((await Promise.all(ids.map((id) => read(id)))).map((p) => p.status), 'the posts: scheduled, draft, draft').toEqual(['scheduled', 'draft', 'draft']);
    ok(await admin().call('activity-log.undo', { entryId: await entryOf(h, 'social.posts.import') }), 'the Acme Admin undoing the import');
    const after = await Promise.all(ids.map(async (id) => code(await sam().call('social.posts.get', { id }))));
    expect(after, 'all three posts are gone').toEqual(['not_found', 'not_found', 'not_found']);
    await h.clock.advance(7 * HOUR);
    await aWhile();
    expect(anywhere('Noodle pulling').map((p) => p.text), 'nothing went out').toEqual([]);
  }, LONG);

  it('Sam through the CLI, an outside agent, gets the row to Fake Shorts as a draft naming the rule and the row to Fake Social scheduled', async () => {
    const out = await importing(
      csvOf([
        ['text', 'time', 'accounts', 'media'],
        ['Tantanmen Tuesday from noon.', at(8), social.name, ''],
        ['Tantanmen Tuesday, the short.', at(8), shorts.name, 'https://cdn.harboursideramen.example/tantanmen.mp4'],
      ]),
      cli(),
    );
    expect(rowsOf(out), 'row 2 scheduled; row 3 a draft naming the rule').toEqual([
      { row: 2, status: 'scheduled', reason: null },
      { row: 3, status: 'drafted', reason: 'Fake Shorts let outside agents only draft posts: the post stays a draft for a person to publish.' },
    ]);
  }, LONG);
});

function shotDir(): string {
  const logs = fileURLToPath(new URL('../../.check/logs/', import.meta.url));
  let newest = '';
  let time = 0;
  try {
    for (const name of readdirSync(logs)) {
      const s = statSync(join(logs, name));
      if (s.isDirectory() && s.mtimeMs > time) {
        time = s.mtimeMs;
        newest = name;
      }
    }
  } catch {
  }
  const dir = join(logs, newest, 'social-csv-networks');
  mkdirSync(dir, { recursive: true });
  return dir;
}

const WIDTHS = { desktop: { width: 1440, height: 1000 }, phone: { width: 390, height: 844 } } as const;
type Width = keyof typeof WIDTHS;
type Spot = ReturnType<BrowserPage['locator']>;

async function shot(page: BrowserPage, name: string): Promise<void> {
  await page.waitForTimeout(250);
  await page.screenshot({ path: join(shotDir(), `${name}.png`), fullPage: true }).catch(() => undefined);
}

async function fits(page: BrowserPage, spot: Spot, width: Width, what: string): Promise<void> {
  const box = await spot.first().boundingBox();
  const scroll = await page.evaluate(() => {
    const d = (globalThis as unknown as { document: { documentElement: { scrollWidth: number; clientWidth: number } } }).document.documentElement;
    return { scrollWidth: d.scrollWidth, clientWidth: d.clientWidth };
  });
  expect(
    { inside: box !== null && box.x >= 0 && box.x + box.width <= WIDTHS[width].width + 1, sideways: scroll.scrollWidth > scroll.clientWidth + 1 },
    `${what} fits the ${WIDTHS[width].width}px screen and the page does not scroll sideways (${JSON.stringify({ box, scroll })})`,
  ).toEqual({ inside: true, sideways: false });
}

async function downloaded(page: BrowserPage, click: () => Promise<void>): Promise<{ name: string; text: string }> {
  const [download] = await Promise.all([page.waitForEvent('download', { timeout: 30_000 }), click()]);
  const path = await download.path();
  const { readFileSync } = await import('node:fs');
  return { name: download.suggestedFilename(), text: path === null ? '' : readFileSync(path, 'utf8') };
}

describe('the import dialog', () => {
  for (const [theme, width] of [
    ['light', 'desktop'],
    ['dark', 'phone'],
  ] as const) {
    it(`${theme}, ${width}: Download template saves the template; Check rows lists each row with its status, where it goes, its words and why one was refused, names the column that meant nothing, and schedules nothing; Schedule takes the ready row; the rejected rows download`, async () => {
      const key = `${theme}-${width}`;
      const ready = `Shio ramen week at Harbourside (${key}).`;
      const refused = `Gyoza week (${key}).`;
      const token = `https://cdn.harboursideramen.example/${'gyoza'.repeat(24)}.jpg`;
      const csv = csvOf([
        ['text', 'time', 'accounts', 'media', 'Fake Social text', 'Mood'],
        [ready, at(40), `${social.name}; ${photos.name}`, '', `Shio week on the page (${key}).`, 'calm'],
        [refused, at(40), photos.name, `ftp:${token.slice(6)}`, '', ''],
      ]);
      const template = ok<Template>(await sam().call('social.posts.import.template', {}), 'the template the tool answers');
      const browser = await h.browser();
      const page = await browser.page({ as: SAM, subAccount: 'Acme' });
      await page.setViewportSize(WIDTHS[width]);
      await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)} }))` });
      try {
        await page.goto(browser.path('Acme', 'marketing'));
        await page.waitForFunction((t) => (globalThis as unknown as { document: { documentElement: { classList: { contains(c: string): boolean } } } }).document.documentElement.classList.contains(t), theme, { timeout: 30_000 });
        await page.getByTestId('marketing-new').click({ timeout: 30_000 });
        await page.getByTestId('new-import').click();
        const dialog = page.getByTestId('import-dialog');
        await dialog.waitFor({ timeout: 30_000 });
        const file = await downloaded(page, () => dialog.getByTestId('import-template').click());
        expect(file, 'Download template saves the template the tool answers').toEqual({ name: template.filename, text: template.csv });

        await dialog.locator('input[type="file"]').setInputFiles({ name: `shio-week-${key}.csv`, mimeType: 'text/csv', buffer: Buffer.from(csv) });
        await dialog.getByTestId('import-preview').click({ timeout: 30_000 });
        await dialog.getByTestId('import-rows').waitFor({ timeout: 30_000 });
        const rowText = async (n: number) => ((await dialog.getByTestId(`import-row-${n}`).textContent()) ?? '').replace(/\s+/g, ' ').trim();
        const checked = {
          summary: ((await dialog.getByTestId('import-summary').textContent()) ?? '').replace(/\s+/g, ' ').trim(),
          ignored: ((await dialog.getByTestId('import-ignored').textContent()) ?? '').trim(),
          statuses: [await dialog.getByTestId('import-row-2').getAttribute('data-status'), await dialog.getByTestId('import-row-3').getAttribute('data-status')],
          two: await rowText(2),
          three: await rowText(3),
          run: ((await dialog.getByTestId('import-run').textContent()) ?? '').trim(),
        };
        await shot(page, `dialog-checked-${key}`);
        await fits(page, dialog, width, `the import dialog (${key})`);
        await fits(page, dialog.getByTestId('import-row-3'), width, `the rejected row with its long address (${key})`);
        console.log(`SOCIAL-CSV dialog ${key} ${JSON.stringify(checked)}`);
        expect(
          {
            summary: checked.summary.startsWith('1 ready, 1 rejected'),
            ignored: checked.ignored,
            statuses: checked.statuses,
            two: checked.two.includes(`${ready}${social.name} (own version) · ${photos.name}`),
            three: checked.three.includes('is not an https address of an image or a video.'),
            run: checked.run,
          },
          'one ready and one rejected; row 2 goes to both, the page with its own version, row 3 says why; Mood named; Schedule 1 post',
        ).toEqual({ summary: true, ignored: 'These columns mean nothing here and were left out: Mood', statuses: ['ready', 'rejected'], two: true, three: true, run: 'Schedule 1 post' });
        const before = ok<{ posts: Post[] }>(await sam().call('social.posts.list', { accountId: social.id, limit: 100 }), "listing the page's posts");
        expect(before.posts.filter((p) => p.text === ready), 'checking scheduled nothing').toEqual([]);

        await dialog.getByTestId('import-run').click();
        const summary = dialog.getByTestId('import-summary');
        const counts = summary.getByText('Imported: 1 scheduled, 0 drafts, 1 rejected', { exact: true });
        await counts.waitFor({ state: 'visible' });
        expect((await summary.textContent())?.trim(), 'the status announces just the import counts').toBe('Imported: 1 scheduled, 0 drafts, 1 rejected');
        expect(await dialog.getByRole('button', { name: 'Undo', exact: true }).isVisible(), 'the imported rows can be undone from the result').toBe(true);
        await shot(page, `dialog-imported-${key}`);
        const listed = ok<{ posts: Post[] }>(await sam().call('social.posts.list', { accountId: social.id, limit: 100 }), "listing the page's posts");
        const made = listed.posts.filter((p) => p.text === ready);
        expect({ made: made.length, status: made[0]?.status, page: made[0] === undefined ? undefined : (await read(made[0].id)).versions[social.id]?.text }, 'the ready row is scheduled, the page with its own words').toEqual({
          made: 1,
          status: 'scheduled',
          page: `Shio week on the page (${key}).`,
        });
        const rejectedFile = await downloaded(page, () => dialog.getByTestId('import-rejected').click());
        expect({ name: rejectedFile.name, header: rejectedFile.text.split('\n')[0], row: rejectedFile.text.includes(refused) }, 'the rejected rows download with their reason').toEqual({
          name: 'rejected-rows.csv',
          header: 'text,time,accounts,media,Fake Social text,Mood,reason',
          row: true,
        });
      } finally {
        await page.close().catch(() => undefined);
      }
    }, LONG);
  }
});

describe('pinned', () => {
  it('regression: a tag the import cuts to 60 characters, or notes cut to 10,000, end in half a character: an emoji at the cut is stored as U+FFFD', async () => {
    const tag = `${'s'.repeat(59)}🍜`;
    const notes = `${'n'.repeat(9_999)}🍜 and more`;
    const out = await importing(
      csvOf([
        ['text', 'time', 'accounts', 'tags', 'notes'],
        ['Ramen with a long tag.', at(50), photos.name, tag, notes],
      ]),
    );
    const post = await read(out.rows[0]?.postId ?? '');
    console.log(`SOCIAL-CSV cut ${JSON.stringify({ tag: post.tags[0]?.slice(-3), notes: post.notes.slice(-3) })}`);
    expect({ tag: post.tags[0]?.includes('�') ?? true, notes: post.notes.includes('�') }, 'whole characters kept').toEqual({ tag: false, notes: false });
  }, LONG);

  it("regression: the rejected rows file imported again names its own reason column as meaningless, and a row rejected again carries a second reason column", async () => {
    const first = await importing(
      csvOf([
        ['text', 'time', 'accounts'],
        ['Hiyashi chuka is back.', '2020-06-01 12:00', photos.name],
      ]),
    );
    const again = await importing(first.rejectedCsv ?? '', sam(), { preview: true });
    console.log(`SOCIAL-CSV again ${JSON.stringify({ ignored: again.ignoredColumns, header: again.rejectedCsv?.split('\n')[0] })}`);
    expect({ ignored: again.ignoredColumns, header: again.rejectedCsv?.split('\n')[0] }, 'our own file read as ours: one reason column, never named as meaningless').toEqual({ ignored: [], header: 'text,time,accounts,reason' });
  }, LONG);

  it('regression: a name two accounts share (a page and a profile both called Harbourside Ramen Kitchen) goes to one of them alone, with no word, and the template names both by it', async () => {
    const twin: Account = { id: '', name: social.name, ref: '' };
    await connectFake(twin, 'fake-photos');
    const template = ok<Template>(await sam().call('social.posts.import.template', {}), 'the template');
    const out = await importing(
      csvOf([
        ['text', 'time', 'accounts'],
        ['Both our Harbourside Ramen Kitchen accounts.', at(50), social.name],
      ]),
      sam(),
      { preview: true },
    );
    const row = out.rows[0];
    console.log(`SOCIAL-CSV twin ${JSON.stringify({ row, example: template.csv.split('\n')[1] })}`);
    const reached = row?.status === 'rejected' ? 'refused' : sorted(row?.accountIds ?? []).join(',');
    expect(
      { reached: reached === 'refused' || reached === sorted([social.id, twin.id]).join(','), templateTellsThemApart: template.csv.includes(twin.id) || template.csv.includes(social.id) },
      `the shared name reaches both accounts or is refused naming the clash; the template tells the two apart (${reached})`,
    ).toEqual({ reached: true, templateTellsThemApart: true });
  }, LONG);
});
