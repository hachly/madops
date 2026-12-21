// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import { aiUsage, aiUsageUntil, answered, charged, mark, newSince, placeSaid, script, sent, settleUsage } from '../_support/ai-gateway.ts';
import { CAST_SENDER, funded, sender } from '../_support/email.ts';
import { fake } from '../_support/fakes.ts';
import { handReview } from '../_support/marketing.ts';
import { V, channelAccount, texted } from '../_support/messaging.ts';
import { done, poll, rest } from '../_support/steps.ts';
import { withEmptyWallet } from '../_support/wallet.ts';
import { person, ticket } from '../conversations/people.ts';
import { microphone } from './dictation.ts';

const USER = 'Sam';
const WAIT = 20_000;
const BOX = 'composer-write-ai';
type Locator = ReturnType<BrowserPage['locator']>;

const HOSTILE_LINE = `<script>window.__xss=1</script><img src=x onerror="window.__xss=2"> <a href="javascript:window.__xss=3">see here</a> [tap](javascript:window.__xss=4) 5 < 6 & "so" <b>bold</b>`;
const HOSTILE = `${HOSTILE_LINE}\nSecond line <iframe src="javascript:window.__xss=5"></iframe>`;

const visible = (l: Locator, ms = WAIT): Promise<boolean> => l.waitFor({ state: 'visible', timeout: ms }).then(() => true, () => false);
const hidden = (l: Locator, ms = WAIT): Promise<boolean> => l.waitFor({ state: 'hidden', timeout: ms }).then(() => true, () => false);

async function until(check: () => Promise<boolean>, ms = 10_000): Promise<boolean> {
  const end = Date.now() + ms;
  for (;;) {
    if (await check()) return true;
    if (Date.now() > end) return false;
    await new Promise((resolve) => setTimeout(resolve, 150));
  }
}

async function pageText(page: BrowserPage): Promise<string> {
  return JSON.stringify((await page.locator('body').innerText().catch(() => '')).replace(/\s+/g, ' ').slice(0, 700));
}

interface Asked {
  tool: string;
  input: Record<string, unknown>;
}

async function opened(h: Harness, where: string, options: { mic?: boolean; size?: { width: number; height: number } } = {}) {
  const browser = await h.browser();
  const page = await browser.page({ as: USER, subAccount: 'Acme' });
  await page.setViewportSize(options.size ?? { width: 1440, height: 960 });
  if (options.mic) await page.addInitScript({ content: microphone({}) });
  const asks: Asked[] = [];
  page.on('request', (request) => {
    if (request.method() !== 'POST') return;
    const path = new URL(request.url()).pathname;
    const at = path.indexOf('/api/');
    if (at < 0) return;
    let input: Record<string, unknown> = {};
    try {
      input = (request.postDataJSON() ?? {}) as Record<string, unknown>;
    } catch {
    }
    asks.push({ tool: path.slice(at + '/api/'.length).split('/').join('.'), input });
  });
  await page.goto(browser.path('Acme', where));
  return { page, asks, drafts: () => asks.filter((a) => a.tool === 'ai.text.draft') };
}

const closing = async (page: BrowserPage | undefined): Promise<void> => {
  await page?.context().close().catch(() => undefined);
};

async function textConversation(h: Harness, expect: Expect, body: string, name = 'Ada Lovelace') {
  await funded(h, expect);
  await channelAccount(h, expect, 'Acme main number');
  const contact = await person(h, expect, name);
  const { conversation } = await texted(h, expect, contact, body);
  return { contact, conversationId: conversation.id };
}

async function emailConversation(h: Harness, expect: Expect, name: string, body: string) {
  await sender(h, expect);
  const contact = await person(h, expect, name, true);
  const sentMail = await done(expect, rest(h, USER), V.Send, { contactId: contact.id, channel: 'email', from: CAST_SENDER, subject: 'Your kitchen order', body }, `Sam emails ${name}`);
  return { contact, conversationId: sentMail.conversationId };
}

const part = (page: BrowserPage, name: string, box = BOX) => page.getByTestId(`${box}-${name}`);
const editorOf = (page: BrowserPage) => page.locator('[data-testid="composer-body"][data-editor="email"]');

async function openBox(expect: Expect, page: BrowserPage, box = BOX): Promise<void> {
  await part(page, 'open', box).click({ timeout: WAIT });
  expect.ok(await visible(part(page, 'panel', box)), `the Write with AI panel opens: ${await pageText(page)}`);
}

async function suggestion(expect: Expect, page: BrowserPage, what: string, box = BOX): Promise<string> {
  const shown = await visible(part(page, 'suggestion', box));
  expect.ok(shown, `${what}: the suggestion shows (the panel says: ${JSON.stringify(await part(page, 'panel', box).innerText().catch(() => '(closed)')).slice(0, 400)})`);
  return (await part(page, 'suggestion', box).textContent()) ?? '';
}

async function markupIn(page: BrowserPage, scope: Locator): Promise<{ ran: unknown; made: string[] }> {
  const ran = await page.evaluate('window.__xss ?? null');
  const made = await scope.locator('script, img, iframe, a, b, strong').evaluateAll((els) => els.map((el) => (el as unknown as { outerHTML: string }).outerHTML.slice(0, 120)));
  return { ran, made };
}

const bodyOf = (page: BrowserPage) => page.getByTestId('composer-body');
const focusedId = (page: BrowserPage): Promise<unknown> => page.evaluate("document.activeElement ? (document.activeElement.getAttribute('data-testid') ?? document.activeElement.tagName) : null");

const checks: AttackChecks = {
  "a text reply: the box writes the next reply from the conversation, Insert puts the model's words in exactly as text after what was typed, the draft is saved and the text goes as written; one charge": async ({ h, expect }) => {
    const t = await textConversation(h, expect, 'Can you deliver the oak table on Friday?');
    const { page, asks, drafts } = await opened(h, `conversations/${t.conversationId}`);
    try {
      const body = bodyOf(page);
      expect.ok(await visible(body), `the reply box shows: ${await pageText(page)}`);
      await body.fill('Hi Ada,');
      const before = await aiUsage(h, expect);
      const m = mark(h);
      script(h, [{ text: HOSTILE }]);
      await openBox(expect, page);
      expect.ok(await visible(part(page, 'rewrites'), 5_000), 'with text in the box, the rewrites are offered');
      await part(page, 'reply').click({ timeout: WAIT });
      expect.equal(await suggestion(expect, page, 'the next reply'), HOSTILE, 'the suggestion is shown as the words the model wrote');
      expect.equal(await markupIn(page, part(page, 'panel')), { ran: null, made: [] }, 'shown as text: nothing of it is markup and no script ran');
      const call = answered(h, m)[0];
      expect.ok(call?.prompt.includes('Contact: Can you deliver the oak table on Friday?'), `the model was given the conversation: ${call?.prompt.slice(0, 500)}`);
      const ask = drafts()[0]?.input ?? {};
      expect.equal(
        [ask['action'], ask['conversationId'], ask['recordId'], ask['brief'], ask['place']],
        ['draft', t.conversationId, t.contact.id, '', { kind: 'sms' }],
        `the page asks by reference, the next reply asked by an empty brief with the place (a text): ${JSON.stringify(ask)}`,
      );
      expect.ok(call?.prompt.includes(`Write the business's next reply in the conversation below. ${placeSaid('text')}`), `the model is asked for the next reply, then told it is a text of at most 160 characters: ${call?.prompt.slice(0, 500)}`);
      expect.ok(!JSON.stringify(ask).includes('oak table'), `and sends none of the conversation's words itself: ${JSON.stringify(ask)}`);
      await part(page, 'insert').click();
      expect.ok(await hidden(part(page, 'panel'), 5_000), 'Insert closes the panel');
      expect.equal(await body.inputValue(), `Hi Ada,\n\n${HOSTILE}`, 'the words go in after what was typed, exactly as written');
      expect.ok(await until(async () => (await focusedId(page)) === 'composer-body', 3_000), `the cursor is back in the reply box (focus is on ${String(await focusedId(page))})`);
      expect.equal((await page.evaluate('window.__xss ?? null')) as unknown, null, 'no script ran');
      expect.ok(await until(async () => asks.some((a) => a.tool === 'conversations.drafts.save' && a.input['body'] === `Hi Ada,\n\n${HOSTILE}`), 8_000), `the draft is saved with the inserted words: ${JSON.stringify(asks.filter((a) => a.tool.includes('draft')).map((a) => a.tool))}`);
      expect.equal(drafts().length, 1, 'one ask');
      await aiUsageUntil(h, expect, (e) => charged(newSince(e, before)).length > 0, 'the AI charge settling');
      await settleUsage();
      expect.equal(new Set(charged(newSince(await aiUsage(h, expect), before)).map((u) => u.opId)).size, 1, 'charged once');
      const smsMark = fake(h, 'sms').sent.length;
      await page.getByTestId('composer-send').click({ timeout: WAIT });
      const text = await poll(async () => fake(h, 'sms').sent.slice(smsMark).find((s) => s.to === t.contact.phone) ?? null, 'the text reaching the provider', 30_000);
      expect.ok(text.body.includes(`Hi Ada,\n\n${HOSTILE}`), `the text is sent exactly as it stood in the box: ${JSON.stringify(text.body)}`);
    } finally {
      await closing(page);
    }
  },

  'a text reply: a rewrite works on the box\'s words, Discard keeps the box, Replace takes their place; a tone, a length and a language reach the ask': async ({ h, expect }) => {
    const t = await textConversation(h, expect, 'Is the showroom open on Sunday?');
    const { page, drafts } = await opened(h, `conversations/${t.conversationId}`);
    try {
      const body = bodyOf(page);
      expect.ok(await visible(body), `the reply box shows: ${await pageText(page)}`);
      await openBox(expect, page);
      expect.ok(!(await part(page, 'rewrites').isVisible()), 'an empty box offers no rewrites');
      await page.keyboard.press('Escape');
      expect.ok(await hidden(part(page, 'panel'), 5_000), 'Escape closes the panel');

      const typed = 'We are open on sunday from ten untill four, and we would love too see you';
      await body.fill(typed);
      await openBox(expect, page);
      script(h, [{ text: 'Open Sunday, ten to four.' }]);
      await part(page, 'shorter').click({ timeout: WAIT });
      expect.equal(await suggestion(expect, page, 'shorter'), 'Open Sunday, ten to four.', 'the shorter text shows');
      expect.equal([drafts().at(-1)?.input['action'], drafts().at(-1)?.input['text']], ['shorter', typed], 'the rewrite is asked of the words in the box');
      await part(page, 'discard').click();
      expect.ok(await hidden(part(page, 'result'), 5_000), 'Discard takes the suggestion away');
      expect.equal(await body.inputValue(), typed, 'and the box keeps its words');
      expect.ok(await part(page, 'panel').isVisible(), 'the panel stays open for another ask');

      expect.ok(await part(page, 'tone').first().isVisible(), 'a tone can be picked');
      expect.ok(await page.getByTestId(`${BOX}-tone`).last().isDisabled().catch(() => false) || (await page.locator(`button[data-testid="${BOX}-tone"]:disabled`).count()) > 0, 'the tone rewrite waits for a tone');
      await page.locator(`[role="combobox"][data-testid="${BOX}-tone"]`).click();
      await page.getByRole('option', { name: 'Formal' }).click({ timeout: WAIT });
      script(h, [{ text: 'We are open on Sundays from ten until four.' }]);
      await page.locator(`button[data-testid="${BOX}-tone"]:not([role="combobox"])`).click({ timeout: WAIT });
      await suggestion(expect, page, 'another tone');
      expect.equal([drafts().at(-1)?.input['action'], drafts().at(-1)?.input['tone']], ['tone', 'formal'], `the tone is asked: ${JSON.stringify(drafts().at(-1)?.input)}`);

      script(h, [{ text: 'Abrimos los domingos de diez a cuatro.' }]);
      await part(page, 'translate').click({ timeout: WAIT });
      await page.getByRole('menuitem', { name: 'Spanish' }).click({ timeout: WAIT });
      expect.equal(await suggestion(expect, page, 'a translation'), 'Abrimos los domingos de diez a cuatro.', 'the translation shows');
      expect.equal([drafts().at(-1)?.input['action'], drafts().at(-1)?.input['language'], drafts().at(-1)?.input['text']], ['translate', 'es', typed], `the language is asked: ${JSON.stringify(drafts().at(-1)?.input)}`);

      const fixed = 'We are open on Sunday from ten until four, and we would love to see you.';
      script(h, [{ text: fixed }]);
      await part(page, 'fix-spelling').click({ timeout: WAIT });
      expect.equal(await suggestion(expect, page, 'spelling'), fixed, 'the fixed text shows');
      await part(page, 'replace').click();
      expect.ok(await hidden(part(page, 'panel'), 5_000), 'Replace closes the panel');
      expect.equal(await body.inputValue(), fixed, 'Replace puts the answer in place of the text');

      await openBox(expect, page);
      await page.locator(`[role="combobox"][data-testid="${BOX}-length"]`).click();
      await page.getByRole('option', { name: 'Short' }).click({ timeout: WAIT });
      const described = mark(h);
      script(h, [{ text: 'See you Sunday.' }]);
      await part(page, 'box-input').fill('Say we look forward to it');
      await page.keyboard.press('Enter');
      expect.equal(await suggestion(expect, page, 'a described reply'), 'See you Sunday.', 'the described reply shows');
      const last = drafts().at(-1)?.input ?? {};
      const told = answered(h, described).at(-1)?.prompt ?? '';
      expect.ok(told.includes(`Write this: Say we look forward to it. ${placeSaid('text')}`), `the model is told the brief, then that it writes a text of at most 160 characters: ${told.slice(0, 500)}`);
      expect.equal([last['action'], last['brief'], last['place'], last['length'], last['conversationId']], ['draft', 'Say we look forward to it', { kind: 'sms' }, 'short', t.conversationId], `the brief, place and length are asked with the conversation: ${JSON.stringify(last)}`);
      expect.ok(!JSON.stringify(last).includes('showroom'), `the ask holds none of the conversation's words: ${JSON.stringify(last)}`);
    } finally {
      await closing(page);
    }
  },

  "an email reply: Insert and Replace put the model's words into the editor as text, never markup, and the email sent holds them escaped": async ({ h, expect }) => {
    const t = await emailConversation(h, expect, 'Ada Lovelace', 'Thanks for your order of the walnut desk.');
    const { page, drafts } = await opened(h, `conversations/${t.conversationId}`);
    try {
      const editor = editorOf(page);
      expect.ok(await visible(editor), `an email reply is written in the formatting editor: ${await pageText(page)}`);
      await editor.click();
      await page.keyboard.type('Hello Ada,');
      const m = mark(h);
      script(h, [{ text: HOSTILE }]);
      await openBox(expect, page);
      await part(page, 'reply').click({ timeout: WAIT });
      expect.equal(await suggestion(expect, page, 'the next reply'), HOSTILE, 'the suggestion shows as the words the model wrote');
      expect.ok(answered(h, m)[0]?.prompt.includes('Business: Thanks for your order of the walnut desk.'), `the model was given the email conversation: ${answered(h, m)[0]?.prompt.slice(0, 400)}`);
      expect.equal(drafts()[0]?.input['conversationId'], t.conversationId, 'asked by the conversation');
      await part(page, 'insert').click();
      expect.ok(await hidden(part(page, 'panel'), 5_000), 'Insert closes the panel');
      const afterInsert = await editor.innerText();
      expect.ok(afterInsert.includes('Hello Ada,') && afterInsert.includes(HOSTILE_LINE) && afterInsert.includes('Second line <iframe src="javascript:window.__xss=5"></iframe>'), `the editor holds what was typed and the model's words as text: ${JSON.stringify(afterInsert)}`);
      expect.equal(await markupIn(page, editor), { ran: null, made: [] }, 'Insert made no element of the model\'s markup and ran nothing');

      script(h, [{ text: HOSTILE }]);
      await openBox(expect, page);
      await part(page, 'box-input').fill('Thank her for the order');
      await page.keyboard.press('Enter');
      await suggestion(expect, page, 'a described reply');
      await part(page, 'replace').click();
      expect.ok(await hidden(part(page, 'panel'), 5_000), 'Replace closes the panel');
      const afterReplace = await editor.innerText();
      expect.ok(!afterReplace.includes('Hello Ada,') && afterReplace.includes(HOSTILE_LINE), `Replace leaves the model's words alone, as text: ${JSON.stringify(afterReplace)}`);
      expect.equal(await markupIn(page, editor), { ran: null, made: [] }, 'Replace made no element of the model\'s markup and ran nothing');
      expect.equal(await editor.locator('p').count(), 2, 'each line is a paragraph');

      await page.getByPlaceholder('Subject').fill('About your walnut desk');
      const mailMark = fake(h, 'email').sent.length;
      await page.getByTestId('composer-send').click({ timeout: WAIT });
      const mail = await poll(async () => fake(h, 'email').sent.slice(mailMark).find((x) => x.to.includes(t.contact.email ?? '')) ?? null, 'the reply reaching the email provider', 30_000);
      const html = mail.html ?? '';
      expect.ok(!/<(script|img|iframe|a|b)[\s>]/i.test(html), `the sent HTML holds none of the model's markup as elements: ${html.slice(0, 900)}`);
      expect.ok(!/<[a-z][^<>]*\b(href|src|on[a-z]+)\s*=/i.test(html.replace(/<\/?(p|br|div|span|html|head|body|meta|title|table|tbody|tr|td)\b[^<>]*>/gi, '')), `nor any element carrying an address or a handler: ${html.slice(0, 900)}`);
      expect.ok(html.includes('&lt;script&gt;window.__xss=1&lt;/script&gt;'), `it holds the words escaped: ${html.slice(0, 900)}`);
      expect.ok((mail.text ?? '').includes('<script>window.__xss=1</script>') && (mail.text ?? '').includes('5 < 6 & "so"'), `the text part holds them as written: ${JSON.stringify(mail.text)}`);
    } finally {
      await closing(page);
    }
  },

  'Stop after the ask was sent: the late answer is never shown or inserted, the next ask shows its own answer, and the stopped one is charged once': async ({ h, expect }) => {
    const t = await textConversation(h, expect, 'Do you still have the brass floor lamp?');
    const { page, drafts } = await opened(h, `conversations/${t.conversationId}`);
    let release = (): void => undefined;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    try {
      const body = bodyOf(page);
      expect.ok(await visible(body), `the reply box shows: ${await pageText(page)}`);
      await body.fill('Hello,');
      const before = await aiUsage(h, expect);
      const m = mark(h);
      script(h, [{ text: 'The late answer nobody waited for.', wait: gate }, { text: 'Yes, one is left in the showroom.' }]);
      await openBox(expect, page);
      await part(page, 'box-input').fill('Say whether it is in stock');
      await page.keyboard.press('Enter');
      expect.ok(await visible(part(page, 'working'), 10_000), 'the box says it is writing');
      expect.ok(await until(async () => drafts().length === 1, 10_000), 'the ask left the page');
      await part(page, 'box-stop').click({ timeout: WAIT });
      expect.ok(await hidden(part(page, 'working'), 5_000), 'Stop ends the wait');
      expect.equal(await part(page, 'box-input').inputValue(), 'Say whether it is in stock', 'the description stays to change');
      const second = page.waitForResponse((r) => new URL(r.url()).pathname.endsWith('/ai/text/draft') && r.request().method() === 'POST', { timeout: 30_000 });
      await page.keyboard.press('Enter');
      expect.ok(await until(async () => drafts().length === 2, 10_000), 'the second ask left the page');
      const late = page.waitForResponse((r) => new URL(r.url()).pathname.endsWith('/ai/text/draft') && r.request().method() === 'POST', { timeout: 30_000 }).catch(() => null);
      release();
      await second.catch(() => null);
      await late;
      expect.ok(await until(async () => sent(h, m).filter((c) => c.result === 'answered').length === 2, 20_000), 'both asks were answered by the model');
      await page.waitForTimeout(800);
      const shown = await suggestion(expect, page, 'the second ask');
      expect.ok(shown !== 'The late answer nobody waited for.', `the stopped ask's answer is never shown: ${JSON.stringify(shown)}`);
      expect.equal(await body.inputValue(), 'Hello,', 'nothing went into the reply by itself');
      await part(page, 'insert').click();
      expect.ok(!(await body.inputValue()).includes('late answer'), `what Insert puts in is not the stopped answer: ${JSON.stringify(await body.inputValue())}`);
      await aiUsageUntil(h, expect, (e) => new Set(charged(newSince(e, before)).map((u) => u.opId)).size >= 2, 'both charges settling', 'Acme', 20_000);
      await settleUsage();
      expect.equal(new Set(charged(newSince(await aiUsage(h, expect), before)).map((u) => u.opId)).size, 2, 'two asks, two charges: the stopped one once, no more');
    } finally {
      release();
      await closing(page);
    }
  },

  'Stop, and nothing more: the late answer never shows, even after the panel is closed and opened again': async ({ h, expect }) => {
    const t = await textConversation(h, expect, 'What time do you open tomorrow?');
    const { page, drafts } = await opened(h, `conversations/${t.conversationId}`);
    let release = (): void => undefined;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    try {
      const body = bodyOf(page);
      expect.ok(await visible(body), `the reply box shows: ${await pageText(page)}`);
      const m = mark(h);
      script(h, [{ text: 'We open at nine, the late answer.', wait: gate }]);
      await openBox(expect, page);
      await part(page, 'reply').click({ timeout: WAIT });
      expect.ok(await until(async () => drafts().length === 1 && sent(h, m).length >= 0, 10_000), 'the ask left the page');
      expect.ok(await visible(part(page, 'working'), 10_000), 'the box says it is writing');
      await part(page, 'box-stop').click({ timeout: WAIT });
      const late = page.waitForResponse((r) => new URL(r.url()).pathname.endsWith('/ai/text/draft') && r.request().method() === 'POST', { timeout: 30_000 }).catch(() => null);
      release();
      await late;
      await page.waitForTimeout(800);
      expect.ok(!(await part(page, 'result').isVisible()), 'no suggestion shows after Stop');
      expect.ok(!(await part(page, 'working').isVisible()), 'and the box is not waiting');
      await page.keyboard.press('Escape');
      expect.ok(await hidden(part(page, 'panel'), 5_000), 'Escape closes the panel');
      await openBox(expect, page);
      expect.ok(!(await part(page, 'result').isVisible()), 'none shows when the panel opens again');
      expect.equal(await body.inputValue(), '', 'the reply box holds nothing');
    } finally {
      release();
      await closing(page);
    }
  },

  "an empty Wallet: the box says so in the Wallet's words, shows no suggestion and puts nothing in the reply": async ({ h, expect }) => {
    const t = await textConversation(h, expect, 'Could you hold the linen sofa until Saturday?');
    const { page } = await opened(h, `conversations/${t.conversationId}`);
    try {
      const body = bodyOf(page);
      expect.ok(await visible(body), `the reply box shows: ${await pageText(page)}`);
      await body.fill('Hi Ada,');
      const m = mark(h);
      script(h, [{ text: 'Never asked.' }]);
      await openBox(expect, page);
      await withEmptyWallet(h, async () => {
        await part(page, 'reply').click({ timeout: WAIT });
        expect.ok(await visible(part(page, 'problem'), 15_000), `the box says why nothing was written: ${JSON.stringify(await part(page, 'panel').innerText())}`);
      });
      const said = await part(page, 'problem').innerText();
      expect.ok(/wallet/i.test(said), `in the Wallet's words: ${JSON.stringify(said)}`);
      expect.ok(!(await part(page, 'result').isVisible()) && !(await part(page, 'insert').isVisible()), 'no suggestion and no Insert');
      expect.ok(!(await part(page, 'working').isVisible()), 'the box is not left waiting');
      expect.equal(await body.inputValue(), 'Hi Ada,', 'the reply keeps its words');
      expect.equal(sent(h, m).length, 0, 'no model was asked');
      script(h, [{ text: 'Yes, we can hold it until Saturday.' }]);
      await part(page, 'reply').click({ timeout: WAIT });
      expect.equal(await suggestion(expect, page, 'once the Wallet is funded'), 'Yes, we can hold it until Saturday.', 'the next ask answers');
      expect.ok(!(await part(page, 'problem').isVisible()), 'and the earlier refusal is gone');
    } finally {
      await closing(page);
    }
  },

  'the keyboard and a screen reader: the box opens from its button with Enter, focus goes into it, every control has a name, Tab reaches Insert and Escape closes it': async ({ h, expect }) => {
    const t = await textConversation(h, expect, 'Is parking free at the showroom?');
    const { page } = await opened(h, `conversations/${t.conversationId}`);
    try {
      const body = bodyOf(page);
      expect.ok(await visible(body), `the reply box shows: ${await pageText(page)}`);
      await body.fill('Yes it is');
      const button = part(page, 'open');
      expect.ok(((await button.getAttribute('aria-label')) ?? '').trim() !== '', 'the icon button has a name');
      await body.focus();
      let reached = false;
      for (let i = 0; i < 12 && !reached; i++) {
        await page.keyboard.press('Tab');
        reached = (await focusedId(page)) === `${BOX}-open`;
      }
      expect.ok(reached, `Tab from the reply box reaches the button (focus ended on ${String(await focusedId(page))})`);
      await page.keyboard.press('Enter');
      const panel = part(page, 'panel');
      expect.ok(await visible(panel), 'Enter opens the panel');
      expect.ok(await until(async () => (await focusedId(page)) === `${BOX}-box-input`, 3_000), `focus moves into the box (it is on ${String(await focusedId(page))})`);
      expect.ok(((await panel.getAttribute('aria-label')) ?? '').trim() !== '' && (await panel.getAttribute('role')) === 'dialog', 'the panel is a named dialog');
      const nameless = await panel.locator('button, input, textarea, select, [role="combobox"], [role="menuitem"]').evaluateAll((els) =>
        els
          .filter((raw) => {
            const el = raw as unknown as { getAttribute(n: string): string | null; textContent: string | null; id: string; ownerDocument: { querySelector(s: string): unknown } };
            const labelled = el.getAttribute('aria-labelledby');
            const named = (el.getAttribute('aria-label') ?? '').trim() !== '' || (el.textContent ?? '').trim() !== '' || (labelled !== null && labelled !== '') || (el.id !== '' && el.ownerDocument.querySelector(`label[for="${el.id}"]`) !== null);
            return !named;
          })
          .map((raw) => (raw as unknown as { outerHTML: string }).outerHTML.slice(0, 160)),
      );
      expect.equal(nameless, [], 'every control in the panel has a name');
      script(h, [{ text: 'Yes, parking is free for customers.' }]);
      await page.keyboard.type('Say parking is free');
      await page.keyboard.press('Enter');
      await suggestion(expect, page, 'asked by keyboard');
      let onInsert = false;
      for (let i = 0; i < 25 && !onInsert; i++) {
        await page.keyboard.press('Tab');
        onInsert = (await focusedId(page)) === `${BOX}-insert`;
      }
      expect.ok(onInsert, `Tab reaches Insert (focus ended on ${String(await focusedId(page))})`);
      expect.ok(await panel.isVisible(), 'Tab stays inside the panel');
      await page.keyboard.press('Escape');
      expect.ok(await hidden(panel, 5_000), 'Escape closes the panel');
      expect.equal(await body.inputValue(), 'Yes it is', 'Escape puts nothing in');
    } finally {
      await closing(page);
    }
  },

  'closing the panel with Escape, nothing inserted, gives focus back to its button or the reply box': async ({ h, expect }) => {
    const t = await textConversation(h, expect, 'Do you take card payments?');
    const { page } = await opened(h, `conversations/${t.conversationId}`);
    try {
      const body = bodyOf(page);
      expect.ok(await visible(body), `the reply box shows: ${await pageText(page)}`);
      await body.fill('Yes we do');
      const panel = part(page, 'panel');
      const lost: string[] = [];
      await part(page, 'open').focus();
      await page.keyboard.press('Enter');
      expect.ok(await visible(panel), 'Enter opens the panel');
      expect.ok(await until(async () => (await focusedId(page)) === `${BOX}-box-input`, 3_000), 'focus is in the box');
      await page.keyboard.press('Escape');
      expect.ok(await hidden(panel, 5_000), 'Escape closes the panel');
      await page.waitForTimeout(400);
      let back = await focusedId(page);
      if (back !== `${BOX}-open` && back !== 'composer-body') lost.push(`after Escape focus is on ${String(back)}`);
      script(h, [{ text: 'Yes, we take every major card.' }]);
      await part(page, 'open').focus();
      await page.keyboard.press('Enter');
      expect.ok(await visible(panel), 'Enter opens the panel again');
      await page.keyboard.type('Say we take cards');
      await page.keyboard.press('Enter');
      await suggestion(expect, page, 'asked by keyboard');
      await page.keyboard.press('Escape');
      expect.ok(await hidden(panel, 5_000), 'Escape closes the panel with a suggestion showing');
      await page.waitForTimeout(400);
      back = await focusedId(page);
      if (back !== `${BOX}-open` && back !== 'composer-body') lost.push(`after Escape with a suggestion focus is on ${String(back)}`);
      expect.equal(lost, [], 'focus comes back to the button or the reply box each time the panel closes');
      expect.equal(await body.inputValue(), 'Yes we do', 'and nothing went in');
    } finally {
      await closing(page);
    }
  },

  'dictation in the box: the words said go into the description, Esc while recording cancels the recording and leaves the panel open': async ({ h, expect }) => {
    const t = await textConversation(h, expect, 'Can I pay by card on delivery?');
    const { page } = await opened(h, `conversations/${t.conversationId}`, { mic: true });
    try {
      expect.ok(await visible(bodyOf(page)), `the reply box shows: ${await pageText(page)}`);
      await openBox(expect, page);
      const mic = part(page, 'box-voice');
      expect.ok(await visible(mic, 5_000), 'the box has a mic');
      await mic.click();
      expect.ok(await visible(part(page, 'box-recording'), 10_000), 'the mic records');
      await page.keyboard.press('Escape');
      expect.ok(await hidden(part(page, 'box-recording'), 5_000), 'Esc cancels the recording');
      expect.ok(await part(page, 'panel').isVisible(), 'and the panel stays open');
      expect.equal(await part(page, 'box-input').inputValue(), '', 'the description is as it was');
      script(h, [{ transcript: 'Tell her card on delivery is fine' }]);
      await mic.click();
      expect.ok(await visible(part(page, 'box-recording'), 10_000), 'the mic records again');
      await page.evaluate("window.__say('Tell her card on delivery is fine', true)");
      await part(page, 'box-voice').click();
      expect.ok(await until(async () => (await part(page, 'box-input').inputValue()).includes('Tell her card on delivery is fine'), 10_000), `the words are in the description: ${JSON.stringify(await part(page, 'box-input').inputValue())}`);
      expect.equal(await bodyOf(page).inputValue(), '', 'and not in the reply itself');
    } finally {
      await closing(page);
    }
  },

  "nothing of the reply box is lost: snippets, merge fields, emoji, attachments, dictation, schedule and Send are beside the new button, in a text and an email, and a merge field goes in after the AI's words": async ({ h, expect }) => {
    const t = await textConversation(h, expect, 'When will my order arrive?');
    const mail = await emailConversation(h, expect, 'Bob', 'Your order is on its way.');
    for (const [what, id] of [['a text', t.conversationId], ['an email', mail.conversationId]] as const) {
      const { page } = await opened(h, `conversations/${id}`);
      try {
        const body = what === 'an email' ? editorOf(page) : bodyOf(page);
        expect.ok(await visible(body), `${what}: the reply box shows: ${await pageText(page)}`);
        const missing: string[] = [];
        for (const testId of ['snippets-open', 'merge-fields-open', 'emoji-open', `${BOX}-open`, 'attach-open', ...(what === 'a text' ? ['composer-dictate'] : []), 'schedule-open', 'composer-send', 'mode-comment']) {
          if (!(await page.getByTestId(testId).first().isVisible())) missing.push(testId);
        }
        if (what === 'an email' && !(await page.getByTestId('email-toolbar').isVisible())) missing.push('email-toolbar');
        expect.equal(missing, [], `${what}: every tool of the reply box is there`);
        script(h, [{ text: 'Your order arrives on Friday.' }]);
        await openBox(expect, page);
        await part(page, 'reply').click({ timeout: WAIT });
        await suggestion(expect, page, what);
        await part(page, 'insert').click();
        expect.ok(await hidden(part(page, 'panel'), 5_000), 'Insert closes the panel');
        await page.waitForTimeout(300);
        await page.getByTestId('merge-fields-open').click();
        await page.getByTestId('merge-field-option').filter({ hasText: '{{contact.first_name}}' }).first().click({ timeout: WAIT });
        await page.waitForTimeout(300);
        await page.getByTestId('emoji-open').click();
        await page.getByTestId('emoji-option').first().click({ timeout: WAIT });
        const now = what === 'an email' ? await body.innerText() : await body.inputValue();
        expect.ok(now.includes('Your order arrives on Friday.') && now.includes('{{contact.first_name}}'), `${what}: the AI's words and the merge field are both in the reply: ${JSON.stringify(now)}`);
        await page.getByTestId('mode-comment').click();
        expect.ok(await visible(page.getByTestId('composer-send'), 5_000), `${what}: an internal comment can still be written`);
      } finally {
        await closing(page);
      }
    }
  },

  "the Ticket's reply has the box, grounded in the Ticket's conversation": async ({ h, expect }) => {
    await funded(h, expect);
    await channelAccount(h, expect, 'Acme main number');
    const opened_ = await ticket(h, expect, 'My order arrived with a cracked marble top');
    const other = await textConversation(h, expect, 'Do you sell garden parasols?', 'Bob');
    const { page, drafts } = await opened(h, `conversations/tickets/${opened_.ticket.id}`);
    try {
      expect.ok(await visible(page.getByTestId('ticket-page')), `the Ticket opens: ${await pageText(page)}`);
      const body = bodyOf(page);
      expect.ok(await visible(body), 'with its reply box');
      expect.ok(await visible(part(page, 'open'), 5_000), 'and the Write with AI button');
      const m = mark(h);
      script(h, [{ text: 'We are sorry about the marble top and will send a new one.' }]);
      await openBox(expect, page);
      await part(page, 'reply').click({ timeout: WAIT });
      expect.equal(await suggestion(expect, page, "the Ticket's next reply"), 'We are sorry about the marble top and will send a new one.', 'the suggestion shows');
      const ask = drafts()[0]?.input ?? {};
      expect.equal([ask['conversationId'], ask['recordId']], [opened_.conversation.id, opened_.contact.id], `asked by the Ticket's conversation and Contact: ${JSON.stringify(ask)}`);
      const prompt = answered(h, m)[0]?.prompt ?? '';
      expect.ok(prompt.includes('Contact: My order arrived with a cracked marble top'), `the model was given the Ticket's conversation: ${prompt.slice(0, 500)}`);
      expect.ok(!prompt.includes('garden parasols') && !prompt.includes(other.conversationId), "and nothing of another Contact's");
      await part(page, 'insert').click();
      expect.equal(await body.inputValue(), 'We are sorry about the marble top and will send a new one.', 'Insert puts it in the reply');
    } finally {
      await closing(page);
    }
  },

  'the review reply: the box writes from a description with no Record and no conversation, Insert and Replace fill the reply, nothing is posted, and Suggest with AI still writes in one click': async ({ h, expect }) => {
    await funded(h, expect);
    const author = `Maria Keller ${Date.now().toString(36).slice(-4)}`;
    await handReview(h, expect, { rating: 2, body: 'The delivery was two days late and nobody called.', author });
    const { page, asks, drafts } = await opened(h, 'reputation/reviews');
    try {
      const card = page.getByTestId(`review-${author}`);
      expect.ok(await visible(card), `the review shows: ${await pageText(page)}`);
      await card.getByTestId('review-reply-open').click({ timeout: WAIT });
      const reply = card.getByTestId('review-reply-text');
      expect.ok(await visible(reply), 'the reply box opens');
      for (const testId of ['review-suggest', 'review-reply-dictate', 'review-write-ai-open', 'review-reply-post']) expect.ok(await card.getByTestId(testId).isVisible(), `the reply keeps ${testId}`);
      const button = card.getByTestId('review-write-ai-open');
      expect.ok(((await button.innerText()) ?? '').trim() !== '', 'the button says what it is');
      await button.click();
      expect.ok(await visible(page.getByTestId('review-write-ai-panel')), 'the panel opens');
      expect.ok(!(await page.getByTestId('review-write-ai-reply').isVisible()), 'with no conversation, nothing offers a next reply');
      const m = mark(h);
      script(h, [{ text: HOSTILE_LINE }]);
      await page.getByTestId('review-write-ai-box-input').fill('Apologise for the late delivery and offer a call');
      await page.keyboard.press('Enter');
      expect.equal(await suggestion(expect, page, 'a described review reply', 'review-write-ai'), HOSTILE_LINE, 'the suggestion shows as written');
      const told = answered(h, m).at(-1)?.prompt ?? '';
      expect.ok(told.includes(`Write this: Apologise for the late delivery and offer a call. ${placeSaid('reviewReply')}`), `the model is told the brief, then that it writes a public reply to a review: ${told.slice(0, 500)}`);
      const ask = drafts()[0]?.input ?? {};
      expect.equal([ask['action'], ask['brief'], ask['place'], 'recordId' in ask, 'conversationId' in ask], ['draft', 'Apologise for the late delivery and offer a call', { kind: 'review-reply' }, false, false], `the ask names no Record and no conversation: ${JSON.stringify(ask)}`);
      expect.ok(!JSON.stringify(ask).includes('two days late') && !JSON.stringify(ask).includes('Keller'), `the ask holds none of the review's words: ${JSON.stringify(ask)}`);
      await page.getByTestId('review-write-ai-insert').click();
      expect.equal(await reply.inputValue(), HOSTILE_LINE, 'Insert puts the words in the reply exactly');
      expect.equal(await markupIn(page, card), { ran: null, made: [] }, 'as text');
      await button.click();
      script(h, [{ text: 'We are sorry your delivery was late. May we call you?' }]);
      await page.getByTestId('review-write-ai-clearer').click({ timeout: WAIT });
      await suggestion(expect, page, 'clearer', 'review-write-ai');
      expect.equal(drafts().at(-1)?.input['text'], HOSTILE_LINE, 'the rewrite is asked of the reply as it stands');
      await page.getByTestId('review-write-ai-replace').click();
      expect.equal(await reply.inputValue(), 'We are sorry your delivery was late. May we call you?', 'Replace takes its place');
      expect.equal(asks.filter((a) => /^reviews\.reply/.test(a.tool)).map((a) => a.tool), [], 'nothing is posted or saved by the box');
      script(h, [{ text: 'Thank you for telling us, Maria. We will call you today.' }]);
      await card.getByTestId('review-suggest').click();
      expect.ok(await until(async () => (await reply.inputValue()) === 'Thank you for telling us, Maria. We will call you today.', 15_000), `Suggest with AI writes the reply in one click: ${JSON.stringify(await reply.inputValue())}`);
      expect.ok(asks.some((a) => a.tool === 'reviews.reply.suggest'), 'through its own tool');
    } finally {
      await closing(page);
    }
  },

  'on a phone (390px): the button opens the panel inside the screen, and Insert can be tapped': async ({ h, expect }) => {
    const t = await textConversation(h, expect, 'Are you open on bank holidays?');
    const { page } = await opened(h, `conversations/${t.conversationId}`, { size: { width: 390, height: 844 } });
    try {
      const body = bodyOf(page);
      expect.ok(await visible(body), `the reply box shows: ${await pageText(page)}`);
      const button = part(page, 'open');
      expect.ok(await visible(button, 5_000), 'the button shows on a phone');
      script(h, [{ text: 'Yes, ten to four on bank holidays.' }]);
      await button.click({ timeout: 5_000 });
      const panel = part(page, 'panel');
      expect.ok(await visible(panel), 'the panel opens');
      const box = await panel.boundingBox();
      expect.ok(box !== null && box.x >= 0 && box.x + box.width <= 390 && box.y >= 0 && box.y + box.height <= 844, `the panel is inside the screen: ${JSON.stringify(box)}`);
      await part(page, 'reply').click({ timeout: 5_000 });
      await suggestion(expect, page, 'on a phone');
      const whole = await panel.boundingBox();
      expect.ok(whole !== null && whole.y >= 0 && whole.y + whole.height <= 844, `with a suggestion the panel is still inside the screen: ${JSON.stringify(whole)}`);
      await part(page, 'insert').click({ timeout: 5_000 });
      expect.equal(await body.inputValue(), 'Yes, ten to four on bank holidays.', 'Insert puts it in the reply');
    } finally {
      await closing(page);
    }
  },

  'nothing said in the conversation yet: the one-click next reply is shown disabled with why on it, Enter on an empty box sends nothing, and once the Contact says something the button writes the next reply': async ({ h, expect }) => {
    await funded(h, expect);
    await channelAccount(h, expect, 'Acme main number');
    const contact = await person(h, expect, 'Ada Lovelace');
    const later = new Date(Date.now() + 3 * 24 * 60 * 60 * 1000).toISOString();
    const planned = await done(expect, rest(h, USER), V.Send, { contactId: contact.id, channel: 'sms', body: 'We will call you on Monday about the cabinet.', scheduledAt: later }, 'Sam schedules the first text to Ada');
    expect.equal(planned.status, 'scheduled', 'guard: the text waits for its time, so nothing has been said yet');
    const { page, drafts } = await opened(h, `conversations/${planned.conversationId}`);
    try {
      expect.ok(await visible(bodyOf(page)), `the reply box shows: ${await pageText(page)}`);
      await openBox(expect, page);
      const reply = part(page, 'reply');
      const why = part(page, 'reply-why');
      expect.ok(await visible(reply), `the one-click next reply is still shown: ${JSON.stringify(await part(page, 'panel').innerText().catch(() => ''))}`);
      expect.ok(await until(() => reply.isDisabled(), 10_000), 'and disabled, since there is no reply to write');
      const reason = (await why.getAttribute('title')) ?? '';
      expect.ok(/nothing to reply to/i.test(reason) && /say what to write/i.test(reason), `hovering it says why, and what to do instead: ${JSON.stringify(reason)}`);
      const placeholder = (await part(page, 'box-input').getAttribute('placeholder')) ?? '';
      expect.ok(!/leave it empty/i.test(placeholder), `the box does not offer an empty description for the next reply: ${JSON.stringify(placeholder)}`);
      const m = mark(h);
      await reply.click({ force: true, timeout: 5_000 }).catch(() => undefined);
      await part(page, 'box-input').focus();
      await page.keyboard.press('Enter');
      await new Promise((resolve) => setTimeout(resolve, 2_000));
      expect.equal([drafts().length, sent(h, m).length], [0, 0], `pressing the disabled button or Enter on an empty box sends no ask and calls no model: ${JSON.stringify(drafts().map((d) => d.input))}`);
      expect.ok(!(await part(page, 'problem').isVisible()) && !(await part(page, 'suggestion').isVisible()), 'and shows no refusal or suggestion');

      const said = await texted(h, expect, contact, 'Could the cabinet come on Tuesday instead?');
      expect.equal(said.conversation.id, planned.conversationId, 'guard: her text lands in the same conversation');
      const enabled = await until(async () => (await reply.isVisible()) && !(await reply.isDisabled()), 20_000);
      expect.ok(enabled, `once a message is said, the one-click next reply is enabled without reloading the page (title now ${JSON.stringify(await why.getAttribute('title'))})`);
      expect.equal(await why.getAttribute('title'), null, 'and says no reason against it');
      const written = mark(h);
      script(h, [{ text: 'Tuesday works. We will bring it at ten.' }]);
      await reply.click({ timeout: WAIT });
      expect.equal(await suggestion(expect, page, 'the next reply'), 'Tuesday works. We will bring it at ten.', 'the next reply shows');
      const ask = drafts().at(-1)?.input ?? {};
      expect.equal([ask['action'], ask['brief'], ask['place'], ask['conversationId']], ['draft', '', { kind: 'sms' }, planned.conversationId], `the ask is the next reply, with the place: ${JSON.stringify(ask)}`);
      const told = answered(h, written).at(-1)?.prompt ?? '';
      expect.ok(told.includes("Write the business's next reply in the conversation below.") && told.includes('Contact: Could the cabinet come on Tuesday instead?'), `the model is asked for the next reply to what she said: ${told.slice(0, 500)}`);
    } finally {
      await closing(page);
    }
  },

  "a suggestion shows its length against the place's limit (a text's 160), as a warning only when it is longer; it is never cut; a place with no limit shows no count": async ({ h, expect }) => {
    const t = await textConversation(h, expect, 'Do you have the oak table in stock?');
    const short = 'Yes, the oak table is in stock. Want to see it?';
    const exact = `${'Yes, the oak table is in stock and ready for you to see in our showroom. '.repeat(3)}`.slice(0, 160);
    const long = `${'Yes, the oak table is in stock and ready for you to see in our showroom. '.repeat(3)}We open at nine every weekday.`;
    expect.equal([short.length < 160, exact.length, long.length > 160], [true, 160, true], 'guard: the answers are under, at and over 160 characters');
    const { page } = await opened(h, `conversations/${t.conversationId}`);
    try {
      const body = bodyOf(page);
      expect.ok(await visible(body), `the reply box shows: ${await pageText(page)}`);
      await openBox(expect, page);
      const count = part(page, 'count');
      const over = part(page, 'over');
      const shown: Record<string, { count: string | null; over: string | null }> = {};
      for (const [what, answer] of [
        ['under', short],
        ['at', exact],
        ['over', long],
      ] as const) {
        script(h, [{ text: answer }]);
        await part(page, 'box-input').fill(`An answer ${what} the limit`);
        await page.keyboard.press('Enter');
        const arrived = await until(async () => ((await part(page, 'suggestion').textContent().catch(() => null)) ?? '') === answer, WAIT);
        expect.ok(arrived, `${what} the limit: the suggestion shows (the panel says: ${JSON.stringify(await part(page, 'panel').innerText().catch(() => '(closed)')).slice(0, 400)})`);
        shown[what] = {
          count: (await count.isVisible()) ? ((await count.textContent()) ?? '').trim() : null,
          over: (await over.isVisible()) ? ((await over.innerText()) ?? '').replace(/\s+/g, ' ').trim() : null,
        };
      }
      expect.equal(
        [shown['under']?.count, shown['at']?.count, shown['over']?.count],
        [`${short.length}/160`, '160/160', `${long.length}/160`],
        `each suggestion shows its length against the text's 160 characters: ${JSON.stringify(shown)}`,
      );
      expect.equal([shown['under']?.over ?? null, shown['at']?.over ?? null], [null, null], `no warning while it fits, at the limit included: ${JSON.stringify(shown)}`);
      const warning = shown['over']?.over ?? '';
      expect.ok(warning.includes(String(long.length)) && warning.includes('160'), `longer, a warning says its length and the limit: ${JSON.stringify(warning)}`);
      await part(page, 'insert').click({ timeout: WAIT });
      expect.equal(await body.inputValue(), long, 'Insert puts the whole answer in, never cut to the limit');
    } finally {
      await closing(page);
    }
    await funded(h, expect);
    const e = await emailConversation(h, expect, 'Bob', 'Thanks for your order of the walnut desk.');
    const mail = await opened(h, `conversations/${e.conversationId}`);
    try {
      expect.ok(await visible(editorOf(mail.page)), `an email reply is written in the formatting editor: ${await pageText(mail.page)}`);
      await openBox(expect, mail.page);
      script(h, [{ text: long }]);
      await part(mail.page, 'box-input').fill('Say the desk ships on Monday');
      await mail.page.keyboard.press('Enter');
      expect.equal(await suggestion(expect, mail.page, 'an email reply'), long, 'the suggestion shows');
      expect.equal([await part(mail.page, 'count').isVisible(), await part(mail.page, 'over').isVisible()], [false, false], 'an email body has no limit to count against or warn of');
    } finally {
      await closing(mail.page);
    }
  },
};

export default checks;
