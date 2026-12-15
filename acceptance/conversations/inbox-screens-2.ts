// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import * as P from '../contracts/phone.ts';
import * as R from '../contracts/records.ts';
import { castAccount } from '../_support/channels.ts';
import { CAST_SENDER, funded, sender } from '../_support/email.ts';
import { fake } from '../_support/fakes.ts';
import { script, smsAgent } from '../_support/live-agents.ts';
import { KIM, USER, V, channelAccount, fresh, smsTo, textIn, texted, numberOf, waitFor, without, type Conversation } from '../_support/messaging.ts';
import { callEntry, ringIn, withNumber } from '../_support/phone.ts';
import { ADMIN, done, poll, rest, userId, withRole } from '../_support/steps.ts';
import { bookAt, bookingCalendar } from '../reporting/helpers.ts';
import { person } from './people.ts';

const WAIT = 20_000;
type Locator = ReturnType<BrowserPage['locator']>;

async function opened(h: Harness, who: string, where: string, before?: (page: BrowserPage) => Promise<void>, size = { width: 1440, height: 960 }): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: 'Acme' });
  await page.setViewportSize(size);
  if (before) await before(page);
  await page.goto(browser.path('Acme', where));
  return page;
}

async function closing(...pages: (BrowserPage | undefined)[]): Promise<void> {
  for (const page of pages) await page?.context().close().catch(() => undefined);
}

const visible = (l: Locator, ms = WAIT): Promise<boolean> => l.waitFor({ state: 'visible', timeout: ms }).then(() => true, () => false);
const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function pageText(page: BrowserPage): Promise<string> {
  return JSON.stringify((await page.locator('body').innerText().catch(() => '')).replace(/\s+/g, ' ').slice(0, 900));
}

function rowOf(page: BrowserPage, conversationId: string): Locator {
  return page.locator('li').filter({ has: page.locator(`a[data-testid="conversation-row"][href$="/conversations/${conversationId}"]`) });
}

async function textingContact(h: Harness, expect: Expect, name: string, words: string): Promise<{ contact: { id: string; phone: string }; conversation: Conversation }> {
  await channelAccount(h, expect, 'Acme main number');
  const contact = await person(h, expect, name);
  const { conversation } = await texted(h, expect, contact, words);
  return { contact: { id: contact.id, phone: contact.phone ?? '' }, conversation };
}

const box = (page: BrowserPage) => page.getByTestId('composer-body');

async function boxText(page: BrowserPage): Promise<string> {
  return (await box(page).getAttribute('data-editor')) === 'email' ? (await box(page).innerText()).trim() : box(page).inputValue();
}

async function cursorAt(page: BrowserPage, at: number): Promise<void> {
  await box(page).focus();
  await box(page).evaluate((el, n) => {
    const node = el as unknown as { tagName: string; setSelectionRange?(a: number, b: number): void };
    if (node.tagName === 'TEXTAREA' || node.tagName === 'INPUT') return node.setSelectionRange?.(n, n);
    type Text = { nodeType: number; textContent: string | null; childNodes: ArrayLike<Text> };
    const texts: Text[] = [];
    const walk = (t: Text) => {
      if (t.nodeType === 3) texts.push(t);
      else for (const c of Array.from(t.childNodes)) walk(c);
    };
    walk(el as unknown as Text);
    let left = n;
    const g = globalThis as unknown as { document: { createRange(): { setStart(t: unknown, o: number): void; collapse(b: boolean): void } }; getSelection(): { removeAllRanges(): void; addRange(r: unknown): void } | null };
    for (const t of texts) {
      const len = (t.textContent ?? '').length;
      if (left <= len) {
        const range = g.document.createRange();
        range.setStart(t, left);
        range.collapse(true);
        const sel = g.getSelection();
        sel?.removeAllRanges();
        sel?.addRange(range);
        return;
      }
      left -= len;
    }
  }, at);
}

async function pickEmoji(page: BrowserPage, emoji: string): Promise<void> {
  const option = page.getByTestId('emoji-option').and(page.getByLabel(emoji, { exact: true }));
  if (!(await option.isVisible().catch(() => false))) await page.getByTestId('emoji-open').click({ timeout: 10_000 });
  await option.click({ timeout: 10_000 });
}

async function emojiAtCursor(page: BrowserPage, expect: Expect, where: string): Promise<void> {
  expect.ok(await visible(box(page)), `${where}: the reply box shows: ${await pageText(page)}`);
  await box(page).fill('Hello there');
  await cursorAt(page, 5);
  expect.ok(await visible(page.getByTestId('emoji-open'), 5_000), `${where}: the reply box has an emoji button`);
  await pickEmoji(page, '😀');
  expect.equal(await boxText(page), 'Hello😀 there', `${where}: the emoji goes where the cursor was`);
}

async function emojiEverywhere(h: Harness, expect: Expect): Promise<void> {
  const sms = await textingContact(h, expect, 'Ada Lovelace', fresh('Do you open at nine'));
  const widget = await castAccount(h, expect, 'Acme chat widget');
  const chat = fake(h, 'chat');
  const visitor = await chat.open('Acme chat widget');
  const chatWords = fresh('Is the blue sofa still available');
  await chat.write(visitor, chatWords);
  const chatConversation = await poll(async () => {
    const list = await done(expect, rest(h, USER), V.ConversationList, { filter: { channelAccountId: widget.id }, limit: 100 }, 'the inbox');
    return list.conversations.find((c) => c.lastMessage?.body === chatWords) ?? null;
  }, 'the chat in the inbox', 30_000);
  await sender(h, expect);
  const emailContact = await person(h, expect, 'Bob', true);
  const emailed = await done(expect, rest(h, USER), V.Send, { contactId: emailContact.id, channel: 'email', from: CAST_SENDER, subject: fresh('Your delivery'), body: 'Your sofa arrives on Friday.' }, 'Sam emails Bob');
  const pages: BrowserPage[] = [];
  try {
    for (const [where, id] of [['SMS', sms.conversation.id], ['live chat', chatConversation.id], ['email', emailed.conversationId]] as const) {
      const page = await opened(h, USER, `conversations/${id}`);
      pages.push(page);
      await emojiAtCursor(page, expect, where);
    }
  } finally {
    await closing(...pages);
  }
}

async function emojiTwiceInARow(h: Harness, expect: Expect): Promise<void> {
  const sms = await textingContact(h, expect, 'Cy', fresh('Can I bring my dog'));
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, `conversations/${sms.conversation.id}`);
    expect.ok(await visible(box(page)), `the reply box shows: ${await pageText(page)}`);
    await box(page).fill('Of course see you soon');
    await cursorAt(page, 9);
    await pickEmoji(page, '😀');
    await pickEmoji(page, '👍');
    expect.equal(await boxText(page), 'Of course😀👍 see you soon', 'the second emoji follows the first, where the cursor was, not at the end of the text');
  } finally {
    await closing(page);
  }
}

async function smsSegments(h: Harness, expect: Expect): Promise<void> {
  const sms = await textingContact(h, expect, 'Ada L.', fresh('How long is the wait'));
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, `conversations/${sms.conversation.id}`);
    expect.ok(await visible(box(page)), `the reply box shows: ${await pageText(page)}`);
    const counter = page.getByTestId('sms-segments');
    const segmentsOf = async (text: string) => {
      await box(page as BrowserPage).fill(text);
      await counter.waitFor({ state: 'visible', timeout: 5_000 });
      return (await counter.innerText()).trim();
    };
    const a = (n: number) => 'a'.repeat(n);
    const cases: [string, string, RegExp][] = [
      ['160 plain characters', a(160), /^160 characters · 1 segment$/],
      ['161 plain characters', a(161), /^161 characters · 2 segments$/],
      ['306 plain characters (2 × 153)', a(306), /· 2 segments$/],
      ['307 plain characters', a(307), /· 3 segments$/],
      ['159 plain characters and a euro sign, which takes two places', `${a(159)}€`, /· 2 segments$/],
      ['68 characters and an emoji (70 places)', `${a(68)}😀`, /· 1 segment$/],
      ['69 characters and an emoji (71 places)', `${a(69)}😀`, /· 2 segments$/],
      ['132 characters and an emoji (2 × 67)', `${a(132)}😀`, /· 2 segments$/],
      ['133 characters and an emoji', `${a(133)}😀`, /· 3 segments$/],
    ];
    const seen: Record<string, string> = {};
    for (const [what, text] of cases) seen[what] = await segmentsOf(text);
    for (const [what, , want] of cases) expect.ok(want.test(seen[what] ?? ''), `${what}: the counter reads '${seen[what]}', expected ${String(want)} (all: ${JSON.stringify(seen)})`);
    await box(page).fill('');
    expect.equal(await counter.count(), 0, 'an empty reply box shows no counter');
  } finally {
    await closing(page);
  }
}

async function afterNewLine(page: BrowserPage): Promise<string | null> {
  const line = page.getByTestId('thread-new');
  if ((await line.count()) === 0) return null;
  return line.first().evaluate((el) => (el as unknown as { nextElementSibling: { textContent: string | null } | null }).nextElementSibling?.textContent ?? '');
}

async function twoUnread(h: Harness, expect: Expect): Promise<{ contact: { id: string; phone: string }; conversation: Conversation; second: string; other: Conversation }> {
  const { contact, conversation } = await textingContact(h, expect, 'Ada Lovelace', fresh('Hi, is the table still for sale'));
  await done(expect, rest(h, USER), V.Send, { conversationId: conversation.id, body: fresh('Yes, it is') }, 'Sam answers');
  await done(expect, rest(h, USER), V.MarkRead, { ids: [conversation.id] }, 'Sam has read it');
  const second = fresh('Great, can I see it on Saturday');
  for (const body of [second, fresh('Around 11 would suit me')]) {
    await pause(1_100);
    await textIn(h, expect, { from: contact.phone, to: numberOf('Acme main number'), body }, 'Ada texts again');
    await waitFor(h, expect, contact.id, (m) => m.direction === 'inbound' && m.body === body, 'her text in the conversation');
  }
  const other = (await textingContact(h, expect, 'Bob', fresh('Do you deliver'))).conversation;
  const unread = (await done(expect, rest(h, USER), V.ConversationGet, { id: conversation.id, markRead: false }, 'reading it unopened')).unreadCount;
  expect.equal(unread, 2, 'two of her texts are unread');
  return { contact, conversation, second, other };
}

async function openRow(page: BrowserPage, conversationId: string): Promise<void> {
  await rowOf(page, conversationId).locator('a[data-testid="conversation-row"]').click({ timeout: WAIT });
  await page.waitForURL(new RegExp(`/conversations/${conversationId}$`), { timeout: 10_000 });
}

async function newLineFromInbox(h: Harness, expect: Expect): Promise<void> {
  const t = await twoUnread(h, expect);
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, 'conversations');
    const row = rowOf(page, t.conversation.id);
    expect.ok(await visible(row), `her conversation is listed: ${await pageText(page)}`);
    expect.ok((await row.innerText()).includes('2'), `her row shows 2 unread before it opens: '${await row.innerText()}'`);
    await openRow(page, t.conversation.id);
    expect.ok(await visible(page.locator('[data-testid="message"]').filter({ hasText: t.second }), 15_000), 'the thread shows her texts');
    const line = page.getByTestId('thread-new');
    expect.ok(await visible(line, 5_000), `opened from the inbox's list, the thread shows a New line: ${await pageText(page)}`);
    const next = await afterNewLine(page);
    expect.ok((next ?? '').includes(t.second), `the New line sits right above the first unread text, '${t.second}': it is followed by '${next}'`);
  } finally {
    await closing(page);
  }
}

async function newLineStaysThenGoes(h: Harness, expect: Expect): Promise<void> {
  const t = await twoUnread(h, expect);
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, `conversations/${t.other.id}`);
    expect.ok(await visible(rowOf(page, t.conversation.id)), `her conversation is listed: ${await pageText(page)}`);
    await page.waitForTimeout(1_000);
    await openRow(page, t.conversation.id);
    const line = page.getByTestId('thread-new');
    expect.ok(await visible(line, 15_000), `opened from the list, the thread shows a New line: ${await pageText(page)}`);
    expect.equal(await line.count(), 1, 'one New line');
    const next = await afterNewLine(page);
    expect.ok((next ?? '').includes(t.second), `the New line sits right above the first unread text, '${t.second}': it is followed by '${next}'`);

    const fourth = fresh('Or Sunday if easier');
    await textIn(h, expect, { from: t.contact.phone, to: numberOf('Acme main number'), body: fourth }, 'Ada texts while it is open');
    expect.ok(await visible(page.locator('[data-testid="message"]').filter({ hasText: fourth }), 15_000), 'her new text shows in the open thread');
    expect.equal(await line.count(), 1, 'still one New line');
    const still = await afterNewLine(page);
    expect.ok((still ?? '').includes(t.second), `the New line stays above '${t.second}' while the conversation is open: followed by '${still}'`);

    await openRow(page, t.other.id);
    await page.waitForTimeout(1_500);
    await openRow(page, t.conversation.id);
    expect.ok(await visible(page.locator('[data-testid="message"]').filter({ hasText: fourth }), 15_000), 'her conversation is open again');
    await page.waitForTimeout(1_000);
    expect.equal(await page.getByTestId('thread-new').count(), 0, 'opened again with nothing unread, there is no New line');
  } finally {
    await closing(page);
  }
}

async function threadOrder(page: BrowserPage): Promise<string[]> {
  return page.locator('[data-testid="thread"] ol > li').evaluateAll((items) =>
    items.flatMap((el) => {
      const e = el as unknown as { getAttribute(n: string): string | null; textContent: string | null };
      const id = e.getAttribute('data-testid');
      if (id === 'thread-activity') return [`activity:${e.getAttribute('data-type') ?? ''}`];
      if (id === 'message') return [`message:${(e.textContent ?? '').replace(/\s+/g, ' ').trim()}`];
      return [];
    }),
  );
}

async function activityInThread(h: Harness, expect: Expect): Promise<void> {
  const m1 = fresh('Could someone look at my boiler');
  const { contact, conversation } = await textingContact(h, expect, 'Cy', m1);
  await pause(1_100);
  const note = await done(expect, rest(h, USER), R.NoteCreate, { recordIds: [contact.id], body: 'Boiler is a 2015 Worcester, under warranty' }, 'Sam notes the boiler');
  await pause(1_100);
  const m2 = fresh('We can send an engineer on Thursday');
  await done(expect, rest(h, USER), V.Send, { conversationId: conversation.id, body: m2 }, 'Sam answers');
  await pause(1_100);
  await done(expect, rest(h, USER), R.TaskCreate, { title: 'Order a spare valve', recordIds: [contact.id], assigneeIds: [userId(h, USER)] }, 'Sam adds a Task');
  await pause(1_100);
  const m3 = fresh('Thursday works, thank you');
  await textIn(h, expect, { from: contact.phone, to: numberOf('Acme main number'), body: m3 }, 'Cy answers');
  await waitFor(h, expect, contact.id, (m) => m.body === m3, 'her answer in the conversation');
  const cal = await bookingCalendar(h, expect, `Boiler visits ${Date.now().toString(36)}`);
  const tomorrow = new Date(Date.now() + 2 * 86_400_000).toISOString().slice(0, 10);
  await bookAt(h, expect, cal.id, contact.id, tomorrow, '10:00');
  const timeline = await done(expect, rest(h, USER), R.TimelineList, { recordId: contact.id, types: ['note', 'task', 'appointment'] }, "Cy's timeline");
  const types = timeline.entries.map((e) => e.type).sort();
  expect.equal(types, ['appointment', 'note', 'task'], `the timeline holds the note, the Task and the appointment: ${JSON.stringify(timeline.entries)}`);
  expect.ok(timeline.entries.some((e) => e.refId === note.id), 'the note is on it');
  let messageCount = 0;
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, `conversations/${conversation.id}`);
    const activity = page.getByTestId('thread-activity');
    expect.ok(await visible(activity.first(), 15_000), `the thread shows the Contact's activity: ${await pageText(page)}`);
    await page.waitForTimeout(1_000);
    const order = await threadOrder(page);
    const short = order.flatMap((o) => (o.startsWith('message:') ? (o.includes(m1) ? ['m1'] : o.includes(m2) ? ['m2'] : o.includes(m3) ? ['m3'] : []) : [o]));
    expect.equal(short, ['m1', 'activity:note', 'm2', 'activity:task', 'm3', 'activity:appointment'], `in time order, the appointment (in two days) last: ${JSON.stringify(order)}`);
    messageCount = (await done(expect, rest(h, USER), V.MessageList, { conversationId: conversation.id, limit: 200 }, 'the conversation')).messages.length;

    await page.getByTestId('thread-show-messages').click();
    await page.waitForTimeout(500);
    expect.equal(await page.getByTestId('thread-activity').count(), 0, 'Messages shows no activity');
    expect.equal(await page.locator('[data-testid="thread"] [data-testid="message"]').count(), messageCount, 'and every message');
    await page.getByTestId('thread-show-activity').click();
    expect.ok(await visible(activity.first(), 10_000), 'Activity shows the activity');
    expect.equal(await page.locator('[data-testid="thread"] [data-testid="message"]').count(), 0, 'Activity shows no message');
    expect.equal(await activity.count(), 3, 'Activity shows the note, the Task and the appointment');
    await page.getByTestId('thread-show-all').click();
    await page.waitForTimeout(500);
    expect.equal((await threadOrder(page)).length, messageCount + 3, 'All shows both again');
    expect.equal(await page.getByTestId('thread-show-all').getAttribute('aria-pressed'), 'true', 'All is pressed');
  } finally {
    await closing(page);
  }
  await withRole(h, KIM, without('contacts', ['view']), async () => {
    let kimPage: BrowserPage | undefined;
    try {
      kimPage = await opened(h, KIM, `conversations/${conversation.id}`);
      const messages = kimPage.locator('[data-testid="thread"] [data-testid="message"]');
      expect.ok(await visible(messages.first(), 15_000), `Kim, whose Role cannot view Contacts, sees the conversation's messages: ${await pageText(kimPage)}`);
      await kimPage.waitForTimeout(1_500);
      expect.equal(await messages.count(), messageCount, 'all of them');
      expect.equal(await kimPage.getByTestId('thread-activity').count(), 0, 'and none of the Contact\'s activity');
    } finally {
      await closing(kimPage);
    }
  });
}

async function snippetFolders(h: Harness, expect: Expect): Promise<void> {
  const admin = rest(h, ADMIN);
  const existing = (await done(expect, admin, V.SnippetList, {}, 'listing snippets')).snippets;
  const want = [
    { name: 'Directions', body: 'We are opposite the station, on Mill Lane.' },
    { name: 'Opening hours', body: 'We open at 9am, Monday to Saturday.', folder: 'Opening' },
    { name: 'Holiday hours', body: 'Over the holidays we open at 10am.', folder: 'Opening' },
    { name: 'Refund policy', body: 'Refunds go back to the card within 5 days.', folder: 'Billing' },
  ];
  for (const s of want) if (!existing.some((e) => e.name === s.name)) await done(expect, admin, V.SnippetCreate, s, `adding the snippet '${s.name}'`);
  const all = (await done(expect, admin, V.SnippetList, {}, 'listing snippets')).snippets;
  const folders = [...new Set(all.flatMap((s) => (s.folder ? [s.folder] : [])))].sort((a, b) => a.localeCompare(b));
  const sms = await textingContact(h, expect, 'Bob', fresh('What are your hours'));
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, `conversations/${sms.conversation.id}`);
    await page.getByTestId('snippets-open').click({ timeout: WAIT });
    const menu = page.getByRole('menu').last();
    await menu.waitFor({ state: 'visible', timeout: 10_000 });
    const shown = await menu.locator('[data-testid="snippet-folder"], [data-testid="snippet-option"]').evaluateAll((els) =>
      els.map((el) => {
        const e = el as unknown as { getAttribute(n: string): string | null; querySelector(s: string): { textContent: string | null } | null; textContent: string | null };
        return e.getAttribute('data-testid') === 'snippet-folder' ? `folder:${(e.textContent ?? '').trim()}` : (e.querySelector('span')?.textContent ?? '').trim();
      }),
    );
    const expected = [
      ...all.filter((s) => !s.folder).map((s) => s.name),
      ...folders.flatMap((f) => [`folder:${f}`, ...all.filter((s) => s.folder === f).map((s) => s.name)]),
    ];
    const sorted = (xs: string[]) => {
      const groups: string[][] = [[]];
      for (const x of xs) {
        if (x.startsWith('folder:')) groups.push([x]);
        else groups[groups.length - 1]?.push(x);
      }
      return groups.map((g) => [g[0]?.startsWith('folder:') ? g[0] : '', ...g.filter((x) => !x.startsWith('folder:')).sort()].join('|'));
    };
    expect.equal(sorted(shown), sorted(expected), `the menu reads, in order: ${JSON.stringify(shown)}`);
    expect.ok(!(shown[0] ?? '').startsWith('folder:'), 'the snippets in no folder come first, under no heading');
    await page.keyboard.press('Escape');

    await page.goto((await h.browser()).path('Acme', 'conversations/snippets'));
    await page.getByTestId('snippet-new').click({ timeout: WAIT });
    const field = page.locator('input[data-testid="snippet-folder"]');
    expect.ok(await visible(field, 10_000), `the snippet form has a folder field: ${await pageText(page)}`);
    const listId = await field.getAttribute('list');
    expect.ok(listId !== null && listId !== '', `the folder field names its suggestions: list="${listId}"`);
    const offered = await page.locator(`datalist[id="${listId ?? ''}"] option`).evaluateAll((os) => os.map((o) => (o as unknown as { getAttribute(n: string): string | null }).getAttribute('value') ?? ''));
    expect.equal(offered, folders, 'it suggests each folder in use, once');
  } finally {
    await closing(page);
  }
}

const LIST = '[data-testid="inbox-list"]';

async function listPage(h: Harness, where: string, size: { width: number; height: number }) {
  const page = await opened(h, USER, where, async (p) => {
    await p.addInitScript({ content: "try { if (!sessionStorage.getItem('fresh')) { localStorage.removeItem('madops.conversations.listWidth'); sessionStorage.setItem('fresh', '1'); } } catch {}" });
  }, size);
  const list = page.locator(LIST);
  const handle = page.getByTestId('list-resizer');
  const width = async () => Math.round((await list.boundingBox())?.width ?? 0);
  return { page, list, handle, width };
}

async function listKeysAt(h: Harness, expect: Expect, size: { width: number; height: number }): Promise<void> {
  await textingContact(h, expect, 'Ada Lovelace', fresh('Is there parking'));
  let page: BrowserPage | undefined;
  try {
    const l = await listPage(h, 'conversations', size);
    page = l.page;
    expect.ok(await visible(l.list) && await visible(l.handle, 5_000), `the list and its handle show: ${await pageText(page)}`);
    const start = await l.width();
    await l.handle.focus();
    await page.keyboard.press('ArrowRight');
    const keyed = await l.width();
    expect.ok(keyed > start && keyed <= start + 20, `ArrowRight widens the list a step: ${start} px then ${keyed} px`);
    expect.equal(await l.handle.getAttribute('aria-valuenow'), String(keyed), 'the handle says the width');
    await page.keyboard.press('ArrowLeft');
    expect.equal(await l.width(), start, 'ArrowLeft narrows it a step back');
    for (let i = 0; i < 30; i++) await page.keyboard.press('ArrowLeft');
    expect.equal(await l.width(), 260, 'never under 260 px from the keys');
    for (let i = 0; i < 30; i++) await page.keyboard.press('ArrowRight');
    expect.equal(await l.width(), 560, 'never over 560 px from the keys');
    for (let i = 0; i < 5; i++) await page.keyboard.press('ArrowLeft');
    const kept = await l.width();
    await page.reload();
    await l.list.waitFor({ state: 'visible', timeout: WAIT });
    expect.equal(await l.width(), kept, `the width is kept after a reload (${kept} px)`);
    await page.setViewportSize({ width: 390, height: 844 });
    await page.waitForTimeout(500);
    expect.equal(await l.handle.isVisible(), false, 'on a phone width there is no handle');
    const phone = await l.width();
    expect.ok(phone <= 390, `on a phone the list fits the screen, kept width or not: ${phone} px`);
  } finally {
    await closing(page);
  }
}

async function listDrag(h: Harness, expect: Expect): Promise<void> {
  const { conversation } = await textingContact(h, expect, 'Bob', fresh('Do you have the oak table'));
  const found: Record<string, unknown> = {};
  const wanted: Record<string, unknown> = {};
  const said: string[] = [];
  for (const where of ['conversations', `conversations/${conversation.id}`]) {
    let page: BrowserPage | undefined;
    try {
      const l = await listPage(h, where, { width: 1440, height: 960 });
      page = l.page;
      expect.ok(await visible(l.list) && await visible(l.handle, 5_000), `the list and its handle show: ${await pageText(page)}`);
      const start = await l.width();
      const b = await l.handle.boundingBox();
      const box = await l.list.boundingBox();
      if (!b || !box) throw new Error('no handle or list to drag');
      const middle = { x: b.x + b.width / 2, y: b.y + b.height / 2 };
      const hit = await page.evaluate(({ x, y }) => {
        const doc = (globalThis as unknown as { document: { elementFromPoint(x: number, y: number): { getAttribute(n: string): string | null; tagName: string; className: string } | null } }).document;
        const at = doc.elementFromPoint(x, y);
        return at ? { testid: at.getAttribute('data-testid'), what: `${at.tagName} ${at.getAttribute('data-testid') ?? ''} '${String(at.className).slice(0, 80)}'` } : { testid: null, what: 'nothing' };
      }, middle);
      const handleNow = async () => {
        const now = await l.handle.boundingBox();
        if (!now) throw new Error('the handle is gone');
        return { x: now.x + now.width / 2, y: now.y + now.height / 2 };
      };
      const dragTo = async (x: number) => {
        const p = page as BrowserPage;
        const at = await handleNow();
        await p.mouse.move(at.x, at.y);
        await p.mouse.down();
        await p.mouse.move(box.x + x, middle.y, { steps: 8 });
        await p.mouse.up();
        await p.waitForTimeout(300);
      };
      await dragTo(400);
      const at400 = await l.width();
      await dragTo(900);
      const far = await l.width();
      await dragTo(80);
      const near = await l.width();
      const there = await handleNow();
      await page.mouse.dblclick(there.x, there.y);
      await page.waitForTimeout(300);
      const reset = await l.width();
      const name = where === 'conversations' ? 'no conversation open' : 'a conversation open';
      found[name] = { hit: hit.testid, at400, far, near, reset };
      wanted[name] = { hit: 'list-resizer', at400: 400, far: 560, near: 260, reset: start };
      said.push(`with ${name}: a pointer at the handle's middle lands on ${hit.what}; dragged to 400, 900 and 80 px the list was ${at400}, ${far} and ${near} px, and after a double click ${reset} px (its own ${start} px)`);
    } finally {
      await closing(page);
    }
  }
  expect.equal(found, wanted, said.join('; '));
}

const listResizes = (h: Harness, expect: Expect) => listKeysAt(h, expect, { width: 1440, height: 960 });
const listResizesLaptop = (h: Harness, expect: Expect) => listKeysAt(h, expect, { width: 1100, height: 800 });

async function callRows(h: Harness, expect: Expect): Promise<void> {
  const main = await channelAccount(h, expect, 'Acme main number');
  const missedBy = await person(h, expect, 'Ada Lovelace');
  const missed = await ringIn(h, expect, missedBy, 'Acme main number');
  await fake(h, 'voice').hangup(missed.carrierId);
  await callEntry(h, expect, missedBy.id, (m) => m.call?.callId === missed.callId && m.call.result !== 'ringing' && m.call.result !== 'in-progress', 'the missed call settled');

  const leftVoicemail = await person(h, expect, 'Bob');
  await withNumber(h, expect, main.id, { routing: { ring: { kind: 'users', userIds: [userId(h, USER)], mode: 'all-at-once' }, unanswered: { kind: 'voicemail' } } }, async () => {
    const rung = await ringIn(h, expect, leftVoicemail, 'Acme main number');
    await fake(h, 'voice').noAnswer(rung.carrierId);
    await fake(h, 'voice').leaveVoicemail(rung.carrierId, 25, 'Hi, it is Bob about the kitchen.');
    await fake(h, 'voice').hangup(rung.carrierId);
    await callEntry(h, expect, leftVoicemail.id, (m) => m.kind === 'voicemail' && m.call?.callId === rung.callId, "Bob's voicemail");
  });

  const answered = await person(h, expect, 'Cy');
  await done(expect, rest(h, USER), P.CallLog, { contactId: answered.id, direction: 'inbound', at: new Date(Date.now() - 60_000).toISOString(), durationSeconds: 184 }, 'Sam logs Cy\'s call of 3:04');
  const dialled = await person(h, expect, 'Ada L.');
  await done(expect, rest(h, USER), P.CallLog, { contactId: dialled.id, direction: 'outbound', at: new Date(Date.now() - 30_000).toISOString(), durationSeconds: 0 }, 'Sam logs a call to Ada L. that was not answered');

  const ids: Record<string, string> = {};
  for (const [label, c] of [['missed', missedBy], ['voicemail', leftVoicemail], ['answered', answered], ['dialled', dialled]] as const) {
    const list = await done(expect, rest(h, USER), V.ConversationList, { filter: { contactId: c.id } }, `${label}'s conversations`);
    const found = list.conversations.find((x) => x.lastMessage?.kind === 'call' || x.lastMessage?.kind === 'voicemail');
    if (!found) throw new Error(`${label}: no conversation whose last entry is a call: ${JSON.stringify(list.conversations.map((x) => x.lastMessage))}`);
    ids[label] = found.id;
  }
  const reads: string[] = [];
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, 'conversations', async (p) => {
      p.on('request', (r) => {
        if (r.url().includes('conversations/messages/get')) reads.push(r.url());
      });
    });
    const textOf = async (label: string) => {
      const row = rowOf(page as BrowserPage, ids[label] ?? '');
      await row.waitFor({ state: 'visible', timeout: WAIT });
      return (await row.innerText()).replace(/\s+/g, ' ');
    };
    const shown = { missed: await textOf('missed'), voicemail: await textOf('voicemail'), answered: await textOf('answered'), dialled: await textOf('dialled') };
    expect.ok(shown.missed.includes('Missed call'), `a call nobody answered reads Missed call: '${shown.missed}'`);
    expect.ok(shown.voicemail.includes('Voicemail'), `a voicemail reads Voicemail: '${shown.voicemail}'`);
    expect.ok(shown.answered.includes('Incoming call · 3:04'), `an answered call of 184 s reads Incoming call · 3:04: '${shown.answered}'`);
    expect.ok(shown.dialled.includes('Outgoing call') && !shown.dialled.includes('Missed'), `a call out reads Outgoing call: '${shown.dialled}'`);
    await page.waitForTimeout(1_500);
    expect.equal(reads, [], 'the list reads no entry per row to say what a call was');
  } finally {
    await closing(page);
  }
}

async function suggestedReply(h: Harness, expect: Expect): Promise<void> {
  await funded(h, expect);
  await channelAccount(h, expect, 'Acme main number');
  await smsAgent(h, expect, { mode: 'suggest' });
  const a = await person(h, expect, 'Cy');
  const suggestion = 'Yes, we have a slot on Monday at 10am.';
  script(h, [{ text: suggestion }]);
  const mark = h.fakes.sms.sent.length;
  await textIn(h, expect, { from: a.phone ?? '', to: numberOf('Acme main number'), body: fresh('Can you come on Monday') }, 'Cy texts a question');
  const conversation = await poll(async () => {
    const list = await done(expect, rest(h, USER), V.ConversationList, { filter: { contactId: a.id } }, "Cy's conversations");
    for (const c of list.conversations) {
      const got = await done(expect, rest(h, USER), V.ConversationGet, { id: c.id, markRead: false }, 'reading it unopened');
      if (got.draft?.body.includes('Monday at 10am')) return got;
    }
    return null;
  }, 'the suggested reply', 60_000);
  const raw = await rest(h, USER).call('conversations.get', { id: conversation.id, markRead: false });
  expect.equal(raw.ok ? (raw.data as { draft?: { suggested?: unknown } | null }).draft?.suggested : raw, true, 'the draft is marked suggested');
  expect.equal(smsTo(h, mark, a.phone ?? '').length, 0, 'nothing is sent yet');
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, USER, 'conversations');
    const row = rowOf(page, conversation.id);
    expect.ok(await visible(row), `the conversation is listed: ${await pageText(page)}`);
    const rowText = (await row.innerText()).replace(/\s+/g, ' ');
    expect.ok(rowText.includes('Suggested reply') && !/\bDraft\b/.test(rowText), `the row says Suggested reply, not Draft: '${rowText}'`);
    await row.locator('a[data-testid="conversation-row"]').click();
    const label = page.getByTestId('suggested-reply');
    expect.ok(await visible(label, 15_000), `the reply box labels the suggestion: ${await pageText(page)}`);
    expect.equal(await boxText(page), suggestion, 'the reply box holds the suggested reply');
    await box(page).press('End');
    await box(page).type(' See you then!');
    await page.waitForTimeout(300);
    expect.equal(await label.count(), 0, 'once edited, the label goes');
    const sent = `${suggestion} See you then!`;
    await page.getByTestId('composer-send').click({ timeout: 10_000 });
    const got = await poll(async () => smsTo(h, mark, a.phone ?? '').find((m) => m.body.includes('See you then')) ?? null, 'the reply at the fake SMS provider', 30_000);
    expect.ok(got.body.includes(sent), `Cy gets the edited reply: ${JSON.stringify(got.body)}`);
    await page.waitForTimeout(1_000);
    expect.equal(await label.count(), 0, 'no suggestion label is left after sending');
    const after = await done(expect, rest(h, USER), V.ConversationGet, { id: conversation.id, markRead: false }, 'reading it after the send');
    expect.equal(after.draft, null, 'the suggestion is gone once the reply went');
  } finally {
    await closing(page);
  }
}

export const inboxScreens2 = {
  emojiEverywhere,
  emojiTwiceInARow,
  smsSegments,
  newLineFromInbox,
  newLineStaysThenGoes,
  activityInThread,
  snippetFolders,
  listResizes,
  listResizesLaptop,
  listDrag,
  callRows,
  suggestedReply,
} satisfies Record<string, (h: Harness, expect: Expect) => Promise<void>>;
