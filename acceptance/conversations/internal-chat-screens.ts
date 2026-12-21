// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import { poll, rest, userId } from '../_support/steps.ts';

const WAIT = 20_000;
const SAM = 'Sam';
const KIM = 'Kim';
type Locator = ReturnType<BrowserPage['locator']>;

interface Chat {
  id: string;
  memberIds: string[];
  name: string | null;
  unreadCount: number;
  lastMessage: { body: string } | null;
}

async function opened(h: Harness, who: string, where: string): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: 'Acme' });
  await page.setViewportSize({ width: 1440, height: 960 });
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

async function chatsOf(h: Harness, expect: Expect, who: string): Promise<Chat[]> {
  return expect.done<{ chats: Chat[] }>(await rest(h, who).call('conversations.team-chats.list', {}), `listing ${who}'s chats`).chats;
}

async function addTeammate(page: BrowserPage, dialog: Locator, name: string): Promise<void> {
  await dialog.locator('[aria-label^="Chat with"]').first().click();
  await page.getByRole('combobox').last().fill(name);
  await page.getByRole('option').filter({ hasText: name }).first().click({ timeout: 10_000 });
}

async function emptyList(h: Harness, expect: Expect): Promise<void> {
  expect.equal((await chatsOf(h, expect, 'Acme User')).length, 0, 'the Acme User has no chat yet');
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, 'Acme User', 'conversations/internal-chat');
    expect.ok(await visible(page.getByTestId('internal-chat')), `Conversations › Internal chat opens: ${await pageText(page)}`);
    const list = page.getByTestId('chat-list');
    expect.ok(await visible(list), 'with its list of chats');
    await poll(async () => ((await list.innerText()).trim() !== '' ? true : null), 'the list read', 10_000);
    const words = (await list.innerText()).trim();
    expect.equal(words, 'No chats yet', `the empty list says there are no chats: '${words}'`);
  } finally {
    await closing(page);
  }
}

async function startSendRead(h: Harness, expect: Expect): Promise<void> {
  let sam: BrowserPage | undefined;
  let kim: BrowserPage | undefined;
  const words = 'Could you cover the Whitcombe fitting at three on Friday?';
  try {
    sam = await opened(h, SAM, 'conversations/internal-chat');
    expect.ok(await visible(sam.getByTestId('internal-chat')), `Sam opens Internal chat: ${await pageText(sam)}`);
    await sam.getByTestId('chat-new').click();
    const dialog = sam.getByTestId('chat-new-dialog');
    expect.ok(await visible(dialog, 10_000), `New chat opens its dialog: ${await pageText(sam)}`);
    expect.equal(await dialog.getByTestId('chat-new-start').isDisabled(), true, 'Start chat is off with nobody picked');
    await addTeammate(sam, dialog, KIM);
    expect.ok((await dialog.getByTestId('chat-new-members').innerText()).includes(KIM), `Kim is listed as picked: '${await dialog.getByTestId('chat-new-members').innerText()}'`);
    expect.equal(await dialog.getByTestId('chat-new-name').count(), 0, 'one teammate takes no group name');
    await dialog.getByTestId('chat-new-start').click();
    await sam.waitForURL(/[?&]chat=/, { timeout: WAIT });
    const chatId = new URL(sam.url()).searchParams.get('chat') ?? '';
    const chat = (await chatsOf(h, expect, SAM)).find((c) => c.id === chatId);
    expect.ok(chat !== undefined, `the address names Sam's new chat: ${sam.url()}`);
    expect.equal([...(chat?.memberIds ?? [])].sort(), [userId(h, SAM), userId(h, KIM)].sort(), 'with Sam and Kim in it');
    const thread = sam.getByTestId('chat-thread');
    expect.ok(await visible(thread), `the chat opens on the right: ${await pageText(sam)}`);
    const input = sam.getByTestId('chat-input');
    await input.fill(words);
    await input.press('Enter');
    expect.ok(await visible(thread.getByTestId('chat-message').filter({ hasText: words }), 10_000), `Enter sends it and it shows in the chat: ${await pageText(sam)}`);
    await poll(async () => ((await input.inputValue()) === '' ? true : null), 'the box empties after sending', 5_000);
    const sent = expect.done<{ messages: { body: string; authorId: string }[] }>(await rest(h, SAM).call('conversations.team-chats.messages.list', { chatId }), 'reading the chat');
    expect.equal(sent.messages.map((m) => [m.body, m.authorId]), [[words, userId(h, SAM)]], 'one message, by Sam, as typed');

    expect.equal((await chatsOf(h, expect, KIM)).find((c) => c.id === chatId)?.unreadCount, 1, 'Kim has it unread');
    kim = await opened(h, KIM, 'conversations/internal-chat');
    const row = kim.getByTestId('chat-row').filter({ hasText: words });
    expect.ok(await visible(row), `Kim's list shows the chat with its last message: ${await pageText(kim)}`);
    const named = await poll(async () => ((await row.innerText()).includes(SAM) ? true : null), 'the row names Sam once the people are read', 10_000).catch(() => false);
    expect.ok(named, `named by Sam: '${await row.innerText()}'`);
    expect.equal((await row.getByTestId('chat-unread').innerText()).trim(), '1', 'with one unread');
    await row.click();
    const kimThread = kim.getByTestId('chat-thread');
    expect.ok(await visible(kimThread.getByTestId('chat-message').filter({ hasText: words })), `Kim reads Sam's message: ${await pageText(kim)}`);
    await poll(async () => ((await row.getByTestId('chat-unread').count()) === 0 ? true : null), "Kim's unread badge clears", 15_000);
    expect.equal((await chatsOf(h, expect, KIM)).find((c) => c.id === chatId)?.unreadCount, 0, 'Kim has nothing unread left');
  } finally {
    await closing(sam, kim);
  }
}

async function answerKeepsWorking(h: Harness, expect: Expect): Promise<void> {
  const chat = (await chatsOf(h, expect, KIM)).find((c) => c.name === null && c.memberIds.includes(userId(h, SAM)) && c.memberIds.length === 2);
  if (!chat) throw new Error("Sam and Kim's chat from the second check is missing");
  let sam: BrowserPage | undefined;
  let kim: BrowserPage | undefined;
  const answer = 'Yes, I will take the Whitcombe fitting';
  try {
    sam = await opened(h, SAM, `conversations/internal-chat?chat=${chat.id}`);
    kim = await opened(h, KIM, `conversations/internal-chat?chat=${chat.id}`);
    const errors: string[] = [];
    kim.on('pageerror', (e) => errors.push(String(e.message).slice(0, 300)));
    const kimThread = kim.getByTestId('chat-thread');
    expect.ok(await visible(kimThread.getByTestId('chat-message').first()), `Kim's chat opens with its messages: ${await pageText(kim)}`);
    expect.ok(await visible(sam.getByTestId('chat-thread').getByTestId('chat-message').first()), "and so does Sam's");
    await kim.getByTestId('chat-input').fill(answer);
    await kim.getByTestId('chat-send').click();
    const stored = await poll(async () => {
      const got = expect.done<{ messages: { body: string }[] }>(await rest(h, KIM).call('conversations.team-chats.messages.list', { chatId: chat.id }), 'reading the chat as Kim');
      return got.messages.some((m) => m.body === answer) ? true : null;
    }, 'the answer is stored', 10_000);
    expect.ok(stored, 'Send stores the answer');
    const shown = await visible(kimThread.getByTestId('chat-message').filter({ hasText: answer }), 10_000);
    const broke = await kim.getByText('This page stopped working').count();
    expect.ok(shown && broke === 0, `Kim's page keeps working and shows her answer (errors ${JSON.stringify(errors)}): ${await pageText(kim)}`);
    expect.ok(await visible(sam.getByTestId('chat-message').filter({ hasText: answer }), 15_000), `Sam's open chat shows the answer within a few seconds: ${await pageText(sam)}`);
  } finally {
    await closing(sam, kim);
  }
}

async function namedGroup(h: Harness, expect: Expect): Promise<void> {
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, SAM, 'conversations/internal-chat');
    await page.getByTestId('chat-new').click();
    const dialog = page.getByTestId('chat-new-dialog');
    expect.ok(await visible(dialog, 10_000), 'New chat opens');
    await addTeammate(page, dialog, KIM);
    await addTeammate(page, dialog, 'Acme User');
    const name = dialog.getByTestId('chat-new-name');
    expect.ok(await visible(name, 5_000), 'two teammates offer a group name');
    await name.fill('Front desk');
    await dialog.getByTestId('chat-new-start').click();
    await page.waitForURL(/[?&]chat=/, { timeout: WAIT });
    const chatId = new URL(page.url()).searchParams.get('chat') ?? '';
    const chat = (await chatsOf(h, expect, SAM)).find((c) => c.id === chatId);
    expect.equal([chat?.name, chat?.memberIds.length], ['Front desk', 3], 'the group is named, with the three of them');
    expect.ok(await visible(page.getByTestId('chat-row').filter({ hasText: 'Front desk' })), `the list names it Front desk: ${await pageText(page)}`);
    expect.ok(await visible(page.getByTestId('chat-thread').filter({ hasText: 'Front desk' })), 'and so does the open chat');
  } finally {
    await closing(page);
  }
}

async function outsider(h: Harness, expect: Expect): Promise<void> {
  const chat = (await chatsOf(h, expect, SAM)).find((c) => c.name === null && c.memberIds.includes(userId(h, KIM)) && c.memberIds.length === 2);
  if (!chat) throw new Error("Sam and Kim's chat from the second check is missing");
  let page: BrowserPage | undefined;
  try {
    page = await opened(h, 'Acme Admin', `conversations/internal-chat?chat=${chat.id}`);
    expect.ok(await visible(page.getByTestId('internal-chat')), 'the Acme Admin opens Internal chat at its address');
    expect.ok(await visible(page.getByText('The chat could not be read').first(), 15_000), `and is told the chat could not be read: ${await pageText(page)}`);
    expect.equal(await page.getByTestId('chat-message').count(), 0, 'no message of it shows');
    const text = await pageText(page);
    expect.ok(!text.includes('Whitcombe'), `nothing of it is on the page: ${text}`);
    expect.equal(await page.getByTestId('chat-row').count(), 0, 'and the Admin lists no chat');
  } finally {
    await closing(page);
  }
}

export const internalChatScreens = { emptyList, startSendRead, answerKeepsWorking, namedGroup, outsider };
