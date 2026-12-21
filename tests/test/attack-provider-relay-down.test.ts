// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { RELAY_EVENT_PATH, signRelay } from '@mados/relay';
import { newId } from '@mados/shared';
import { operationToken } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { twilioSignature } from '../src/fakes-channels.ts';
import { boot, type Harness, type Outcome } from '../src/index.ts';
import { ACME_MAIN, MINUTE, OWNER, later, ok, poll, readyToText, rest } from './attack-bulk-send.ts';
import { ADDRESS, established, fresh } from './attack-phone.ts';

const USER = 'Sam';
const CHARGED = ['settled', 'charged', 'charged_late'];

interface Message {
  id: string;
  status: string;
  statusDetail: string | null;
}
interface Call {
  id: string;
  status: string;
  statusDetail: string | null;
}
interface Usage {
  opId: string;
  item: string;
  outcome: string;
  charge: { amountMicros: number } | null;
}

let h: Harness;
let mainNumber: string;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true, relay: { phone: true, texts: true } });
  await established(h);
  await readyToText(h);
  const accounts = ok<{ channelAccounts: { id: string; address: string | null }[] }>(await rest(h, OWNER).call('channel-accounts.list', {}), 'listing Channel accounts');
  mainNumber = accounts.channelAccounts.find((a) => a.address === ACME_MAIN)?.id ?? '';
  expect(mainNumber, 'Acme main number is a Channel account').not.toBe('');
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const said = (o: Outcome): string => (o.ok ? `ok ${JSON.stringify(o.data).slice(0, 400)}` : `refused ${o.error.code}: ${o.error.message}`);

let phones = 0;
async function person(name: string): Promise<{ id: string; phone: string }> {
  const phone = `+1312555${String(1000 + ((Date.now() + ++phones * 37) % 9000)).padStart(4, '0')}`;
  return { id: ok<{ id: string }>(await rest(h, OWNER).call('contacts.create', { firstName: name, phone }), `adding ${name}`).id, phone };
}

const text = (contactId: string, body: string) => rest(h, USER).call('conversations.send', { contactId, channel: 'sms', channelAccountId: mainNumber, body });
const message = async (id: string) => ok<Message>(await rest(h, USER).call('conversations.messages.get', { id }), 'reading the message');
const taken = (mark: number, phone: string) => h.fakes.sms.sent.slice(mark).filter((m) => m.to === phone);
async function charged(item: RegExp): Promise<Usage[]> {
  const page = ok<{ usage: Usage[] }>(await rest(h, OWNER, null).call('wallet.usage.list', { subAccountId: h.world.subAccount('Acme').id, limit: 200 }), "reading Acme's usage");
  return page.usage.filter((u) => item.test(u.item) && CHARGED.includes(u.outcome));
}
const relayed = (at: number, seam: RegExp) => h.fakes.relay.calls.slice(at).filter((c) => seam.test(c.seam ?? '')).map((c) => `${c.method ?? '?'}:${c.status ?? 'none'}${c.ran ? '+' : ''}`);
const settle = async () => {
  await h.engine?.settle();
  await new Promise((resolve) => setTimeout(resolve, 300));
  await h.engine?.settle();
};

describe("the relay's standing, for the install's Owner", () => {
  interface Item {
    id: string;
    kind: string;
    title: string;
    detail: string;
    subAccountId: string | null;
  }
  const waiting = async (who: string, subAccount: string | null, input: Record<string, unknown> = {}) =>
    ok<{ items: Item[] }>(await rest(h, who, subAccount).call('needs-attention.list', input), `${who} reading Needs attention`).items.filter((item) => item.kind === 'relay-waiting' || item.id.startsWith('relay:'));
  const problem = async () => ok<{ problem: string | null }>(await rest(h, OWNER, null).call('relay-connection.get', {}), 'reading the connection').problem;

  it("while the relay holds no balance for the install, has suspended it or does not take its key, its Owner's Needs attention holds one item that says so, for the install and no Sub-account, and no one else's does; it goes when the cause does", async () => {
    const owner = rest(h, OWNER, null);
    const started = ok<{ address: string }>(await owner.call('relay-connection.start', {}), 'starting a connect');
    const back = await h.fakes.relay.fetch(new Request(started.address));
    const returned = new URL(back.headers.get('location') ?? 'https://none.invalid/');
    ok(await owner.call('relay-connection.finish', { code: returned.searchParams.get('code') ?? '', state: returned.searchParams.get('state') ?? '' }), 'finishing the connect');
    expect(await problem()).toBeNull();
    expect(await waiting(OWNER, null, { wholeAccount: true })).toEqual([]);
    try {
      h.fakes.relay.standing({ balanceMicros: 0 });
      expect(await problem()).toBe('balance');
      const empty = await waiting(OWNER, null, { wholeAccount: true });
      expect(empty.map((item) => [item.id, item.kind, item.subAccountId])).toEqual([['relay:balance', 'relay-waiting', null]]);
      expect(`${empty[0]?.title ?? ''} ${empty[0]?.detail ?? ''}`).toMatch(/balance/i);
      expect((await waiting(OWNER, null, { wholeAccount: true })).map((item) => item.id)).toEqual(['relay:balance']);
      expect(await waiting('Acme Admin', 'Acme')).toEqual([]);
      expect(await waiting('Owner of Juniper', null, { wholeAccount: true })).toEqual([]);
      h.fakes.relay.standing({ balanceMicros: 25_000_000, suspended: 'Its account is under review.' });
      expect(await problem()).toBe('suspended');
      const suspended = await waiting(OWNER, null, { wholeAccount: true });
      expect(suspended.map((item) => [item.id, item.subAccountId])).toEqual([['relay:suspended', null]]);
      expect(suspended[0]?.detail ?? '').toContain('Its account is under review.');
      h.fakes.relay.standing({ balanceMicros: 25_000_000, suspended: null });
      h.fakes.relay.refuseNext(401 as 402, 'The relay key or the signature is not one the relay knows.', 100_000, 'key');
      try {
        expect(await problem()).toBe('key');
        expect((await waiting(OWNER, null, { wholeAccount: true })).map((item) => [item.id, item.subAccountId])).toEqual([['relay:key', null]]);
      } finally {
        h.fakes.relay.refuseNext(402, '', 0);
      }
    } finally {
      h.fakes.relay.standing({ balanceMicros: 25_000_000, suspended: null });
    }
    expect(await problem()).toBeNull();
    expect(await waiting(OWNER, null, { wholeAccount: true })).toEqual([]);
    h.fakes.relay.standing({ balanceMicros: 0 });
    ok(await owner.call('relay-connection.disconnect', {}), 'disconnecting');
    h.fakes.relay.standing({ balanceMicros: 25_000_000 });
    expect(await problem()).toBeNull();
    expect(await waiting(OWNER, null, { wholeAccount: true })).toEqual([]);
  }, 300_000);
});

describe('a text when the relay misbehaves', () => {
  it('sent while the relay does not answer is neither failed nor lost: it stays queued, goes once the relay is back, once, and the Wallet charges it once', async () => {
    const ada = await person('Relay Down');
    const mark = h.fakes.sms.sent.length;
    const before = (await charged(/^sms\.out$/)).length;
    const at = h.fakes.relay.calls.length;
    h.fakes.relay.down();
    let sent: Message;
    try {
      sent = ok<Message>(await text(ada.id, 'Your table is booked for Friday.'), 'sending while the relay is down');
      await settle();
      const waiting = await message(sent.id);
      expect(waiting.status, `not known is no failure (${waiting.statusDetail ?? ''})`).toBe('queued');
      await later(h, 6 * MINUTE);
      expect((await message(sent.id)).status).toBe('queued');
      expect(taken(mark, ada.phone)).toEqual([]);
    } finally {
      h.fakes.relay.down(false);
    }
    await poll(async () => {
      await later(h, 6 * MINUTE);
      return taken(mark, ada.phone).length > 0 ? true : null;
    }, 'the text going once the relay answers');
    await settle();
    expect(taken(mark, ada.phone)).toHaveLength(1);
    expect(['sent', 'delivered']).toContain((await message(sent.id)).status);
    const calls = h.fakes.relay.calls.slice(at).filter((c) => /^send\.sms$/.test(c.seam ?? ''));
    const sends = calls.filter((c) => c.method === 'send');
    expect(new Set(sends.map((c) => c.id)).size).toBe(1);
    expect(sends[0]?.id).toMatch(/^send\.sms:[0-9a-f-]{36}$/);
    expect(sends.filter((c) => c.ran)).toHaveLength(1);
    expect(calls.filter((c) => c.method === 'lookup' && c.ran).length, 'the install asked the relay whether it went before it sent again').toBeGreaterThan(0);
    await poll(async () => ((await charged(/^sms\.out$/)).length > before ? true : null), 'the text being charged');
    await later(h, 10 * MINUTE);
    expect((await charged(/^sms\.out$/)).length).toBe(before + 1);
    expect(taken(mark, ada.phone)).toHaveLength(1);
  }, 300_000);

  it("whose answer is lost on the way back is not sent twice: the install asks the relay's lookup, the carrier has it once, and the Wallet charges it once", async () => {
    const bob = await person('Relay Lost');
    const mark = h.fakes.sms.sent.length;
    const before = (await charged(/^sms\.out$/)).length;
    const at = h.fakes.relay.calls.length;
    const captured = h.fakes.sms.sent;
    const capture = captured.push.bind(captured);
    captured.push = (...items) => {
      if (items.some((m) => m.to === bob.phone)) {
        captured.push = capture;
        h.fakes.relay.loseNext(1);
      }
      return capture(...items);
    };
    let sent: Message;
    try {
      sent = ok<Message>(await text(bob.id, 'See you on Friday at 10:00.'), 'sending while the answer is lost');
      await settle();
    } finally {
      captured.push = capture;
      h.fakes.relay.loseNext(0);
    }
    expect(taken(mark, bob.phone)).toHaveLength(1);
    expect((await message(sent.id)).status).toBe('queued');
    expect(relayed(at, /^send\.sms$/)).toEqual(['send:none+']);
    await poll(async () => {
      await later(h, 6 * MINUTE);
      return (await message(sent.id)).status === 'queued' ? null : true;
    }, 'the lost text being found');
    await later(h, 10 * MINUTE);
    expect(['sent', 'delivered']).toContain((await message(sent.id)).status);
    expect(taken(mark, bob.phone)).toHaveLength(1);
    const calls = relayed(at, /^send\.sms$/);
    expect(calls.filter((c) => c === 'lookup:200+').length, `the relay ran the install's lookup (${calls.join(', ')})`).toBeGreaterThan(0);
    expect(calls.filter((c) => c.startsWith('send:') && c.endsWith('+')), 'sends that reached the carrier').toEqual(['send:none+']);
    await poll(async () => ((await charged(/^sms\.out$/)).length > before ? true : null), 'the text being charged');
    expect((await charged(/^sms\.out$/)).length).toBe(before + 1);
  }, 300_000);

  it("the relay refuses for good (404: it does not serve the seam; 403 `level`: the seam needs an Approved install; 403 with no code: a rule of the relay's own; 422: the id was used for another call) fails with the relay's reason, and is never tried again", async () => {
    const forGood: readonly (readonly [403 | 404 | 422, string | undefined, string])[] = [
      [404, undefined, 'The relay does not serve send.sms.send.'],
      [403, 'level', "send.sms needs an Approved install, and this one is Instant. The install's Owner applies for Approved at https://relay.harness.example/account."],
      [403, undefined, 'This number is not one this install holds at the relay.'],
      [422, undefined, 'This id was used for a different call.'],
    ];
    for (const [status, code, reason] of forGood) {
      const to = await person(`Relay ${status}`);
      const mark = h.fakes.sms.sent.length;
      const before = (await charged(/^sms\.out$/)).length;
      const at = h.fakes.relay.calls.length;
      h.fakes.relay.refuseNext(status as 403, reason, 5, code);
      let sent: Message;
      try {
        sent = ok<Message>(await text(to.id, 'Your order is ready.'), `sending while the relay answers ${status}`);
        await settle();
      } finally {
        h.fakes.relay.refuseNext(402, '', 0);
      }
      const failed = await message(sent.id);
      expect([status, code, failed.status]).toEqual([status, code, 'failed']);
      expect(failed.statusDetail ?? '', `${status}: the message shows why`).toContain(reason);
      expect(failed.statusDetail ?? '').toContain(`relay_${status}`);
      await later(h, 30 * MINUTE);
      expect([status, (await message(sent.id)).status]).toEqual([status, 'failed']);
      expect(relayed(at, /^send\.sms$/).filter((c) => c === `send:${status}`)).toHaveLength(1);
      expect(taken(mark, to.phone)).toEqual([]);
      expect((await charged(/^sms\.out$/)).length).toBe(before);
    }
  }, 300_000);

  const WAITS: readonly (readonly [string, 401 | 402 | 403 | 429, string | undefined, string])[] = [
    ["402 `balance`: the install's balance cannot cover it", 402, 'balance', "This install's relay balance cannot cover a text: add funds at the relay."],
    ['401 `key`: the relay does not take the key now', 401, 'key', 'The relay key or the signature is not one the relay knows.'],
    ['403 `limit`: a limit of the relay refuses it for now', 403, 'limit', 'This install has reached its limit of 200 texts in 24 hours.'],
    ['403 `suspended`: the relay suspended the install', 403, 'suspended', 'This install is suspended: its account is under review.'],
    ["429: the relay's rate limit", 429, undefined, 'Too many calls: try again shortly.'],
  ];
  for (const [what, status, code, reason] of WAITS) {
    it(`regression: a text the relay refuses with ${what} failed for good: it waits, is asked of the relay again, and goes once the relay stops refusing, once, under the same reference`, async () => {
      const to = await person('Relay Waits');
      const mark = h.fakes.sms.sent.length;
      const at = h.fakes.relay.calls.length;
      h.fakes.relay.refuseNext(status as 402, reason, 100_000, code);
      let sent: Message;
      try {
        sent = ok<Message>(await text(to.id, 'Your order is ready.'), `sending while the relay answers ${status}`);
        await settle();
        const waiting = await message(sent.id);
        expect(waiting.status, waiting.statusDetail ?? '').toBe('queued');
        await later(h, 90_000);
        expect((await message(sent.id)).status).toBe('queued');
        expect(taken(mark, to.phone)).toEqual([]);
        expect(relayed(at, /^send\.sms$/).filter((c) => c === `send:${status}`).length, 'asks of the relay while it refuses').toBeGreaterThan(1);
      } finally {
        h.fakes.relay.refuseNext(402, '', 0);
      }
      await poll(async () => {
        await later(h, MINUTE);
        return taken(mark, to.phone).length > 0 ? true : null;
      }, 'the text going once the relay lets it');
      await later(h, 10 * MINUTE);
      expect(taken(mark, to.phone)).toHaveLength(1);
      expect(['sent', 'delivered']).toContain((await message(sent.id)).status);
      const ids = h.fakes.relay.calls.slice(at).filter((c) => c.seam === 'send.sms' && c.method === 'send').map((c) => c.id);
      expect(new Set(ids).size, 'the reference it was sent under, however often').toBe(1);
    }, 300_000);
  }

  it("the relay still refuses when the dispatcher's own tries run out fails with the relay's reason, after as many asks, and is not sent later", async () => {
    const to = await person('Relay Gives Up');
    const mark = h.fakes.sms.sent.length;
    const at = h.fakes.relay.calls.length;
    h.fakes.relay.refuseNext(402, "This install's relay balance cannot cover a text.", 100_000);
    let sent: Message;
    try {
      sent = ok<Message>(await text(to.id, 'Your order is ready.'), 'sending while the relay refuses');
      await settle();
      expect((await message(sent.id)).status).toBe('queued');
      await poll(async () => {
        await later(h, 6 * MINUTE);
        return (await message(sent.id)).status === 'queued' ? null : true;
      }, "the dispatcher's tries running out");
    } finally {
      h.fakes.relay.refuseNext(402, '', 0);
    }
    const ended = await message(sent.id);
    expect(ended.status).toBe('failed');
    expect(ended.statusDetail).toBe("The sms provider could not take it after 8 tries: This install's relay balance cannot cover a text.");
    expect(ended.statusDetail ?? '').not.toContain('relay_402');
    expect(relayed(at, /^send\.sms$/)).toEqual(Array.from({ length: 8 }, () => 'send:402'));
    await later(h, 30 * MINUTE);
    expect((await message(sent.id)).status).toBe('failed');
    expect(taken(mark, to.phone)).toEqual([]);
  }, 300_000);

  it('the relay answers 409 is not known, as before: it stays queued, the install asks the lookup, and it goes once, under the same reference', async () => {
    const to = await person('Relay 409');
    const mark = h.fakes.sms.sent.length;
    const at = h.fakes.relay.calls.length;
    h.fakes.relay.refuseNext(409 as 402, 'An earlier call with this id has not finished.', 100_000);
    let sent: Message;
    try {
      sent = ok<Message>(await text(to.id, 'Your order is ready.'), 'sending while the relay answers 409');
      await settle();
    } finally {
      h.fakes.relay.refuseNext(402, '', 0);
    }
    expect((await message(sent.id)).status).toBe('queued');
    expect(relayed(at, /^send\.sms$/)).toEqual(['send:409']);
    await poll(async () => {
      await later(h, 6 * MINUTE);
      return taken(mark, to.phone).length > 0 ? true : null;
    }, 'the text going after the lookup');
    await later(h, 10 * MINUTE);
    expect(taken(mark, to.phone)).toHaveLength(1);
    expect(['sent', 'delivered']).toContain((await message(sent.id)).status);
    expect(relayed(at, /^send\.sms$/)).toEqual(['send:409', 'lookup:200+', 'send:200+']);
    const ids = h.fakes.relay.calls.slice(at).filter((c) => c.seam === 'send.sms' && c.method === 'send').map((c) => c.id);
    expect(new Set(ids).size).toBe(1);
  }, 300_000);
});

describe('buying a number when the relay misbehaves', () => {
  const numbers = async () => ok<{ numbers: { number: string; status: string }[] }>(await rest(h, OWNER).call('phone-numbers.list', {}), 'listing the numbers').numbers;
  const held = (number: string) => h.fakes.carrier.numbers.filter((n) => n.number === number).map((n) => n.status);
  const ours = async (number: string) => (await numbers()).filter((n) => n.number === number).map((n) => n.status);
  const buy = (number: string, operationId?: string) => rest(h, OWNER).call('phone-numbers.buy', { number, emergencyAddress: ADDRESS }, operationId === undefined ? {} : { operationId });

  it('when the relay stops answering as the purchase is asked buys nothing and charges nothing, and does not say the carrier refused the number; bought again once it is back, one number is held and charged once', async () => {
    const number = fresh();
    const before = (await charged(/^number\./)).length;
    const at = h.fakes.relay.calls.length;
    const port = h.fakes.carrierProvider as unknown as { requirements: (...args: unknown[]) => unknown };
    const requirements = port.requirements;
    port.requirements = (...args: unknown[]) => {
      port.requirements = requirements;
      const answer = requirements.apply(port, args);
      void Promise.resolve(answer).then(() => h.fakes.relay.down());
      return answer;
    };
    let first: Outcome;
    try {
      first = await buy(number);
    } finally {
      port.requirements = requirements;
      h.fakes.relay.down(false);
    }
    const asks = relayed(at, /^phone\.carrier$/);
    expect(first.ok, `nothing is bought: ${said(first)}`).toBe(false);
    expect(asks.filter((c) => c.startsWith('buy:')), asks.join(', ')).toEqual(['buy:none']);
    if (!first.ok) expect(first.error.code, said(first)).not.toBe('invalid_input');
    expect({ held: held(number), ours: await ours(number) }).toEqual({ held: [], ours: [] });
    await settle();
    expect((await charged(/^number\./)).length).toBe(before);
    const again = await buy(number);
    expect(again.ok, said(again)).toBe(true);
    expect({ held: held(number), ours: await ours(number) }).toEqual({ held: ['active'], ours: ['active'] });
    await poll(async () => ((await charged(/^number\./)).length > before ? true : null), 'the number being charged');
    await settle();
    expect((await charged(/^number\./)).length).toBe(before + 1);
  }, 300_000);

  it("whose answer is lost after the relay's carrier sold the number: asked again, under the same operation or a new one, one number is held, it is ours once, and it is charged once", async () => {
    for (const same of [true, false]) {
      const number = fresh();
      const before = (await charged(/^number\./)).length;
      const at = h.fakes.relay.calls.length;
      const port = h.fakes.carrierProvider as unknown as { buy: (...args: unknown[]) => unknown };
      const sell = port.buy;
      port.buy = (...args: unknown[]) => {
        port.buy = sell;
        h.fakes.relay.loseNext(1);
        return sell.apply(port, args);
      };
      const operationId = randomUUID();
      const first = await buy(number, operationId);
      port.buy = sell;
      h.fakes.relay.loseNext(0);
      const what = `${same ? 'the same operation' : 'a new operation'}: first ${said(first)}; relay ${relayed(at, /^phone\.carrier$/).join(', ')}`;
      expect(held(number), `the carrier sold it (${what})`).toEqual(['active']);
      const again = await buy(number, same ? operationId : randomUUID());
      const seen = { again: again.ok ? 'ok' : said(again), held: held(number), ours: await ours(number) };
      expect(seen, `${what}; then ${JSON.stringify(seen)}; relay ${relayed(at, /^phone\.carrier$/).join(', ')}`).toEqual({ again: 'ok', held: ['active'], ours: ['active'] });
      const sold = h.fakes.relay.calls.slice(at).filter((c) => c.seam === 'phone.carrier' && c.method === 'buy');
      if (same) expect(sold.filter((c) => c.ran), 'purchases that reached the carrier').toHaveLength(1);
      await poll(async () => ((await charged(/^number\./)).length > before ? true : null), 'the number being charged');
      await settle();
      expect((await charged(/^number\./)).length, what).toBe(before + 1);
    }
  }, 300_000);
});

describe('an outbound call when the relay misbehaves', () => {
  const start = (to: string, operationId?: string) => rest(h, USER).call('calls.start', { to, channelAccountId: mainNumber }, operationId === undefined ? {} : { operationId });
  const placed = (to: string) => h.fakes.voice.calls.filter((c) => c.direction === 'outbound' && c.to === to && !c.drop);
  const kept = async (id: string) => {
    const { rows } = await h.pools.admin.query<{ status: string; ended: boolean }>("SELECT data ->> 'status' AS status, (data ->> 'endedAt') IS NOT NULL AS ended FROM phone.objects WHERE kind = 'call' AND id = $1", [id]);
    return rows[0] ?? null;
  };

  it('placed while the relay does not answer is not placed, then or later: the call shows as queued and not confirmed, still so 12 minutes on, and the carrier was asked once', async () => {
    const dee = await person('Relay Call');
    const at = h.fakes.relay.calls.length;
    h.fakes.relay.down();
    let outcome: Outcome;
    try {
      outcome = await start(dee.phone);
    } finally {
      h.fakes.relay.down(false);
    }
    const call = ok<Call>(outcome, 'starting a call while the relay is down');
    expect(call.status).toBe('queued');
    expect(call.statusDetail ?? '').toMatch(/confirm|not known|did not answer/i);
    expect(relayed(at, /^phone\.carrier$/).filter((c) => c.startsWith('call:'))).toEqual(['call:none']);
    await later(h, 12 * MINUTE);
    expect(await kept(call.id), 'the call 12 minutes on').toEqual({ status: 'queued', ended: false });
    expect(placed(dee.phone)).toEqual([]);
    expect(relayed(at, /^phone\.carrier$/).filter((c) => c.startsWith('call:'))).toEqual(['call:none']);
  }, 300_000);

  it('whose commit is lost after the relay placed it, tried again under the same operation: the carrier dials once', async () => {
    const eve = await person('Relay Retry');
    const at = h.fakes.relay.calls.length;
    const operationId = randomUUID();
    h.loseCommit('calls.start');
    const first = await start(eve.phone, operationId);
    expect(first.ok, 'the first call fails: its commit is lost').toBe(false);
    expect(placed(eve.phone)).toHaveLength(1);
    const again = await start(eve.phone, operationId);
    const asks = h.fakes.relay.calls.slice(at).filter((c) => c.seam === 'phone.carrier' && c.method === 'call');
    expect({ again: again.ok ? 'ok' : said(again), placed: placed(eve.phone).length, ran: asks.filter((c) => c.ran).length }, relayed(at, /^phone\.carrier$/).join(', ')).toEqual({ again: 'ok', placed: 1, ran: 1 });
    const token = operationToken(await h.tenant(USER, 'Acme'), operationId);
    expect(new Set(asks.map((c) => c.id))).toEqual(new Set([`phone.carrier:call:operation:${token}:${ACME_MAIN}:${eve.phone}`]));
    for (const c of placed(eve.phone)) await h.fakes.voice.hangup(c.id).catch(() => undefined);
  }, 300_000);

  it('whose answer is lost after the relay placed it is never placed again: our call shows as queued and not confirmed, and the same operation tried again answers it so and dials nothing', async () => {
    const fay = await person('Relay Lost Call');
    const at = h.fakes.relay.calls.length;
    const port = h.fakes.carrierProvider as unknown as { call: (...args: unknown[]) => unknown };
    const dial = port.call;
    port.call = (...args: unknown[]) => {
      port.call = dial;
      h.fakes.relay.loseNext(1);
      return dial.apply(port, args);
    };
    const operationId = randomUUID();
    const first = await start(fay.phone, operationId);
    port.call = dial;
    h.fakes.relay.loseNext(0);
    const call = ok<Call>(first, 'starting a call whose answer is lost');
    expect(placed(fay.phone)).toHaveLength(1);
    expect(call.status).toBe('queued');
    expect(call.statusDetail ?? '').toMatch(/confirm|not known|did not answer/i);
    const again = await start(fay.phone, operationId);
    expect(again.ok ? { id: (again.data as Call).id, status: (again.data as Call).status } : said(again)).toEqual({ id: call.id, status: 'queued' });
    await later(h, 12 * MINUTE);
    expect(await kept(call.id), 'the call 12 minutes on').toEqual({ status: 'queued', ended: false });
    expect(placed(fay.phone)).toHaveLength(1);
    expect(relayed(at, /^phone\.carrier$/).filter((c) => c.startsWith('call:'))).toEqual(['call:none+']);
    for (const c of placed(fay.phone)) await h.fakes.voice.hangup(c.id).catch(() => undefined);
  }, 300_000);
});

describe("the relay's events at the real tools", () => {
  async function event(id: string, to: string, body: string, key: { id: string; secret: string } = h.fakes.relay.key): Promise<{ status: number; text: string }> {
    const sent = JSON.stringify({ to, body });
    const host = h.world.brands[0]?.host ?? 'localhost';
    const response = await h.fetch(`https://${host}${RELAY_EVENT_PATH}`, { method: 'POST', headers: signRelay(key, id, h.clock.now(), sent), body: sent });
    return { status: response.status, text: await response.text() };
  }
  function inbound(from: string, body: string, sid = `SM${newId().replace(/-/g, '')}`): string {
    const host = h.world.brands[0]?.host ?? 'localhost';
    const account = h.fakes.sms.account(ACME_MAIN);
    const params = { MessageSid: sid, From: from, To: ACME_MAIN, Body: body, NumMedia: '0', AccountSid: account.sid };
    return JSON.stringify({ provider: 'twilio', payload: JSON.stringify(params), signature: twilioSignature(account.authToken, `https://${host}/conversations/events/receive`, params) });
  }
  const stored = async (body: string) => (await h.pools.migrator.query<{ id: string }>('SELECT id FROM messages WHERE body = $1 AND deleted_at IS NULL', [body])).rows;

  it('an event reaches the two receivers and no other tool of the install: every other registered tool named in `to` is 404', async () => {
    const tools = h.registry.tools.map((tool) => tool.name);
    expect(tools.length).toBeGreaterThan(300);
    const answered = new Map<number, string[]>();
    for (const [n, to] of tools.entries()) {
      const { status } = await event(`sweep_${n}`, to, '{}');
      answered.set(status, [...(answered.get(status) ?? []), to]);
    }
    const reached = [...answered.entries()].filter(([status]) => status !== 404).flatMap(([, names]) => names);
    expect(reached.sort()).toEqual(['conversations.events.receive', 'phone.events.receive']);
    expect(answered.get(404)?.length).toBe(tools.length - 2);
    const ingress = h.registry.tools.filter((tool) => tool.ingress).map((tool) => tool.name);
    expect(ingress.length, ingress.join(', ')).toBeGreaterThan(2);
  }, 300_000);

  it("the relay key alone runs nothing: a receiver's tool takes an event only when the carrier signed it inside, and then as that number's provider connection", async () => {
    const from = '+13125550142';
    const forged = { MessageSid: `SM${newId().replace(/-/g, '')}`, From: from, To: ACME_MAIN, Body: 'A text no carrier sent', NumMedia: '0', AccountSid: h.fakes.sms.account(ACME_MAIN).sid };
    const unsigned = await event('evt_forged_1', 'conversations.events.receive', JSON.stringify({ provider: 'twilio', payload: JSON.stringify(forged), signature: 'AAAAAAAAAAAAAAAAAAAAAAAAAAA=' }));
    expect(unsigned.status, unsigned.text).toBe(401);
    const call = await event('evt_forged_2', 'phone.events.receive', JSON.stringify({ provider: h.fakes.carrierProvider.provider, connection: 'AC_nobody', payload: '{"type":"call.ringing"}', signature: 'AAAA' }));
    expect(call.status, call.text).toBe(401);
    expect(await stored('A text no carrier sent')).toEqual([]);
    const body = `A text through the relay ${newId().slice(-8)}`;
    const taken = await event('evt_real_1', 'conversations.events.receive', inbound(from, body));
    expect(taken.status, taken.text).toBe(200);
    await settle();
    const rows = await stored(body);
    expect(rows).toHaveLength(1);
    const { rows: entries } = await h.pools.migrator.query<{ principal_kind: string; principal_id: string; sub_account_id: string | null }>(
      "SELECT principal_kind, principal_id::text, sub_account_id::text FROM activity_log WHERE action = 'conversations.events.receive' ORDER BY at DESC, id DESC LIMIT 1",
    );
    expect(entries[0]?.principal_kind).toBe('provider');
    expect(entries[0]?.principal_id).toBe(mainNumber);
    expect(entries[0]?.sub_account_id).toBe(h.world.subAccount('Acme').id);
    expect((await event('evt_real_2', 'conversations.events.receive', inbound(from, `${body} again`), { id: 'rk_other', secret: h.fakes.relay.key.secret })).status).toBe(401);
    expect((await event('evt_real_3', 'conversations.events.receive', inbound(from, `${body} again`), { id: h.fakes.relay.key.id, secret: 'not-the-secret' })).status).toBe(401);
    expect(await stored(`${body} again`)).toEqual([]);
  }, 300_000);

  it('a call ringing in when the install does not answer within the relay\'s wait is answered with the fallback: the caller hears that the call cannot be taken, the call ends, and no phone rings', async () => {
    const caller = '+13125550144';
    const answered = await h.fakes.voice.ring({ from: caller, to: ACME_MAIN });
    expect(answered.status).toBe(200);
    const taken = h.fakes.voice.calls.find((c) => c.id === answered.externalId);
    expect(taken?.outcome, JSON.stringify(taken)).not.toBe('ended');
    if (taken && taken.outcome !== 'ended') await h.fakes.voice.hangup(taken.id);
    const failures = h.fakes.relay.liveFailures.length;
    h.fakes.relay.liveWait(1);
    let late;
    try {
      late = await h.fakes.voice.ring({ from: caller, to: ACME_MAIN });
    } finally {
      h.fakes.relay.liveWait(600_000);
    }
    expect(late.status).toBe(200);
    const dropped = h.fakes.voice.calls.find((c) => c.id === late.externalId);
    expect({ outcome: dropped?.outcome, ringing: dropped?.legs.filter((l) => l.state === 'ringing').length, voicemail: dropped?.voicemailGreeting ?? null }).toEqual({ outcome: 'ended', ringing: 0, voicemail: null });
    expect(h.fakes.relay.liveFailures.slice(failures)).toEqual([{ to: 'phone.events.receive', why: 'no answer in time' }]);
    await settle();
  }, 300_000);

  it("what the carrier reports after the fact (a drop delivered or failed, a recording, a review's decision) and the install fails is answered to the carrier as the install answered it, with no fallback, and is kept as no live failure; a call in progress the install fails the same way gets the fallback", async () => {
    const provider = h.fakes.carrierProvider.provider;
    let n = 0;
    const fails = async (type: 'call' | 'review', data: Record<string, unknown>) => {
      const body = JSON.stringify({ provider, connection: 'AC_nobody', payload: JSON.stringify({ id: `EV${newId().replace(/-/g, '')}`, type, data }), signature: 'AAAA' });
      const own = await event(`evt_after_${++n}`, 'phone.events.receive', body);
      const failures = h.fakes.relay.liveFailures.length;
      const answer = await h.fakes.relay.post(provider, 'phone.events.receive', { body, headers: { 'content-type': 'application/json' } });
      return { own: own.status, carrier: answer.status, body: await answer.json().catch((): unknown => null), kept: h.fakes.relay.liveFailures.slice(failures) };
    };
    const carrierCallId = `CA${newId().replace(/-/g, '')}`;
    const fallback = { data: { instructions: '<Say>We cannot take your call right now. Please try again later.</Say><Hangup/>' } };
    const afterTheFact: [string, 'call' | 'review', Record<string, unknown>][] = [
      ['a drop delivered', 'call', { carrierCallId, event: 'drop-delivered' }],
      ['a drop failed', 'call', { carrierCallId, event: 'drop-failed', reason: 'The voicemail box is full.' }],
      ['a recording', 'call', { carrierCallId, event: 'recording', durationSeconds: 30, recording: { contentType: 'audio/wav', contentBase64: '', seconds: 30 } }],
      ['a call completed', 'call', { carrierCallId, event: 'completed', durationSeconds: 30 }],
      ['a review approved', 'review', { kind: 'port', carrierId: 'RV_nobody', outcome: 'approved' }],
      ['a review rejected', 'review', { kind: 'brand', carrierId: 'RV_nobody', outcome: 'rejected', reason: 'The legal name does not match.' }],
    ];
    for (const [what, type, data] of afterTheFact) {
      const seen = await fails(type, data);
      expect({ own: seen.own, carrier: seen.carrier, kept: seen.kept }, what).toEqual({ own: 401, carrier: 401, kept: [] });
      expect(seen.body, what).not.toEqual(fallback);
    }
    for (const data of [{ carrierCallId, event: 'ringing', from: '+13125550145', to: ACME_MAIN, channel: 'voice' }, { carrierCallId, event: 'answered' }]) {
      const seen = await fails('call', data);
      expect(seen, data.event).toEqual({ own: 401, carrier: 200, body: fallback, kept: [{ to: 'phone.events.receive', why: 'answered 401' }] });
    }
  }, 300_000);

  it("regression: an event id was not taken once at the install: posted again with the same payload it is answered as it was, another payload under it is refused (422) and stores nothing, and under another relay id the tool still takes the carrier's event once", async () => {
    const from = '+13125550146';
    const body = `Taken once ${newId().slice(-8)}`;
    const sid = `SM${newId().replace(/-/g, '')}`;
    const first = await event('evt_once', 'conversations.events.receive', inbound(from, body, sid));
    const again = await event('evt_once', 'conversations.events.receive', inbound(from, body, sid));
    expect(first.status, first.text).toBe(200);
    expect((JSON.parse(first.text) as { data: { applied: boolean } }).data.applied).toBe(true);
    expect([again.status, JSON.parse(again.text)]).toEqual([200, JSON.parse(first.text)]);
    const renamed = await event('evt_once_again', 'conversations.events.receive', inbound(from, body, sid));
    expect([renamed.status, (JSON.parse(renamed.text) as { data: { applied: boolean } }).data.applied]).toEqual([200, false]);
    const other = `Under a used id ${newId().slice(-8)}`;
    const refused = await event('evt_once', 'conversations.events.receive', inbound(from, other));
    expect(refused.status, refused.text).toBe(422);
    expect(typeof (JSON.parse(refused.text) as { reason?: unknown }).reason).toBe('string');
    await settle();
    expect([(await stored(body)).length, (await stored(other)).length]).toEqual([1, 0]);
    const unsigned = JSON.stringify({ provider: 'twilio', payload: JSON.stringify({ MessageSid: sid, From: from, To: ACME_MAIN, Body: other, NumMedia: '0', AccountSid: h.fakes.sms.account(ACME_MAIN).sid }), signature: 'AAAAAAAAAAAAAAAAAAAAAAAAAAA=' });
    expect((await event('evt_later', 'conversations.events.receive', unsigned)).status).toBe(401);
    expect((await event('evt_later', 'conversations.events.receive', inbound(from, other))).status).toBe(200);
    await settle();
    expect(await stored(other)).toHaveLength(1);
  }, 300_000);
});
