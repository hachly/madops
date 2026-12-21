// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { fake } from '../_support/fakes.ts';
import { ACCOUNT_TOOLS, USER, channelAccount, conversationsOf, numberOf, viewOnly } from '../_support/messaging.ts';
import { CALL_TOOLS, P, callEntry, carried, ringIn } from '../_support/phone.ts';
import { VOICE_TOOLS, adminOf, voiceAgent } from '../_support/live-agents.ts';
import * as AI from '../contracts/ai.ts';
import * as WT from '../contracts/wallet.ts';
import { ADMIN, C, OWNER, call, done, forbidden, mentions, refused, rest, undoLast, withRole } from '../_support/steps.ts';

const PEST = '+12025550166';
const MAIN = 'Acme main number';

async function holders(h: Harness, expect: Expect, phone: string): Promise<string[]> {
  return (await done(expect, rest(h, OWNER), C.ContactList, { filter: { field: 'phone', op: 'is', value: phone } }, 'finding Contacts by phone')).contacts.map((c) => c.id);
}

async function rings(h: Harness, from: string): Promise<string> {
  const rung = await fake(h, 'voice').ring({ from, to: numberOf(MAIN) });
  return carried(h, rung.externalId).outcome;
}

const TOOLS = [...ACCOUNT_TOOLS, ...CALL_TOOLS, 'contacts.list'];

export const uses: BindingFile['uses'] = {
  'phone.block-list.ac6': [...TOOLS, ...VOICE_TOOLS, 'wallet.usage.list'],
  'phone.block-list.ac1': [...TOOLS, 'notifications.list'],
  'phone.block-list.ac2': [...TOOLS, 'contacts.create'],
  'phone.block-list.ac3': ACCOUNT_TOOLS,
  'phone.block-list.ac4': ACCOUNT_TOOLS,
  'phone.block-list.ac5': [...TOOLS, 'activity-log.undo'],
};

export const pending: BindingFile['pending'] = {
};

export default {
  'phone.block-list.ac1': async ({ h, expect }) => {
    await channelAccount(h, expect, MAIN);
    const block = await done(expect, rest(h, USER), P.BlockCreate, { number: PEST }, 'blocking +12025550166');
    try {
      const before = expect.done<{ notifications: { count: number }[] }>(await rest(h, USER).call('notifications.list', {}), 'reading Notifications').notifications.reduce((sum, n) => sum + n.count, 0);
      expect.equal(await rings(h, PEST), 'rejected', 'its next call is rejected');
      await fake(h, 'sms').receive({ from: PEST, to: numberOf(MAIN), body: 'Call me back!!' });
      await new Promise((resolve) => setTimeout(resolve, 1000));
      for (const id of await holders(h, expect, PEST)) {
        expect.ok(!(await conversationsOf(h, expect, id)).some((c) => c.lastMessage?.body === 'Call me back!!'), 'its next text never reaches the inbox');
      }
      const after = expect.done<{ notifications: { count: number }[] }>(await rest(h, USER).call('notifications.list', {}), 'reading Notifications again').notifications.reduce((sum, n) => sum + n.count, 0);
      expect.equal(after, before, 'with no Notification');
    } finally {
      await done(expect, rest(h, USER), P.BlockDelete, { id: block.id }, 'lifting the block');
    }
  },
  'phone.block-list.ac2': async ({ h, expect }) => {
    await channelAccount(h, expect, MAIN);
    const caller = await done(expect, rest(h, OWNER), C.ContactCreate, { firstName: 'Riley', phone: '+12025550167' }, 'adding a caller');
    await done(expect, rest(h, ADMIN), P.SettingsUpdate, { likelySpam: 'voicemail' }, 'sending likely-spam calls to voicemail');
    try {
      const { carrierId, callId } = await ringIn(h, expect, { id: caller.id, phone: '+12025550167' }, MAIN, { spam: true });
      expect.ok(carried(h, carrierId).heard.includes('voicemail-greeting'), 'the call goes to voicemail');
      await callEntry(h, expect, caller.id, (m) => m.call?.callId === callId && m.call.spam, 'its entry to show the spam label');
    } finally {
      await done(expect, rest(h, ADMIN), P.SettingsUpdate, { likelySpam: 'ring' }, 'letting likely-spam calls ring again');
    }
  },
  'phone.block-list.ac3': async ({ h, expect }) => {
    await withRole(h, USER, viewOnly('conversations'), async () => {
      forbidden(expect, await call(rest(h, USER), P.BlockCreate, { number: PEST }), 'blocking with view but not edit in Conversations');
    });
  },
  'phone.block-list.ac4': async ({ h, expect }) => {
    await channelAccount(h, expect, MAIN);
    const message = refused(expect, await call(rest(h, USER), P.BlockCreate, { number: '+12025550100' }), 'invalid_input', "blocking the Sub-account's own number", 'number');
    mentions(expect, message, ['own'], 'the error says a Sub-account cannot block its own number');
  },
  'phone.block-list.ac5': async ({ h, expect }) => {
    await channelAccount(h, expect, MAIN);
    const block = await done(expect, rest(h, USER), P.BlockCreate, { number: PEST }, 'blocking +12025550166');
    await undoLast(h, expect, rest(h, USER), block.id, 'undoing the block');
    expect.ok((await rings(h, PEST)) !== 'rejected', 'its calls ring again');
  },
  'phone.block-list.ac6': async ({ h, expect }) => {
    await channelAccount(h, expect, MAIN);
    const agent = await voiceAgent(h, expect);
    const block = await done(expect, rest(h, USER), P.BlockCreate, { number: PEST }, 'blocking +12025550166');
    try {
      const usage = async () => (await done(expect, rest(h, OWNER, null), WT.UsageList, { subAccountId: h.world.subAccount('Acme').id, limit: 200 }, "reading Acme's usage")).usage.filter((u) => u.item.startsWith('ai')).map((u) => u.id);
      const before = new Set(await usage());
      const rung = await fake(h, 'voice').ring({ from: PEST, to: numberOf(MAIN) });
      expect.equal(carried(h, rung.externalId).outcome, 'rejected', 'the call is rejected');
      expect.equal(h.fakes.rooms.byCall(rung.externalId), undefined, 'the agent never takes it');
      await new Promise((resolve) => setTimeout(resolve, 1_000));
      expect.equal((await usage()).filter((id) => !before.has(id)), [], 'and no AI usage is charged');
    } finally {
      await done(expect, rest(h, USER), P.BlockDelete, { id: block.id }, 'lifting the block');
      await call(adminOf(h), AI.ChannelsSet, { id: agent.id, channelAccountIds: [] });
    }
  },
} satisfies Bindings;
