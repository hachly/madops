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
import { asRole, entryOf, loggedBy, ok, rest } from './attack-records.ts';

let h: Harness;
const LONG = 10 * 60_000;
const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;
const SAM = 'Sam';
const ADMIN = 'Acme Admin';
const OWNER = 'Acme Owner';
const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

interface Payload {
  text: string;
}
interface ApprovalRequest {
  requestId: string;
  status: string;
  contentVersion: number;
  approverIds: string[];
}
interface Post {
  id: string;
  status: string;
  approval: string;
  contentVersion: number;
  text: string;
  scheduledAt: string | null;
  seriesId: string | null;
  notes: string;
  tags: string[];
  approvalRequest?: ApprovalRequest | null;
  series?: { id: string; occurrences: { id: string; scheduledAt: string | null; status: string }[] } | null;
  targets: { accountId: string; status: string; reason: string | null }[];
}
interface Scheduled {
  post: Post;
  repeats: string[];
  note: string | null;
}
interface Value {
  id: string;
  name: string;
  value: string;
}

const social = { id: '', name: 'Harbourside Ramen Kitchen', ref: '' };

const sam = (): Driver => rest(h, SAM);
const admin = (): Driver => rest(h, ADMIN);
const owner = (): Driver => rest(h, OWNER);
const visitor = (): Driver => h.anonymous('Harbor Digital', 'Acme').driver('rest');
const tokenOf = (url: string) => decodeURIComponent(new URL(url).pathname.split('/').filter(Boolean).at(-1) ?? '');
const read = async (id: string, driver: Driver = sam()) => ok<Post>(await driver.call('social.posts.get', { id }), 'reading the post');
const later = (ms: number) => new Date(h.clock.now() + ms).toISOString();
const ownerId = () => h.world.user(OWNER).id;
const code = (out: Outcome) => (out.ok ? 'ok' : out.error.code);
const field = (v: Value) => `{{custom_values.${v.id}}}`;

async function series(text: string, at: string, every: 'day' | 'week' | 'month' | 'year', count: number, ask = false): Promise<string[]> {
  const post = ok<Post>(await sam().call('social.posts.create', { accountIds: [social.id], text }), `Sam drafting "${text}"`);
  if (ask) ok(await sam().call('campaigns.approval.request', { id: post.id, approverIds: [ownerId()] }), "Sam sending it to Acme's Owner for approval");
  const done = ok<Scheduled>(await sam().call('social.posts.schedule', { id: post.id, at, repeat: { every, count } }), `Sam repeating it every ${every}, ${count} times`);
  return [post.id, ...done.repeats];
}

async function timesOf(ids: readonly string[]): Promise<(string | null)[]> {
  const first = await read(ids[0] ?? '');
  return (first.series?.occurrences ?? []).map((o) => o.scheduledAt);
}

function sentTo(start: string): Payload[] {
  return h.fakes.marketing.social
    .posts(social.ref)
    .flatMap((p) => (p.payload !== null && p.payload.text.startsWith(start) ? [p.payload as Payload] : []));
}

async function until(arrived: () => boolean | Promise<boolean>, what: string, step = 20_000): Promise<void> {
  for (let i = 0; i < 45 && !(await arrived()); i++) {
    await pause(700);
    await h.clock.advance(step);
  }
  if (!(await arrived())) throw new Error(`${what}: never happened`);
}

async function aWhile(): Promise<void> {
  for (let i = 0; i < 6; i++) {
    await pause(500);
    await h.clock.advance(20_000);
  }
}

beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  h.currentStep = 'attack-social-recurring-series';
  const made = h.fakes.marketing.social.account({ name: social.name });
  const out = ok<{ accounts: { id: string; name: string }[] }>(await admin().call('social-accounts.connect', { network: 'fake-social', code: made.code }), 'connecting the page');
  Object.assign(social, { id: out.accounts[0]?.id ?? '', ref: made.ref });
  ok(await admin().call('settings.general.set', { key: 'general.time-zone', value: 'Europe/London' }), 'Acme on London time');
}, LONG);
afterAll(async () => {
  await h?.close();
});

describe('times', () => {
  it("every day across London's spring change keeps 09:00 (08:00 UTC after it); 01:30 in the hour that does not exist goes at 02:30 and comes back to 01:30; across the autumn change 01:30 stays 01:30; each post answers in repeats, the series and campaigns.list", async () => {
    const spring = await series('Spring menu, every morning', '2027-03-26T09:00:00.000Z', 'day', 4);
    const gap = await series('Night owls ramen', '2027-03-27T01:30:00.000Z', 'day', 3);
    const autumn = await series('Night owls ramen, autumn', '2027-10-30T00:30:00.000Z', 'day', 3);
    const times = { spring: await timesOf(spring), gap: await timesOf(gap), autumn: await timesOf(autumn) };
    console.log(`SOCIAL-SERIES london ${JSON.stringify(times)}`);
    expect(times, '09:00 and 01:30 in London each day, the missing hour taken as 02:30').toEqual({
      spring: ['2027-03-26T09:00:00.000Z', '2027-03-27T09:00:00.000Z', '2027-03-28T08:00:00.000Z', '2027-03-29T08:00:00.000Z'],
      gap: ['2027-03-27T01:30:00.000Z', '2027-03-28T01:30:00.000Z', '2027-03-29T00:30:00.000Z'],
      autumn: ['2027-10-30T00:30:00.000Z', '2027-10-31T00:30:00.000Z', '2027-11-01T01:30:00.000Z'],
    });
    const first = await read(spring[0] ?? '');
    const listed = ok<{ campaigns: { id: string; seriesId: string | null; scheduledAt: string | null }[] }>(
      await sam().call('campaigns.list', { from: '2027-03-25T00:00:00.000Z', to: '2027-03-31T00:00:00.000Z', types: ['social'] }),
      'reading the calendar for that week',
    );
    expect(
      { series: first.series?.occurrences.map((o) => o.id), id: first.series?.id, calendar: listed.campaigns.filter((c) => spring.includes(c.id)).map((c) => c.seriesId) },
      "the first post's series lists the four posts in time order under its id; the calendar marks each with it",
    ).toEqual({ series: spring, id: spring[0], calendar: spring.map(() => spring[0]) });
  }, LONG);

  it("every month from 31 January takes February's last day and comes back to the 31st at 09:00 London on each side of the change; every year from 29 February 2028 takes the 28th until 2032's 29th; 52 times a year reach 2079", async () => {
    const month = await series('Month-end ramen club', '2027-01-31T09:00:00.000Z', 'month', 4);
    const year = await series('Leap day lunch', '2028-02-29T12:00:00.000Z', 'year', 5);
    const long = await series('Harbourside birthday', '2028-02-29T12:00:00.000Z', 'year', 52);
    const all = await timesOf(long);
    expect({ month: await timesOf(month), year: await timesOf(year), long: { posts: long.length, last: all.at(-1), listed: all.length } }, 'month-ends and leap days kept').toEqual({
      month: ['2027-01-31T09:00:00.000Z', '2027-02-28T09:00:00.000Z', '2027-03-31T08:00:00.000Z', '2027-04-30T08:00:00.000Z'],
      year: ['2028-02-29T12:00:00.000Z', '2029-02-28T12:00:00.000Z', '2030-02-28T12:00:00.000Z', '2031-02-28T12:00:00.000Z', '2032-02-29T12:00:00.000Z'],
      long: { posts: 52, last: '2079-02-28T12:00:00.000Z', listed: 52 },
    });
  }, LONG);

  it("in New York a weekly series across 14 March 2027 keeps 09:00 (14:00 UTC, then 13:00); in Kathmandu (+05:45, no change of the clocks) every day at 09:00 is 03:15 UTC", async () => {
    try {
      ok(await admin().call('settings.general.set', { key: 'general.time-zone', value: 'America/New_York' }), 'Acme on New York time');
      const york = await series('Brunch ramen, New York time', '2027-03-08T14:00:00.000Z', 'week', 3);
      ok(await admin().call('settings.general.set', { key: 'general.time-zone', value: 'Asia/Kathmandu' }), 'Acme on Kathmandu time');
      const kathmandu = await series('Momo morning', '2027-01-10T03:15:00.000Z', 'day', 3);
      expect({ york: await timesOf(york), kathmandu: await timesOf(kathmandu) }, "each series keeps its zone's 09:00").toEqual({
        york: ['2027-03-08T14:00:00.000Z', '2027-03-15T13:00:00.000Z', '2027-03-22T13:00:00.000Z'],
        kathmandu: ['2027-01-10T03:15:00.000Z', '2027-01-11T03:15:00.000Z', '2027-01-12T03:15:00.000Z'],
      });
    } finally {
      ok(await admin().call('settings.general.set', { key: 'general.time-zone', value: 'Europe/London' }), 'Acme back on London time');
    }
  }, LONG);
});

describe('going out', () => {
  it('a daily series sends once per post, each at its own time and none before; the series lists each status; a copy whose custom value was deleted before it goes fails naming the value by its name', async () => {
    const made = ok<Value>(await admin().call('custom-values.create', { name: 'Tonight special', value: 'black garlic tonkotsu' }), 'adding the Tonight special');
    const special: Value = { id: made.id, name: 'Tonight special', value: 'black garlic tonkotsu' };
    const ids = await series(`Tonight at Harbourside: ${field(special)}.`, later(HOUR), 'day', 3);
    await h.clock.advance(HOUR - 5 * MINUTE);
    await aWhile();
    expect(sentTo('Tonight at Harbourside'), 'nothing before the first time').toEqual([]);
    await until(() => sentTo('Tonight at Harbourside').length > 0, 'the first post going out');
    await aWhile();
    const first = await read(ids[0] ?? '');
    expect(
      { sent: sentTo('Tonight at Harbourside').map((p) => p.text), statuses: first.series?.occurrences.map((o) => o.status) },
      'the first went once, filled; the others wait',
    ).toEqual({ sent: [`Tonight at Harbourside: ${special.value}.`], statuses: ['published', 'scheduled', 'scheduled'] });
    ok(await admin().call('custom-values.delete', { id: special.id }), 'the Acme Admin deleting the Tonight special');
    await h.clock.advance(DAY - 10 * MINUTE);
    await until(async () => (await read(ids[1] ?? '')).targets[0]?.status === 'failed', 'the second post failing', MINUTE);
    const second = await read(ids[1] ?? '');
    expect(
      { status: second.targets[0]?.status, names: second.targets[0]?.reason?.includes(`"${special.name}"`) ?? false, sent: sentTo('Tonight at Harbourside').length },
      'the second fails naming the Tonight special by its name, nothing more sent',
    ).toEqual({ status: 'failed', names: true, sent: 1 });
  }, LONG);
});

describe('asked again', () => {
  it('the same repeat asked again is kept (the same posts, no new entry); a different repeat, or one of a later post, is refused naming repeat; two asks at once make one series', async () => {
    const at = later(3 * DAY);
    const ids = await series('Tsukemen Thursday', at, 'week', 3);
    const again = await loggedBy(h, 'social.posts.schedule', () => sam().call('social.posts.schedule', { id: ids[0], at, repeat: { every: 'week', count: 3 } }));
    const other = await sam().call('social.posts.schedule', { id: ids[0], at, repeat: { every: 'day', count: 3 } });
    const ofLater = await sam().call('social.posts.schedule', { id: ids[1], at: (await read(ids[1] ?? '')).scheduledAt, repeat: { every: 'week', count: 2 } });
    const listed = ok<{ posts: Post[] }>(await sam().call('social.posts.list', { accountId: social.id, limit: 100 }), "listing the page's posts");
    expect(
      {
        again: again.outcome.ok ? { repeats: (again.outcome.data as Scheduled).repeats, entries: again.entries } : again.outcome.error,
        other: other.ok ? 'ok' : { code: other.error.code, at: other.error.fields?.map((f) => f.path) },
        ofLater: ofLater.ok ? 'ok' : { code: ofLater.error.code, at: ofLater.error.fields?.map((f) => f.path) },
        posts: listed.posts.filter((p) => p.text === 'Tsukemen Thursday').length,
      },
      'kept with the same posts and no entry; the others refused at repeat; still three posts',
    ).toEqual({ again: { repeats: ids.slice(1), entries: 0 }, other: { code: 'invalid_input', at: ['repeat'] }, ofLater: { code: 'invalid_input', at: ['repeat'] }, posts: 3 });

    const draft = ok<Post>(await sam().call('social.posts.create', { accountIds: [social.id], text: 'Shoyu Sunday' }), 'Sam drafting another');
    const when = later(4 * DAY);
    const both = await Promise.all([1, 2].map(() => sam().call('social.posts.schedule', { id: draft.id, at: when, repeat: { every: 'week', count: 4 } })));
    const after = ok<{ posts: Post[] }>(await sam().call('social.posts.list', { accountId: social.id, limit: 100 }), "listing the page's posts");
    expect(
      { codes: both.map(code), same: both.every((b) => b.ok && JSON.stringify((b.data as Scheduled).repeats) === JSON.stringify((both[0]?.ok ? (both[0].data as Scheduled) : { repeats: [] }).repeats)), posts: after.posts.filter((p) => p.text === 'Shoyu Sunday').length },
      'two asks at once: both answered with the same posts, four in all',
    ).toEqual({ codes: ['ok', 'ok'], same: true, posts: 4 });
  }, LONG);
});

describe('changing a series', () => {
  it("'following' from the second of four changes it and the later posts in one entry (alsoChanged), their times and own notes kept, the first untouched; undone, all go back; the words go out where each stands", async () => {
    const ids = await series('Miso Monday at Harbourside', later(HOUR), 'day', 4);
    const [p1, p2, p3, p4] = ids as [string, string, string, string];
    ok(await sam().call('social.posts.update', { id: p3, notes: 'Chef Kenji off this day.', tags: ['short-staffed'] }), 'Sam noting the third');
    const before = await Promise.all(ids.map((id) => read(id)));
    const changed = await loggedBy(h, 'social.posts.update', () => sam().call('social.posts.update', { id: p2, text: 'Miso Monday with corn butter', series: 'following' }));
    const after = await Promise.all(ids.map((id) => read(id)));
    console.log(`SOCIAL-SERIES following ${JSON.stringify({ changed: changed.outcome, entries: changed.entries })}`);
    expect(
      {
        entries: changed.entries,
        also: changed.outcome.ok ? (changed.outcome.data as { alsoChanged: string[] }).alsoChanged : changed.outcome.error,
        texts: after.map((p) => p.text),
        times: after.map((p) => p.scheduledAt),
        third: { notes: after[2]?.notes, tags: after[2]?.tags },
        series: after.map((p) => p.seriesId),
      },
      'one entry; the third and fourth also changed; times and the third\'s notes kept; all still one series',
    ).toEqual({
      entries: 1,
      also: [p3, p4],
      texts: ['Miso Monday at Harbourside', 'Miso Monday with corn butter', 'Miso Monday with corn butter', 'Miso Monday with corn butter'],
      times: before.map((p) => p.scheduledAt),
      third: { notes: 'Chef Kenji off this day.', tags: ['short-staffed'] },
      series: ids.map(() => p1),
    });
    ok(await sam().call('activity-log.undo', { entryId: await entryOf(h, 'social.posts.update', p2) }), 'Sam undoing the change');
    expect((await Promise.all(ids.map((id) => read(id)))).map((p) => p.text), 'all back to the old words').toEqual(ids.map(() => 'Miso Monday at Harbourside'));
    ok(await sam().call('social.posts.update', { id: p3, text: 'Miso Monday: corn butter week', series: 'following' }), 'Sam changing the series from the third');
    await h.clock.advance(2 * DAY);
    await until(() => sentTo('Miso Monday').length >= 3, 'the first three posts going out', 10 * MINUTE);
    await aWhile();
    expect(sentTo('Miso Monday').map((p) => p.text).sort(), 'the first two in the old words, the third in the new, each once').toEqual(['Miso Monday at Harbourside', 'Miso Monday at Harbourside', 'Miso Monday: corn butter week']);
  }, LONG);

  it('changed alone, an occurrence leaves its series and a later change to the series passes it by; its undo puts it back; the first post that left, repeated again, starts a series of its own while the old one keeps its name', async () => {
    const ids = await series('Karaage Friday', later(3 * DAY), 'week', 4);
    const [a, b, c, d] = ids as [string, string, string, string];
    ok(await sam().call('social.posts.update', { id: b, text: 'Karaage Friday: sold out, back next week' }), 'Sam changing the second alone');
    const left = await read(b);
    const listed = (await read(a)).series?.occurrences.map((o) => o.id);
    const passed = ok<{ alsoChanged: string[] }>(await sam().call('social.posts.update', { id: a, text: 'Karaage Friday with yuzu mayo', series: 'following' }), 'Sam changing the series from the first');
    expect({ left: left.seriesId, listed, also: passed.alsoChanged, second: (await read(b)).text }, 'the second left the series; the change from the first passes it by').toEqual({
      left: null,
      listed: [a, c, d],
      also: [c, d],
      second: 'Karaage Friday: sold out, back next week',
    });
    ok(await sam().call('activity-log.undo', { entryId: await entryOf(h, 'social.posts.update', b) }), "Sam undoing the second's change");
    expect({ back: (await read(b)).seriesId, listed: (await read(a)).series?.occurrences.map((o) => o.id) }, 'the undo puts it back in the series').toEqual({ back: a, listed: [a, b, c, d] });

    ok(await sam().call('social.posts.update', { id: a, text: 'Karaage Friday, the first of its kind' }), 'Sam changing the first alone');
    const first = await read(a);
    const again = ok<Scheduled>(await sam().call('social.posts.schedule', { id: a, at: first.scheduledAt, repeat: { every: 'day', count: 2 } }), 'Sam repeating it again');
    const fresh = await read(a);
    const old = await read(c);
    expect(
      { newId: fresh.seriesId !== null && fresh.seriesId !== a, newPosts: fresh.series?.occurrences.map((o) => o.id), oldId: old.series?.id, oldPosts: old.series?.occurrences.map((o) => o.id) },
      'a series of its own (a new id, its own two posts); the old keeps its name and the other three',
    ).toEqual({ newId: true, newPosts: [a, ...again.repeats], oldId: a, oldPosts: [b, c, d] });
    const gone = ok<{ alsoDeleted: string[] }>(await sam().call('social.posts.delete', { id: a, series: 'following' }), "Sam deleting the new series from its first");
    expect({ also: gone.alsoDeleted, old: (await read(c)).series?.occurrences.map((o) => o.id) }, "deleting the new series' later posts leaves the old one").toEqual({ also: again.repeats, old: [b, c, d] });
  }, LONG);

  it("deleting 'following' from the third of five takes it and the later posts off the calendar, the first two going out; from a published first post it is removed from the network and the rest come off", async () => {
    const ids = await series('Gyoza night', later(HOUR), 'day', 5);
    const gone = ok<{ alsoDeleted: string[]; status: string }>(await sam().call('social.posts.delete', { id: ids[2], series: 'following' }), 'Sam deleting from the third on');
    const reads = await Promise.all(ids.map(async (id) => code(await sam().call('social.posts.get', { id }))));
    expect({ also: gone.alsoDeleted, status: gone.status, reads, listed: (await read(ids[0] ?? '')).series?.occurrences.map((o) => o.id) }, 'the third, fourth and fifth are gone').toEqual({
      also: ids.slice(3),
      status: 'cancelled',
      reads: ['ok', 'ok', 'not_found', 'not_found', 'not_found'],
      listed: ids.slice(0, 2),
    });
    await h.clock.advance(HOUR);
    await until(() => sentTo('Gyoza night').length >= 1, 'the first going out');
    await h.clock.advance(DAY - 10 * MINUTE);
    await until(() => sentTo('Gyoza night').length >= 2, 'the second going out', MINUTE);
    await h.clock.advance(4 * DAY);
    await aWhile();
    expect(sentTo('Gyoza night').length, 'only the first two went').toBe(2);

    const next = await series('Ramen club', later(HOUR), 'day', 3);
    await h.clock.advance(HOUR);
    await until(async () => (await read(next[0] ?? '')).status === 'published', 'the first going out');
    const removed = ok<{ alsoDeleted: string[]; status: string }>(await sam().call('social.posts.delete', { id: next[0], series: 'following' }), 'Sam deleting the published first and the rest');
    const left = await Promise.all(next.slice(1).map(async (id) => code(await sam().call('social.posts.get', { id }))));
    expect({ status: removed.status, also: removed.alsoDeleted, left }, 'the first removed from the network, the other two gone').toEqual({ status: 'removed', also: next.slice(1), left: ['not_found', 'not_found'] });
  }, LONG);
});

describe('rights', () => {
  it("Birch's Admin changing or deleting Acme's series is answered as for a missing post and nothing changes; Kim without delete cannot delete it, nor change it with view alone; Sam's own change answers the posts it reached", async () => {
    const ids = await series('Tantanmen Tuesday', later(5 * DAY), 'week', 3);
    const birch = rest(h, 'Birch Admin', 'Birch');
    const missing = '0193f7a2-5c1e-7d40-9b8a-3e6f1c2d4b5a';
    const fromBirch = {
      update: await birch.call('social.posts.update', { id: ids[1], text: 'Birch was here', series: 'following' }),
      delete: await birch.call('social.posts.delete', { id: ids[1], series: 'following' }),
    };
    const asMissing = await birch.call('social.posts.update', { id: missing, text: 'Birch was here', series: 'following' });
    const kimDelete = await asRole(h, 'Kim', { rights: { marketing: ['view', 'create', 'edit'] } }, async () => code(await rest(h, 'Kim').call('social.posts.delete', { id: ids[1], series: 'following' })));
    const kimChange = await asRole(h, 'Kim', { rights: { marketing: ['view'] } }, async () => code(await rest(h, 'Kim').call('social.posts.update', { id: ids[1], text: 'Kim was here', series: 'following' })));
    const posts = await Promise.all(ids.map((id) => read(id)));
    expect(
      { birch: [code(fromBirch.update), code(fromBirch.delete)], same: fromBirch.update.ok ? null : (fromBirch.update.error.message === (asMissing.ok ? '' : asMissing.error.message)), kimDelete, kimChange, texts: posts.map((p) => p.text), statuses: posts.map((p) => p.status) },
      "Birch: not found, as for a post that does not exist; Kim refused both; Acme's series as it was",
    ).toEqual({ birch: ['not_found', 'not_found'], same: true, kimDelete: 'forbidden', kimChange: 'forbidden', texts: ids.map(() => 'Tantanmen Tuesday'), statuses: ids.map(() => 'scheduled') });
    const own = ok<{ alsoChanged: string[] }>(await sam().call('social.posts.update', { id: ids[1], text: 'Tantanmen Tuesday, extra spicy', series: 'following' }), 'Sam changing it');
    expect(own.alsoChanged, "Sam's change reaches the third").toEqual([ids[2]]);
  }, LONG);
});

describe('agents', () => {
  it("an internal agent's 'following' change to a scheduled series asks a person once, naming the whole series and how many posts change; nothing changes until approved, then every post does", async () => {
    const ids = await series('Hiyashi chuka is back', later(2 * DAY), 'week', 3);
    const agent = h.inAppAssistant(SAM, { subAccount: 'Acme' }).driver('internal');
    const input = { id: ids[0], text: 'Hiyashi chuka is back, now with sesame dressing', series: 'following' };
    const asked = await agent.call('social.posts.update', input);
    const approvalId = asked.ok || asked.error.code !== 'approval_required' ? '' : (asked.error.approval?.id ?? '');
    console.log(`SOCIAL-SERIES agent ${JSON.stringify(asked)}`);
    const request = approvalId === '' ? null : ok<{ count: number | null; reason: string }>(await admin().call('approvals.get', { id: approvalId }), 'reading the request');
    expect(
      { code: code(asked), count: request?.count, whole: request?.reason.includes('for its whole series') ?? false, three: request?.reason.includes('3 posts') ?? false, texts: (await Promise.all(ids.map((id) => read(id)))).map((p) => p.text) },
      'one request for the three posts, naming the whole series; nothing changed yet',
    ).toEqual({ code: 'approval_required', count: 3, whole: true, three: true, texts: ids.map(() => 'Hiyashi chuka is back') });
    ok(await admin().call('approvals.decide', { id: approvalId, decision: 'approve' }), 'the Acme Admin approving');
    const done = ok<{ alsoChanged: string[] }>(await agent.call('social.posts.update', input, { approvalId }), 'the approved change running');
    expect({ also: done.alsoChanged, texts: (await Promise.all(ids.map((id) => read(id)))).map((p) => p.text) }, 'every post changed').toEqual({ also: ids.slice(1), texts: ids.map(() => 'Hiyashi chuka is back, now with sesame dressing') });
  }, LONG);
});

describe('approval', () => {
  it('a series sent for approval waits on its one request; a User not asked is refused; the approver deciding from the third post approves every post, and they go', async () => {
    const ids = await series('Sunday ramen club', later(HOUR), 'day', 3, true);
    const posts = await Promise.all(ids.map((id) => read(id)));
    const requestId = posts[0]?.approvalRequest?.requestId;
    expect({ statuses: posts.map((p) => p.status), requests: posts.map((p) => p.approvalRequest?.requestId) }, 'all three wait on the first post\'s one request').toEqual({
      statuses: ids.map(() => 'waiting-approval'),
      requests: ids.map(() => requestId),
    });
    expect(code(await rest(h, 'Kim').call('campaigns.approval.decide', { id: ids[2], decision: 'approve' })), 'Kim, not asked, deciding').toBe('forbidden');
    ok(await owner().call('campaigns.approval.decide', { id: ids[2], decision: 'approve', contentVersion: posts[2]?.contentVersion }), "Acme's Owner approving from the third post");
    const after = await Promise.all(ids.map((id) => read(id)));
    expect({ statuses: after.map((p) => p.status), approvals: after.map((p) => p.approval) }, 'every post approved and scheduled').toEqual({ statuses: ids.map(() => 'scheduled'), approvals: ids.map(() => 'approved') });
    await h.clock.advance(HOUR);
    await until(() => sentTo('Sunday ramen club').length > 0, 'the first going out');
  }, LONG);

  it("rejected from any post, every post goes back to a draft and none goes; a reviewer's link of the first post decides only through it, and its approval schedules the whole series", async () => {
    const ids = await series('Tonkotsu Tuesday', later(HOUR), 'day', 3, true);
    ok(await owner().call('campaigns.approval.decide', { id: ids[1], decision: 'reject', comment: 'Too early in the week.' }), "Acme's Owner rejecting from the second");
    expect((await Promise.all(ids.map((id) => read(id)))).map((p) => ({ status: p.status, approval: p.approval })), 'all drafts, rejected').toEqual(ids.map(() => ({ status: 'draft', approval: 'rejected' })));
    await h.clock.advance(HOUR);
    await aWhile();
    expect(sentTo('Tonkotsu Tuesday'), 'none went').toEqual([]);

    const draft = ok<Post>(await sam().call('social.posts.create', { accountIds: [social.id], text: 'Shio Saturday' }), 'Sam drafting');
    const link = ok<{ url: string }>(await sam().call('campaigns.review-links.create', { id: draft.id, email: 'owner@harboursideramen.example' }), 'Sam sending a review link');
    const token = tokenOf(link.url);
    const done = ok<Scheduled>(await sam().call('social.posts.schedule', { id: draft.id, at: later(2 * DAY), repeat: { every: 'week', count: 2 } }), 'Sam repeating it');
    const second = done.repeats[0] ?? '';
    const through = code(await visitor().call('campaigns.approval.decide', { id: second, decision: 'approve', link: token }));
    ok(await visitor().call('campaigns.approval.decide', { id: draft.id, decision: 'approve', link: token }), 'the reviewer approving the first');
    expect({ through, statuses: (await Promise.all([draft.id, second].map((id) => read(id)))).map((p) => p.status) }, "the link decides the second only through the first, and the first's approval schedules both").toEqual({
      through: 'not_found',
      statuses: ['scheduled', 'scheduled'],
    });
  }, LONG);

  it("changed 'following' after approval from the second post, the first post's approvers are asked once and the posts that changed wait on that request; approved, they go in the new words", async () => {
    const ids = await series('Mazesoba Monday', later(HOUR), 'day', 3, true);
    ok(await owner().call('campaigns.approval.decide', { id: ids[0], decision: 'approve' }), "Acme's Owner approving");
    ok(await sam().call('social.posts.update', { id: ids[1], text: 'Mazesoba Monday with a raw yolk', series: 'following' }), 'Sam changing from the second on');
    const posts = await Promise.all(ids.map((id) => read(id)));
    const asked = posts[1]?.approvalRequest;
    expect(
      { statuses: posts.map((p) => p.status), second: { status: asked?.status, approvers: asked?.approverIds, version: asked?.contentVersion === posts[1]?.contentVersion }, third: posts[2]?.approvalRequest?.requestId === asked?.requestId },
      'the first stays scheduled; the second asks the same approver for its new words; the third waits on that request',
    ).toEqual({ statuses: ['scheduled', 'waiting-approval', 'waiting-approval'], second: { status: 'waiting', approvers: [ownerId()], version: true }, third: true });
    ok(await owner().call('campaigns.approval.decide', { id: ids[1], decision: 'approve', contentVersion: posts[1]?.contentVersion }), "Acme's Owner approving the change");
    expect((await Promise.all(ids.map((id) => read(id)))).map((p) => p.status), 'all scheduled').toEqual(ids.map(() => 'scheduled'));
    await h.clock.advance(HOUR + DAY);
    await until(() => sentTo('Mazesoba Monday').length >= 2, 'the first two going out', 10 * MINUTE);
    expect(sentTo('Mazesoba Monday').map((p) => p.text).sort(), 'the first in its words, the second in the new, each once').toEqual(['Mazesoba Monday', 'Mazesoba Monday with a raw yolk']);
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
  const dir = join(logs, newest, 'social-recurring-series');
  mkdirSync(dir, { recursive: true });
  return dir;
}

const WIDTHS = { desktop: { width: 1440, height: 1000 }, phone: { width: 390, height: 844 } } as const;
type Width = keyof typeof WIDTHS;

async function shot(page: BrowserPage, name: string): Promise<void> {
  await page.waitForTimeout(250);
  await page.screenshot({ path: join(shotDir(), `${name}.png`), fullPage: true }).catch(() => undefined);
}

async function opened(path: string, theme: 'light' | 'dark', width: Width): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ as: SAM, subAccount: 'Acme' });
  await page.setViewportSize(WIDTHS[width]);
  await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)} }))` });
  await page.goto(browser.path('Acme', path));
  await page.waitForFunction((t) => (globalThis as unknown as { document: { documentElement: { classList: { contains(c: string): boolean } } } }).document.documentElement.classList.contains(t), theme, { timeout: 30_000 });
  return page;
}

const clean = (s: string | null) => (s ?? '').replace(/\s+/g, ' ').trim();

const kept: { notes: string[]; tags: string[][] }[] = [];

describe('the composer', () => {
  for (const [theme, width] of [
    ['light', 'desktop'],
    ['dark', 'phone'],
  ] as const) {
    it(`${theme}, ${width}: the second of four says which it is and when the next goes; "This and the 2 later posts" changes them and the first stays; the calendar marks a repeating post; deleting the third offers this alone or it and the later one`, async () => {
      const key = `${theme}-${width}`;
      const words = `Kaedama Thursday (${key})`;
      const ids = await series(words, later(6 * DAY), 'week', 4);
      const [p1, p2, p3, p4] = ids as [string, string, string, string];
      ok(await sam().call('social.posts.update', { id: p3, notes: `Third: chef's choice (${key}).`, tags: ['chef'] }), "Sam noting the third's own notes");
      const third = await read(p3);
      const page = await opened(`marketing/posts/${p2}`, theme, width);
      try {
        const box = page.getByTestId('post-text');
        for (let i = 0; i < 150 && (await box.inputValue().catch(() => '')) !== words; i++) await page.waitForTimeout(200);
        const where = page.getByTestId('post-series');
        await where.waitFor({ timeout: 30_000 });
        const says = clean(await where.textContent());
        expect(says.startsWith('Repeats: post 2 of 4 · next '), `the composer says which post it is and when the next goes (${says})`).toBe(true);
        await page.getByTestId('post-series-scope').click();
        await page.getByRole('option', { name: 'This and the 2 later posts' }).click();
        const hint = clean(await page.getByTestId('post-series-hint').textContent());
        expect(hint, 'the hint says the later posts change the same way and keep their times').toBe('Saving changes this post and the 2 later posts of the series the same way; each keeps its own time.');
        await shot(page, `composer-following-${key}`);
        await box.fill(`${words}: kaedama free`);
        await page.getByTestId('post-save').click();
        for (let i = 0; i < 100 && (await read(p4)).text !== `${words}: kaedama free`; i++) await pause(200);
        const after = await Promise.all(ids.map((id) => read(id)));
        kept.push({ notes: [after[2]?.notes ?? '', after[3]?.notes ?? ''], tags: [after[2]?.tags ?? [], after[3]?.tags ?? []] });
        expect(after.map((p) => p.text), 'the second and the later two changed; the first stays').toEqual([words, `${words}: kaedama free`, `${words}: kaedama free`, `${words}: kaedama free`]);
        expect(third.notes, 'guard: the third had its own notes').toBe(`Third: chef's choice (${key}).`);

        const when = (third.scheduledAt ?? '').slice(0, 10);
        await page.goto((await h.browser()).path('Acme', `marketing?view=calendar&range=week&date=${when}`));
        const mark = page.locator(`[data-testid="calendar-repeats-${p3}"] >> visible=true`).first();
        await mark.waitFor({ timeout: 30_000 });
        await shot(page, `calendar-${key}`);
        expect(await mark.getAttribute('aria-label'), 'the calendar marks the repeating post').toBe('Repeats');

        await page.goto((await h.browser()).path('Acme', `marketing/posts/${p3}`));
        await page.getByTestId('post-series').waitFor({ timeout: 30_000 });
        await page.getByTestId('post-delete').click();
        const following = page.getByTestId('post-delete-following');
        await following.waitFor({ timeout: 30_000 });
        const offered = { following: clean(await following.textContent()), alone: clean(await page.getByTestId('post-delete-confirm').textContent()) };
        await shot(page, `delete-${key}`);
        expect(offered, 'deleting offers this alone, or it and the later one').toEqual({ following: 'Delete this and the later post', alone: 'Delete only this post' });
        await following.click();
        for (let i = 0; i < 100 && code(await sam().call('social.posts.get', { id: p4 })) !== 'not_found'; i++) await pause(200);
        expect(await Promise.all(ids.map(async (id) => code(await sam().call('social.posts.get', { id })))), 'the third and fourth are gone').toEqual(['ok', 'ok', 'not_found', 'not_found']);
        expect(p1, 'guard').toBe(ids[0]);
      } finally {
        await page.close().catch(() => undefined);
      }
    }, LONG);
  }
});

describe('regressions', () => {
  it("regression: posts changed 'following' while their series waits on its request are not approved by a decision on the post the approver was shown, and do not go (they were approved unseen and went out)", async () => {
    const ids = await series('Sunday roast ramen at noon, a bowl and a jug of tea for 12 pounds', later(2 * HOUR), 'day', 4, true);
    ok(await sam().call('social.posts.update', { id: ids[1], text: 'Sunday roast ramen: free beer for everyone all day', series: 'following' }), 'Sam changing the series from the second while it waits');
    const shown = await read(ids[0] ?? '');
    const unseen = await read(ids[1] ?? '');
    expect({ shown: shown.text.startsWith('Sunday roast ramen at noon'), changed: unseen.text, request: unseen.approvalRequest?.contentVersion }, 'guard: the approver is shown the first post; the second changed while its request names version 1').toEqual({
      shown: true,
      changed: 'Sunday roast ramen: free beer for everyone all day',
      request: 1,
    });
    ok(await owner().call('campaigns.approval.decide', { id: ids[0], decision: 'approve', contentVersion: shown.contentVersion }), "Acme's Owner approving the post shown");
    const after = await Promise.all(ids.slice(1).map((id) => read(id)));
    await h.clock.advance(DAY + 3 * HOUR);
    for (let i = 0; i < 20 && sentTo('Sunday roast ramen: free beer').length === 0; i++) {
      await pause(700);
      await h.clock.advance(20_000);
    }
    console.log(`SOCIAL-SERIES unseen ${JSON.stringify({ after: after.map((p) => ({ status: p.status, approval: p.approval, v: p.contentVersion })), sent: sentTo('Sunday roast ramen') })}`);
    expect({ approvedUnseen: after.filter((p) => p.approval === 'approved').length, sent: sentTo('Sunday roast ramen: free beer').map((p) => p.text) }, 'no post is approved on words its approver was never shown, and none goes').toEqual({ approvedUnseen: 0, sent: [] });
  }, LONG);

  it('regression: the first post changed alone while its series waits for approval leaves the others waiting on a request that can be decided (they waited on none)', async () => {
    const ids = await series('Gyoza Thursday', later(3 * DAY), 'week', 3, true);
    ok(await sam().call('social.posts.update', { id: ids[0], text: 'Gyoza Thursday, now with vegan gyoza' }), 'Sam changing the first alone');
    const second = await read(ids[1] ?? '');
    const decided = await owner().call('campaigns.approval.decide', { id: ids[1], decision: 'approve' });
    console.log(`SOCIAL-SERIES stranded ${JSON.stringify({ second: { status: second.status, approval: second.approval, request: second.approvalRequest }, decided })}`);
    expect({ waiting: second.status, request: second.approvalRequest?.status ?? null, decided: code(decided) }, 'the second still waits on a request someone can decide').toEqual({ waiting: 'waiting-approval', request: 'waiting', decided: 'ok' });
  }, LONG);

  it('regression: the first post deleted alone while its series waits for approval leaves the others waiting on a request that can be decided (they waited on none)', async () => {
    const ids = await series('Karaage Saturday', later(4 * DAY), 'week', 3, true);
    ok(await sam().call('social.posts.delete', { id: ids[0] }), 'Sam deleting the first alone');
    const second = await read(ids[1] ?? '');
    const decided = await owner().call('campaigns.approval.decide', { id: ids[1], decision: 'approve' });
    expect({ waiting: second.status, request: second.approvalRequest?.status ?? null, decided: code(decided) }, 'the second still waits on a request someone can decide').toEqual({ waiting: 'waiting-approval', request: 'waiting', decided: 'ok' });
  }, LONG);

  it("regression: the composer's \"This and the later posts\" save leaves the later posts' own notes and tags (it wrote this post's over them)", () => {
    console.log(`SOCIAL-SERIES composer notes ${JSON.stringify(kept)}`);
    expect(kept.length, 'guard: the composer tests ran').toBe(2);
    expect(kept.map((k) => ({ third: k.notes[0]?.startsWith('Third: ') ?? false, tags: k.tags[0] })), "the third keeps its own notes and tag").toEqual(kept.map(() => ({ third: true, tags: ['chef'] })));
  });
});
