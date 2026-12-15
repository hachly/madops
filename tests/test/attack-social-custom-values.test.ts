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
import { OWNER, ok, rest } from './attack-records.ts';

let h: Harness;
const LONG = 10 * 60_000;
const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const SAM = 'Sam';
const ADMIN = 'Acme Admin';
const ACME = 'Acme';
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
  versions: Record<string, Version>;
  targets: { accountId: string; status: string; reason: string | null }[];
}
interface Problem {
  accountId: string | null;
  path: string;
  message: string;
}
interface Value {
  id: string;
  name: string;
  value: string;
}

const social = { id: '', name: 'Harbourside Ramen Kitchen', ref: '' };
const photos = { id: '', name: 'Harbourside Ramen', ref: '' };
const winter: Value = { id: '', name: 'Winter special', value: 'Two bowls of tonkotsu and a jug of barley tea for £24' };

const sam = (): Driver => rest(h, SAM);
const admin = (): Driver => rest(h, ADMIN);
const cli = (): Driver => h.as(SAM, { subAccount: 'Acme' }).driver('cli');
const read = async (id: string, driver: Driver = sam()) => ok<Post>(await driver.call('social.posts.get', { id }), 'reading the post');
const field = (v: Value | string) => `{{custom_values.${typeof v === 'string' ? v : v.id}}}`;
const later = (ms: number) => new Date(h.clock.now() + ms).toISOString();

async function customValue(name: string, value: string): Promise<Value> {
  const made = ok<Value>(await admin().call('custom-values.create', { name, value }), `the Acme Admin adding the custom value ${name}`);
  return { id: made.id, name, value };
}

beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  h.currentStep = 'attack-social-custom-values';
  const connect = async (target: typeof social, network: 'fake-social' | 'fake-photos') => {
    const fake = network === 'fake-social' ? h.fakes.marketing.social : h.fakes.marketing.photos;
    const made = fake.account({ name: target.name });
    const out = ok<{ accounts: { id: string; name: string }[] }>(await admin().call('social-accounts.connect', { network, code: made.code }), `connecting ${target.name}`);
    const account = out.accounts[0];
    if (!account) throw new Error(`no account connected for ${target.name}`);
    Object.assign(target, { id: account.id, ref: made.ref });
  };
  await connect(social, 'fake-social');
  await connect(photos, 'fake-photos');
  Object.assign(winter, await customValue(winter.name, winter.value));
  expect(h.world.subAccount('Acme').name, "guard: the Sub-account's name, which {{business.name}} fills").toBe(ACME);
}, LONG);
afterAll(async () => {
  await h?.close();
});

type Fake = typeof h.fakes.marketing.social;
const fakeOf = (a: typeof social): Fake => (a === social ? h.fakes.marketing.social : h.fakes.marketing.photos);

function sentTo(a: typeof social, start: string): Payload[] {
  return fakeOf(a)
    .posts(a.ref)
    .flatMap((p) => (p.payload !== null && p.payload.text.startsWith(start) ? [p.payload as Payload] : []));
}

async function until(arrived: () => boolean, what: string, postId: string | null, step = 20_000): Promise<void> {
  for (let i = 0; i < 45 && !arrived(); i++) {
    await pause(700);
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

async function failedOn(postId: string, a: typeof social): Promise<Post> {
  let post = await read(postId);
  for (let i = 0; i < 40 && post.targets.find((t) => t.accountId === a.id)?.status !== 'failed'; i++) {
    await pause(700);
    await h.clock.advance(20_000);
    post = await read(postId);
  }
  await aWhile();
  return read(postId);
}

interface Attention {
  kind: string;
  title: string;
  detail: string;
  about: { kind: string; id: string } | null;
  fix: { label: string; tool: string | null; input: unknown };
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
  return found.map((item) => ({ kind: item.kind, title: item.title, detail: item.detail, about: item.about, fix: { label: item.fix.label, tool: item.fix.tool, input: item.fix.input } }));
}

const shown = (p: Payload | undefined) => (p === undefined ? undefined : { text: p.text, firstComment: p.firstComment, link: p.link, ...(p.options === undefined ? {} : { options: p.options }) });

function refusal(out: Outcome) {
  if (out.ok) return { code: 'ok', fields: [] as { path: string; message: string }[] };
  return { code: out.error.code, fields: (out.error.fields ?? []).map((f) => ({ path: f.path, message: f.message })).sort((a, b) => a.path.localeCompare(b.path) || a.message.localeCompare(b.message)) };
}

describe('the tools', () => {
  it("social.posts.preview answers the fields a post takes and fills texts, over REST and the CLI alike: a post's own fields filled, any other braces as written, one with nothing to fill it named", async () => {
    const texts = [
      `This week at {{sub_account.name}}: ${field(winter)}. {{SALE}} for {{contact.first_name}}, from {{user.first_name}}.`,
      'Open {{business.hours}}; ring {{business.phone}} or ask for {{business.address}}.',
      `Ask for ${field(GHOST)} at the counter.`,
    ];
    const overRest = ok<{ texts: { filled: string; problems: { field: string; message: string }[] }[]; fields: { name: string; label: string }[] }>(await sam().call('social.posts.preview', { texts }), 'Sam previewing over REST');
    const overCli = ok<typeof overRest>(await cli().call('social.posts.preview', { texts }), 'Sam previewing through the CLI');
    console.log(`SOCIAL-VALUES preview ${JSON.stringify(overRest)}`);
    expect(overRest.fields, 'the fields a post takes: the Winter special by its name, and the business hours, name and phone').toEqual(
      expect.arrayContaining([
        { name: `custom_values.${winter.id}`, label: winter.name },
        { name: 'business.hours', label: expect.any(String) as unknown as string },
        { name: 'business.name', label: expect.any(String) as unknown as string },
        { name: 'business.phone', label: expect.any(String) as unknown as string },
      ]),
    );
    expect(overRest.fields.some((f) => /^(contact|user)\./.test(f.name)), "no Contact's or User's field is offered").toBe(false);
    expect(
      overRest.texts.map((t) => ({ filled: t.filled, fields: t.problems.map((p) => p.field), named: t.problems.every((p) => p.message.includes(`{{${p.field}}}`)) })),
      'each text filled: the business name and the Winter special in, the other braces as written; Acme has no hours, no phone and no such custom value, each named',
    ).toEqual([
      { filled: `This week at ${ACME}: ${winter.value}. {{SALE}} for {{contact.first_name}}, from {{user.first_name}}.`, fields: [], named: true },
      { filled: 'Open {{business.hours}}; ring {{business.phone}} or ask for {{business.address}}.', fields: ['business.hours', 'business.phone'], named: true },
      { filled: `Ask for ${field(GHOST)} at the counter.`, fields: [`custom_values.${GHOST}`], named: true },
    ]);
    expect(overCli, 'the CLI answers the same').toEqual(overRest);
  }, LONG);

  it('a field Acme has nothing to fill (no hours, no phone, a custom value not here) is named by validate over REST and the CLI, refused by schedule and publish, and nothing is sent; a fallback after a bar lets it go', async () => {
    const listed = ok<{ businessHours: string | null }>(await admin().call('custom-values.list', {}), 'reading the custom values');
    const numbers = ok<{ numbers: { number: string; status: string }[] }>(await admin().call('phone-numbers.list', {}), "reading Acme's numbers");
    expect({ hours: listed.businessHours, numbers: numbers.numbers.filter((n) => n.status === 'active').length }, 'guard: Acme has no business hours and no number yet').toEqual({ hours: null, numbers: 0 });

    const text = 'Walk-ins welcome {{business.hours}}. Ring {{sub_account.phone}} to book a table.';
    const comment = `Ask for ${field(GHOST)} at the counter.`;
    const post = ok<Post>(await sam().call('social.posts.create', { accountIds: [social.id, photos.id], text, firstComment: comment }), 'Sam drafting the post');
    const want = [
      { accountId: null, path: 'text', message: expect.stringContaining('{{business.hours}}') as unknown as string },
      { accountId: null, path: 'text', message: expect.stringContaining('{{sub_account.phone}}') as unknown as string },
      { accountId: null, path: 'firstComment', message: expect.stringContaining(field(GHOST)) as unknown as string },
    ];
    for (const [surface, driver] of [
      ['REST', sam()],
      ['the CLI', cli()],
    ] as const) {
      const checked = ok<{ ok: boolean; problems: Problem[] }>(await driver.call('social.posts.validate', { id: post.id }), `validating over ${surface}`);
      console.log(`SOCIAL-VALUES validate ${surface} ${JSON.stringify(checked)}`);
      expect({ ok: checked.ok, problems: checked.problems }, `validate over ${surface} names each field at the part holding it`).toEqual({ ok: false, problems: want });
    }
    const paths = [
      { path: 'firstComment', message: expect.stringContaining(field(GHOST)) as unknown as string },
      { path: 'text', message: expect.stringContaining('{{business.hours}}') as unknown as string },
      { path: 'text', message: expect.stringContaining('{{sub_account.phone}}') as unknown as string },
    ];
    const scheduled = refusal(await sam().call('social.posts.schedule', { id: post.id, at: later(2 * HOUR) }));
    const published = refusal(await sam().call('social.posts.publish', { id: post.id }));
    console.log(`SOCIAL-VALUES refused ${JSON.stringify({ scheduled, published })}`);
    expect(scheduled, 'scheduling it is refused, naming each field').toEqual({ code: 'invalid_input', fields: paths });
    expect(published, 'publishing it is refused, naming each field').toEqual({ code: 'invalid_input', fields: paths });
    await aWhile();
    expect({ status: (await read(post.id)).status, social: sentTo(social, 'Walk-ins welcome'), photos: sentTo(photos, 'Walk-ins welcome') }, 'the post stays a draft and nothing reached either network').toEqual({
      status: 'draft',
      social: [],
      photos: [],
    });

    const fixed = 'Walk-ins welcome {{business.hours|from 11:30 every day but Monday}}. Ring {{sub_account.phone|our front desk}} to book a table.';
    ok(await sam().call('social.posts.update', { id: post.id, text: fixed, firstComment: `Ask for the ${field(winter)} at the counter.` }), 'Sam giving each a fallback and naming the Winter special');
    expect(ok<{ ok: boolean; problems: Problem[] }>(await sam().call('social.posts.validate', { id: post.id }), 'validating again'), 'nothing to fix now').toEqual({ ok: true, problems: [] });
    ok(await sam().call('social.posts.publish', { id: post.id }), 'Sam publishing it');
    await until(() => sentTo(social, 'Walk-ins welcome').length > 0 && sentTo(photos, 'Walk-ins welcome').length > 0, 'the post going out', post.id);
    const words = 'Walk-ins welcome from 11:30 every day but Monday. Ring our front desk to book a table.';
    expect(
      { social: sentTo(social, 'Walk-ins welcome').map(shown), photos: sentTo(photos, 'Walk-ins welcome').map(shown) },
      "each network got the fallbacks' words; Fake Photos the first comment with the Winter special filled in",
    ).toEqual({
      social: [{ text: words, firstComment: null, link: null }],
      photos: [{ text: words, firstComment: `Ask for the ${winter.value} at the counter.`, link: null }],
    });
  }, LONG);

  it("any other words between double braces go out exactly as written, beside a post's own fields filled in, in the words and a first comment", async () => {
    const text = '{{SALE}}: 20% off every bowl at {{business.name}} this week, {{contact.first_name}}! Bring {{user.first_name}}\'s voucher; {{ Sale | half price }} on {{business.address}}. {{custom_values}}';
    const comment = `Code {{PROMO}} also works for the ${field(winter)}, {{contact.first_name|friend}}.`;
    const post = ok<Post>(await cli().call('social.posts.create', { accountIds: [social.id, photos.id], text, firstComment: comment }), 'an agent drafting the post through the CLI');
    expect(ok<{ ok: boolean; problems: Problem[] }>(await sam().call('social.posts.validate', { id: post.id }), 'validating'), 'the other braces are no problem').toEqual({ ok: true, problems: [] });
    ok(await sam().call('social.posts.publish', { id: post.id }), 'Sam publishing it over REST');
    await until(() => sentTo(social, '{{SALE}}').length > 0 && sentTo(photos, '{{SALE}}').length > 0, 'the post going out', post.id);
    const words = `{{SALE}}: 20% off every bowl at ${ACME} this week, {{contact.first_name}}! Bring {{user.first_name}}'s voucher; {{ Sale | half price }} on {{business.address}}. {{custom_values}}`;
    console.log(`SOCIAL-VALUES literal ${JSON.stringify({ social: sentTo(social, '{{SALE}}'), photos: sentTo(photos, '{{SALE}}') })}`);
    expect(
      { social: sentTo(social, '{{SALE}}').map(shown), photos: sentTo(photos, '{{SALE}}').map(shown) },
      "the business name filled; {{SALE}}, the Contact's and the User's fields, a fallback of plain braces, {{business.address}} and a bare {{custom_values}} as written",
    ).toEqual({
      social: [{ text: words, firstComment: null, link: null }],
      photos: [{ text: words, firstComment: `Code {{PROMO}} also works for the ${winter.value}, {{contact.first_name|friend}}.`, link: null }],
    });
    const kept = await read(post.id);
    expect({ text: kept.text, firstComment: kept.firstComment, status: kept.status }, 'the post keeps its words as written, and is published').toEqual({ text, firstComment: comment, status: 'published' });
  }, LONG);

  it("a scheduled post goes out with the custom value as it is when it leaves, the hours in words (no full stop of their own, so 'We are open {{hours}}.' ends with one), the business's name and its phone as people write it (dialled after tel:), in the words, a version's own words, a first comment and a setting", async () => {
    ok(await rest(h, OWNER, null).call('wallet.topups.create', { amount: { amountMicros: 100_000_000, currency: 'USD' } }), 'Harbor topping up its Wallet for a number');
    ok(await rest(h, OWNER).call('clients.update', { id: h.world.subAccount('Acme').id, country: 'GB' }), "setting Acme's country to the United Kingdom");
    h.fakes.carrier.offer([{ number: '+442079460958', country: 'GB', type: 'local', abilities: ['sms', 'voice'] }]);
    h.fakes.carrier.regulation('GB', 'local', null);
    ok(await rest(h, OWNER).call('phone-numbers.buy', { number: '+442079460958', name: 'Harbourside Ramen front desk' }), 'buying a London number for Acme');
    const days = (['tue', 'wed', 'thu', 'fri', 'sat', 'sun'] as const).map((day) => ({ day, windows: [{ opens: '11:30', closes: '22:00' }] }));
    ok(await admin().call('settings.business-hours.set', { hours: { weekly: days, exceptions: [] } }), "setting Acme's business hours");
    const hours = ok<{ text: string | null }>(await admin().call('settings.business-hours.get', {}), 'reading the hours in words').text ?? '';
    const HOURS = 'Monday closed; Tuesday to Sunday 11:30 to 22:00 (times in UTC)';
    expect(hours, "guard: the hours' words as the settings say them").toBe(`${HOURS}.`);

    const friday = await customValue('Friday special', 'Two bowls of shoyu ramen for £20');
    const text = `${field(friday)} at {{sub_account.name}} this Friday. Book on {{business.phone}} (tel:{{business.phone}}).`;
    const ownWords = `${field(friday)} at {{business.name}} this Friday. We are open {{hours}}.`;
    const post = ok<Post>(
      await cli().call('social.posts.create', {
        accountIds: [social.id, photos.id],
        text,
        firstComment: 'Ring {{sub_account.phone}} to book a table.',
        versions: { [photos.id]: { text: ownWords, options: { altText: 'Two bowls of ramen at {{business.name}}', shareToFeed: true } } },
      }),
      'an agent drafting the post through the CLI',
    );
    ok(await sam().call('social.posts.schedule', { id: post.id, at: later(2 * HOUR) }), 'Sam scheduling it two hours ahead');
    ok(await admin().call('custom-values.update', { id: friday.id, value: 'Three bowls of shoyu ramen for £28' }), 'the Acme Admin changing the Friday special');
    await h.clock.advance(2 * HOUR - MINUTE);
    expect({ social: sentTo(social, 'Three bowls'), photos: sentTo(photos, 'Three bowls') }, 'guard: nothing went before its time').toEqual({ social: [], photos: [] });
    await until(() => sentTo(social, 'Three bowls').length > 0 && sentTo(photos, 'Three bowls').length > 0, 'the post going out at its time', post.id);
    console.log(`SOCIAL-VALUES filled ${JSON.stringify({ social: sentTo(social, 'Three bowls'), photos: sentTo(photos, 'Three bowls'), hours })}`);
    expect({ social: sentTo(social, 'Three bowls').map(shown), photos: sentTo(photos, 'Three bowls').map(shown) }, 'each network got the words filled, the Friday special as it is now').toEqual({
      social: [{ text: `Three bowls of shoyu ramen for £28 at ${ACME} this Friday. Book on 020 7946 0958 (tel:+442079460958).`, firstComment: null, link: null }],
      photos: [
        {
          text: `Three bowls of shoyu ramen for £28 at ${ACME} this Friday. We are open ${HOURS}.`,
          firstComment: 'Ring 020 7946 0958 to book a table.',
          link: null,
          options: { altText: `Two bowls of ramen at ${ACME}`, shareToFeed: true },
        },
      ],
    });
    expect([...sentTo(social, 'Three bowls'), ...sentTo(photos, 'Three bowls')].some((p) => JSON.stringify(p).includes('{{')), 'no merge field is left in anything sent').toBe(false);
    const kept = await read(post.id);
    expect(
      { text: kept.text, firstComment: kept.firstComment, own: kept.versions[photos.id]?.text, alt: kept.versions[photos.id]?.options?.['altText'], status: kept.status },
      'the post keeps its fields as written, and is published',
    ).toEqual({ text, firstComment: 'Ring {{sub_account.phone}} to book a table.', own: ownWords, alt: 'Two bowls of ramen at {{business.name}}', status: 'published' });
  }, LONG);

  it("the networks' limits count the words as they go out: 300 characters written that fill to 150 schedule on Fake Social; 120 written that fill to 283 are refused, naming the limit", async () => {
    const broth = await customValue('Broth of the day', 'miso');
    const head = 'Broth of the day at the Harbourside counter, ladled fresh every hour from noon: ';
    const fill = (n: number) => 'Slurp it at the window seat. '.repeat(20).slice(0, n);
    const written = `${head}${field(broth)}, ${field(broth)} and ${field(broth)}. ${fill(300 - head.length - 3 * 54 - 9)}`;
    expect([...written].length, 'guard: 300 characters as written').toBe(300);
    const going = written.split(field(broth)).join('miso');
    expect([...going].length, 'guard: 150 characters as they go').toBe(150);
    const fits = ok<Post>(await sam().call('social.posts.create', { accountIds: [social.id], text: written }), 'Sam drafting the 300-character post');
    expect(ok<{ ok: boolean; problems: Problem[] }>(await sam().call('social.posts.validate', { id: fits.id }), 'validating it'), 'within Fake Social\'s 280 as it goes').toEqual({ ok: true, problems: [] });
    expect(refusal(await sam().call('social.posts.schedule', { id: fits.id, at: later(3 * HOUR) })).code, 'it schedules').toBe('ok');

    const long = await customValue('Ramen story', 'Our broth simmers for eighteen hours over a low flame, pork bones and kombu, before the tare goes in; the noodles are pulled each morning from flour milled in Kent, and every bowl is finished with a soft egg and nori.');
    const short = `The story behind every Harbourside bowl, told by our chef, Kenji: ${field(long)}`;
    expect([...short].length, 'guard: 120 characters as written').toBe(120);
    const sent = `The story behind every Harbourside bowl, told by our chef, Kenji: ${long.value}`;
    const over = ok<Post>(await sam().call('social.posts.create', { accountIds: [social.id], text: short }), 'Sam drafting the 120-character post');
    const checked = ok<{ ok: boolean; problems: Problem[] }>(await sam().call('social.posts.validate', { id: over.id }), 'validating it');
    console.log(`SOCIAL-VALUES limits ${JSON.stringify({ going: [...sent].length, checked })}`);
    expect(
      { ok: checked.ok, problems: checked.problems.map((p) => ({ accountId: p.accountId, path: p.path, names: p.message.includes('280') && p.message.includes(String([...sent].length)) })) },
      `over Fake Social's 280 as it goes (${[...sent].length}), named at the words`,
    ).toEqual({ ok: false, problems: [{ accountId: social.id, path: 'text', names: true }] });
    expect(refusal(await sam().call('social.posts.schedule', { id: over.id, at: later(3 * HOUR) })).code, 'scheduling it is refused').toBe('invalid_input');
  }, LONG);

  it('a custom value a scheduled post names may still be deleted; the post then stops as it leaves, failing with a reason that names the value by its name, its Needs attention item saying why with a retry, and nothing reaches the network', async () => {
    const lunch = await customValue('Tuesday lunch set', 'gyoza and a small shoyu ramen for £12');
    const text = `Tuesday lunch at Harbourside: ${field(lunch)}, served from noon.`;
    const post = ok<Post>(await sam().call('social.posts.create', { accountIds: [social.id], text }), 'Sam drafting the post');
    ok(await sam().call('social.posts.schedule', { id: post.id, at: later(2 * HOUR) }), 'Sam scheduling it two hours ahead');
    expect(refusal(await admin().call('custom-values.delete', { id: lunch.id })).code, 'deleting the Tuesday lunch set is allowed though a scheduled post names it').toBe('ok');
    await h.clock.advance(2 * HOUR + MINUTE);
    const after = await failedOn(post.id, social);
    const items = await attentionOn(post.id);
    console.log(`SOCIAL-VALUES deleted ${JSON.stringify({ post: { status: after.status, targets: after.targets }, attention: items })}`);
    const target = after.targets[0];
    expect(
      {
        status: after.status,
        target: target?.status,
        names: target?.reason?.includes(`"${lunch.name}"`) === true && target.reason.includes(field(lunch)),
        saysDeleted: /deleted/i.test(target?.reason ?? ''),
        sent: sentTo(social, 'Tuesday lunch'),
        attention: items.map((i) => ({ kind: i.kind, says: i.detail.includes(`"${lunch.name}"`), fix: i.fix.tool, input: i.fix.input })),
      },
      'the post failed, its reason naming the Tuesday lunch set by its name and that it may have been deleted; Fake Social got nothing; Needs attention lists it for Fake Social, saying why, with a retry for that account',
    ).toEqual({
      status: 'failed',
      target: 'failed',
      names: true,
      saysDeleted: true,
      sent: [],
      attention: [{ kind: 'social-post-failed', says: true, fix: 'social.posts.publish', input: { id: post.id, accountIds: [social.id] } }],
    });
    const checked = ok<{ ok: boolean; problems: Problem[] }>(await sam().call('social.posts.validate', { id: post.id }), 'validating it now');
    expect(
      { problems: checked.problems.map((p) => ({ path: p.path, field: p.message.includes(field(lunch)), name: p.message.includes(`"${lunch.name}"`) })), text: (await read(post.id)).text },
      'validate names the deleted value by its name and its field; the post keeps the field as written',
    ).toEqual({ problems: [{ path: 'text', field: true, name: true }], text });
  }, LONG);

  it("a missing field in the post's own first comment does not block a post whose networks take no first comment: Fake Social alone validates and goes without it", async () => {
    const alone = ok<Post>(
      await sam().call('social.posts.create', { accountIds: [social.id], text: 'Ramen night at Harbourside every Thursday from six.', firstComment: `Ask for the ${field(GHOST)} at the counter.` }),
      'Sam drafting a post for Fake Social alone with a first comment naming a custom value never held',
    );
    const checked = ok<{ ok: boolean; problems: Problem[] }>(await sam().call('social.posts.validate', { id: alone.id }), 'validating it');
    const published = refusal(await sam().call('social.posts.publish', { id: alone.id }));
    if (published.code === 'ok') await until(() => sentTo(social, 'Ramen night at Harbourside').length > 0, 'the post going out', alone.id);
    expect(
      { checked: { ok: checked.ok, paths: checked.problems.map((p) => p.path) }, published: published.code, sent: sentTo(social, 'Ramen night at Harbourside').map(shown) },
      'nothing to fix, since the first comment goes nowhere; it publishes and Fake Social gets the words alone',
    ).toEqual({ checked: { ok: true, paths: [] }, published: 'ok', sent: [{ text: 'Ramen night at Harbourside every Thursday from six.', firstComment: null, link: null }] });
  }, LONG);

  it("a missing field in the post's own first comment stops only the accounts whose network takes first comments: with Fake Photos it is refused, and once scheduled with a value deleted after, Fake Social goes without it while Fake Photos stops with its item", async () => {
    const both = ok<Post>(
      await sam().call('social.posts.create', { accountIds: [social.id, photos.id], text: 'Gyoza week at Harbourside, five kinds every day.', firstComment: `Ask for the ${field(GHOST)} at the counter.` }),
      'Sam drafting a post for both with a first comment naming a custom value never held',
    );
    const checked = ok<{ ok: boolean; problems: Problem[] }>(await sam().call('social.posts.validate', { id: both.id }), 'validating it');
    expect({ ok: checked.ok, paths: checked.problems.map((p) => p.path), refused: refusal(await sam().call('social.posts.schedule', { id: both.id, at: later(2 * HOUR) })).code }, 'Fake Photos takes it: the first comment is named and scheduling is refused').toEqual({
      ok: false,
      paths: ['firstComment'],
      refused: 'invalid_input',
    });
    const gyoza = await customValue("Chef's choice gyoza", 'yuzu pork gyoza with chilli crisp');
    ok(await sam().call('social.posts.update', { id: both.id, firstComment: `Ask for the ${field(gyoza)} at the counter.` }), "Sam naming the Chef's choice gyoza instead");
    ok(await sam().call('social.posts.schedule', { id: both.id, at: later(2 * HOUR) }), 'Sam scheduling it two hours ahead');
    ok(await admin().call('custom-values.delete', { id: gyoza.id }), "the Acme Admin deleting the Chef's choice gyoza");
    await h.clock.advance(2 * HOUR + MINUTE);
    const after = await failedOn(both.id, photos);
    const items = await attentionOn(both.id);
    console.log(`SOCIAL-VALUES first comment ${JSON.stringify({ targets: after.targets, social: sentTo(social, 'Gyoza week'), photos: sentTo(photos, 'Gyoza week'), attention: items })}`);
    expect(
      {
        social: sentTo(social, 'Gyoza week').map(shown),
        photos: sentTo(photos, 'Gyoza week'),
        targets: Object.fromEntries(after.targets.map((t) => [t.accountId === social.id ? 'social' : 'photos', t.status])),
        reason: after.targets.find((t) => t.accountId === photos.id)?.reason?.includes(`"${gyoza.name}"`) ?? false,
        attention: items.map((i) => i.fix.input),
      },
      "Fake Social went without the comment; Fake Photos stopped, its reason naming the Chef's choice gyoza, with an item for it alone",
    ).toEqual({
      social: [{ text: 'Gyoza week at Harbourside, five kinds every day.', firstComment: null, link: null }],
      photos: [],
      targets: { social: 'published', photos: 'failed' },
      reason: true,
      attention: [{ id: both.id, accountIds: [photos.id] }],
    });
  }, LONG);

  const queued: { post: Post | null; value: Value | null } = { post: null, value: null };

  it("a queue's post that names a custom value deleted before its slot stops as it leaves, with its Needs attention item, and nothing reaches the network", async () => {
    const roast = await customValue('Sunday ramen club', 'a bowl of roast pork ramen and a pint for £18');
    queued.value = roast;
    const slots = [0, 1, 2, 3, 4, 5, 6].map((weekday) => ({ weekday, time: '12:00' }));
    ok(await sam().call('social.queues.create', { name: 'Sunday club', accountIds: [social.id], slots, posts: [{ text: `Sunday ramen club at Harbourside: ${field(roast)}.` }] }), 'Sam making a queue that names the Sunday ramen club');
    ok(await admin().call('custom-values.delete', { id: roast.id }), 'the Acme Admin deleting the Sunday ramen club');
    let post: Post | undefined;
    for (let i = 0; i < 30 && post?.targets[0]?.status !== 'failed'; i++) {
      await h.clock.advance(HOUR);
      await pause(300);
      const listed = ok<{ posts: Post[] }>(await sam().call('social.posts.list', { accountId: social.id, limit: 100 }), "listing the page's posts");
      const found = listed.posts.find((p) => p.text.startsWith('Sunday ramen club at Harbourside'));
      post = found === undefined ? undefined : await read(found.id);
    }
    const items = post === undefined ? [] : await attentionOn(post.id);
    queued.post = post ?? null;
    console.log(`SOCIAL-VALUES queue deleted ${JSON.stringify({ targets: post?.targets, attention: items })}`);
    expect(
      { made: post !== undefined, target: post?.targets[0]?.status, sent: sentTo(social, 'Sunday ramen club'), attention: items.map((i) => ({ kind: i.kind, fix: i.fix.tool })) },
      "the queue made its post at the slot, which failed with its item; nothing was sent",
    ).toEqual({ made: true, target: 'failed', sent: [], attention: [{ kind: 'social-post-failed', fix: 'social.posts.publish' }] });
  }, LONG);

  it("regression: a queue's post whose custom value was deleted before its slot fails with a reason naming the value by its name (social.queues.run made the post without the names a scheduled post keeps)", () => {
    const post = queued.post;
    const value = queued.value;
    const reason = post?.targets[0]?.reason ?? '';
    console.log(`SOCIAL-VALUES queue reason ${JSON.stringify(reason)}`);
    expect({ failed: post?.targets[0]?.status, names: value !== null && reason.includes(`"${value.name}"`) }, 'the reason names the Sunday ramen club by its name').toEqual({ failed: 'failed', names: true });
  }, LONG);

  it("a queue's posts are checked with their words filled: one naming a custom value never held, or over Fake Social's 280 once filled, is refused at that post", async () => {
    const slots = [0, 1, 2, 3, 4, 5, 6].map((weekday) => ({ weekday, time: '10:00' }));
    const missing = refusal(await sam().call('social.queues.create', { name: 'Weekday lunch', accountIds: [social.id], slots, posts: [{ text: 'Lunch at Harbourside from noon.' }, { text: `Today's lunch set: ${field(GHOST)}.` }] }));
    const story = await customValue(
      'Lunch story',
      'Our lunch broth simmers from dawn; the noodles are pulled at ten, the gyoza folded by hand at eleven, and every bowl is finished with a soft egg, spring onions, a sheet of nori and a spoon of chilli oil from our own kitchen in the harbour.',
    );
    const long = refusal(await sam().call('social.queues.create', { name: 'Lunch stories', accountIds: [social.id], slots, posts: [{ text: `Why our lunch tastes the way it does, in our chef's words: ${field(story)}` }] }));
    console.log(`SOCIAL-VALUES queues ${JSON.stringify({ missing, long })}`);
    expect(
      {
        missing: { code: missing.code, at: missing.fields.map((f) => ({ path: f.path, names: f.message.includes(field(GHOST)) })) },
        long: { code: long.code, paths: long.fields.map((f) => f.path) },
      },
      "the queue naming a value never held is refused at its second post, naming the field; the one over 280 once filled (113 written, 298 sent) at its post",
    ).toEqual({ missing: { code: 'invalid_input', at: [{ path: 'posts.1', names: true }] }, long: { code: 'invalid_input', paths: ['posts.0'] } });
  }, LONG);

  it("a feed item's post is checked with its words filled: a format naming a custom value never held leaves the post a draft, which never goes", async () => {
    const slots = [0, 1, 2, 3, 4, 5, 6].map((weekday) => ({ weekday, time: '10:00' }));
    const host = `menu-${Date.now().toString(36)}.harboursideramen.example`;
    const items: { key: string; title: string; date: string }[] = [];
    h.fakes.http.serve(host, () => ({
      status: 200,
      headers: { 'content-type': 'application/rss+xml' },
      body:
        `<?xml version="1.0"?><rss version="2.0"><channel><title>Harbourside menu</title><link>https://${host}</link>` +
        items.map((i) => `<item><guid>${i.key}</guid><title>${i.title}</title><link>https://${host}/${i.key}</link><pubDate>${i.date}</pubDate></item>`).join('') +
        '</channel></rss>',
    }));
    ok(await sam().call('social.feeds.create', { url: `https://${host}/feed.xml`, accountIds: [social.id], mode: 'schedule', slots, format: `{{title}}, with ${field(GHOST)}: {{link}}` }), 'Sam linking the menu feed, its format naming a custom value never held');
    items.push({ key: 'spring-menu', title: 'Our spring menu is here', date: new Date(h.clock.now()).toUTCString() });
    let made: Post | undefined;
    for (let i = 0; i < 30 && made === undefined; i++) {
      await h.clock.advance(HOUR);
      await pause(300);
      const listed = ok<{ posts: Post[] }>(await sam().call('social.posts.list', { accountId: social.id, limit: 100 }), "listing the page's posts");
      made = listed.posts.find((p) => p.text.startsWith('Our spring menu is here'));
    }
    for (let i = 0; i < 30; i++) {
      await h.clock.advance(HOUR);
      await pause(100);
    }
    const kept = made === undefined ? undefined : await read(made.id);
    console.log(`SOCIAL-VALUES feed ${JSON.stringify({ status: kept?.status, targets: kept?.targets })}`);
    expect({ made: kept !== undefined, status: kept?.status, sent: sentTo(social, 'Our spring menu is here') }, "the feed made a post of its item, which stays a draft and never goes").toEqual({ made: true, status: 'draft', sent: [] });
  }, LONG);

  it("a feed item's post keeps the names of the custom values its format names: one deleted before its slot is named by its name as the post fails, with its item, and nothing is sent", async () => {
    const slots = [0, 1, 2, 3, 4, 5, 6].map((weekday) => ({ weekday, time: '10:00' }));
    const tide = await customValue('Harbour tide special', 'two bowls of shio ramen for £20');
    const host = `tide-${Date.now().toString(36)}.harboursideramen.example`;
    const items: { key: string; title: string; date: string }[] = [];
    h.fakes.http.serve(host, () => ({
      status: 200,
      headers: { 'content-type': 'application/rss+xml' },
      body:
        `<?xml version="1.0"?><rss version="2.0"><channel><title>Harbourside tides</title><link>https://${host}</link>` +
        items.map((i) => `<item><guid>${i.key}</guid><title>${i.title}</title><link>https://${host}/${i.key}</link><pubDate>${i.date}</pubDate></item>`).join('') +
        '</channel></rss>',
    }));
    ok(await sam().call('social.feeds.create', { url: `https://${host}/feed.xml`, accountIds: [social.id], mode: 'schedule', slots, format: `{{title}}: ${field(tide)}. {{link}}` }), 'Sam linking the tide feed, its format naming the Harbour tide special');
    items.push({ key: 'spring-tide', title: 'Spring tide this weekend', date: new Date(h.clock.now()).toUTCString() });
    let made: Post | undefined;
    for (let i = 0; i < 30 && made === undefined; i++) {
      await h.clock.advance(HOUR);
      await pause(300);
      const listed = ok<{ posts: Post[] }>(await sam().call('social.posts.list', { accountId: social.id, limit: 100 }), "listing the page's posts");
      made = listed.posts.find((p) => p.text.startsWith('Spring tide this weekend'));
    }
    expect({ made: made !== undefined, status: made?.status }, 'guard: the feed made a scheduled post of its item').toEqual({ made: true, status: 'scheduled' });
    ok(await admin().call('custom-values.delete', { id: tide.id }), 'the Acme Admin deleting the Harbour tide special');
    let post = await read(made?.id ?? '');
    for (let i = 0; i < 40 && post.targets[0]?.status !== 'failed'; i++) {
      await h.clock.advance(HOUR);
      await pause(300);
      post = await read(made?.id ?? '');
    }
    const items_ = await attentionOn(post.id);
    console.log(`SOCIAL-VALUES feed deleted ${JSON.stringify({ targets: post.targets, attention: items_ })}`);
    expect(
      { target: post.targets[0]?.status, names: post.targets[0]?.reason?.includes(`"${tide.name}"`) ?? false, sent: sentTo(social, 'Spring tide this weekend'), attention: items_.map((i) => ({ kind: i.kind, fix: i.fix.tool })) },
      'the post fails, its reason naming the Harbour tide special by its name, with its item; nothing was sent',
    ).toEqual({ target: 'failed', names: true, sent: [], attention: [{ kind: 'social-post-failed', fix: 'social.posts.publish' }] });
  }, LONG);

  it("a post an approval schedules keeps the names of the custom values it names: one deleted before it goes is named by its name as the post fails, and nothing is sent", async () => {
    const lantern = await customValue('Lantern night set', 'gyoza, karaage and a highball for £15');
    const at = later(3 * HOUR);
    const draft = ok<Post>(await sam().call('social.posts.create', { accountIds: [social.id], text: `Lantern night on the harbour: ${field(lantern)}.`, scheduledAt: at }), 'Sam drafting the post for a time');
    ok(await sam().call('campaigns.approval.request', { id: draft.id, approverIds: [h.world.user('Acme Owner').id] }), "Sam sending it to Acme's Owner");
    ok(await rest(h, 'Acme Owner').call('campaigns.approval.decide', { id: draft.id, decision: 'approve' }), "Acme's Owner approving it");
    expect((await read(draft.id)).status, 'guard: the approval scheduled it at its time').toBe('scheduled');
    ok(await admin().call('custom-values.delete', { id: lantern.id }), 'the Acme Admin deleting the Lantern night set');
    await h.clock.advance(3 * HOUR);
    const post = await failedOn(draft.id, social);
    console.log(`SOCIAL-VALUES approval deleted ${JSON.stringify(post.targets)}`);
    expect(
      { target: post.targets[0]?.status, names: post.targets[0]?.reason?.includes(`"${lantern.name}"`) ?? false, sent: sentTo(social, 'Lantern night on the harbour') },
      'the post fails, its reason naming the Lantern night set by its name; nothing was sent',
    ).toEqual({ target: 'failed', names: true, sent: [] });
  }, LONG);

  it('a post naming a custom value never held cannot be sent for approval or to a reviewer, naming the field', async () => {
    const post = ok<Post>(await sam().call('social.posts.create', { accountIds: [social.id], text: `Lunch from noon: ${field(GHOST)}.` }), 'Sam drafting a post naming a custom value never held');
    const asked = refusal(await sam().call('campaigns.approval.request', { id: post.id, approverIds: [h.world.user('Acme Owner').id] }));
    const linked = refusal(await sam().call('campaigns.review-links.create', { id: post.id, email: 'owner@harboursideramen.example' }));
    console.log(`SOCIAL-VALUES approvals ${JSON.stringify({ asked, linked })}`);
    expect(
      [asked, linked].map((r) => ({ code: r.code, names: r.fields.some((f) => f.message.includes(field(GHOST))) })),
      'sending it for approval and to a reviewer are refused, naming the field',
    ).toEqual([
      { code: 'invalid_input', names: true },
      { code: 'invalid_input', names: true },
    ]);
  }, LONG);

  it('an import schedules a row filled in and a row of other braces as written, and rejects a row naming a custom value not here, naming it; each goes out at its time', async () => {
    const at = (hours: number) => new Date(h.clock.now() + hours * HOUR).toISOString();
    const q = (s: string) => `"${s.replace(/"/g, '""')}"`;
    const rows = [
      ['text', 'time', 'accounts'],
      [`${field(winter)} at {{business.name}}, every day this week`, at(5), social.name],
      ['{{SALE}} on every bowl, {{contact.first_name}}: show this post at the till', at(6), social.name],
      [`Lunch set from Monday: ${field(GHOST)}`, at(7), social.name],
    ];
    const csv = `${rows.map((r) => r.map(q).join(',')).join('\n')}\n`;
    const out = ok<{ scheduled: number; rejected: number; rows: { row: number; status: string; postId: string | null; reason: string | null }[]; rejectedCsv: string | null }>(
      await sam().call('social.posts.import', { csv }),
      'Sam importing three posts',
    );
    console.log(`SOCIAL-VALUES import ${JSON.stringify(out)}`);
    expect(
      { scheduled: out.scheduled, rejected: out.rejected, rows: out.rows.map((r) => ({ row: r.row, status: r.status, names: r.reason?.includes(field(GHOST)) ?? null })) },
      'rows 2 and 3 scheduled; row 4 rejected naming the custom value not here',
    ).toEqual({
      scheduled: 2,
      rejected: 1,
      rows: [
        { row: 2, status: 'scheduled', names: null },
        { row: 3, status: 'scheduled', names: null },
        { row: 4, status: 'rejected', names: true },
      ],
    });
    expect(out.rejectedCsv ?? '', 'the rejected rows file holds row 4 and why').toContain(field(GHOST));
    await h.clock.advance(5 * HOUR);
    await until(() => sentTo(social, winter.value).length > 0 && sentTo(social, '{{SALE}} on every bowl').length > 0, 'both rows going out', null, 10 * MINUTE);
    expect(
      { filled: sentTo(social, winter.value).map((p) => p.text), literal: sentTo(social, '{{SALE}} on every bowl').map((p) => p.text), rejected: sentTo(social, 'Lunch set from Monday') },
      'row 2 went filled in, row 3 as written, row 4 never',
    ).toEqual({
      filled: [`${winter.value} at ${ACME}, every day this week`],
      literal: ['{{SALE}} on every bowl, {{contact.first_name}}: show this post at the till'],
      rejected: [],
    });
  }, LONG);

  it("an RSS item whose title carries {{SALE}} and a Contact's field goes out at its slot with them as written, the feed's format filling the business's name", async () => {
    const host = `news-${Date.now().toString(36)}.harboursideramen.example`;
    const items: { key: string; title: string; date: string }[] = [];
    h.fakes.http.serve(host, () => ({
      status: 200,
      headers: { 'content-type': 'application/rss+xml' },
      body:
        `<?xml version="1.0"?><rss version="2.0"><channel><title>Harbourside news</title><link>https://${host}</link>` +
        items.map((i) => `<item><guid>${i.key}</guid><title>${i.title}</title><link>https://${host}/${i.key}</link><pubDate>${i.date}</pubDate></item>`).join('') +
        '</channel></rss>',
    }));
    const slots = [0, 1, 2, 3, 4, 5, 6].map((weekday) => ({ weekday, time: '10:00' }));
    ok(await sam().call('social.feeds.create', { url: `https://${host}/feed.xml`, accountIds: [social.id], mode: 'schedule', slots, format: '{{title}} at {{business.name}}: {{link}}' }), 'Sam linking the news feed to the page, scheduling');
    items.push({ key: 'winter-sale', title: 'Winter {{SALE}}: 20% off every bowl for {{contact.first_name}}', date: new Date(h.clock.now()).toUTCString() });
    const words = `Winter {{SALE}}: 20% off every bowl for {{contact.first_name}} at ${ACME}: https://${host}/winter-sale`;
    await until(() => sentTo(social, 'Winter {{SALE}}').length > 0, 'the feed item going out at its slot', null, HOUR);
    console.log(`SOCIAL-VALUES rss ${JSON.stringify(sentTo(social, 'Winter {{SALE}}'))}`);
    expect(sentTo(social, 'Winter {{SALE}}').map(shown), "the item's braces as written, the business's name filled, its link").toEqual([{ text: words, firstComment: null, link: `https://${host}/winter-sale` }]);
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
  const dir = join(logs, newest, 'social-custom-values');
  mkdirSync(dir, { recursive: true });
  return dir;
}

type Theme = 'light' | 'dark';
const WIDTHS = { desktop: { width: 1440, height: 1000 }, phone: { width: 390, height: 844 } } as const;
type Width = keyof typeof WIDTHS;
type Spot = ReturnType<BrowserPage['locator']>;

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
  await page.getByTestId(`post-account-${social.name}`).waitFor({ timeout: 30_000 });
  return page;
}

async function textUntil(page: BrowserPage, spot: Spot, want: (text: string | null) => boolean): Promise<string | null> {
  let got: string | null = null;
  for (let i = 0; i < 100; i++) {
    got = (await spot.count()) > 0 ? await spot.first().textContent() : null;
    if (want(got)) return got;
    await page.waitForTimeout(200);
  }
  return got;
}

async function socialPreview(page: BrowserPage): Promise<Spot> {
  const card = page.getByTestId(`post-preview-${social.name}`);
  if (!(await card.isVisible().catch(() => false))) {
    await page.getByTestId('post-preview-account').click();
    await page.getByRole('option', { name: `${social.name} · Fake Social`, exact: true }).click();
  }
  await card.waitFor({ timeout: 30_000 });
  return card;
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

async function shot(page: BrowserPage, name: string, spot?: Spot): Promise<void> {
  if (spot) await spot.first().scrollIntoViewIfNeeded().catch(() => undefined);
  await page.waitForTimeout(250);
  await page.screenshot({ path: join(shotDir(), `${name}.png`) }).catch(() => undefined);
}

const ENDS: Record<`${Theme}-${Width}`, string> = { 'light-desktop': 'Sunday', 'light-phone': 'Saturday', 'dark-desktop': 'Friday', 'dark-phone': 'Thursday' };

describe('the composer puts a custom value in from its menu and shows the words as they go out', () => {
  for (const theme of ['light', 'dark'] as const) {
    for (const width of ['desktop', 'phone'] as const) {
      it(`${theme}, ${width}: the menu lists the fields and puts the Winter special where the cursor is; the box and the network preview show it filled and {{SALE}} as written; a value not here is named; Post now sends the filled words`, async () => {
        const before = 'Winter at Harbourside, 🍜 by the window:\nask for the ';
        const after = ` today. {{SALE}} ends ${ENDS[`${theme}-${width}`]}.`;
        const made = ok<Post>(await sam().call('social.posts.create', { accountIds: [social.id, photos.id], text: `${before}${after}` }), 'Sam drafting the post');
        const page = await composer(made.id, `${before}${after}`, theme, width);
        const key = `${theme}-${width}`;
        try {
          const box = page.getByTestId('post-text');
          await box.evaluate((el, at) => {
            const area = el as unknown as { focus(): void; setSelectionRange(a: number, b: number): void };
            area.focus();
            area.setSelectionRange(at, at);
          }, before.length);
          await page.getByTestId('post-values-open').click({ timeout: 15_000 });
          const menu = page.getByRole('menu');
          await page.getByTestId('post-value-option').filter({ hasText: winter.name }).waitFor({ timeout: 30_000 });
          const options = await page.getByTestId('post-value-option').allTextContents();
          await shot(page, `menu-open-${key}`, menu);
          await fits(page, menu, width, `the Custom value menu (${key})`);
          expect(
            [winter.name, field(winter), '{{business.hours}}', '{{business.name}}', '{{business.phone}}'].filter((w) => !options.some((o) => o.includes(w))),
            `the menu lists the Winter special with its field and the business's hours, name and phone (${JSON.stringify(options)})`,
          ).toEqual([]);
          expect(options.some((o) => /\{\{(contact|user)\./.test(o)), "the menu offers no Contact's or User's field").toBe(false);
          await page.getByTestId('post-value-option').filter({ hasText: winter.name }).click();
          let typed = '';
          for (let i = 0; i < 50 && typed !== `${before}${field(winter)}${after}`; i++) {
            typed = await box.inputValue();
            if (typed !== `${before}${field(winter)}${after}`) await page.waitForTimeout(100);
          }
          expect(typed, 'the field goes in where the cursor was, mid-words').toBe(`${before}${field(winter)}${after}`);

          const going = `${before}${winter.value}${after}`;
          const filled = await textUntil(page, page.getByTestId('post-values-text-filled'), (t) => t === going);
          const card = await socialPreview(page);
          const network = await textUntil(page, card.getByTestId('post-preview-text'), (t) => t !== null && t.replace(/\s+/g, ' ').includes(going.replace(/\s+/g, ' ')));
          await shot(page, `filled-${key}`, page.getByTestId('post-values-preview'));
          expect(
            { filled, problems: await page.getByTestId('post-values-text-problem').count(), network: network?.replace(/\s+/g, ' ').includes(going.replace(/\s+/g, ' ')) ?? false },
            'the box shows the words as they go, the Winter special filled and {{SALE}} as written, with no problem; the network preview shows the same',
          ).toEqual({ filled: going, problems: 0, network: true });
          await fits(page, page.getByTestId('post-values-preview'), width, `the filled words (${key})`);

          await page.getByTestId('post-notes').fill(`Winter special in (${key}).`);
          await page.getByTestId('post-save').click();
          for (let i = 0; i < 100 && (await read(made.id)).text !== typed; i++) await pause(200);
          expect({ rest: (await read(made.id)).text, cli: (await read(made.id, cli())).text }, 'the post keeps the field as written (REST and the CLI)').toEqual({ rest: typed, cli: typed });
          for (let i = 0; i < 50 && !(await page.getByTestId('post-save').isEnabled()); i++) await page.waitForTimeout(200);
          await page.waitForTimeout(1_000);

          await box.fill(`${typed} Ask for ${field(GHOST)}.`);
          const problem = await textUntil(page, page.getByTestId('post-values-text-problem'), (t) => t !== null && t.includes(field(GHOST)));
          await shot(page, `not-here-${key}`, page.getByTestId('post-values-preview'));
          expect(problem ?? '', 'a custom value not here is named under the words').toContain(field(GHOST));
          await box.fill(typed);
          await textUntil(page, page.getByTestId('post-values-text-problem'), (t) => t === null);

          await page.getByTestId('post-now').click();
          await until(() => sentTo(social, before).some((p) => p.text === going) && sentTo(photos, before).some((p) => p.text === going), 'Post now', made.id);
          expect({ social: sentTo(social, before).map((p) => p.text).filter((t) => t.endsWith(after)), photos: sentTo(photos, before).map((p) => p.text).filter((t) => t.endsWith(after)) }, 'each network got the filled words once').toEqual({
            social: [going],
            photos: [going],
          });
        } finally {
          await page.close().catch(() => undefined);
        }
      }, LONG);
    }
  }
});

describe("the composer's counter counts the words as they go out", () => {
  const story = { id: '', name: "Chef's note", value: 'Our broth simmers for eighteen hours over a low flame, pork bones and kombu, before the tare goes in; the noodles are pulled each morning from flour milled in Kent, and every bowl is finished with a soft egg and nori.' };
  for (const [theme, width] of [
    ['light', 'desktop'],
    ['dark', 'phone'],
  ] as const) {
    it(`${theme}, ${width}: 120 characters written that fill to 283 count 283 of Fake Social's 280, in red; 300 written that fill to 150 count 150`, async () => {
      if (story.id === '') Object.assign(story, await customValue(story.name, story.value));
      const short = `The story behind every Harbourside bowl, told by our chef, Kenji: ${field(story)}`;
      const made = ok<Post>(await sam().call('social.posts.create', { accountIds: [social.id], text: short }), 'Sam drafting the 120-character post');
      const page = await composer(made.id, short, theme, width);
      try {
        const count = page.getByTestId('post-count');
        const over = await textUntil(page, count, (t) => t === '283/280');
        const red = await count.evaluate((el) => (el as unknown as { className: string }).className.includes('text-danger'));
        await shot(page, `counter-over-${theme}-${width}`, count);
        expect({ count: over, red }, 'the counter counts the 283 characters that go out, in red').toEqual({ count: '283/280', red: true });

        const miso = 'miso';
        const head = 'Broth of the day at the Harbourside counter, ladled fresh every hour from noon: ';
        const broth = await customValue(`Broth ${theme} ${width}`, miso);
        const written = `${head}${field(broth)}, ${field(broth)} and ${field(broth)}. ${'Slurp it at the window seat. '.repeat(20).slice(0, 300 - head.length - 3 * 54 - 9)}`;
        await page.getByTestId('post-text').fill(written);
        const under = await textUntil(page, count, (t) => t === '150/280');
        const calm = await count.evaluate((el) => !(el as unknown as { className: string }).className.includes('text-danger'));
        await shot(page, `counter-under-${theme}-${width}`, count);
        expect({ count: under, calm }, 'the counter counts the 150 characters that go out, not in red').toEqual({ count: '150/280', calm: true });
      } finally {
        await page.close().catch(() => undefined);
      }
    }, LONG);
  }
});

describe('regressions', () => {
  it('regression: a custom value that exists with an empty value is no value: validate names it by its name, publishing is refused and nothing goes out; a fallback after a bar goes in its place', async () => {
    const gift = await customValue('Gift card note', '');
    const text = `Gift cards at the counter: ${field(gift)}. Ask the team.`;
    const post = ok<Post>(await sam().call('social.posts.create', { accountIds: [social.id], text }), 'Sam drafting the post');
    const checked = ok<{ ok: boolean; problems: Problem[] }>(await sam().call('social.posts.validate', { id: post.id }), 'validating it');
    const published = refusal(await sam().call('social.posts.publish', { id: post.id }));
    if (published.code === 'ok') await until(() => sentTo(social, 'Gift cards at the counter').length > 0, 'the post going out', post.id).catch(() => undefined);
    else await aWhile();
    const sent = sentTo(social, 'Gift cards at the counter').map((p) => p.text);
    console.log(`SOCIAL-VALUES empty value ${JSON.stringify({ checked, published, sent })}`);
    expect(
      { named: checked.problems.map((p) => ({ path: p.path, field: p.message.includes(field(gift)), name: p.message.includes(`"${gift.name}"`) })), publish: published.code, sent },
      'validate names the empty Gift card note by its name, publishing is refused and nothing goes out',
    ).toEqual({ named: [{ path: 'text', field: true, name: true }], publish: 'invalid_input', sent: [] });

    ok(await sam().call('social.posts.update', { id: post.id, text: `Gift cards at the counter: {{custom_values.${gift.id}|ask the team about them}}.` }), 'Sam giving it a fallback');
    expect(ok<{ ok: boolean; problems: Problem[] }>(await sam().call('social.posts.validate', { id: post.id }), 'validating again'), 'nothing to fix').toEqual({ ok: true, problems: [] });
    ok(await sam().call('social.posts.publish', { id: post.id }), 'Sam publishing it');
    await until(() => sentTo(social, 'Gift cards at the counter').length > 0, 'the post going out', post.id);
    expect(sentTo(social, 'Gift cards at the counter').map((p) => p.text), 'the fallback went in its place').toEqual(['Gift cards at the counter: ask the team about them.']);
  }, LONG);

  it("regression: the Custom value menu gives each option its own row: no option's name or field spills over the next, at desktop and phone width", async () => {
    const text = 'Lunch at Harbourside from noon.';
    const made = ok<Post>(await sam().call('social.posts.create', { accountIds: [social.id], text }), 'Sam drafting the post');
    const spills: Record<string, { option: string; spill: number }[]> = {};
    for (const width of ['desktop', 'phone'] as const) {
      const page = await composer(made.id, text, 'light', width);
      try {
        await page.getByTestId('post-values-open').click({ timeout: 15_000 });
        await page.getByTestId('post-value-option').filter({ hasText: winter.name }).waitFor({ timeout: 30_000 });
        await page.waitForTimeout(300);
        const measured = await page.getByTestId('post-value-option').evaluateAll((els) => {
          interface Box {
            top: number;
            bottom: number;
          }
          interface El {
            textContent: string | null;
            children: ArrayLike<{ getBoundingClientRect(): Box }>;
            getBoundingClientRect(): Box;
          }
          const all = els.map((node) => node as unknown as El);
          return all.map((el, i) => {
            const own = el.getBoundingClientRect();
            const bottoms = Array.from(el.children, (c) => c.getBoundingClientRect().bottom);
            const next = all[i + 1]?.getBoundingClientRect().top ?? own.bottom;
            return { option: (el.textContent ?? '').trim(), spill: Math.round(Math.max(own.bottom, ...bottoms) - Math.min(own.bottom, next)) };
          });
        });
        await shot(page, `menu-rows-${width}`, page.getByRole('menu'));
        spills[width] = measured.filter((m) => m.spill > 1);
        console.log(`SOCIAL-VALUES menu ${width} ${JSON.stringify(measured)}`);
      } finally {
        await page.close().catch(() => undefined);
      }
    }
    expect(spills, "every option's name and field sit inside its own row, none drawn over the next").toEqual({ desktop: [], phone: [] });
  }, LONG);
});
