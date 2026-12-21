// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { fake, since } from '../_support/fakes.ts';
import { ACCOUNT_TOOLS, KIM, USER, V, channelAccount, sms, waitMessage } from '../_support/messaging.ts';
import { bareNumber } from '../_support/phone.ts';
import { ADMIN, BIRCH_ADMIN, C, ada, bob, call, done, ident, mentions, refused, rest, userId, withRole } from '../_support/steps.ts';
import { live, manual, run, sms as smsStep } from '../_support/workflows.ts';
import * as PL from '../contracts/platform.ts';

type History = { status: string; at: string }[];

async function history(h: Harness, expect: Expect, id: string): Promise<History> {
  return (expect.done<{ statusHistory?: History }>(await call(rest(h, USER), V.MessageGet, { id }), 'reading the message detail').statusHistory ?? []);
}

async function texted(h: Harness, expect: Expect, contactId: string, body: string) {
  const message = await sms(h, expect, contactId, body);
  const providerId = h.fakes.sms.sent.at(-1)?.id;
  if (!providerId) throw new Error('the fake SMS provider captured nothing');
  return { message, providerId };
}

const TOOLS = [...ACCOUNT_TOOLS, 'contacts.create', 'conversations.send'];

export const uses: BindingFile['uses'] = {
  'phone.delivery-status.ac1': TOOLS,
  'phone.delivery-status.ac2': TOOLS,
  'phone.delivery-status.ac3': TOOLS,
  'phone.delivery-status.ac5': TOOLS,
  'phone.delivery-status.ac6': TOOLS,
  'phone.delivery-status.ac4': [...TOOLS, 'workflows.create', 'workflows.publish', 'workflows.enrol', 'workflows.enrollments.get', 'needs-attention.list'],
};

export const pending: BindingFile['pending'] = {};

export default {
  'phone.delivery-status.ac1': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const { message, providerId } = await texted(h, expect, a.id, 'Your table is ready');
    await fake(h, 'sms').report(providerId, 'sent');
    await fake(h, 'sms').report(providerId, 'delivered');
    await waitMessage(h, expect, message.id, (m) => m.status === 'delivered', 'the message to show delivered');
    const statuses = (await history(h, expect, message.id)).map((s) => s.status);
    expect.ok(statuses.includes('sent') && statuses.includes('delivered'), `its detail lists both times (${JSON.stringify(statuses)})`);
  },
  'phone.delivery-status.ac2': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const { message, providerId } = await texted(h, expect, a.id, 'Order 42 is on its way');
    await fake(h, 'sms').report(providerId, 'delivered');
    await fake(h, 'sms').report(providerId, 'sent');
    await fake(h, 'sms').report(providerId, 'delivered', { times: 2 });
    await waitMessage(h, expect, message.id, (m) => m.status === 'delivered', 'the message to end delivered');
    await new Promise((resolve) => setTimeout(resolve, 500));
    const read = await waitMessage(h, expect, message.id, () => true, 'reading it again');
    expect.equal(read.status, 'delivered', 'it ends as delivered');
    expect.equal((await history(h, expect, message.id)).filter((s) => s.status === 'delivered').length, 1, 'with one delivered time');
  },
  'phone.delivery-status.ac3': async ({ h, expect }) => {
    const b = await bob(h, expect);
    const { message, providerId } = await texted(h, expect, b.id, 'Are you coming?');
    await fake(h, 'sms').report(providerId, 'undelivered', { errorCode: '30003' });
    const shown = await waitMessage(h, expect, message.id, (m) => String(m.status) === 'undelivered', 'the message to show undelivered');
    mentions(expect, shown.statusDetail ?? '', ['off or out of coverage'], 'with the reason in plain words');
  },
  'phone.delivery-status.ac4': async ({ h, expect }) => {
    await channelAccount(h, expect, 'Acme main number');
    const outside = await bareNumber(h, expect, ['sms', 'voice']);
    const people: string[] = [];
    for (let i = 0; i < 10; i++) {
      const phone = ident(h, `+1202555${String(1300 + i)}`);
      people.push((await done(expect, rest(h, USER), C.ContactCreate, { firstName: `Texted ${i}`, phone }, `adding US Contact ${i}`)).id);
    }
    const mark = h.fakes.sms.sent.length;
    const w = await live(h, expect, 'Text ten', manual([smsStep('Your order is ready', outside.id)]), { who: ADMIN });
    for (const id of people) await run(h, expect, w.id, id, { who: ADMIN });
    await h.engine?.settle();
    expect.equal(since(h.fakes.sms.sent, mark).length, 0, 'none reach the carrier');
    const { rows } = await h.pools.admin.query<{ contact_id: string; status: string; status_detail: string | null }>(
      "SELECT contact_id, status, status_detail FROM messages WHERE contact_id = ANY($1) AND channel = 'sms' AND direction = 'outbound'",
      [people],
    );
    expect.equal(rows.length, 10, 'each Contact has the text in their conversation');
    expect.ok(rows.every((r) => r.status === 'blocked'), `each shows blocked (${JSON.stringify(rows.map((r) => r.status))})`);
    expect.ok(rows.every((r) => /registered for texting|texting registration/i.test(r.status_detail ?? '')), `with that reason (${JSON.stringify(rows.map((r) => r.status_detail))})`);
    const { items } = await done(expect, rest(h, ADMIN), PL.NeedsAttentionList, {}, 'reading Needs attention');
    const about = items.filter((item) => /for texting US phones/i.test(`${item.title} ${item.detail}`));
    expect.equal(about.length, 1, `Needs attention has one item with the fix (${JSON.stringify(items.map((i) => i.title))})`);
  },
  'phone.delivery-status.ac5': async ({ h, expect }) => {
    const b = await bob(h, expect, { ownerId: userId(h, USER) });
    const { message } = await texted(h, expect, b.id, 'Hi Bob');
    await withRole(h, KIM, 'assigned', async () => {
      refused(expect, await call(rest(h, KIM), V.MessageGet, { id: message.id }), 'not_found', "Kim opens the message to Bob by id");
    });
  },
  'phone.delivery-status.ac6': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const { message } = await texted(h, expect, a.id, 'Hi Ada');
    refused(expect, await call(rest(h, BIRCH_ADMIN, 'Birch'), V.MessageGet, { id: message.id }), 'not_found', "the Admin of Birch opens Acme's message by id");
  },
} satisfies Bindings;
