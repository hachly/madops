// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { CAST_REPLY_DOMAIN, CAST_SENDER, E, SENDER_TOOLS, businessEvents, funded, mailTo, sender } from '../_support/email.ts';
import { fake } from '../_support/fakes.ts';
import { V, conversationsOf, entriesOf, waitFor, type Message } from '../_support/messaging.ts';
import { ADMIN, BIRCH_ADMIN, C, loadIn, ada, call, done, forbidden, poll, rest, ident } from '../_support/steps.ts';
import { CAST_TOOLS, RUN_TOOLS, W, addTag, chain, email as emailStep, enrolled, enrollmentsOf, key, live, manual, run, stepLog, trigger } from '../_support/workflows.ts';

let n = 0;
const stamp = (text: string) => `${text} ${Date.now().toString(36)}${++n}`;

async function emailAda(h: Harness, expect: Expect) {
  await sender(h, expect);
  const a = await ada(h, expect);
  const mark = fake(h, 'email').sent.length;
  const subject = stamp('Your order');
  const sent = await done(expect, rest(h, 'Sam'), V.Send, { contactId: a.id, channel: 'email', from: CAST_SENDER, subject, body: 'It is ready.' }, 'Sam emails Ada');
  const captured = await poll(async () => mailTo(h, mark, ident(h, 'ada@example.com'))[0] ?? null, 'the email at the fake provider');
  const replyTo = sent.replyTo ?? captured.replyTo ?? '';
  expect.ok(replyTo.endsWith(`@${CAST_REPLY_DOMAIN}`), `its Reply-To is on reply.acme.example (${replyTo})`);
  return { a, sent, subject, replyTo };
}

const accepted = (status: number) => status >= 200 && status < 300;

const ONE = [...SENDER_TOOLS, 'contacts.create', 'conversations.send', 'conversations.list'];

export const uses: BindingFile['uses'] = {
  'email.reply-domain.ac1': [...ONE],
  'email.reply-domain.ac2': [...SENDER_TOOLS],
  'email.reply-domain.ac3': [...ONE],
  'email.reply-domain.ac4': [...ONE],
  'email.reply-domain.ac6': [],
  'email.reply-domain.ac7': [...ONE],
  'email.reply-domain.ac8': [...ONE],
  'email.reply-domain.ac9': [...ONE, 'conversations.search', 'wallet.topups.create'],
  'email.reply-domain.ac10': [...ONE, ...RUN_TOOLS, ...CAST_TOOLS, 'conversations.messages.list'],
  'email.reply-domain.ac11': [...SENDER_TOOLS, 'conversations.messages.get'],
};

export const pending: BindingFile['pending'] = {
  'email.reply-domain.ac5': loadIn('reply-domain.test.ts'),
};

export default {
  'email.reply-domain.ac1': async ({ h, expect }) => {
    const { a, subject, replyTo } = await emailAda(h, expect);
    const since = new Date();
    const body = stamp('Thanks, I will collect it');
    expect.ok(accepted((await fake(h, 'email').receive({ from: ident(h, 'ada@example.com'), to: [replyTo], subject: `Re: ${subject}`, text: body })).status), 'Ada replies');
    const { message } = await waitFor(h, expect, a.id, (m) => m.direction === 'inbound' && m.body.includes(body), 'the reply in her conversation', 60_000);
    expect.equal(message.channel, 'email', 'it threads into Ada\'s conversation as email');
    const events = await poll(async () => {
      const found = await businessEvents(h, 'email.received', since);
      return found.length ? found : null;
    }, 'the inbound email event');
    expect.equal(events.length, 1, 'one inbound email event is emitted');
  },
  'email.reply-domain.ac2': async ({ h, expect }) => {
    await sender(h, expect);
    const since = new Date();
    const to = `orders@${CAST_REPLY_DOMAIN}`;
    const result = await fake(h, 'email').receive({ from: 'someone@example.net', to: [to], subject: stamp('New order'), text: 'Hello' });
    expect.ok(accepted(result.status), `it is accepted (${result.status})`);
    const events = await poll(async () => {
      const found = await businessEvents(h, 'email.received', since);
      return found.length ? found : null;
    }, 'the inbound email event');
    expect.equal(events.length, 1, 'one inbound email event');
    expect.ok(JSON.stringify(events[0]?.data).includes(to), 'and it names orders@reply.acme.example');
  },
  'email.reply-domain.ac11': async ({ h, expect }) => {
    const made = await sender(h, expect);
    const domain = await done(expect, rest(h, ADMIN), E.DomainGet, { domain: made.address.split('@')[1] ?? '' }, 'reading the domain and its senders');
    const forwarding = domain.senders.find((s) => s.address === made.address)?.forwardingAddress;
    expect.equal(forwarding, `hello@${CAST_REPLY_DOMAIN}`, 'the sender shows its forwarding address');
    const since = new Date();
    const subject = stamp('A new question');
    const result = await fake(h, 'email').receive({ from: 'someone@example.net', to: [forwarding ?? ''], subject, text: 'Do you open on Sundays?' });
    expect.ok(accepted(result.status), `the forwarded mail is accepted (${result.status})`);
    const events = await poll(async () => {
      const found = (await businessEvents(h, 'email.received', since)).filter((e) => JSON.stringify(e.data).includes(subject));
      return found.length ? found : null;
    }, 'the inbound email event');
    expect.equal(events.length, 1, 'one inbound email event');
    const data = events[0]?.data as { to?: string; messageId?: string } | undefined;
    expect.equal(data?.to, made.address, 'it names hello@acme.example');
    const message = await done(expect, rest(h, ADMIN), V.MessageGet, { id: data?.messageId ?? '' }, 'reading the message');
    expect.equal([message.direction, message.to[0]], ['inbound', made.address], 'it opens a conversation as mail to hello@acme.example');
  },
  'email.reply-domain.ac3': async ({ h, expect }) => {
    const { a, subject, replyTo } = await emailAda(h, expect);
    const since = new Date();
    const body = stamp('Here is the file');
    const file = { fileName: 'invoice-virus.pdf', contentType: 'application/pdf', contentBase64: Buffer.from('%PDF-1.4 X5O!P%@AP').toString('base64'), infected: true };
    await fake(h, 'email').receive({ from: ident(h, 'ada@example.com'), to: [replyTo], subject: `Re: ${subject}`, text: body, attachments: [file] });
    const { message } = await waitFor(h, expect, a.id, (m) => m.direction === 'inbound' && m.body.includes(body), 'the reply in her conversation', 60_000);
    expect.ok(message.attachments.length === 1 && message.attachments.every((x) => x.blocked && x.fileId === null), 'it shows with the file blocked');
    const events = await businessEvents(h, 'email.received', since);
    expect.ok(!JSON.stringify(events).includes('invoice-virus'), 'no workflow receives the file');
  },
  'email.reply-domain.ac4': async ({ h, expect }) => {
    const { a, subject, replyTo } = await emailAda(h, expect);
    const body = stamp('A reply that must not be half-stored');
    fake(h, 'email').failRawStoreNext();
    const reply = { from: ident(h, 'ada@example.com'), to: [replyTo], subject: `Re: ${subject}`, text: body };
    const first = await fake(h, 'email').receive(reply);
    expect.ok(first.status === 429 || first.status >= 500, `we refuse it with a temporary error, so the sender tries again (${first.status})`);
    const seen = async () => {
      const all: Message[] = [];
      for (const c of await conversationsOf(h, expect, a.id)) all.push(...(await entriesOf(h, expect, c.id)));
      return all.filter((m) => m.body.includes(body));
    };
    expect.equal((await seen()).length, 0, 'nothing is half-stored');
    expect.ok(accepted((await fake(h, 'email').receive(reply)).status), 'the sending server tries again and it is accepted');
    await waitFor(h, expect, a.id, (m) => m.body.includes(body), 'the retried reply', 60_000);
    expect.equal((await seen()).length, 1, 'and it is stored once');
  },
  'email.reply-domain.ac6': async ({ h, expect }) => {
    forbidden(expect, await call(rest(h, 'Sam'), E.ReplySettingsUpdate, { forwardCopyTo: 'owner@acme.example' }), 'a User without manage settings in Email sets a copy address');
  },
  'email.reply-domain.ac7': async ({ h, expect }) => {
    const { subject, replyTo } = await emailAda(h, expect);
    const settings = await done(expect, rest(h, ADMIN), E.ReplySettingsUpdate, { forwardCopyTo: 'owner@acme.example' }, 'copying every reply to owner@acme.example');
    expect.equal(settings.forwardCopyTo, 'owner@acme.example', 'the copy address is set');
    try {
      const mark = fake(h, 'email').sent.length;
      const body = stamp('My reply');
      await fake(h, 'email').receive({ from: ident(h, 'ada@example.com'), to: [replyTo], subject: `Re: ${subject}`, text: body });
      const copy = await poll(async () => mailTo(h, mark, 'owner@acme.example').find((m) => (m.text ?? m.html ?? '').includes(body)) ?? null, 'the copy at owner@acme.example');
      expect.ok(copy !== undefined, 'owner@acme.example also receives Ada\'s reply');
    } finally {
      await done(expect, rest(h, ADMIN), E.ReplySettingsUpdate, { forwardCopyTo: null }, 'turning the copy off again');
    }
  },
  'email.reply-domain.ac8': async ({ h, expect }) => {
    const { a, subject, replyTo } = await emailAda(h, expect);
    const body = stamp('Bob answering for Ada');
    await fake(h, 'email').receive({ from: ident(h, 'bob@example.com'), to: [replyTo], subject: `Re: ${subject}`, text: body });
    const { message } = await waitFor(h, expect, a.id, (m) => m.direction === 'inbound' && m.body.includes(body), "the reply in Ada's conversation", 60_000);
    expect.equal(message.from, ident(h, 'bob@example.com'), 'it shows bob@example.com as its real sender');
  },
  'email.reply-domain.ac9': async ({ h, expect }) => {
    const juniper = rest(h, 'Juniper Admin', 'Juniper');
    await funded(h, expect, 'Juniper');
    const person = await done(expect, juniper, C.ContactCreate, { firstName: 'Jules', email: 'jules@example.com' }, 'a Juniper Contact');
    const subject = stamp('Juniper hello');
    const sent = await done(expect, juniper, V.Send, { contactId: person.id, channel: 'email', subject, body: 'Hello from Juniper' }, 'Juniper emails its Contact from our neutral domain');
    const replyTo = sent.replyTo ?? '';
    expect.ok(replyTo !== '' && !replyTo.endsWith(CAST_REPLY_DOMAIN), `the Reply-To is on our neutral Reply domain (${replyTo})`);
    const body = stamp('Reply for Juniper only');
    await fake(h, 'email').receive({ from: 'jules@example.com', to: [replyTo], subject: `Re: ${subject}`, text: body });
    await poll(async () => {
      for (const c of await conversationsOf(h, expect, person.id, 'Juniper Admin', 'Juniper')) {
        if ((await entriesOf(h, expect, c.id, 'Juniper Admin', 'Juniper')).some((m) => m.body.includes(body))) return true;
      }
      return null;
    }, "the reply in Juniper's conversation", 60_000);
    const hits = await done(expect, rest(h, BIRCH_ADMIN, 'Birch'), V.Search, { q: body }, 'the Admin of Birch searches for it');
    expect.equal(hits.count, 0, 'Birch sees nothing');
  },
  'email.reply-domain.ac10': async ({ h, expect }) => {
    const from = await sender(h, expect);
    const address = `ada.${Date.now().toString(36)}${++n}@example.com`;
    const a = await ada(h, expect, { email: address });
    const replies = await live(h, expect, 'Email replies', chain([trigger(W.TRIGGERS.messageReceived, { channel: 'email' })], [addTag(`replied ${key('r')}`)]));
    const subject = stamp('Welcome to Acme');
    const step = emailStep(subject, 'We are glad you are here.', from.address);
    const welcome = await live(h, expect, 'Welcome series', manual([step]));
    const mark = fake(h, 'email').sent.length;
    const e = await run(h, expect, welcome.id, a.id);
    expect.equal(stepLog(expect, e, step.id, 'the email step').outcome, 'done', "'Welcome series' emails Ada");
    const captured = await poll(async () => mailTo(h, mark, address)[0] ?? null, "the workflow's email at the fake provider");
    const replyTo = captured.replyTo ?? '';
    expect.ok(replyTo.endsWith(`@${CAST_REPLY_DOMAIN}`), `it carries a tracked Reply-To on reply.acme.example (${replyTo})`);
    const sent = await waitFor(h, expect, a.id, (m) => m.direction === 'outbound' && m.subject === subject, "the workflow's email in Ada's conversation");
    const body = stamp('Thanks, see you soon');
    expect.ok(accepted((await fake(h, 'email').receive({ from: address, to: [replyTo], subject: `Re: ${subject}`, text: body })).status), 'Ada replies to the workflow\'s email');
    const back = await waitFor(h, expect, a.id, (m) => m.direction === 'inbound' && m.body.includes(body), 'her reply in Conversations', 60_000);
    expect.equal(back.conversation.id, sent.conversation.id, "the reply threads into the conversation that holds the workflow's email");
    await enrolled(h, expect, replies.id, a.id, "Ada enrolled in 'Email replies' by her reply", undefined, 60_000);
    await new Promise((resolve) => setTimeout(resolve, 3_000));
    expect.equal((await enrollmentsOf(h, expect, replies.id, a.id)).length, 1, 'once');
  },
} satisfies Bindings;
