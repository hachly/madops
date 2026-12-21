// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes, randomUUID } from 'node:crypto';
import type { SendProvider } from '@mados/engine';
import { metaMessaging } from '@mados/networks';
import { Unanswered, createStore, createTwilio, type HttpAnswer, type HttpRequest } from '@mados/twilio';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { createFakeHttp } from '../src/fakes-http.ts';
import { installMetaGraph } from '../src/fakes-meta-graph.ts';
import type { Harness } from '../src/index.ts';
import { ADMIN, SAM_MAILBOX, bootMailSync, connected, ok, poll, rest } from './attack-mail-sync.ts';

let h: Harness;
beforeAll(async () => {
  h = await bootMailSync();
}, 300_000);
afterAll(async () => {
  await h?.close();
});

describe("a send through a User's Gmail whose answer was lost", () => {
  async function samGmail(): Promise<string> {
    const mailbox = await connected(h, 'Sam', 'gmail', SAM_MAILBOX);
    const { rows } = await h.pools.migrator.query<{ credential_ref: string }>('SELECT credential_ref FROM email_mailboxes WHERE id = $1', [mailbox.id]);
    const ref = rows[0]?.credential_ref;
    if (!ref) throw new Error("Sam's mailbox keeps no sign-in");
    return ref;
  }

  async function lostAnswer(provider: SendProvider, account: string): Promise<string> {
    const ref = randomUUID();
    const sent = await provider.send(
      { ref, channel: 'mailbox', purpose: 'informational:conversation', from: SAM_MAILBOX, account, to: 'ada@example.com', subject: 'Your visit', body: 'See you on Thursday at 10.' },
      { timeoutMs: 20_000, mayWrite: () => true },
    );
    expect(sent.status, 'Gmail took it').toBe('sent');
    await h.pools.migrator.query('UPDATE mail_sync.sends SET provider_id = NULL WHERE ref = $1', [ref]);
    return ref;
  }

  it('regression: it is found in Sent by the Message-ID it went with, and only a send never recorded is "not sent"', async () => {
    const provider = h.workerParts.sendProviders['mailbox'];
    if (!provider) throw new Error('no mailbox provider');
    const account = await samGmail();
    const ref = await lostAnswer(provider, account);
    const found = await provider.lookup(ref);
    expect(found !== null && typeof found === 'object' && 'providerId' in found, `found in Sent: ${JSON.stringify(found)}`).toBe(true);
    expect(await provider.lookup(randomUUID()), 'a send never recorded was never written').toBe(false);
    expect(provider.timeoutMs ?? 0, 'the dispatcher gives it time for a token and the send').toBeGreaterThanOrEqual(15_000);
  }, 120_000);

  it('regression: where Gmail gave it a Message-ID of its own it is not known once its wait has passed, never "not sent" and never looked up for ever', async () => {
    const provider = h.workerParts.sendProviders['mailbox'];
    if (!provider) throw new Error('no mailbox provider');
    const account = await samGmail();
    h.fakes.gmail.rewritesMessageIds(true);
    try {
      const ref = await lostAnswer(provider, account);
      expect(await provider.lookup(ref), 'while it may still show').toBeNull();
      await h.pools.migrator.query("UPDATE mail_sync.sends SET created_at = created_at - interval '31 minutes' WHERE ref = $1", [ref]);
      expect(await provider.lookup(ref), 'once its wait has passed').toEqual({ unknown: true });
    } finally {
      h.fakes.gmail.rewritesMessageIds(false);
    }
  }, 120_000);
});

describe("a post's first comment that Facebook took and then failed", () => {
  async function page(): Promise<string> {
    const admin = rest(h, ADMIN);
    const account = h.fakes.socialApis.facebook.account({ name: `Bayside Dental ${randomUUID().slice(0, 6)}` });
    const link = ok<{ signInUrl: string }>(await admin.call('social-accounts.connect', { network: 'facebook' }), 'starting the sign-in');
    const state = new URL(link.signInUrl).searchParams.get('state');
    const connectedPage = ok<{ accounts: { id: string }[] }>(await admin.call('social-accounts.connect', { network: 'facebook', code: account.code, state }), 'connecting the Page');
    const id = connectedPage.accounts[0]?.id;
    if (!id) throw new Error('no Page connected');
    return id;
  }

  for (const [what, answer] of [
    ["Graph's code 2 at a 500", { code: 2, status: 500 }],
    ['a 200 naming no comment', 'no-id'],
  ] as const) {
    it(`regression: after ${what}, the comment is never posted again by the account's reads`, async () => {
      const admin = rest(h, ADMIN);
      const accountId = await page();
      const comment = `Book at baysidedental.example ${randomUUID().slice(0, 8)}`;
      const post = ok<{ id: string }>(await admin.call('social.posts.create', { accountIds: [accountId], text: `Open late on Thursdays ${randomUUID().slice(0, 6)}`, firstComment: comment }), 'drafting the post');
      h.fakes.socialApis.commentsTakenThen(answer);
      try {
        ok(await admin.call('social.posts.publish', { id: post.id }), 'publishing the post');
        const took = () => h.fakes.socialApis.comments.filter((c) => c.text === comment).length;
        await poll(() => Promise.resolve(took() > 0 ? true : null), 'the first comment reaching Facebook');
        for (let read = 0; read < 3; read++) ok(await admin.call('social.posts.sync', { accountId }), 'reading the Page');
        expect(took(), 'Facebook was asked to post the comment once').toBe(1);
      } finally {
        h.fakes.socialApis.commentsTakenThen(null);
      }
    }, 120_000);
  }
});

describe("Twilio's lookup of a text whose answer was lost", () => {
  const PARENT = `AC${'1'.repeat(32)}`;
  const FROM = '+13125550188';
  const TO = '+13125550199';
  const made: { sid: string; body: string; date_created: string }[] = [];
  let next: 'answered' | 'made-then-lost' | 'lost' = 'answered';

  const answer = (status: number, body: unknown): HttpAnswer => ({ status, headers: { 'content-type': 'application/json' }, body: Buffer.from(JSON.stringify(body)) });
  function transport(request: HttpRequest): Promise<HttpAnswer> {
    const url = new URL(request.url);
    if (request.method === 'GET' && url.pathname.endsWith('/Messages.json')) return Promise.resolve(answer(200, { messages: [...made] }));
    if (request.method === 'POST' && url.pathname.endsWith('/Messages.json')) {
      if (request.beforeWrite && !request.beforeWrite()) return Promise.reject(new Error('not written'));
      const body = new URLSearchParams(request.body?.toString('utf8') ?? '').get('Body') ?? '';
      if (next === 'lost') return Promise.reject(new Unanswered('the connection was cut'));
      const message = { sid: `SM${randomUUID().replace(/-/g, '')}`, body, date_created: new Date().toUTCString() };
      made.unshift(message);
      if (next === 'made-then-lost') return Promise.reject(new Unanswered('the connection was cut'));
      return Promise.resolve(answer(201, message));
    }
    return Promise.resolve(answer(404, { code: 20404, message: 'Not found' }));
  }

  it('regression: an identical text sent earlier to the same phone never passes for one that never went, while the one Twilio made for it is found', async () => {
    const twilio = createTwilio({
      settings: { accountSid: PARENT, username: PARENT, password: 'parent-token', isvProfile: null, light: null, noticesEmail: null },
      system: h.pools.migrator,
      hookBase: 'https://hooks.baysidedental.example',
      numbersKey: Buffer.alloc(32, 7),
      monthlyPrice: () => 1_000_000,
      findConnection: () => Promise.resolve(null),
      deliver: () => Promise.resolve(new Response(null, { status: 200 })),
      transport,
    });
    await createStore(h.pools.migrator).keepNumber({ number: FROM, ref: `PN${'2'.repeat(32)}`, numberSid: `PN${'2'.repeat(32)}`, accountSid: PARENT });
    const sms = twilio.sendProviders['sms'];
    if (!sms) throw new Error('no sms provider');
    const text = (ref: string, body = 'Your table is ready.') => sms.send({ ref, channel: 'sms', purpose: 'informational:appointments', from: FROM, to: TO, body }, { timeoutMs: 15_000, mayWrite: () => true });

    next = 'answered';
    const first = randomUUID();
    expect((await text(first)).status).toBe('sent');
    next = 'lost';
    const second = randomUUID();
    expect((await text(second)).status).toBe('uncertain');
    expect(await sms.lookup(second), 'the earlier text is not this one: it never went').toBe(false);
    next = 'made-then-lost';
    const third = randomUUID();
    expect((await text(third)).status).toBe('uncertain');
    expect(await sms.lookup(third)).toEqual({ providerId: made[0]?.sid });
  }, 60_000);
});

describe("a lookup's wait for a receipt, from the latest try", () => {
  it("regression: Meta's lookup waits from the dispatcher's latest try, not from a time it kept of an earlier one", async () => {
    const http = createFakeHttp();
    const graph = installMetaGraph(http);
    const messaging = metaMessaging({ app: graph.app, network: http, system: h.pools.migrator, pinKey: randomBytes(32), onError: () => undefined });
    const ref = randomUUID();
    await messaging.sends.asked(ref, 'facebook', `page-${randomUUID().slice(0, 8)}`);
    await h.pools.migrator.query("UPDATE meta_messaging.sends SET asked_at = asked_at - interval '1 hour' WHERE ref = $1", [ref]);
    expect(await messaging.provider.lookup(ref, { attemptAt: Date.now() }), 'a webhook may still name it').toBeNull();
    expect(await messaging.provider.lookup(ref, { attemptAt: Date.now() - 2 * 3_600_000 }), 'once the wait has passed from the latest try').toBe(false);
  });
});
