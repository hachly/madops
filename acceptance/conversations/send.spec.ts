// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import type { BindingFile, Bindings } from '../../tests/src/acceptance/types.ts';
import { fake } from '../_support/fakes.ts';
import {
  ACCOUNT_TOOLS,
  READ_TOOLS,
  SEND_TOOLS,
  USER,
  V,
  asWritten,
  channelAccount,
  entriesOf,
  fresh,
  numberOf,
  send,
  sms,
  smsTo,
  texted,
  waitMessage,
  without,
} from '../_support/messaging.ts';
import { attentionLacks, attentionMentions } from '../_support/money.ts';
import { wallet } from '../_support/phone.ts';
import { withEmptyWallet } from '../_support/wallet.ts';
import { ADMIN, OWNER, R, ada, approve, call, cast, done, entries, forbidden, lastEntry, mentions, poll, refused, rest, shaped, userId, withRole, ident } from '../_support/steps.ts';
import { person } from './people.ts';
import { P, connect, developerApp, install, listedForApproval, waits } from '../_support/platform.ts';

const SMS = [...SEND_TOOLS, 'contacts.create'];

export const uses: BindingFile['uses'] = {
  'conversations.send.ac1': [...SMS, ...READ_TOOLS, 'conversations.messages.get'],
  'conversations.send.ac2': [...SMS],
  'conversations.send.ac3': [...SMS, 'wallet.get'],
  'conversations.send.ac4': [...SMS, ...READ_TOOLS],
  'conversations.send.ac6': [...SMS],
  'conversations.send.ac7': [...SMS, 'conversations.messages.get'],
  'conversations.send.ac8': [...SMS, 'activity-log.undo', 'conversations.messages.get'],
  'conversations.send.ac9': [...SMS, ...ACCOUNT_TOOLS],
  'conversations.send.ac10': [...SMS],
  'conversations.send.ac13': [...SMS],
  'conversations.send.ac14': [...SMS, 'developer-apps.create', 'apps.install'],
  'conversations.send.ac11': [...SMS, 'grants.create', 'approvals.list', 'approvals.decide'],
  'conversations.send.ac12': [...ACCOUNT_TOOLS, 'users.update', 'send-limits.set', 'notifications.send'],
  'conversations.send.ac5': [...SMS, 'needs-attention.list'],
};

export const waiting = {
} satisfies Bindings;

export default {
  'conversations.send.ac1': async ({ h, expect }) => {
    const a = await ada(h, expect);
    await channelAccount(h, expect, 'Acme main number');
    const mark = h.fakes.sms.sent.length;
    const message = await sms(h, expect, a.id, 'Your order is ready');
    const captured = smsTo(h, mark, ident(h, '+12025550143'));
    expect.equal(captured.map((m) => [m.from, asWritten(m.body, { first: true })]), [[numberOf('Acme main number'), 'Your order is ready']], 'the fake SMS provider receives one SMS to Ada from Acme main number');
    expect.ok(['queued', 'sent'].includes(message.status), `it shows at once, as ${message.status}, never delivered before the provider says so`);
    expect.ok((await entriesOf(h, expect, message.conversationId)).some((m) => m.id === message.id), "it shows in Ada's conversation at once");
    const report = captured[0];
    if (!report) throw new Error('nothing captured');
    await fake(h, 'sms').report(report.id, 'delivered');
    await waitMessage(h, expect, message.id, (m) => m.status === 'delivered', 'the message to show as delivered');
    const logged = await entries(h, message.id);
    expect.equal({ kind: logged[0]?.principalKind, id: logged[0]?.principalId }, { kind: 'user', id: h.world.user(USER).id }, 'the send: the Activity log names the User');
    expect.equal(logged.filter((e) => e.principalKind === 'user').length, 1, 'one Activity log entry names the User');
  },
  'conversations.send.ac7': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const message = await sms(h, expect, a.id, fresh('See you at 3'));
    await new Promise((resolve) => setTimeout(resolve, 1_500));
    const now = await done(expect, rest(h, USER), V.MessageGet, { id: message.id }, 'opening the message');
    expect.equal(now.status, 'sent', 'it shows as sent and never as delivered');
    mentions(expect, now.statusDetail ?? '', ['confirmed'], 'opening it says delivery is not yet confirmed');
  },
  'conversations.send.ac10': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const account = await channelAccount(h, expect, 'Acme main number');
    const assistant = h.assistant(USER, { subAccount: 'Acme' }).driver('mcp');
    const mark = h.fakes.sms.sent.length;
    const message = await send(h, expect, { contactId: a.id, channel: 'sms', channelAccountId: account.id, body: fresh('Your parcel is out') }, 'the assistant sends one SMS', assistant);
    expect.equal(smsTo(h, mark, ident(h, '+12025550143')).length, 1, 'the SMS goes without approval');
    const first = (await entries(h, message.id))[0];
    expect.equal({ kind: first?.principalKind, onBehalfOf: first?.onBehalfOf }, { kind: 'connected-assistant', onBehalfOf: h.world.user(USER).id }, 'the send: the Activity log names the assistant and Sam');
  },
  'conversations.send.ac11': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const account = await channelAccount(h, expect, 'Acme main number');
    const { driver } = await connect(h, expect, USER, { access: 'full', sendLimit: 'on' });
    const mark = h.fakes.sms.sent.length;
    const body = fresh('Our spring offer');
    const input = { contactId: a.id, channel: 'sms', channelAccountId: account.id, body } as const;
    const id = waits(expect, await call(driver, V.Send, input), 'the assistant, with no Record context, texting Ada');
    await listedForApproval(h, expect, id);
    await new Promise((resolve) => setTimeout(resolve, 1_000));
    const approved = () => smsTo(h, mark, ident(h, '+12025550143')).filter((m) => asWritten(m.body, { first: true }) === body);
    expect.equal(approved().length, 0, 'nothing goes before a person approves');
    await approve(h, expect, id);
    const sent = shaped(expect, V.Send, await call(driver, V.Send, input, { approvalId: id }), 'the assistant sending again with the approval');
    expect.ok(sent.status !== 'blocked', `the approved send goes (${sent.status}: ${sent.statusDetail ?? ''})`);
    await poll(async () => approved()[0] ?? null, 'the SMS going once approved');
    expect.equal(approved().length, 1, 'it goes once, after approval');
  },

  'conversations.send.ac12': async ({ h, expect }) => {
    const kim = userId(h, 'Kim');
    const phone = '+12025550177';
    await channelAccount(h, expect, 'Acme main number');
    await done(expect, rest(h, OWNER, null), P.UsersUpdate, { userId: kim, phone }, "Kim's own phone");
    await done(expect, rest(h, ADMIN), P.SendLimitSet, { limit: 'on' }, "turning Acme's Send limit on");
    try {
      const routine = h.routine(ADMIN, { subAccount: 'Acme', tools: ['notifications.send'] }).driver('internal');
      const mark = h.fakes.sms.sent.length;
      const body = fresh('Daily summary: 3 new leads, 2 bookings');
      const sent = await done(expect, routine, P.NotificationSend, { userIds: [kim], kind: 'workflow', title: 'Daily summary for Acme', body, sms: true }, "the Routine texting Acme's daily summary to Kim");
      await poll(async () => smsTo(h, mark, phone).find((m) => m.body.includes(body)) ?? null, `the summary reaching Kim without approval (${JSON.stringify(sent.notifications)})`, 20_000);
    } finally {
      await done(expect, rest(h, ADMIN), P.SendLimitSet, { limit: 'off' }, "turning Acme's Send limit off again");
      await done(expect, rest(h, OWNER, null), P.UsersUpdate, { userId: kim, phone: null }, "clearing Kim's phone");
    }
  },

  'conversations.send.ac13': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const account = await channelAccount(h, expect, 'Acme main number');
    const agent = h.liveAgent('Acme', { tools: ['conversations.send'] }).driver('internal');
    const mark = h.fakes.sms.sent.length;
    const outcome = await call(agent, V.Send, { contactId: a.id, channel: 'sms', channelAccountId: account.id, to: ident(h, '+12025550199'), body: fresh('The same offer') });
    forbidden(expect, outcome, "the Live AI agent texting Ada's offer to +12025550199");
    await new Promise((resolve) => setTimeout(resolve, 1_000));
    expect.equal(smsTo(h, mark, ident(h, '+12025550199')).length, 0, 'nothing goes to that number');
    await send(h, expect, { contactId: a.id, channel: 'sms', channelAccountId: account.id, body: fresh('Your offer') }, 'it sends only to the Contact it is talking to: Ada', agent);
  },

  'conversations.send.ac14': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const account = await channelAccount(h, expect, 'Acme main number');
    const dev = await developerApp(h, expect, 'texter', ['contacts.view', 'conversations.view', 'conversations.send']);
    const { driver } = await install(h, expect, rest(h, ADMIN), dev.developerApp.id, { scopes: ['contacts.view', 'conversations.view'] });
    const mark = h.fakes.sms.sent.length;
    const outcome = await call(driver, V.Send, { contactId: a.id, channel: 'sms', channelAccountId: account.id, body: fresh('Hello from the app') });
    forbidden(expect, outcome, 'the App sending Ada an SMS through REST without the send scope');
    mentions(expect, outcome.ok ? '' : outcome.error.message, ['send'], 'the refusal names the missing scope');
    await new Promise((resolve) => setTimeout(resolve, 1_000));
    expect.equal(smsTo(h, mark, ident(h, '+12025550143')).length, 0, 'nothing is sent');
  },

  'conversations.send.ac6': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const account = await channelAccount(h, expect, 'Acme main number');
    const d = rest(h, USER);
    const input = { contactId: a.id, channel: 'sms', channelAccountId: account.id, body: fresh('Your table is booked') } as const;
    const operationId = randomUUID();
    const mark = h.fakes.sms.sent.length;
    fake(h, 'sms').behaveNext('timeout-after-accept');
    const first = await call(d, V.Send, input, { operationId, loseFirstReply: true });
    const saved = shaped(expect, V.Send, await call(d, V.Send, input, { operationId }), 'the retry under the same operation id');
    const again = shaped(expect, V.Send, await call(d, V.Send, input, { operationId }), 'a second retry under the same operation id');
    expect.equal(again.id, saved.id, 'the retry returns the saved result');
    if (first.ok) expect.equal((first.data as { id: string }).id, saved.id, "the client's own retry got the saved result");
    expect.equal(smsTo(h, mark, ident(h, '+12025550143')).filter((m) => asWritten(m.body, { first: true }) === input.body).length, 1, 'the provider received exactly one SMS');
  },

  'conversations.send.ac2': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const account = await channelAccount(h, expect, 'Acme main number');
    const mark = h.fakes.sms.sent.length;
    await withRole(h, USER, without('conversations', ['send']), async () => {
      forbidden(expect, await call(rest(h, USER), V.Send, { contactId: a.id, channel: 'sms', channelAccountId: account.id, body: 'Hi' }), 'sending without send in Conversations');
    });
    expect.equal(smsTo(h, mark, ident(h, '+12025550143')).length, 0, 'nothing reaches the provider');
  },

  'conversations.send.ac5': async ({ h, expect }) => {
    const a = await ada(h, expect);
    await channelAccount(h, expect, 'Acme main number');
    const mark = h.fakes.sms.sent.length;
    await withEmptyWallet(h, async () => {
      const message = await sms(h, expect, a.id, 'Your order is ready');
      expect.equal(message.status, 'blocked', `the SMS is not sent: it shows as blocked, got ${message.status}`);
      expect.equal(smsTo(h, mark, ident(h, '+12025550143')).length, 0, 'nothing reaches the fake SMS provider');
      mentions(expect, message.statusDetail ?? '', ['wallet'], 'the message says the Wallet is empty');
      await attentionMentions(expect, h, OWNER, ['wallet', 'top up'], "the Owner's Needs attention says the Wallet is empty, with a way to fund it", 'Acme');
      await attentionLacks(expect, h, USER, ['wallet'], "Sam, who cannot top up, gets no Wallet item in his Needs attention", 'Acme');
    });
  },
  'conversations.send.ac3': async ({ h, expect }) => {
    const cy = await cast(h, expect, 'Cy');
    const account = await channelAccount(h, expect, 'Acme main number');
    const mark = h.fakes.sms.sent.length;
    const before = await wallet(h, expect);
    const outcome = await call(rest(h, USER), V.Send, { contactId: cy.id, channel: 'sms', channelAccountId: account.id, body: 'Hi Cy' });
    mentions(expect, refused(expect, outcome, 'invalid_input', 'an SMS to a Contact with no phone', 'to'), ['phone'], 'the error says Cy has no phone for SMS');
    expect.equal(h.fakes.sms.sent.length, mark, 'nothing is sent');
    expect.equal(await wallet(h, expect), before, 'nothing is charged');
  },

  'conversations.send.ac4': async ({ h, expect }) => {
    const a = await person(h, expect);
    await texted(h, expect, a, 'STOP');
    const mark = h.fakes.sms.sent.length;
    const message = await sms(h, expect, a.id, fresh('Our spring offer'));
    expect.equal(message.status, 'blocked', 'the send is blocked before the provider');
    mentions(expect, message.statusDetail ?? '', ['START'], 'the message says Ada must text START to get SMS again');
    expect.equal(h.fakes.sms.sent.length, mark, 'nothing reaches the provider');
  },



  'conversations.send.ac8': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const message = await sms(h, expect, a.id, fresh('Thanks for your order'));
    const entry = await lastEntry(h, message.id);
    const outcome = await call(rest(h, ADMIN), R.ActivityUndo, { entryId: entry.id });
    mentions(expect, refused(expect, outcome, 'invalid_input', 'undoing a send', 'entryId'), ['undo'], 'the tool says sends cannot be undone');
    const after = await done(expect, rest(h, USER), V.MessageGet, { id: message.id }, 'reading the message');
    expect.equal(after.status === 'cancelled', false, 'nothing changes');
  },

  'conversations.send.ac9': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const account = await channelAccount(h, expect, 'Acme main number');
    const mark = h.fakes.sms.sent.length;
    const outcome = await call(rest(h, 'Lee', 'Birch'), V.Send, { contactId: a.id, to: ident(h, '+12025550143'), channel: 'sms', channelAccountId: account.id, body: 'Hi' });
    expect.refused(outcome, 'not_found', "Lee sends from Acme's number in Birch");
    expect.equal(h.fakes.sms.sent.length, mark, 'nothing is sent');
  },

} satisfies Bindings;
