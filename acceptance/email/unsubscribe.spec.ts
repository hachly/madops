// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { CAST_SENDER, E, MARKETING_TOOLS, SENDER_TOOLS, mailTo, marketingReady, recipient, sender, tokenIn, unsubscribeToken } from '../_support/email.ts';
import * as CS from '../contracts/consent.ts';
import { fake } from '../_support/fakes.ts';
import type { OutboundEmail } from '../_support/fakes-email.ts';
import { V, type Message } from '../_support/messaging.ts';
import { ADMIN, BIRCH_ADMIN, C, ada, call, done, forbidden, mentions, poll, refused, rest, ident } from '../_support/steps.ts';

const TRANSACTIONAL = 'informational:receipts';

async function email(h: Harness, expect: Expect, contactId: string, purpose = 'marketing', who = ADMIN, subAccount = 'Acme', from: string | null = subAccount === 'Acme' ? CAST_SENDER : null): Promise<Message> {
  return done(expect, rest(h, who, subAccount), V.Send, { contactId, channel: 'email', ...(from === null ? {} : { from }), subject: `News ${Date.now()}`, body: 'Our news', purpose }, `${who} emails the Contact (${purpose})`);
}

async function delivered(h: Harness, expect: Expect, contactId: string, address: string): Promise<OutboundEmail> {
  await sender(h, expect);
  await marketingReady(h, expect);
  const mark = fake(h, 'email').sent.length;
  const sent = await email(h, expect, contactId);
  expect.ok(sent.status !== 'blocked', `the marketing email to ${address} goes (${sent.statusDetail ?? ''})`);
  return poll(async () => mailTo(h, mark, address)[0] ?? null, `the email to ${address} at the provider`);
}

function preferencesToken(mail: OutboundEmail): string {
  const url = /https?:\/\/[^\s"'<>]*preferences[^\s"'<>]*/i.exec(`${mail.text ?? ''} ${mail.html ?? ''}`)?.[0];
  if (!url) throw new Error('the email has no preferences link in its footer');
  return tokenIn(url);
}

async function unsubscribed(h: Harness, expect: Expect) {
  const a = await ada(h, expect);
  await sender(h, expect);
  await marketingReady(h, expect);
  const trial = await email(h, expect, a.id);
  if (trial.status === 'blocked') return { a, token: null };
  const mail = await poll(async () => fake(h, 'email').sent.filter((m) => m.to.includes(ident(h, 'ada@example.com'))).at(-1) ?? null, 'the email at the provider');
  await done(expect, recipient(h), E.Unsubscribe, { token: unsubscribeToken(expect, mail) }, 'Ada unsubscribes');
  return { a, token: preferencesToken(mail) };
}

const SEND = [...SENDER_TOOLS, ...MARKETING_TOOLS, 'contacts.create', 'conversations.send'];
const BIRCH_SENDER = 'hello@birch.example';

export const uses: BindingFile['uses'] = {
  'email.unsubscribe.ac1': [...SEND, 'consent.list'],
  'email.unsubscribe.ac2': [...SEND, 'email.send'],
  'email.unsubscribe.ac3': [...SEND],
  'email.unsubscribe.ac4': [...SEND],
  'email.unsubscribe.ac5': [...SEND],
  'email.unsubscribe.ac6': [...SEND],
  'email.unsubscribe.ac7': [...SEND],
  'email.unsubscribe.ac8': [...SEND, 'email.unsubscribe'],
};

export default {
  'email.unsubscribe.ac1': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const mail = await delivered(h, expect, a.id, ident(h, 'ada@example.com'));
    const out = await done(expect, recipient(h), E.Unsubscribe, { token: unsubscribeToken(expect, mail) }, "her mail app posts the one-click unsubscribe");
    expect.equal((await email(h, expect, a.id)).status, 'blocked', 'the next marketing email to Ada is blocked');
    expect.ok((await email(h, expect, a.id, TRANSACTIONAL)).status !== 'blocked', 'transactional email still goes');
    const history = JSON.stringify(await done(expect, rest(h, ADMIN), CS.ConsentList, { contactId: a.id }, "reading Ada's consent history")).toLowerCase();
    expect.ok(/unsubscri|withdr/.test(history), 'her consent history shows the unsubscribe');
    expect.ok(history.includes(out.unsubscribedAt.slice(0, 16).toLowerCase()), 'and its time');
  },
  'email.unsubscribe.ac2': async ({ h, expect }) => {
    const address = `ada.prefs.${Date.now()}@example.com`;
    const a = await ada(h, expect, { email: address });
    const mail = await delivered(h, expect, a.id, address);
    const prefs = await done(expect, recipient(h), E.PreferencesUpdate, { token: preferencesToken(mail), subscribed: ['newsletters'] }, "she keeps only 'Newsletters'");
    expect.equal(prefs.subscribed, ['newsletters'], 'only newsletters are kept');
    const send = (topic: string) =>
      done(expect, rest(h, ADMIN), E.EmailSend, { to: address, contactId: a.id, from: CAST_SENDER, subject: `A ${topic} email`, text: 'Hello', purpose: 'marketing', topic }, `a ${topic} email`);
    expect.ok((await send('newsletters')).status !== 'blocked', 'she gets newsletters');
    expect.equal((await send('offers')).status, 'blocked', 'and no other marketing email from Acme');
  },
  'email.unsubscribe.ac3': async ({ h, expect }) => {
    const { a } = await unsubscribed(h, expect);
    const message = refused(expect, await call(rest(h, ADMIN), E.PreferencesUpdate, { contactId: a.id, subscribed: 'all' }), 'forbidden', 'the Admin subscribes Ada again');
    mentions(expect, message, ['only'], 'it says only Ada can subscribe again');
    expect.equal((await email(h, expect, a.id)).status, 'blocked', 'she stays unsubscribed');
  },
  'email.unsubscribe.ac4': async ({ h, expect }) => {
    const { a, token } = await unsubscribed(h, expect);
    let prefsToken = token;
    if (prefsToken === null) {
      const last = fake(h, 'email').sent.filter((m) => m.to.includes(ident(h, 'ada@example.com')) && /preferences/i.test(`${m.text ?? ''}${m.html ?? ''}`)).at(-1);
      if (!last) throw new Error('no earlier email to Ada with a preferences link');
      prefsToken = preferencesToken(last);
    }
    const mark = fake(h, 'email').sent.length;
    const asked = await done(expect, recipient(h), E.PreferencesUpdate, { token: prefsToken, subscribed: 'all' }, 'she asks to subscribe again');
    expect.ok(asked.pendingConfirmation, 'it waits for her confirmation');
    const confirmation = await poll(async () => mailTo(h, mark, ident(h, 'ada@example.com'))[0] ?? null, 'the confirmation email to ada@example.com');
    expect.equal((await email(h, expect, a.id)).status, 'blocked', 'marketing email does not resume before she confirms');
    const confirmed = await done(expect, recipient(h), E.PreferencesUpdate, { token: tokenIn(`${confirmation.text ?? ''} ${confirmation.html ?? ''}`), confirm: true }, 'she confirms');
    expect.ok(!confirmed.pendingConfirmation, 'the request is confirmed');
    expect.ok((await email(h, expect, a.id)).status !== 'blocked', 'marketing email resumes');
  },
  'email.unsubscribe.ac5': async ({ h, expect }) => {
    const address = `ada.link.${Date.now()}@example.com`;
    const a = await ada(h, expect, { email: address });
    const mail = await delivered(h, expect, a.id, address);
    const token = unsubscribeToken(expect, mail);
    const changed = `${token.slice(0, -2)}${token.endsWith('aa') ? 'bb' : 'aa'}`;
    const message = refused(expect, await call(recipient(h), E.Unsubscribe, { token: changed }), 'invalid_input', 'someone opens a link whose signature was changed', 'token');
    mentions(expect, message, ['not valid', 'again from the email'], 'it says the link is not valid and to open it again from the email');
    expect.ok((await email(h, expect, a.id)).status !== 'blocked', 'nothing changes: marketing email still goes');
  },
  'email.unsubscribe.ac6': async ({ h, expect }) => {
    await unsubscribed(h, expect);
    const birch = rest(h, BIRCH_ADMIN, 'Birch');
    const person = await done(expect, birch, C.ContactCreate, { firstName: 'Ada', email: ident(h, 'ada@example.com') }, 'a Birch Contact with ada@example.com');
    const own = await sender(h, expect, BIRCH_SENDER, 'Birch');
    await marketingReady(h, expect, 'Birch');
    const sent = await email(h, expect, person.id, 'marketing', BIRCH_ADMIN, 'Birch', own.address);
    expect.ok(sent.status !== 'blocked', `it goes, because the unsubscribe belongs to Acme's Sending business (${sent.statusDetail ?? ''})`);
  },
  'email.unsubscribe.ac7': async ({ h, expect }) => {
    const { a } = await unsubscribed(h, expect);
    const assistant = h.assistant('Sam', { subAccount: 'Acme' }).driver('mcp');
    forbidden(expect, await call(assistant, E.PreferencesUpdate, { contactId: a.id, subscribed: 'all' }), 'the assistant marks Ada subscribed again');
    expect.equal((await email(h, expect, a.id)).status, 'blocked', 'she stays unsubscribed');
  },

  'email.unsubscribe.ac8': async ({ h, expect }) => {
    const address = `ada.${Date.now().toString(36)}@example.com`;
    const a = await ada(h, expect, { email: address });
    const mail = await delivered(h, expect, a.id, address);
    if (!h.engine) throw new Error('the harness has no clock to move');
    await h.engine.advance(40 * 86_400_000);
    await done(expect, recipient(h), E.Unsubscribe, { token: unsubscribeToken(expect, mail) }, 'Ada clicks the unsubscribe link 40 days later');
    expect.equal((await email(h, expect, a.id)).status, 'blocked', 'the unsubscribe still works: her next marketing email is blocked');
  },
} satisfies Bindings;
