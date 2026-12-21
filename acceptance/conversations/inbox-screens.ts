// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import { CAST_SENDER, sender } from '../_support/email.ts';
import { castAccount } from '../_support/channels.ts';
import { fake } from '../_support/fakes.ts';
import { KIM, USER, V, channelAccount, fresh, texted, waitFor, type Conversation, type Message } from '../_support/messaging.ts';
import { ADMIN, cast, done, poll, rest, userId } from '../_support/steps.ts';
import { freshPhone, person } from './people.ts';

const WAIT = 20_000;
type Locator = ReturnType<BrowserPage['locator']>;

async function opened(h: Harness, who: string, where: string, before?: (page: BrowserPage) => Promise<void>): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: 'Acme' });
  await page.setViewportSize({ width: 1440, height: 960 });
  if (before) await before(page);
  await page.goto(browser.path('Acme', where));
  return page;
}

async function closing(...pages: (BrowserPage | undefined)[]): Promise<void> {
  for (const page of pages) await page?.context().close().catch(() => undefined);
}

const visible = (l: Locator, ms = WAIT): Promise<boolean> => l.waitFor({ state: 'visible', timeout: ms }).then(() => true, () => false);

async function pageText(page: BrowserPage): Promise<string> {
  return JSON.stringify((await page.locator('body').innerText().catch(() => '')).replace(/\s+/g, ' ').slice(0, 900));
}

async function boxText(page: BrowserPage): Promise<string> {
  const box = page.getByTestId('composer-body');
  return (await box.getAttribute('data-editor')) === 'email' ? (await box.innerText()).trim() : box.inputValue();
}

function rowOf(page: BrowserPage, conversationId: string): Locator {
  return page.locator('li').filter({ has: page.locator(`a[data-testid="conversation-row"][href$="/conversations/${conversationId}"]`) });
}

async function messageOf(h: Harness, expect: Expect, id: string, who = USER): Promise<Message> {
  return done(expect, rest(h, who), V.MessageGet, { id }, 'reading the message');
}

async function conversationOf(h: Harness, expect: Expect, id: string): Promise<Conversation> {
  return done(expect, rest(h, USER), V.ConversationGet, { id, markRead: false }, 'reading the conversation without opening it');
}

interface Thread {
  contact: { id: string; email: string };
  conversationId: string;
  replyTo: string;
  subject: string;
  older: { id: string; words: string };
  newest: { id: string; words: string; image: string };
}

async function emailThread(h: Harness, expect: Expect, name = 'Ada Lovelace'): Promise<Thread> {
  await sender(h, expect);
  const contact = await person(h, expect, name, true);
  const email = contact.email ?? '';
  const subject = fresh('Your quote for the kitchen');
  const mark = fake(h, 'email').sent.length;
  const first = await done(expect, rest(h, KIM), V.Send, { contactId: contact.id, channel: 'email', from: CAST_SENDER, subject, body: 'Here is the quote for the kitchen refit.' }, `Kim emails ${name}`);
  const mail = await poll(async () => fake(h, 'email').sent.slice(mark).find((m) => m.to.includes(email)) ?? null, 'the email at the fake provider', 60_000);
  const replyTo = mail.replyTo ?? first.replyTo ?? '';
  const answer = async (words: string, html: string) => {
    const result = await fake(h, 'email').receive({ from: email, to: [replyTo], subject: `Re: ${subject}`, text: words, html });
    expect.ok(result.status >= 200 && result.status < 300, `the receiver takes ${name}'s reply (status ${result.status})`);
    return (await waitFor(h, expect, contact.id, (m) => m.direction === 'inbound' && m.body.includes(words), `${name}'s reply '${words}'`, 20_000, KIM)).message;
  };
  const olderWords = fresh('Thanks, the quote looks fair');
  const older = await answer(olderWords, `<p>${olderWords}</p><p>Could you start in March?</p>`);
  const newestWords = fresh('One more thing about the tiles');
  const image = `https://images.example.test/tiles-${Date.now().toString(36)}.png`;
  const newest = await answer(newestWords, `<p>${newestWords}</p><img src="${image}" alt="tiles" width="1" height="1">`);
  return { contact: { id: contact.id, email }, conversationId: older.conversationId, replyTo, subject, older: { id: older.id, words: olderWords }, newest: { id: newest.id, words: newestWords, image } };
}

const sandboxOf = async (frame: Locator): Promise<string[] | null> => {
  const value = await frame.getAttribute('sandbox');
  return value === null ? null : value.split(/\s+/).filter(Boolean);
};

async function threadFolds(h: Harness, expect: Expect): Promise<void> {
  const t = await emailThread(h, expect);
  let page: BrowserPage | undefined;
  try {
    const asked: string[] = [];
    page = await opened(h, KIM, `conversations/${t.conversationId}`, async (p) => {
      await p.route('https://images.example.test/**', (route) => {
        asked.push(route.request().url());
        return route.fulfill({ status: 200, contentType: 'image/png', body: Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64') });
      });
    });
    const inbound = page.locator('[data-testid="message"][data-direction="inbound"]');
    const outbound = page.locator('[data-testid="message"][data-direction="outbound"]');
    const newest = inbound.last();
    const older = inbound.first();
    expect.ok(await visible(newest.getByTestId('email-body')), `the newest email shows its body in a frame: ${await pageText(page)}`);
    expect.equal(await inbound.count(), 2, 'both of the Contact\'s emails are in the thread');
    expect.equal(await page.getByTestId('email-body').count(), 1, 'only the newest email is open in a frame');
    const frame = newest.getByTestId('email-body');
    const sandbox = await sandboxOf(frame);
    expect.ok(sandbox !== null && !sandbox.includes('allow-scripts') && !sandbox.includes('allow-same-origin'), `the newest email's frame is sandboxed with neither scripts nor the app's origin: ${JSON.stringify(sandbox)}`);
    const newestText = await newest.frameLocator('[data-testid="email-body"]').locator('body').innerText({ timeout: 10_000 });
    expect.ok(newestText.includes(t.newest.words), `the frame shows the newest email: '${newestText}'`);
    const frameHeight = (await frame.boundingBox())?.height ?? 0;
    expect.ok(frameHeight >= 90 && frameHeight <= 490, `the frame is as tall as its few lines need, not a fixed tall box: ${frameHeight}px`);

    const preview = older.getByTestId('email-preview');
    expect.ok(await visible(preview, 10_000), `the older email shows a short preview: ${await pageText(page)}`);
    expect.ok((await preview.innerText()).includes(t.older.words), `the preview holds the email's first words: '${await preview.innerText()}'`);
    expect.equal(await older.getByTestId('email-body').count(), 0, 'the older email has no frame until opened');
    expect.ok(await visible(outbound.first().getByTestId('email-preview'), 5_000), "Kim's first email, older than the replies, is folded too");
    expect.ok((await outbound.first().getByTestId('email-preview').innerText()).includes('Here is the quote'), "its preview holds Kim's words");

    await older.getByTestId('email-open').click({ timeout: 10_000 });
    const olderFrame = older.getByTestId('email-body');
    expect.ok(await visible(olderFrame, 15_000), `"Show email" opens the older email in its frame: ${await pageText(page)}`);
    const olderSandbox = await sandboxOf(olderFrame);
    expect.ok(olderSandbox !== null && !olderSandbox.includes('allow-scripts') && !olderSandbox.includes('allow-same-origin'), `the opened older email's frame is sandboxed alike: ${JSON.stringify(olderSandbox)}`);
    const olderText = await older.frameLocator('[data-testid="email-body"]').locator('body').innerText({ timeout: 10_000 });
    expect.ok(olderText.includes(t.older.words) && olderText.includes('start in March'), `the older frame shows the whole email: '${olderText}'`);
    expect.equal(await older.getByTestId('email-preview').count(), 0, 'the preview gives way to the email');

    await page.waitForTimeout(1_000);
    expect.equal(asked, [], 'no remote image is loaded on opening the thread');
    expect.equal(await frame.getAttribute('data-remote-images'), 'off', 'the newest frame starts with remote images off');
    await newest.getByTestId('email-load-images').click({ timeout: 10_000 });
    const loaded = await poll(async () => (asked.length ? asked : null), 'the image asked for after choosing to load images', 10_000).catch((): string[] => []);
    expect.ok(loaded.includes(t.newest.image), `the image loads once Kim chooses to load images: ${JSON.stringify(loaded)}`);
    expect.equal(await newest.getByTestId('email-body').getAttribute('data-remote-images'), 'on', 'and the frame then says remote images are on');
  } finally {
    await closing(page);
  }
}

const BOOKINGS = 'bookings@acme.example';
const BIRCH_SENDER = 'hello@birch.example';

async function emailComposer(h: Harness, expect: Expect, t: Thread, words: string): Promise<BrowserPage> {
  const page = await opened(h, KIM, `conversations/${t.conversationId}`);
  const composer = page.getByTestId('composer');
  expect.ok(await visible(composer), `the composer shows: ${await pageText(page)}`);
  const channel = page.getByTestId('reply-channel');
  if ((await channel.count()) > 0 && !(await channel.innerText()).includes('Email')) {
    await channel.click();
    await page.getByRole('option', { name: 'Email', exact: true }).click({ timeout: 10_000 });
  }
  expect.ok(await visible(page.getByTestId('sender-select'), 10_000), `an email reply has a From picker: ${await pageText(page)}`);
  await page.getByPlaceholder('Subject').fill(`Re: ${t.subject}`);
  await page.getByTestId('composer-body').fill(words);
  return page;
}

const sentTo = (h: Harness, mark: number, email: string) => fake(h, 'email').sent.slice(mark).filter((m) => m.to.includes(email));

async function replyWithCopies(h: Harness, expect: Expect): Promise<void> {
  const t = await emailThread(h, expect, 'Bob');
  await sender(h, expect, BOOKINGS);
  await sender(h, expect, BIRCH_SENDER, 'Birch');
  const words = fresh('We can start on the third of March');
  const cc = 'li.wei@example.com';
  const bcc = ['records@acme.example', 'priya.nair@example.com'];
  let page: BrowserPage | undefined;
  try {
    page = await emailComposer(h, expect, t, words);
    const picker = page.getByTestId('sender-select');
    const shown = await picker.innerText();
    expect.ok(shown.includes('@') && !shown.includes('Default sender'), `the From picker names the address the reply goes from: '${shown}'`);
    await picker.click();
    const options = (await page.getByRole('option').allInnerTexts()).map((o) => o.trim());
    expect.ok(!options.includes('Default sender'), `the picker offers addresses, not a hidden default: ${JSON.stringify(options)}`);
    expect.ok(options.some((o) => o.includes(CAST_SENDER)) && options.some((o) => o.includes(BOOKINGS)), `the picker offers Acme's ready senders: ${JSON.stringify(options)}`);
    expect.ok(!options.some((o) => o.includes(BIRCH_SENDER)), `the picker never offers Birch's sender: ${JSON.stringify(options)}`);
    await page.getByRole('option').filter({ hasText: BOOKINGS }).click();
    expect.ok((await picker.innerText()).includes(BOOKINGS), `the picker shows the chosen sender: '${await picker.innerText()}'`);
    expect.equal(await page.getByTestId('composer-cc').count(), 0, 'no Cc line until it is opened');
    await page.getByTestId('composer-cc-open').click();
    await page.getByTestId('composer-cc').fill(cc);
    await page.getByTestId('composer-bcc-open').click();
    await page.getByTestId('composer-bcc').fill(bcc.join(', '));
    const mark = fake(h, 'email').sent.length;
    await page.getByTestId('composer-send').click({ timeout: 10_000 });
    const got = await poll(async () => {
      const mails = sentTo(h, mark, t.contact.email);
      return mails.length ? mails : null;
    }, 'the reply at the fake email provider', 60_000).catch(async () => {
      throw new Error(`no reply reached the fake email provider; the page read ${await pageText(page as BrowserPage)}`);
    });
    expect.equal(got.length, 1, 'the provider takes one email');
    const mail = got[0];
    if (!mail) throw new Error('no email captured');
    expect.ok(mail.from.toLowerCase().includes(BOOKINGS), `the email is from the chosen sender: ${mail.from}`);
    expect.equal([...(mail.cc ?? [])], [cc], 'it is copied to the Cc address');
    const { rows } = await h.pools.migrator.query<{ from_address: string; cc_addresses: string[]; bcc_addresses: string[] | null }>(
      `SELECT from_address, cc_addresses, bcc_addresses FROM email_messages WHERE $1 = ANY (to_addresses) AND text LIKE $2 ORDER BY created_at DESC LIMIT 1`,
      [t.contact.email, `%${words}%`],
    );
    expect.equal(
      rows.map((r) => ({ from: r.from_address, cc: r.cc_addresses, bcc: [...(r.bcc_addresses ?? [])].sort() })),
      [{ from: BOOKINGS, cc: [cc], bcc: [...bcc].sort() }],
      'the email recorded for the provider is from the chosen sender, copied and blind-copied as typed',
    );
    expect.ok((mail.text ?? '').includes(words), 'with the words typed');
    const entry = await waitFor(h, expect, t.contact.id, (m) => m.direction === 'outbound' && m.body.includes(words), 'the reply in the conversation', 20_000, KIM);
    const read = await messageOf(h, expect, entry.message.id, KIM);
    expect.equal({ from: read.from, cc: read.cc, bcc: [...read.bcc].sort() }, { from: BOOKINGS, cc: [cc], bcc: [...bcc].sort() }, 'conversations.messages.get carries the sender, Cc and Bcc');
    expect.equal(await page.getByTestId('composer-cc').count(), 0, 'the Cc line closes once sent');
  } finally {
    await closing(page);
  }
}

async function foreignSenderRefused(h: Harness, expect: Expect): Promise<void> {
  const t = await emailThread(h, expect, 'Cy');
  await sender(h, expect, BIRCH_SENDER, 'Birch');
  const words = fresh('Your booking is confirmed for Friday');
  let page: BrowserPage | undefined;
  try {
    page = await emailComposer(h, expect, t, words);
    await page.route('**/conversations/send', async (route) => {
      const request = route.request();
      if (request.method() !== 'POST') return route.continue();
      const body = JSON.parse(request.postData() ?? '{}') as Record<string, unknown>;
      return route.continue({ postData: JSON.stringify({ ...body, from: BIRCH_SENDER }) });
    });
    const mark = fake(h, 'email').sent.length;
    await page.getByTestId('composer-send').click({ timeout: 10_000 });
    const refused = page.getByTestId('send-refused');
    expect.ok(await visible(refused, 15_000), `the send is refused on the page: ${await pageText(page)}`);
    const said = await refused.innerText();
    expect.ok(said.includes(BIRCH_SENDER), `the refusal names the address: '${said}'`);
    expect.equal(await boxText(page), words, 'the words stay in the composer');
    await page.waitForTimeout(1_500);
    expect.equal(sentTo(h, mark, t.contact.email).length, 0, 'nothing reaches the fake email provider');
    const all = await done(expect, rest(h, KIM), V.MessageList, { conversationId: t.conversationId, limit: 200 }, 'the conversation');
    expect.ok(!all.messages.some((m) => m.body.includes(words)), 'no message is added to the conversation');
  } finally {
    await closing(page);
  }
}

async function junkCcRefused(h: Harness, expect: Expect): Promise<void> {
  const t = await emailThread(h, expect, 'Ada Lovelace');
  const words = fresh('The invoice is attached');
  let page: BrowserPage | undefined;
  try {
    page = await emailComposer(h, expect, t, words);
    await page.getByTestId('composer-cc-open').click();
    await page.getByTestId('composer-cc').fill('accounts-at-example');
    const mark = fake(h, 'email').sent.length;
    const before = (await done(expect, rest(h, KIM), V.MessageList, { conversationId: t.conversationId, limit: 200 }, 'the conversation')).messages.length;
    await page.getByTestId('composer-send').click({ timeout: 10_000 });
    const refused = page.getByTestId('send-refused');
    const shown = await visible(refused, 10_000);
    await page.waitForTimeout(2_000);
    const sent = sentTo(h, mark, t.contact.email);
    const after = (await done(expect, rest(h, KIM), V.MessageList, { conversationId: t.conversationId, limit: 200 }, 'the conversation')).messages;
    expect.equal(
      { sent: sent.map((m) => ({ cc: m.cc ?? [] })), added: after.length - before },
      { sent: [], added: 0 },
      `a Cc of 'accounts-at-example' sends nothing and adds no message (the fake provider took ${JSON.stringify(sent.map((m) => ({ to: m.to, cc: m.cc })))}; the conversation's newest: ${JSON.stringify(after.slice(-1).map((m) => ({ status: m.status, cc: m.cc, detail: m.statusDetail })))})`,
    );
    expect.ok(shown, `the page says the send is refused: ${await pageText(page)}`);
    if (shown) expect.ok((await refused.innerText()).includes('accounts-at-example'), `the refusal names what is not an address: '${await refused.innerText()}'`);
    expect.equal(await boxText(page), words, 'the words stay in the composer');
  } finally {
    await closing(page);
  }
}

async function namedCcCopies(h: Harness, expect: Expect): Promise<void> {
  const t = await emailThread(h, expect, 'Ada L.');
  const words = fresh('Copying our site manager');
  let page: BrowserPage | undefined;
  try {
    page = await emailComposer(h, expect, t, words);
    await page.getByTestId('composer-cc-open').click();
    await page.getByTestId('composer-cc').fill('Li Wei <li.wei@example.com>');
    const mark = fake(h, 'email').sent.length;
    await page.getByTestId('composer-send').click({ timeout: 10_000 });
    const got = await poll(async () => sentTo(h, mark, t.contact.email)[0] ?? null, 'the reply at the fake email provider', 30_000).catch(async () => {
      const p = page as BrowserPage;
      const refusal = await p.getByTestId('send-refused').innerText({ timeout: 1_000 }).catch(() => '(no refusal shown)');
      throw new Error(`a Cc of "Li Wei <li.wei@example.com>" sent no email; the page said: ${JSON.stringify(refusal)}`);
    });
    expect.equal([...(got.cc ?? [])], ['li.wei@example.com'], `the email is copied to li.wei@example.com alone, as typed with her name: ${JSON.stringify(got.cc)}`);
  } finally {
    await closing(page);
  }
}

async function twoTexted(h: Harness, expect: Expect, words: string): Promise<{ first: Conversation; second: Conversation }> {
  await channelAccount(h, expect, 'Acme main number');
  const a = await person(h, expect, 'Ada Lovelace');
  const b = await person(h, expect, 'Bob');
  const first = (await texted(h, expect, a, fresh(`${words} from Ada`))).conversation;
  const second = (await texted(h, expect, b, fresh(`${words} from Bob`))).conversation;
  return { first, second };
}

type Box = { x: number; y: number; width: number; height: number };
const same = (a: Box | null, b: Box | null) => a !== null && b !== null && Math.abs(a.x - b.x) < 1 && Math.abs(a.y - b.y) < 1 && Math.abs(a.width - b.width) < 1 && Math.abs(a.height - b.height) < 1;

async function pickingKeepsRows(h: Harness, expect: Expect): Promise<void> {
  const { first, second } = await twoTexted(h, expect, 'Is the shop open on Sunday');
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, 'conversations');
    const rowA = rowOf(page, first.id);
    const rowB = rowOf(page, second.id);
    expect.ok(await visible(rowA) && await visible(rowB), `both conversations are listed: ${await pageText(page)}`);
    const all = page.getByTestId('inbox-pick-all');
    const strip = page.locator('div').filter({ has: all }).last();
    const beforeRow = await rowA.boundingBox();
    const beforeStrip = await strip.boundingBox();
    const beforeLink = await rowB.boundingBox();
    expect.ok((await strip.innerText()).includes('Select all'), `the row above the list says Select all: '${await strip.innerText()}'`);
    expect.equal(await page.getByTestId('bulk-bar').count(), 0, 'no bulk bar before picking');

    await rowB.getByTestId('conversation-pick').click();
    const bar = page.getByTestId('bulk-bar');
    expect.ok(await visible(bar, 5_000), `ticking a row shows the bulk bar: ${await pageText(page)}`);
    expect.equal(await page.getByTestId('bulk-bar').count(), 1, 'one bulk bar');
    expect.ok(await strip.getByTestId('bulk-bar').count() === 1, 'the bulk bar sits in the Select all row');
    const afterStrip = await strip.boundingBox();
    expect.ok(same(beforeStrip, afterStrip), `the Select all row keeps its place and size: ${JSON.stringify(beforeStrip)} then ${JSON.stringify(afterStrip)}`);
    const afterRow = await rowA.boundingBox();
    const afterLink = await rowB.boundingBox();
    expect.ok(same(beforeRow, afterRow) && same(beforeLink, afterLink), `the rows do not move: ${JSON.stringify([beforeRow, beforeLink])} then ${JSON.stringify([afterRow, afterLink])}`);
    expect.equal(await all.getAttribute('aria-checked'), 'mixed', 'the header box shows part-checked while some rows are picked');
    const box = afterStrip ?? { x: 0, y: 0, width: 0, height: 0 };
    const actions = ['bulk-read', 'bulk-unread', 'bulk-assign', 'bulk-export', 'bulk-delete'];
    for (const id of actions) {
      const b = await bar.getByTestId(id).boundingBox();
      expect.ok(b !== null && b.x >= box.x - 1 && b.x + b.width <= box.x + box.width + 1 && b.y >= box.y - 1 && b.y + b.height <= box.y + box.height + 1, `${id} shows inside the row: ${JSON.stringify(b)} in ${JSON.stringify(box)}`);
    }
    await rowA.getByTestId('conversation-pick').click();
    const rows = await page.getByTestId('conversation-pick').count();
    if (rows === 2) expect.equal(await all.getAttribute('aria-checked'), 'true', 'with every row picked the header box is checked');
    await all.click();
    if (rows === 2) {
      expect.ok(await bar.waitFor({ state: 'detached', timeout: 5_000 }).then(() => true, () => false), 'unticking the header box clears the picks');
    } else {
      expect.equal(await all.getAttribute('aria-checked'), 'true', 'the header box picks every row');
    }
  } finally {
    await closing(page);
  }
}

async function bulkActions(h: Harness, expect: Expect): Promise<void> {
  const { first, second } = await twoTexted(h, expect, 'Can I change my order');
  const ids = [first.id, second.id];
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, 'conversations');
    const pickBoth = async () => {
      for (const id of ids) {
        const row = rowOf(page as BrowserPage, id);
        expect.ok(await visible(row), `the conversation ${id} is listed: ${await pageText(page as BrowserPage)}`);
        const box = row.getByTestId('conversation-pick');
        if ((await box.getAttribute('aria-checked')) !== 'true') await box.click();
      }
      expect.ok(await visible((page as BrowserPage).getByTestId('bulk-bar'), 5_000), 'the bulk bar shows');
    };
    const states = async () => Promise.all(ids.map((id) => conversationOf(h, expect, id)));

    await pickBoth();
    await page.getByTestId('bulk-read').click();
    await poll(async () => ((await states()).every((c) => c.unreadCount === 0) ? true : null), 'both read after the bulk read', 15_000);
    await pickBoth();
    await page.getByTestId('bulk-unread').click();
    await poll(async () => ((await states()).every((c) => c.unreadCount > 0) ? true : null), 'both unread after the bulk unread', 15_000);
    await pickBoth();
    await page.getByTestId('bulk-assign').click();
    const sam = userId(h, USER);
    await poll(async () => ((await states()).every((c) => c.assigneeId === sam) ? true : null), 'both assigned to Sam after assign to me', 15_000);
    await pickBoth();
    await page.getByTestId('bulk-export').click();
    const exported = page.waitForResponse((r) => r.url().includes('conversations/export') && r.request().method() === 'POST', { timeout: 20_000 });
    await page.getByTestId('bulk-export-csv').click();
    const answer = await exported;
    expect.equal(answer.status(), 200, 'the export of the picked conversations is made');
    const made = ((await answer.json().catch(() => ({}))) as { data?: { entryCount?: number } }).data ?? {};
    expect.ok((made.entryCount ?? 0) >= 2, `the export holds both conversations' entries: ${JSON.stringify(made)}`);
    await pickBoth();
    await page.getByTestId('bulk-delete').click();
    const trashed = async () => (await done(expect, rest(h, USER), V.ConversationList, { trash: true, limit: 100 }, 'the trash')).conversations.map((c) => c.id);
    await poll(async () => {
      const now = await trashed();
      return ids.every((id) => now.includes(id)) ? true : null;
    }, 'both in the trash after the bulk delete', 15_000).catch(async () => {
      throw new Error(`after the bulk delete the trash holds ${JSON.stringify((await trashed()).filter((id) => ids.includes(id)))} of ${JSON.stringify(ids)}`);
    });
  } finally {
    await closing(page);
  }
}

async function filters(page: BrowserPage): Promise<Locator> {
  const pop = page.getByRole('dialog', { name: 'Filters' });
  if (!(await pop.isVisible().catch(() => false))) await page.getByTestId('inbox-filters').click();
  await pop.waitFor({ state: 'visible', timeout: 10_000 });
  return pop;
}

async function listed(page: BrowserPage, ids: { show: string[]; hide: string[] }, what: string, expect: Expect): Promise<void> {
  const ok = await poll(async () => {
    for (const id of ids.show) if (!(await rowOf(page, id).isVisible())) return null;
    for (const id of ids.hide) if ((await rowOf(page, id).count()) > 0) return null;
    return true;
  }, what, 15_000).catch(() => false);
  expect.ok(ok, `${what}: the list read ${await pageText(page)}`);
}

async function assigneeAndTag(h: Harness, expect: Expect): Promise<void> {
  await channelAccount(h, expect, 'Acme main number');
  const tag = 'Wholesale';
  const a = await cast(h, expect, 'Ada Lovelace', { phone: freshPhone(), tags: [tag] });
  const b = await person(h, expect, 'Bob');
  const c = await person(h, expect, 'Cy');
  const adas = (await texted(h, expect, a, fresh('Wholesale prices for cafés'))).conversation;
  const bobs = (await texted(h, expect, b, fresh('Do you deliver on Saturdays'))).conversation;
  const cys = (await texted(h, expect, c, fresh('Is there parking nearby'))).conversation;
  const kim = userId(h, KIM);
  await done(expect, rest(h, USER), V.Assign, { id: adas.id, assigneeId: kim }, "assigning Ada's conversation to Kim");
  await done(expect, rest(h, USER), V.Assign, { id: cys.id, assigneeId: kim }, "assigning Cy's conversation to Kim");
  const tags = await rest(h, USER).call('tags.list', {});
  expect.ok(tags.ok && JSON.stringify(tags.data).includes(`"${tag}"`), `tags.list holds ${tag}: ${JSON.stringify(tags).slice(0, 300)}`);
  const viewName = `Kim's wholesale ${Date.now().toString(36)}`;
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, 'conversations');
    await listed(page, { show: [adas.id, bobs.id, cys.id], hide: [] }, 'all three conversations show under All', expect);

    let pop = await filters(page);
    const picker = pop.locator('[aria-label^="Assigned to"]').first();
    expect.ok(await visible(picker, 5_000), `the Filters popover has an Assigned to picker under All: ${JSON.stringify(await pop.innerText())}`);
    await picker.click();
    await page.getByRole('combobox').last().fill('Kim');
    await page.getByRole('option').filter({ hasText: 'Kim' }).first().click({ timeout: 10_000 });
    await listed(page, { show: [adas.id, cys.id], hide: [bobs.id] }, 'Assigned to Kim lists only the conversations assigned to Kim', expect);

    pop = await filters(page);
    const tagSelect = pop.getByTestId('filter-tag');
    expect.ok(await visible(tagSelect, 5_000), 'the Filters popover has a Tag select');
    await tagSelect.click();
    await page.getByRole('option', { name: tag, exact: true }).click({ timeout: 10_000 });
    await listed(page, { show: [adas.id], hide: [bobs.id, cys.id] }, 'Assigned to Kim with the tag Wholesale lists only Ada\'s conversation', expect);

    pop = await filters(page);
    await pop.getByTestId('view-name').fill(viewName);
    await pop.getByTestId('view-save').click();
    expect.ok(await visible(page.getByTestId('inbox-views').filter({ hasText: viewName }), 10_000), `the saved view opens: ${await pageText(page)}`);
    await page.keyboard.press('Escape');

    await page.reload();
    await page.getByTestId('inbox-views').click();
    await page.getByTestId('scope-all').click();
    await listed(page, { show: [adas.id, bobs.id, cys.id], hide: [] }, 'All lists every conversation again', expect);
    await page.getByTestId('inbox-views').click();
    await page.getByTestId('saved-view').filter({ hasText: viewName }).click({ timeout: 10_000 });
    await listed(page, { show: [adas.id], hide: [bobs.id, cys.id] }, 'the reopened view lists only Ada\'s conversation', expect);
    pop = await filters(page);
    const pickerNow = await pop.locator('[aria-label^="Assigned to"]').first().getAttribute('aria-label').catch(() => null);
    expect.ok((pickerNow ?? '').includes('Kim'), `the reopened view's Assigned to still names Kim: '${pickerNow}'`);
    const tagNow = await pop.getByTestId('filter-tag').innerText().catch(() => '');
    expect.ok(tagNow.includes(tag), `the reopened view's Tag is still ${tag}: '${tagNow}'`);
    await page.keyboard.press('Escape');

    await page.getByTestId('inbox-views').click();
    await page.getByTestId('scope-mine').click();
    pop = await filters(page);
    expect.ok(await visible(pop.getByTestId('filter-tag'), 5_000), 'under Mine the Tag select stays');
    expect.equal(await pop.locator('[aria-label^="Assigned to"]').count(), 0, 'under Mine there is no Assigned to picker');
  } finally {
    await closing(page);
  }
}

async function snippetsLinks(h: Harness, expect: Expect): Promise<void> {
  await channelAccount(h, expect, 'Acme main number');
  const a = await person(h, expect, 'Bob');
  const { conversation } = await texted(h, expect, a, fresh('What time do you open'));
  let page: BrowserPage | undefined;
  try {
    const has = async () => (await done(expect, rest(h, ADMIN), V.SnippetList, {}, 'listing snippets')).snippets.length > 0;
    page = await opened(h, USER, `conversations/${conversation.id}`);
    const settingsSnippets = new RegExp(`/s/${h.world.subAccount('Acme').id}/conversations/snippets$`);
    const linkOnce = async (label: string) => {
      const p = page as BrowserPage;
      await p.getByTestId('snippets-open').click({ timeout: WAIT });
      const items = p.getByRole('menu').last();
      await items.waitFor({ state: 'visible', timeout: 10_000 });
      const link = items.getByTestId('snippets-manage');
      expect.ok(await visible(link, 10_000), `the snippet menu holds a link to Settings › Snippets: ${JSON.stringify(await items.innerText())}`);
      expect.ok((await link.innerText()).includes(label), `the link reads "${label}": '${await link.innerText()}'`);
      const last = items.locator('[role="menuitem"]').last();
      expect.equal(await last.getAttribute('data-testid'), 'snippets-manage', 'the link is the menu\'s last item');
      await link.click();
      await p.waitForURL(settingsSnippets, { timeout: 15_000 }).catch(() => undefined);
      expect.ok(settingsSnippets.test(new URL(p.url()).pathname), `the link opens the Snippets page: ${p.url()}`);
      await p.goBack();
    };
    if (!(await has())) await linkOnce('Add a snippet');
    if (!(await has())) await done(expect, rest(h, ADMIN), V.SnippetCreate, { name: 'Opening hours', body: 'We open at 9am, Monday to Saturday.', folder: 'Opening' }, "adding the snippet 'Opening hours'");
    await page.reload();
    await linkOnce('Manage snippets');

    await page.goto((await h.browser()).path('Acme', 'conversations'));
    const header = page.getByTestId('module-header');
    expect.ok(await visible(header), 'the module header shows');
    const tab = page.getByTestId('module-tab-conversations-snippets');
    if (await visible(tab, 5_000)) {
      expect.ok((await tab.innerText()).includes('Snippets'), `the tab reads Snippets: '${await tab.innerText()}'`);
      await tab.locator('a').click();
    } else {
      const more = page.getByTestId('module-tab-more');
      expect.ok(await visible(more, 3_000), `the tab row shows a Snippets tab or a More menu: '${await header.innerText()}'`);
      await more.click();
      const item = page.getByTestId('module-page-conversations-snippets');
      expect.ok(await visible(item, 5_000), `More holds Snippets: '${await page.getByRole('menu').last().innerText().catch(() => '')}'`);
      await item.click();
    }
    await page.waitForURL(settingsSnippets, { timeout: 15_000 }).catch(() => undefined);
    expect.ok(settingsSnippets.test(new URL(page.url()).pathname), `the Snippets tab opens the Snippets page: ${page.url()}`);
    expect.ok(await visible(page.getByText('Opening hours').first(), 15_000), `Settings › Snippets lists the snippet: ${await pageText(page)}`);
  } finally {
    await closing(page);
  }
}

async function liveChatFrom(h: Harness, expect: Expect): Promise<void> {
  const widget = 'Acme chat widget';
  const account = await castAccount(h, expect, widget);
  const key = account.address ?? '';
  expect.ok(key.length > 0, `the widget's Channel account carries its key as its address: ${JSON.stringify(account)}`);
  const chat = fake(h, 'chat');
  const visitor = await chat.open(widget);
  const words = fresh('Do you have the oak table in stock');
  await chat.write(visitor, words);
  const conversation = await poll(async () => {
    const list = await done(expect, rest(h, USER), V.ConversationList, { filter: { channelAccountId: account.id }, limit: 100 }, 'the inbox');
    return list.conversations.find((c) => c.lastMessage?.body === words) ?? null;
  }, 'the chat in the inbox', 30_000);
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, `conversations/${conversation.id}`);
    expect.ok(await visible(page.getByTestId('composer-body')), `the reply box shows: ${await pageText(page)}`);
    const composer = page.getByTestId('composer');
    const from = page.getByTestId('reply-from');
    const accounts = (await done(expect, rest(h, USER), V.ChannelAccountList, { includeDisconnected: true }, 'the Channel accounts')).channelAccounts.filter((a) => a.channel === 'live-chat');
    if (accounts.length === 1) {
      await page.waitForTimeout(1_500);
      expect.equal(await from.count(), 0, 'with one widget, a live chat reply has no From picker');
      expect.equal(await page.getByTestId('reply-on').getAttribute('data-channel'), 'live-chat', 'the reply box shows the live chat mark');
      expect.ok(!(await composer.innerText()).includes(key), `the reply box never shows the widget's key ${key}`);
    } else {
      expect.ok(await visible(from), `a live chat reply has a From picker: ${await pageText(page)}`);
      const shown = await poll(async () => {
        const text = (await from.innerText()).trim();
        return text && text !== 'No Channel account' ? text : null;
      }, 'the From picker to name an account', 15_000).catch(async () => (await from.innerText()).trim());
      expect.ok(shown.includes(widget), `the From picker names the widget: '${shown}'`);
      expect.ok(!shown.includes(key), `the From picker never shows the widget's key ${key}: '${shown}'`);
      await from.click();
      const options = await page.getByRole('option').allInnerTexts();
      expect.ok(options.some((o) => o.includes(widget)) && !options.some((o) => o.includes(key)), `its choices name the widget, never its key: ${JSON.stringify(options)}`);
      await page.keyboard.press('Escape');
    }
    const reply = fresh('Yes, two left in our Leeds showroom');
    await page.getByTestId('composer-body').fill(reply);
    await page.getByTestId('composer-send').click({ timeout: 10_000 });
    await poll(async () => ((await chat.shown(visitor)).messages.some((m) => m.from === 'staff' && m.body === reply) ? true : null), 'the reply in the widget', 30_000);
  } finally {
    await closing(page);
  }
}

export const inboxScreens = {
  threadFolds,
  replyWithCopies,
  foreignSenderRefused,
  junkCcRefused,
  namedCcCopies,
  pickingKeepsRows,
  bulkActions,
  assigneeAndTag,
  snippetsLinks,
  liveChatFrom,
} satisfies Record<string, (h: Harness, expect: Expect) => Promise<void>>;
