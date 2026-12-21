// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Harness } from '../src/index.ts';
import { bootEmail, carried, readyToSend, sent, suppressionsOf, tokenIn } from './attack-email.ts';

let h: Harness;
let from = '';
let n = 0;

beforeAll(async () => {
  h = await bootEmail();
  from = await readyToSend(h);
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

async function mailed(): Promise<{ to: string; unsubscribe: string; preferences: string }> {
  const to = `reader${++n}.${Date.now().toString(36)}@example.com`;
  const email = await sent(h, { to, from });
  const mail = await carried(h, email.id);
  const header = mail.headers['List-Unsubscribe'] ?? '';
  const unsubscribe = /<(https:[^>]+\/email\/unsubscribe\?token=[^>]+)>/.exec(header)?.[1] ?? '';
  const preferences = /(https:\/\/[^\s"'<>]+\/email\/preferences\?token=[^\s"'<>]+)/.exec(`${mail.html ?? ''} ${mail.text ?? ''}`)?.[1]?.replace(/&amp;/g, '&') ?? '';
  if (unsubscribe === '' || preferences === '') throw new Error(`no links in the email to ${to}: ${header} ${(mail.text ?? '').slice(0, 300)}`);
  tokenIn(unsubscribe, 'unsubscribe');
  return { to, unsubscribe, preferences };
}

const open = (url: string) => h.fetch(url, { method: 'GET', headers: { accept: 'text/html' } });
const post = (url: string, body: string) => h.fetch(url, { method: 'POST', headers: { 'content-type': 'application/x-www-form-urlencoded' }, body });

async function held(to: string): Promise<boolean> {
  return (await suppressionsOf(h, to)).some((s) => s.clearedAt === null && !s.expired);
}

function form(html: string): { action: string; choices: string[] } {
  const action = /<form method="post" action="([^"]+)"/.exec(html)?.[1]?.replace(/&#38;/g, '&') ?? '';
  return { action, choices: [...html.matchAll(/name="choice" value="([^"]+)"/g)].map((m) => m[1] ?? '') };
}

describe("a marketing email's unsubscribe link", () => {
  it('opened, answers a page on the link host that asks and unsubscribes nothing; its button posts and unsubscribes the address', async () => {
    const mail = await mailed();
    const page = await open(mail.unsubscribe);
    const html = await page.text();
    const asked = form(html);
    expect({ status: page.status, html: (page.headers.get('content-type') ?? '').includes('text/html'), choices: asked.choices, posts: asked.action.startsWith('/email/unsubscribe?token='), held: await held(mail.to) }, html.slice(0, 400)).toEqual({
      status: 200,
      html: true,
      choices: ['unsubscribe'],
      posts: true,
      held: false,
    });
    const done = await post(new URL(asked.action, mail.unsubscribe).toString(), 'choice=unsubscribe');
    const said = await done.text();
    expect({ status: done.status, said: /unsubscribed/i.test(said), held: await held(mail.to) }, said.slice(0, 400)).toEqual({ status: 200, said: true, held: true });
  });

  it("a mail app's one-click POST (List-Unsubscribe=One-Click, no session) answers 200 and unsubscribes the address", async () => {
    const mail = await mailed();
    const done = await post(mail.unsubscribe, 'List-Unsubscribe=One-Click');
    expect({ status: done.status, held: await held(mail.to) }).toEqual({ status: 200, held: true });
  });

  it('with its token changed, the button and a one-click POST answer that the link is not valid and unsubscribe nothing', async () => {
    const mail = await mailed();
    const url = new URL(mail.unsubscribe);
    const token = url.searchParams.get('token') ?? '';
    url.searchParams.set('token', `${token.slice(0, -2)}${token.at(-2) === 'A' ? 'B' : 'A'}${token.at(-1) ?? ''}`);
    const pressed = await post(url.toString(), 'choice=unsubscribe');
    const said = await pressed.text();
    const oneClick = await post(url.toString(), 'List-Unsubscribe=One-Click');
    expect({ pressed: pressed.status, notValid: /not valid/i.test(said), oneClick: oneClick.status, held: await held(mail.to) }, said.slice(0, 300)).toEqual({ pressed: 400, notValid: true, oneClick: 400, held: false });
  });
});

describe("a marketing email's preferences link, and subscribing again", () => {
  it('the preferences page unsubscribes from all; asking to subscribe again waits for the confirmation link, whose page subscribes the address again', async () => {
    const mail = await mailed();
    const page = await open(mail.preferences);
    const asked = form(await page.text());
    expect({ status: page.status, choices: asked.choices }, 'a reader who gets its marketing email is offered to unsubscribe').toEqual({ status: 200, choices: ['none'] });
    const none = await post(new URL(asked.action, mail.preferences).toString(), 'choice=none');
    expect({ status: none.status, held: await held(mail.to) }).toEqual({ status: 200, held: true });
    const unsubscribed = await open(mail.preferences);
    const offered = form(await unsubscribed.text());
    expect({ status: unsubscribed.status, choices: offered.choices }, 'an unsubscribed reader is offered to get it again').toEqual({ status: 200, choices: ['all'] });
    const again = await post(new URL(offered.action, mail.preferences).toString(), 'choice=all');
    const said = await again.text();
    expect({ status: again.status, asksToConfirm: /confirm/i.test(said), held: await held(mail.to) }, said.slice(0, 300)).toEqual({ status: 200, asksToConfirm: true, held: true });
    const { rows } = await h.pools.admin.query<{ text: string | null; html: string | null }>(
      "SELECT text, html FROM email_messages WHERE $1 = ANY (to_addresses) AND coalesce(text, html) LIKE '%/email/confirm?token=%' ORDER BY created_at DESC LIMIT 1",
      [mail.to],
    );
    const body = `${rows[0]?.text ?? ''} ${rows[0]?.html ?? ''}`;
    const confirmUrl = /(https:\/\/[^\s"'<>]+\/email\/confirm\?token=[^\s"'<>]+)/.exec(body)?.[1]?.replace(/&amp;/g, '&') ?? '';
    expect(confirmUrl, 'the confirmation email carries its link').not.toBe('');
    const confirmPage = await open(confirmUrl);
    const confirmForm = form(await confirmPage.text());
    expect({ status: confirmPage.status, choices: confirmForm.choices, held: await held(mail.to) }).toEqual({ status: 200, choices: ['confirm'], held: true });
    const confirmed = await post(new URL(confirmForm.action, confirmUrl).toString(), 'choice=confirm');
    expect({ status: confirmed.status, held: await held(mail.to) }).toEqual({ status: 200, held: false });
  });

  it("an unsubscribe link's token on the confirmation page subscribes nothing: the address stays unsubscribed", async () => {
    const mail = await mailed();
    await post(mail.unsubscribe, 'List-Unsubscribe=One-Click');
    expect(await held(mail.to), 'unsubscribed first').toBe(true);
    const token = new URL(mail.unsubscribe).searchParams.get('token') ?? '';
    const confirm = new URL(mail.unsubscribe);
    confirm.pathname = '/email/confirm';
    confirm.searchParams.set('token', token);
    const pressed = await post(confirm.toString(), 'choice=confirm');
    expect({ status: pressed.status, held: await held(mail.to) }).toEqual({ status: 400, held: true });
  });
});
