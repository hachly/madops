// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { CAST_CHANNEL_TOOLS, castAccount } from '../_support/channels.ts';
import { fake } from '../_support/fakes.ts';
import { USER, without } from '../_support/messaging.ts';
import { attentionLacks, attentionMentions } from '../_support/money.ts';
import { CALL_TOOLS, P, UNDO, callEntry, carried, ringIn, withNumber } from '../_support/phone.ts';
import { OWNER, ada, call, done, forbidden, mentions, refused, rest, userId, withRole, ident } from '../_support/steps.ts';
import { withEmptyWallet } from '../_support/wallet.ts';

const WHATSAPP = '+12025550102';

async function whatsapp(h: Harness, expect: Expect) {
  const account = await castAccount(h, expect, 'Acme WhatsApp');
  await h.engine?.settle();
  return account;
}

async function answered(h: Harness, expect: Expect, contact: { id: string; phone: string | null }) {
  const rung = await ringIn(h, expect, contact, 'Acme WhatsApp', { channel: 'whatsapp', toNumber: WHATSAPP });
  await done(expect, rest(h, USER), P.CallAnswer, { id: rung.callId }, 'Sam answers in the web softphone');
  return rung;
}

const TOOLS = [...CAST_CHANNEL_TOOLS, ...CALL_TOOLS, 'contacts.create'];

export const uses: BindingFile['uses'] = {
  'conversations.whatsapp.calls.ac1': TOOLS,
  'conversations.whatsapp.calls.ac2': TOOLS,
  'conversations.whatsapp.calls.ac3': TOOLS,
  'conversations.whatsapp.calls.ac4': [...TOOLS, 'phone-numbers.update', ...UNDO],
  'conversations.whatsapp.calls.ac5': [...TOOLS, 'phone-numbers.update', ...UNDO, 'calls.recording.get'],
  'conversations.whatsapp.calls.ac6': [...TOOLS, 'needs-attention.list'],
};


export default {
  'conversations.whatsapp.calls.ac6': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const account = await whatsapp(h, expect);
    fake(h, 'voice').whatsAppCallPermission(ident(h, '+12025550143'), WHATSAPP, true);
    const mark = fake(h, 'voice').calls.length;
    await withEmptyWallet(h, async () => {
      const placed = await done(expect, rest(h, USER), P.CallStart, { contactId: a.id, channel: 'whatsapp', channelAccountId: account.id }, "calling Ada on WhatsApp with Acme's Wallet empty");
      expect.equal({ status: placed.status, reason: placed.blockedReason }, { status: 'blocked', reason: 'wallet-empty' }, 'the call does not start: it is blocked as the Wallet is empty');
      mentions(expect, placed.statusDetail ?? '', ['wallet'], 'it says the Wallet cannot cover a call block');
      expect.equal(fake(h, 'voice').calls.length, mark, 'no call reaches the carrier');
      await attentionMentions(expect, h, OWNER, ['wallet'], "the Owner's Needs attention says the Wallet is empty", 'Acme');
      await attentionLacks(expect, h, USER, ['wallet'], "Sam, who cannot top up, gets no Wallet item in his Needs attention", 'Acme');
    });
  },
  'conversations.whatsapp.calls.ac1': async ({ h, expect }) => {
    const a = await ada(h, expect);
    await whatsapp(h, expect);
    const { carrierId, callId } = await answered(h, expect, a);
    await fake(h, 'voice').talk(carrierId, 120);
    await fake(h, 'voice').hangup(carrierId);
    const entry = await callEntry(h, expect, a.id, (m) => m.call?.callId === callId && m.call.durationSeconds === 120, "the call in Ada's conversation");
    expect.equal({ channel: entry.channel, by: entry.call?.answeredBy, direction: entry.call?.direction }, { channel: 'whatsapp', by: userId(h, USER), direction: 'inbound' }, 'an answered WhatsApp call of 2 minutes, answered by Sam');
  },
  'conversations.whatsapp.calls.ac2': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const account = await whatsapp(h, expect);
    fake(h, 'voice').whatsAppCallPermission(ident(h, '+12025550143'), WHATSAPP, false);
    const mark = fake(h, 'voice').calls.length;
    const message = refused(expect, await call(rest(h, USER), P.CallStart, { contactId: a.id, channel: 'whatsapp', channelAccountId: account.id }), 'invalid_input', 'calling Ada on WhatsApp without her call permission', 'channelAccountId');
    mentions(expect, message, ['allow', 'permission'], 'the error says Ada must allow calls first and offers the permission request');
    expect.equal(fake(h, 'voice').calls.length, mark, 'no call starts');
    await done(expect, rest(h, USER), P.CallStart, { contactId: a.id, channel: 'whatsapp', channelAccountId: account.id, requestPermission: true }, 'sending the permission request instead');
  },
  'conversations.whatsapp.calls.ac3': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const account = await whatsapp(h, expect);
    fake(h, 'voice').whatsAppCallPermission(ident(h, '+12025550143'), WHATSAPP, true);
    const mark = fake(h, 'voice').calls.length;
    await withRole(h, USER, without('conversations', ['send']), async () => {
      forbidden(expect, await call(rest(h, USER), P.CallStart, { contactId: a.id, channel: 'whatsapp', channelAccountId: account.id }), 'calling on WhatsApp without send in Conversations');
    });
    expect.equal(fake(h, 'voice').calls.length, mark, 'no call starts');
  },
  'conversations.whatsapp.calls.ac4': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const account = await whatsapp(h, expect);
    await withNumber(h, expect, account.id, { recording: { record: true } }, async () => {
      const { carrierId, callId } = await answered(h, expect, a);
      expect.equal(carried(h, carrierId).heard[0], 'notice', 'the notice plays before anything is recorded');
      await fake(h, 'voice').talk(carrierId, 60);
      await fake(h, 'voice').hangup(carrierId);
      await callEntry(h, expect, a.id, (m) => m.call?.callId === callId && m.call.recording, "the recording in Ada's conversation");
    });
  },
  'conversations.whatsapp.calls.ac5': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const account = await whatsapp(h, expect);
    await withNumber(h, expect, account.id, { recording: { record: true, transcribe: true } }, async () => {
      const { carrierId, callId } = await answered(h, expect, a);
      await fake(h, 'voice').talk(carrierId, 45);
      await fake(h, 'voice').say(carrierId, 'contact', 'Please stop recording.');
      const stopped = await done(expect, rest(h, USER), P.RecordingStop, { id: callId }, 'Sam taps stop recording');
      expect.ok(stopped.recording.state === 'stopped' && stopped.transcription.state !== 'pending', 'recording and transcription stop for the rest of the call');
      await fake(h, 'voice').talk(carrierId, 45);
      await fake(h, 'voice').hangup(carrierId);
      const audio = await done(expect, rest(h, USER), P.RecordingGet, { callId }, 'reading the recording');
      expect.equal(audio.stoppedAtSecond, 45, 'the saved recording ends at that moment');
    });
  },
} satisfies Bindings;
