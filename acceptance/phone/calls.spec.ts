// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { BindingFile, Bindings } from '../../tests/src/acceptance/types.ts';
import { fake, since } from '../_support/fakes.ts';
import { ACCOUNT_TOOLS, LEE, USER, channelAccount, without } from '../_support/messaging.ts';
import { CALL_TOOLS, P, READ_MONEY, callEntry, callOut, charged, talk, wallet } from '../_support/phone.ts';
import { attentionLacks, attentionMentions } from '../_support/money.ts';
import { OWNER, ada, call, done, forbidden, mentions, refused, rest, userId, withRole, ident } from '../_support/steps.ts';
import { withEmptyWallet } from '../_support/wallet.ts';

const TOOLS = [...ACCOUNT_TOOLS, ...CALL_TOOLS, 'contacts.create'];

export const uses: BindingFile['uses'] = {
  'phone.call.outbound.ac1': [...TOOLS, ...READ_MONEY],
  'phone.call.outbound.ac2': TOOLS,
  'phone.call.outbound.ac5': TOOLS,
  'phone.call.outbound.ac6': TOOLS,
  'phone.call.outbound.ac3': [...TOOLS, 'needs-attention.list'],
  'phone.call.outbound.ac4': [...TOOLS, 'calls.list'],
};

const MINUTE = 60_000;

export default {
  'phone.call.outbound.ac1': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const main = await channelAccount(h, expect, 'Acme main number');
    const before = await wallet(h, expect, null);
    const { call: placed } = await talk(h, expect, { contactId: a.id, channelAccountId: main.id }, 180, 'Sam calls Ada');
    const entry = await callEntry(h, expect, a.id, (m) => m.call?.callId === placed.id && m.call.durationSeconds === 180, "the call in Ada's conversation");
    expect.equal(entry.call?.direction, 'outbound', 'an outbound call');
    expect.equal(entry.author?.id, userId(h, USER), 'by Sam');
    await charged(h, expect, before, 'the Wallet charged for 3 minutes', null);
  },
  'phone.call.outbound.ac2': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const main = await channelAccount(h, expect, 'Acme main number');
    const mark = fake(h, 'voice').calls.length;
    await withRole(h, USER, without('conversations', ['send']), async () => {
      forbidden(expect, await call(rest(h, USER), P.CallStart, { contactId: a.id, channelAccountId: main.id }), 'calling without send in Conversations');
    });
    expect.equal(fake(h, 'voice').calls.length, mark, 'nothing is dialled');
  },
  'phone.call.outbound.ac3': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const main = await channelAccount(h, expect, 'Acme main number');
    const mark = fake(h, 'voice').calls.length;
    await withEmptyWallet(h, async () => {
      const placed = await done(expect, rest(h, USER), P.CallStart, { contactId: a.id, channelAccountId: main.id }, "Sam calls Ada with Acme's Wallet unable to cover the first block");
      expect.equal({ status: placed.status, reason: placed.blockedReason }, { status: 'blocked', reason: 'wallet-empty' }, 'the call does not start: it is blocked as the Wallet is empty');
      expect.equal(fake(h, 'voice').calls.length, mark, 'nothing is dialled');
      await attentionMentions(expect, h, OWNER, ['wallet', 'top up'], "the Owner's Needs attention says the Wallet is empty, with a way to fund it", 'Acme');
      await attentionLacks(expect, h, USER, ['wallet'], "Sam, who cannot top up, gets no Wallet item in his Needs attention", 'Acme');
    });
  },
  'phone.call.outbound.ac5': async ({ h, expect }) => {
    await channelAccount(h, expect, 'Acme main number');
    const mark = fake(h, 'voice').calls.length;
    const message = refused(expect, await call(rest(h, USER), P.CallStart, { to: '+252612345678' }), 'invalid_input', 'calling a high-risk destination that is off', 'to');
    mentions(expect, message, ['Admin'], 'the error says the destination is off and an Admin can turn it on');
    expect.equal(since(fake(h, 'voice').calls, mark).length, 0, 'nothing is dialled');
  },
  'phone.call.outbound.ac6': async ({ h, expect }) => {
    const main = await channelAccount(h, expect, 'Acme main number');
    const mark = fake(h, 'voice').calls.length;
    refused(expect, await call(rest(h, LEE, 'Birch'), P.CallStart, { to: ident(h, '+12025550143'), channelAccountId: main.id }), 'not_found', 'Lee calls from Acme main number');
    expect.equal(fake(h, 'voice').calls.length, mark, 'nothing is dialled');
  },
  'phone.call.outbound.ac4': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const main = await channelAccount(h, expect, 'Acme main number');
    const { call: placed, carrierId } = await callOut(h, expect, { contactId: a.id, channelAccountId: main.id }, 'Sam calls Ada');
    if (!carrierId) throw new Error(`the call was blocked: ${placed.statusDetail ?? placed.blockedReason ?? ''}`);
    await fake(h, 'voice').answer(carrierId);
    await h.clock.advance(5 * MINUTE + 10_000);
    await withEmptyWallet(h, async () => {
      await h.clock.advance(5 * MINUTE);
      const carried = fake(h, 'voice').calls.find((c) => c.id === carrierId);
      expect.ok(carried?.heard.includes('warning-tone'), `a warning tone plays: ${JSON.stringify(carried?.heard ?? null)}`);
      const ended = (await done(expect, rest(h, USER), P.CallList, { contactId: a.id, direction: 'outbound', limit: 20 }, "Sam's calls with Ada")).calls.find((c) => c.id === placed.id);
      expect.equal(
        { status: ended?.status, seconds: ended?.durationSeconds, detail: ended?.statusDetail },
        { status: 'completed', seconds: 600, detail: 'The call ended: the Wallet could not cover more minutes.' },
        'the call ends when the next block cannot be reserved, at the end of the two it held',
      );
    });
  },
} satisfies Bindings;
