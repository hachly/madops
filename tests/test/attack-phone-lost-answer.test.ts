// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { isDeepStrictEqual } from 'node:util';
import { operationToken } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { boot, defaultTools, type Harness, type Outcome } from '../src/index.ts';
import { entryOf } from './attack-records.ts';
import { OWNER, bootPhone, buy, established, fresh, ok, rest, type Posted } from './attack-phone.ts';
import { enrol, enrollmentRows, key, live, note, tag } from './attack-workflows.ts';
import {
  HIDDEN_ELSEWHERE,
  REFUSED_ELSEWHERE,
  WENT_ON,
  answerOf,
  callRow,
  endings,
  entriesOf,
  hiddenElsewhere,
  holdOf,
  holders,
  losingTheAnswer,
  lostAnswerThenReports,
  onTimeline,
  otherPlaceRefused,
  person,
  placedSince,
  report,
  said,
  shape,
  signedReport,
  sleep,
  start,
  startLost,
  unknownCarrierId,
  usageSettled,
  type CallRow,
  type Carried,
  type StartedCall,
} from './attack-phone-lost-answer.ts';

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const brief = (usage: { key: string; quantity: number; outcome: string }[]) => usage.map((u) => `${u.key} ${u.quantity} ${u.outcome}`);
const same = (before: CallRow, after: CallRow) => isDeepStrictEqual(after, before);
const notConfirmed = (detail: unknown) => /did not confirm/.test(typeof detail === 'string' ? detail : '');

async function startLosingCommit(h: Harness, input: Record<string, unknown>, operationId: string): Promise<{ first: Outcome; id: string; carried: Carried }> {
  const mark = h.fakes.voice.calls.length;
  h.loseCommit('calls.start');
  const first = await rest(h).call('calls.start', input, { operationId });
  const carried = placedSince(h, mark)[0];
  if (!carried) throw new Error('the carrier placed no call');
  const token = operationToken(await h.tenant(OWNER, 'Acme'), operationId);
  const { rows } = await h.pools.admin.query<{ id: string }>("SELECT id::text FROM phone.objects WHERE kind = 'call' AND key = $1", [`operation:${token}`]);
  const id = rows[0]?.id;
  if (id === undefined) throw new Error('no call was kept under the operation before the carrier was asked');
  return { first, id, carried };
}

describe('a call whose carrier answer was lost, on the carrier directly', () => {
  let h: Harness;
  beforeAll(async () => {
    h = await bootPhone();
  }, 10 * 60_000);
  afterAll(async () => {
    await h?.close();
  });

  it("waits, queued and holding its first block, then goes on from the carrier's ringing, answered and completed reports naming it: completed under the carrier's id, on the Contact's timeline, its minutes settled once on that block, calls.ended raised once", async () => {
    expect(await lostAnswerThenReports(h)).toEqual(WENT_ON);
  }, 300_000);

  it('that rings a User first waits the same way, rings that User again from the first report, who answers, and the Contact is called and the call settled on the block it held', async () => {
    const number = await buy(h, 'Acme');
    const who = await person(h);
    const sam = h.world.user('Sam').id;
    const { call, carried: softphone } = await startLost(h, { contactId: who.id, channelAccountId: number.id, ringFirst: sam });
    const kept = await callRow(h, call.id);
    const waiting = { hold: await holdOf(h, call.id), usage: brief(await usageSettled(h, call.id, 0)) };
    const first = await report(h, 'Acme', { callId: call.id, carrierCallId: softphone.id, event: 'ringing' });
    const rung = await callRow(h, call.id);
    const mark = h.fakes.voice.calls.length;
    const taken = await rest(h, 'Sam').call('calls.answer', { id: call.id });
    const dialled = placedSince(h, mark).find((c) => c.to === who.phone) ?? null;
    const picked = dialled === null ? null : await h.fakes.voice.answer(dialled.id);
    const joined = await callRow(h, call.id);
    if (dialled !== null) {
      await h.fakes.voice.talk(dialled.id, 61);
      await h.fakes.voice.hangup(dialled.id);
    }
    const ended = await callRow(h, call.id);
    const entries = await entriesOf(h, who.id, call.id);
    const legs = (row: CallRow) => (row.data['legs'] as { to: string; state: string }[]).map((l) => `${l.to === `user:${sam}` ? 'Sam' : l.to === who.phone ? 'the Contact' : l.to} ${l.state}`);
    expect({
      asked: { softphone: softphone.to === `user:${sam}`, named: softphone.named === call.id },
      answer: { status: call.status, notConfirmed: notConfirmed(call.statusDetail), carrierRef: kept.data['carrierRef'], ended: kept.data['endedAt'] !== null },
      waiting,
      first: answerOf(first),
      rung: { status: rung.data['status'], softphone: rung.data['carrierRef'] === softphone.id, legs: legs(rung), ringFirst: (rung.data['ringFirst'] as { userId: string } | undefined)?.userId === sam },
      taken: said(taken),
      dialled: dialled === null ? null : { named: dialled.named === call.id, detection: dialled.detectMachine === true },
      picked: picked?.status ?? null,
      joined: { status: joined.data['status'], answeredBy: joined.data['answeredBy'] === sam, contactRef: dialled !== null && joined.data['contactRef'] === dialled.id },
      ended: { status: ended.data['status'], durationSeconds: ended.data['durationSeconds'], softphone: ended.data['carrierRef'] === softphone.id },
      conversation: entries.map(({ direction, result, durationSeconds }) => ({ direction, result, durationSeconds })),
      usage: brief(await usageSettled(h, call.id, 1)),
    }).toEqual({
      asked: { softphone: true, named: true },
      answer: { status: 'queued', notConfirmed: true, carrierRef: null, ended: false },
      waiting: { hold: 'open', usage: [] },
      first: '200',
      rung: { status: 'ringing', softphone: true, legs: ['Sam ringing'], ringFirst: true },
      taken: 'ok',
      dialled: { named: true, detection: true },
      picked: 200,
      joined: { status: 'in-progress', answeredBy: true, contactRef: true },
      ended: { status: 'completed', durationSeconds: 61, softphone: true },
      conversation: [{ direction: 'outbound', result: 'answered', durationSeconds: 61 }],
      usage: ['phone:call:<id> 2 settled', 'phone:call:<id>:amd 1 settled', 'phone:call:<id>:app 2 settled', 'phone:call:<id>:conference 2 settled', 'phone:call:<id>:conference:contact 2 settled'],
    });
  }, 300_000);

  it('whose first report is sent twice, again under a new event id, and twice at once, takes the carrier id once and is saved once: one call holds it, one timeline entry, one charge', async () => {
    const number = await buy(h, 'Acme');
    const who = await person(h);
    const { call, carried } = await startLost(h, { contactId: who.id, channelAccountId: number.id });
    const data = { callId: call.id, carrierCallId: carried.id, event: 'ringing' };
    const eventId = `EV${randomUUID()}`;
    const first = await report(h, 'Acme', data, { eventId });
    const adopted = await callRow(h, call.id);
    const replayed = await report(h, 'Acme', data, { eventId });
    const again = await report(h, 'Acme', data);
    const both = await Promise.all([await signedReport(h, 'Acme', data), await signedReport(h, 'Acme', data)].map((send) => send()));
    const after = await callRow(h, call.id);
    await h.fakes.voice.answer(carried.id);
    await h.fakes.voice.talk(carried.id, 45);
    await h.fakes.voice.hangup(carried.id);
    const entries = await entriesOf(h, who.id, call.id);
    expect({
      answers: [first, replayed, again, ...both].map(answerOf),
      applied: [first.data?.applied, replayed.data?.applied],
      adopted: { status: adopted.data['status'], underTheCarriersId: adopted.data['carrierRef'] === carried.id },
      savedOnce: same(adopted, after) ? true : { versions: [adopted.version, after.version] },
      holders: (await holders(h, carried.id)).length,
      ended: (await callRow(h, call.id)).data['status'],
      entries: entries.map((e) => e.result),
      onTimeline: await onTimeline(h, who.id, entries.map((e) => e.id)),
      usage: brief(await usageSettled(h, call.id, 1)),
    }).toEqual({
      answers: ['200', '200', '200', '200', '200'],
      applied: [true, false],
      adopted: { status: 'ringing', underTheCarriersId: true },
      savedOnce: true,
      holders: 1,
      ended: 'completed',
      entries: ['answered'],
      onTimeline: 1,
      usage: ['phone:call:<id> 1 settled', 'phone:call:<id>:app 1 settled'],
    });
  }, 300_000);

  it('a report naming a call that already holds another carrier id (one the carrier confirmed, and a lost one after its first report) is refused not found and changes nothing', async () => {
    const number = await buy(h, 'Acme');
    const live = await start(h, { contactId: (await person(h)).id, channelAccountId: number.id });
    const liveBefore = await callRow(h, live.call.id);
    const forged = unknownCarrierId();
    const onLive = await report(h, 'Acme', { callId: live.call.id, carrierCallId: forged, event: 'completed', durationSeconds: 7 });
    const liveAfter = await callRow(h, live.call.id);
    const lost = await startLost(h, { contactId: (await person(h)).id, channelAccountId: number.id });
    const first = await report(h, 'Acme', { callId: lost.call.id, carrierCallId: lost.carried.id, event: 'ringing' });
    const lostBefore = await callRow(h, lost.call.id);
    const other = unknownCarrierId();
    const onLost = await report(h, 'Acme', { callId: lost.call.id, carrierCallId: other, event: 'completed', durationSeconds: 7 });
    const lostAfter = await callRow(h, lost.call.id);
    expect({
      live: { status: liveBefore.data['status'], answer: answerOf(onLive), unchanged: same(liveBefore, liveAfter), held: await holders(h, forged) },
      lost: { first: answerOf(first), status: lostBefore.data['status'], answer: answerOf(onLost), unchanged: same(lostBefore, lostAfter), held: await holders(h, other) },
    }).toEqual({
      live: { status: 'ringing', answer: '404 not_found', unchanged: true, held: [] },
      lost: { first: '200', status: 'ringing', answer: '404 not_found', unchanged: true, held: [] },
    });
    if (live.carried) await h.fakes.voice.hangup(live.carried.id);
    await h.fakes.voice.hangup(lost.carried.id);
  }, 300_000);

  it('a report naming a call that never reached the carrier (blocked by the consent check, or kept failed with no number to call from) is refused not found and changes nothing', async () => {
    const number = await buy(h, 'Acme');
    const who = await person(h);
    ok(await rest(h, 'Acme Admin').call('consent.withdraw', { contactId: who.id, destination: { phone: who.phone }, channel: 'call', purpose: 'marketing', method: 'staff-request' }), "withdrawing the Contact's marketing calls");
    const blocked = await start(h, { contactId: who.id, channelAccountId: number.id, purpose: 'marketing' });
    const blockedBefore = await callRow(h, blocked.call.id);
    const onBlocked = await report(h, 'Acme', { callId: blocked.call.id, carrierCallId: unknownCarrierId(), event: 'ringing' });
    const blockedAfter = await callRow(h, blocked.call.id);
    const cedar = await buy(h, 'Cedar');
    ok(await rest(h, OWNER, 'Cedar').call('phone-numbers.release', { id: cedar.id }), "releasing Cedar's number");
    const bare = await start(h, { to: fresh() }, OWNER, 'Cedar');
    const bareBefore = await callRow(h, bare.call.id);
    const onBare = await report(h, 'Cedar', { callId: bare.call.id, carrierCallId: unknownCarrierId(), event: 'ringing' });
    const bareAfter = await callRow(h, bare.call.id);
    expect({
      blocked: { status: blocked.call.status, dialled: blocked.carried !== null, answer: answerOf(onBlocked), unchanged: same(blockedBefore, blockedAfter) },
      bare: { status: bare.call.status, number: bareBefore.data['channelAccountId'], dialled: bare.carried !== null, answer: answerOf(onBare), unchanged: same(bareBefore, bareAfter) },
    }).toEqual({
      blocked: { status: 'blocked', dialled: false, answer: '404 not_found', unchanged: true },
      bare: { status: 'failed', number: null, dialled: false, answer: '404 not_found', unchanged: true },
    });
  }, 300_000);

  it("a report naming a call still queued (the carrier placed it, and our commit of its answer was lost) is taken: the call is answered under the carrier's id", async () => {
    const number = await buy(h, 'Acme');
    const who = await person(h);
    const { first, id, carried } = await startLosingCommit(h, { contactId: who.id, channelAccountId: number.id }, randomUUID());
    const queued = await callRow(h, id);
    const picked = await report(h, 'Acme', { callId: id, carrierCallId: carried.id, event: 'answered', leg: who.phone });
    const now = await callRow(h, id);
    expect({
      first: first.ok,
      queued: { status: queued.data['status'], carrierRef: queued.data['carrierRef'], statusDetail: queued.data['statusDetail'], waits: typeof queued.data['awaitsUntil'] === 'string' },
      picked: answerOf(picked),
      on: picked.data?.callId === id,
      now: { status: now.data['status'], underTheCarriersId: now.data['carrierRef'] === carried.id, statusDetail: now.data['statusDetail'], answered: now.data['answeredAt'] !== null, waits: now.data['awaitsUntil'] ?? null },
    }).toEqual({
      first: false,
      queued: { status: 'queued', carrierRef: null, statusDetail: null, waits: true },
      picked: '200',
      on: true,
      now: { status: 'in-progress', underTheCarriersId: true, statusDetail: null, answered: true, waits: null },
    });
    await h.fakes.voice.hangup(carried.id);
  }, 300_000);

  it("a call still queued because our commit was lost, once its report came: the operation tried again dials nothing and leaves the live call as it is, and the call ends completed", async () => {
    const number = await buy(h, 'Acme');
    const who = await person(h);
    const operationId = randomUUID();
    const input = { contactId: who.id, channelAccountId: number.id };
    const { first, id, carried } = await startLosingCommit(h, input, operationId);
    const rang = await report(h, 'Acme', { callId: id, carrierCallId: carried.id, event: 'ringing' });
    const before = await callRow(h, id);
    const hold = await holdOf(h, id);
    const mark = h.fakes.voice.calls.length;
    await rest(h).call('calls.start', input, { operationId });
    const after = await callRow(h, id);
    await h.fakes.voice.answer(carried.id);
    await h.fakes.voice.talk(carried.id, 30);
    await h.fakes.voice.hangup(carried.id);
    const ended = await callRow(h, id);
    expect({
      first: first.ok,
      rang: answerOf(rang),
      live: before.data['status'],
      hold,
      untouched: same(before, after),
      dialled: placedSince(h, mark).length,
      ended: { status: ended.data['status'], durationSeconds: ended.data['durationSeconds'] },
      entries: (await entriesOf(h, who.id, id)).map((e) => e.result),
      usage: brief(await usageSettled(h, id, 1)),
    }).toEqual({ first: false, rang: '200', live: 'ringing', hold: 'open', untouched: true, dialled: 0, ended: { status: 'completed', durationSeconds: 30 }, entries: ['answered'], usage: ['phone:call-retry:<id> 0 released', 'phone:call:<id> 1 settled', 'phone:call:<id>:app 1 settled'] });
  }, 300_000);

  it("regression: calls.start tried again under its operation after its commit was lost and the carrier's report took the call on answers the live call", async () => {
    const number = await buy(h, 'Acme');
    const who = await person(h);
    const operationId = randomUUID();
    const input = { contactId: who.id, channelAccountId: number.id };
    const { id, carried } = await startLosingCommit(h, input, operationId);
    const rang = await report(h, 'Acme', { callId: id, carrierCallId: carried.id, event: 'ringing' });
    const again = await rest(h).call('calls.start', input, { operationId });
    const answer = again.ok ? (again.data as StartedCall) : null;
    await h.fakes.voice.hangup(carried.id);
    expect({ rang: answerOf(rang), again: said(again), same: answer?.id === id, answered: answer?.status }).toEqual({ rang: '200', again: 'ok', same: true, answered: 'ringing' });
  }, 300_000);

  it('a call still queued because our commit was lost, the operation tried again before any report: it waits on, not confirmed, holding a block, nothing dialled again, and its report then takes it on to a settled end', async () => {
    const number = await buy(h, 'Acme');
    const who = await person(h);
    const operationId = randomUUID();
    const input = { contactId: who.id, channelAccountId: number.id };
    const { first, id, carried } = await startLosingCommit(h, input, operationId);
    const mark = h.fakes.voice.calls.length;
    const again = await rest(h).call('calls.start', input, { operationId });
    const answer = again.ok ? (again.data as StartedCall) : null;
    const waiting = await callRow(h, id);
    const hold = await holdOf(h, id);
    const rang = await report(h, 'Acme', { callId: id, carrierCallId: carried.id, event: 'ringing' });
    await h.fakes.voice.answer(carried.id);
    await h.fakes.voice.talk(carried.id, 30);
    await h.fakes.voice.hangup(carried.id);
    expect({
      first: first.ok,
      again: said(again),
      same: answer?.id === id,
      answered: { status: answer?.status, notConfirmed: notConfirmed(answer?.statusDetail) },
      waiting: { status: waiting.data['status'], ended: waiting.data['endedAt'] !== null, hold },
      dialled: placedSince(h, mark).length,
      rang: answerOf(rang),
      ended: (await callRow(h, id)).data['status'],
      minutes: brief(await usageSettled(h, id, 1)).filter((line) => line.startsWith('phone:call:<id> ')),
      holdNow: await holdOf(h, id),
    }).toEqual({
      first: false,
      again: 'ok',
      same: true,
      answered: { status: 'queued', notConfirmed: true },
      waiting: { status: 'queued', ended: false, hold: 'open' },
      dialled: 0,
      rang: '200',
      ended: 'completed',
      minutes: ['phone:call:<id> 1 settled'],
      holdNow: 'settled',
    });
  }, 300_000);

  it("regression: calls.start tried again after its commit was lost holds one block for the call, and none is held once the call is over", async () => {
    const number = await buy(h, 'Acme');
    const who = await person(h);
    const operationId = randomUUID();
    const input = { contactId: who.id, channelAccountId: number.id };
    const { id, carried } = await startLosingCommit(h, input, operationId);
    const firstTrys = (await callRow(h, id)).data['reservationId'];
    const again = await rest(h).call('calls.start', input, { operationId });
    const rang = await report(h, 'Acme', { callId: id, carrierCallId: carried.id, event: 'ringing' });
    await h.fakes.voice.answer(carried.id);
    await h.fakes.voice.talk(carried.id, 30);
    await h.fakes.voice.hangup(carried.id);
    const minutes = brief(await usageSettled(h, id, 1)).filter((line) => line.startsWith('phone:call:<id> '));
    const held = await h.pools.migrator.query<{ state: string }>("SELECT state FROM wallet.reservation WHERE id = ANY($1::uuid[]) AND state IN ('held', 'unknown')", [[firstTrys, (await callRow(h, id)).data['reservationId']]]);
    expect({ again: said(again), rang: answerOf(rang), minutes, stillHeld: held.rows.length }).toEqual({ again: 'ok', rang: '200', minutes: ['phone:call:<id> 1 settled'], stillHeld: 0 });
  }, 300_000);

  it("a report that arrives while calls.start's own ask is in flight settles the call, and calls.start coming back does not put it back to ringing; the same reports again leave the call's version as it is", async () => {
    const number = await buy(h, 'Acme');
    const who = await person(h);
    const port = h.fakes.carrierProvider as unknown as { call: (...args: unknown[]) => Promise<unknown> };
    const real = port.call;
    let early: { status: number; externalId: string } | null = null;
    port.call = async (...args: unknown[]) => {
      port.call = real;
      const placed = (await real.apply(port, args)) as { ok: boolean; ref?: string };
      if (placed.ok && placed.ref !== undefined) early = await h.fakes.voice.answer(placed.ref);
      return placed;
    };
    let outcome: Outcome;
    try {
      outcome = await rest(h).call('calls.start', { contactId: who.id, channelAccountId: number.id });
    } finally {
      port.call = real;
    }
    const answer = outcome.ok ? (outcome.data as StartedCall) : null;
    const seen = early as { status: number; externalId: string } | null;
    if (answer === null || seen === null) throw new Error(`the call was not started with its report first: ${said(outcome)}, the report ${JSON.stringify(seen)}`);
    const settled = await callRow(h, answer.id);
    const names = { callId: answer.id, carrierCallId: seen.externalId };
    const repeats: Posted[] = [await report(h, 'Acme', { ...names, event: 'ringing' }), await report(h, 'Acme', { ...names, event: 'answered', leg: who.phone })];
    const after = await callRow(h, answer.id);
    await h.fakes.voice.talk(seen.externalId, 30);
    await h.fakes.voice.hangup(seen.externalId);
    const contactLeg = (row: CallRow) => (row.data['legs'] as { to: string; state: string }[]).find((l) => l.to === who.phone)?.state;
    expect({
      early: seen.status,
      answered: answer.status,
      settled: { status: settled.data['status'], underTheCarriersId: settled.data['carrierRef'] === seen.externalId, answered: settled.data['answeredAt'] !== null, contact: contactLeg(settled), statusDetail: settled.data['statusDetail'] },
      repeats: repeats.map(answerOf),
      versionKept: same(settled, after) ? true : { versions: [settled.version, after.version] },
      ended: (await callRow(h, answer.id)).data['status'],
      entries: (await entriesOf(h, who.id, answer.id)).map((e) => e.result),
      usage: brief(await usageSettled(h, answer.id, 1)),
    }).toEqual({
      early: 200,
      answered: 'in-progress',
      settled: { status: 'in-progress', underTheCarriersId: true, answered: true, contact: 'connected', statusDetail: null },
      repeats: ['200', '200'],
      versionKept: true,
      ended: 'completed',
      entries: ['answered'],
      usage: ['phone:call:<id> 1 settled', 'phone:call:<id>:app 1 settled'],
    });
  }, 300_000);

  it("a report signed for Acme's carrier account naming a call of Birch whose answer was lost is refused not found and changes nothing: the call waits on, holding its block; signed with Acme's secret for Birch's account, it is unsigned", async () => {
    expect(await otherPlaceRefused(h, { subAccount: 'Birch', owner: OWNER })).toEqual(REFUSED_ELSEWHERE);
  }, 300_000);

  it("a report signed for Acme's carrier account naming a call of another Account whose answer was lost is refused not found and changes nothing: the call waits on, holding its block", async () => {
    expect(await otherPlaceRefused(h, { subAccount: 'Juniper', owner: 'Owner of Juniper' })).toEqual(REFUSED_ELSEWHERE);
  }, 300_000);

  it("nothing of a call that waits for the carrier reaches another Sub-account or another Account: their staff do not see it, cannot hang it up, change or transfer it, and their carrier accounts' reports naming it are refused not found", async () => {
    expect(await hiddenElsewhere(h)).toEqual(HIDDEN_ELSEWHERE);
  }, 300_000);

  it('a report naming a lost call under a carrier id another of our calls holds is a report on that other call: the id is not taken from it, and the lost call still takes its own', async () => {
    const number = await buy(h, 'Acme');
    const other = await start(h, { contactId: (await person(h)).id, channelAccountId: number.id });
    if (!other.carried) throw new Error('the other call was not dialled');
    const lost = await startLost(h, { contactId: (await person(h)).id, channelAccountId: number.id });
    const before = await callRow(h, lost.call.id);
    const posted = await report(h, 'Acme', { callId: lost.call.id, carrierCallId: other.carried.id, event: 'answered' });
    const after = await callRow(h, lost.call.id);
    const held = await holders(h, other.carried.id);
    const own = await report(h, 'Acme', { callId: lost.call.id, carrierCallId: lost.carried.id, event: 'ringing' });
    expect({
      answer: answerOf(posted),
      on: posted.data?.callId === other.call.id ? 'the other call' : posted.data?.callId,
      otherCall: (await callRow(h, other.call.id)).data['status'],
      lostUnchanged: same(before, after),
      held: held.map((id) => (id === other.call.id ? 'the other call' : id === lost.call.id ? 'the lost call' : id)),
      own: answerOf(own),
      lostNow: (await callRow(h, lost.call.id)).data['carrierRef'] === lost.carried.id,
    }).toEqual({ answer: '200', on: 'the other call', otherCall: 'in-progress', lostUnchanged: true, held: ['the other call'], own: '200', lostNow: true });
    await h.fakes.voice.hangup(other.carried.id);
    await h.fakes.voice.hangup(lost.carried.id);
  }, 300_000);

  it('reports out of order: a completed report first ends the waiting call missed under the carrier id, on the timeline, its block given back, and a ringing and an answered report after it change nothing more', async () => {
    const number = await buy(h, 'Acme');
    const who = await person(h);
    const { call, carried } = await startLost(h, { contactId: who.id, channelAccountId: number.id });
    const names = { callId: call.id, carrierCallId: carried.id };
    const done = await report(h, 'Acme', { ...names, event: 'completed', durationSeconds: 0 });
    const ended = await callRow(h, call.id);
    const rang = await report(h, 'Acme', { ...names, event: 'ringing' });
    const picked = await report(h, 'Acme', { ...names, event: 'answered', leg: who.phone });
    const after = await callRow(h, call.id);
    const entries = await entriesOf(h, who.id, call.id);
    expect({
      answers: [done, rang, picked].map(answerOf),
      ended: { ...shape(ended), carrierRef: ended.data['carrierRef'] === carried.id },
      after: { ...shape(after), carrierRef: after.data['carrierRef'] === carried.id, endedAt: after.data['endedAt'] === ended.data['endedAt'], answeredAt: after.data['answeredAt'] },
      conversation: entries.map(({ result, durationSeconds }) => ({ result, durationSeconds })),
      usage: brief(await usageSettled(h, call.id, 1)),
      endings: await endings(h, call.id),
    }).toEqual({
      answers: ['200', '200', '200'],
      ended: { status: 'missed', statusDetail: null, carrierRef: true, ended: true, durationSeconds: 0 },
      after: { status: 'missed', statusDetail: null, carrierRef: true, ended: true, durationSeconds: 0, endedAt: true, answeredAt: null },
      conversation: [{ result: 'missed', durationSeconds: 0 }],
      usage: ['phone:call:<id> 0 released'],
      endings: ['calls.ended missed 0'],
    });
  }, 300_000);

  it('calls.start tried again under its operation once the report took the call on answers what it first answered, dials nothing, and the live call ends completed and settled once', async () => {
    const number = await buy(h, 'Acme');
    const who = await person(h);
    const operationId = randomUUID();
    const input = { contactId: who.id, channelAccountId: number.id };
    const { call, carried } = await startLost(h, input, OWNER, 'Acme', operationId);
    const first = await report(h, 'Acme', { callId: call.id, carrierCallId: carried.id, event: 'ringing' });
    const mark = h.fakes.voice.calls.length;
    const again = await rest(h).call('calls.start', input, { operationId });
    const answer = again.ok ? (again.data as StartedCall) : null;
    const live = (await callRow(h, call.id)).data['status'];
    await h.fakes.voice.answer(carried.id);
    await h.fakes.voice.talk(carried.id, 30);
    await h.fakes.voice.hangup(carried.id);
    expect({
      first: answerOf(first),
      again: said(again),
      same: answer?.id === call.id,
      answered: answer?.status,
      live,
      dialled: placedSince(h, mark).length,
      ended: (await callRow(h, call.id)).data['status'],
      usage: brief(await usageSettled(h, call.id, 1)),
    }).toEqual({ first: '200', again: 'ok', same: true, answered: 'queued', live: 'ringing', dialled: 0, ended: 'completed', usage: ['phone:call:<id> 1 settled', 'phone:call:<id>:app 1 settled'] });
  }, 300_000);

  it('regression: of two reports naming one waiting call under different carrier ids at the same moment, one is taken and the other refused not found, and the call holds the id of the one taken', async () => {
    const number = await buy(h, 'Acme');
    const rounds: { taken: number; holds: string }[] = [];
    for (let round = 0; round < 5; round++) {
      const { call, carried } = await startLost(h, { contactId: (await person(h)).id, channelAccountId: number.id });
      const forged = unknownCarrierId();
      const ids = [carried.id, forged];
      const sends = [
        await signedReport(h, 'Acme', { callId: call.id, carrierCallId: carried.id, event: 'answered' }),
        await signedReport(h, 'Acme', { callId: call.id, carrierCallId: forged, event: 'completed', durationSeconds: 0 }),
      ];
      const answers = await Promise.all(sends.map((send) => send()));
      const winner = ids[answers.findIndex((a) => a.status === 200)];
      const held = (await callRow(h, call.id)).data['carrierRef'];
      rounds.push({ taken: answers.filter((a) => a.status === 200).length, holds: held === winner ? 'the id of the report taken' : `another id (${String(held)})` });
      await h.fakes.voice.hangup(carried.id);
    }
    expect(rounds, 'in each round one report is taken and the other refused').toEqual(Array.from({ length: 5 }, () => ({ taken: 1, holds: 'the id of the report taken' })));
  }, 300_000);

  it('hung up from the softphone while it waits, the call ends failed with its block given back and calls.ended raised once; a report naming it afterwards is refused not found and changes nothing', async () => {
    const number = await buy(h, 'Acme');
    const who = await person(h);
    const { call, carried } = await startLost(h, { contactId: who.id, channelAccountId: number.id });
    const hung = await rest(h).call('calls.hangup', { id: call.id });
    const answer = hung.ok ? (hung.data as StartedCall) : null;
    const ended = await callRow(h, call.id);
    const usage = brief(await usageSettled(h, call.id, 1));
    const late = await report(h, 'Acme', { callId: call.id, carrierCallId: carried.id, event: 'ringing' });
    const after = await callRow(h, call.id);
    expect({
      hung: said(hung),
      answered: answer?.status,
      ended: { status: ended.data['status'], ended: ended.data['endedAt'] !== null, carrierRef: ended.data['carrierRef'], durationSeconds: ended.data['durationSeconds'] },
      usage,
      hold: await holdOf(h, call.id),
      endings: await endings(h, call.id),
      atTheCarrier: { asked: carried.controls.map((c) => c.kind), outcome: carried.outcome },
      late: answerOf(late),
      unchanged: same(ended, after),
    }).toEqual({
      hung: 'ok',
      answered: 'failed',
      ended: { status: 'failed', ended: true, carrierRef: null, durationSeconds: 0 },
      usage: ['phone:call:<id> 0 released'],
      hold: 'settled',
      endings: ['calls.ended failed 0'],
      atTheCarrier: { asked: [], outcome: 'ringing' },
      late: '404 not_found',
      unchanged: true,
    });
    await h.fakes.voice.hangup(carried.id);
  }, 300_000);

  it.each(['undo', 'edit'] as const)('a note %s between the carrier adding a participant and the operation retry keeps the one dialled leg', async (change) => {
    const number = await buy(h, 'Acme');
    const { call, carried } = await start(h, { contactId: (await person(h)).id, channelAccountId: number.id });
    if (!carried) throw new Error('the fake carrier received no call');
    await h.fakes.voice.answer(carried.id);
    const before = (await callRow(h, call.id)).data['notes'];
    ok(await rest(h).call('calls.update', { id: call.id, notes: 'Arrange a follow-up' }), 'adding a note');
    const entryId = await entryOf(h, 'calls.update', call.id);
    const input = { id: call.id, number: fresh() };
    const operationId = randomUUID();
    h.loseCommit('calls.add-participant');
    const lost = await rest(h).call('calls.add-participant', input, { operationId });
    expect(lost.ok, 'the post-carrier transaction was interrupted').toBe(false);
    expect(carried.controls.filter((action) => action.kind === 'leg')).toHaveLength(1);
    if (change === 'undo') {
      const undone = ok<{ conflicts: unknown[] }>(await rest(h).call('activity-log.undo', { entryId }), 'undoing just the note');
      expect(undone.conflicts).toEqual([]);
    } else {
      ok(await rest(h).call('calls.update', { id: call.id, notes: 'Appointment confirmed' }), 'editing just the note');
    }
    const expectedNotes = change === 'undo' ? before : 'Appointment confirmed';
    expect((await callRow(h, call.id)).data['notes']).toEqual(expectedNotes);
    ok(await rest(h).call('calls.add-participant', input, { operationId }), 'retrying the original operation');
    expect(carried.controls.filter((action) => action.kind === 'leg'), 'the fake carrier added the participant once').toHaveLength(1);
    const stored = (await callRow(h, call.id)).data;
    expect(stored['notes']).toEqual(expectedNotes);
    expect(stored).not.toHaveProperty('asking');
    expect(stored).not.toHaveProperty('asked');
    await h.fakes.voice.hangup(carried.id);
  }, 180_000);

  it("a transfer and an added person whose leg the carrier dialled with its answer not known are kept as dialled, not refused, and the operation tried again dials no second leg", async () => {
    const number = await buy(h, 'Acme');
    const port = h.fakes.carrierProvider as unknown as { control: (ref: string, change: { kind: string }) => Promise<unknown> };
    const real = port.control;
    const seen: Record<string, unknown> = {};
    for (const tool of ['calls.transfer', 'calls.add-participant'] as const) {
      const { call, carried } = await start(h, { contactId: (await person(h)).id, channelAccountId: number.id });
      if (!carried) throw new Error('the call was not dialled');
      await h.fakes.voice.answer(carried.id);
      const leg = fresh();
      const input = tool === 'calls.transfer' ? { id: call.id, to: { number: leg } } : { id: call.id, number: leg };
      const operationId = randomUUID();
      port.control = async (ref, change) => {
        const done = await real.call(port, ref, change);
        if (change.kind !== 'leg') return done;
        port.control = real;
        return { ok: false, reason: 'The carrier did not answer.', unknown: true };
      };
      let first: Outcome;
      try {
        first = await rest(h).call(tool, input, { operationId });
      } finally {
        port.control = real;
      }
      const again = await rest(h).call(tool, input, { operationId });
      const legs = ((await callRow(h, call.id)).data['legs'] as { to: string; state: string }[]).filter((l) => l.to === leg).map((l) => l.state);
      seen[tool] = { first: said(first), again: said(again), dialled: carried.controls.filter((c) => c.kind === 'leg').length, legs };
      await h.fakes.voice.hangup(carried.id);
    }
    const once = { first: 'ok', again: 'ok', dialled: 1, legs: ['ringing'] };
    expect(seen).toEqual({ 'calls.transfer': once, 'calls.add-participant': once });
  }, 300_000);

  it("regression: on a call that waits for the carrier, a mute and a transfer to a User are refused as not answered yet, changing nothing; the carrier is asked nothing, and once the report takes the call on it rings unmuted", async () => {
    const number = await buy(h, 'Acme');
    const who = await person(h);
    const sam = h.world.user('Sam').id;
    const { call, carried } = await startLost(h, { contactId: who.id, channelAccountId: number.id });
    const muted = await rest(h).call('calls.update', { id: call.id, muted: true });
    const transferred = await rest(h).call('calls.transfer', { id: call.id, to: { userId: sam } });
    const waiting = await callRow(h, call.id);
    const asked = carried.controls.map((c) => c.kind);
    const first = await report(h, 'Acme', { callId: call.id, carrierCallId: carried.id, event: 'ringing' });
    const live = await callRow(h, call.id);
    const transfers = (row: CallRow) => (row.data['legs'] as { to: string; state: string; kind?: string }[]).filter((l) => l.kind === 'transfer').map((l) => `${l.to === `user:${sam}` ? 'Sam' : l.to} ${l.state}`);
    expect({
      muted: said(muted),
      transferred: said(transferred),
      waiting: { status: waiting.data['status'], muted: waiting.data['muted'], transfers: transfers(waiting) },
      asked,
      first: answerOf(first),
      live: { status: live.data['status'], muted: live.data['muted'], transfers: transfers(live) },
      askedSince: carried.controls.map((c) => c.kind),
    }).toEqual({
      muted: 'invalid_input: The call has not been answered yet, so there is nobody on it to mute.',
      transferred: 'invalid_input: The call has not been answered yet, so there is nobody on it to transfer.',
      waiting: { status: 'queued', muted: false, transfers: [] },
      asked: [],
      first: '200',
      live: { status: 'ringing', muted: false, transfers: [] },
      askedSince: [],
    });
    await h.fakes.voice.hangup(carried.id);
  }, 300_000);

  it('a first report after the 4 hours is refused not found and changes nothing, also before the give-up has run', async () => {
    const number = await buy(h, 'Acme');
    const who = await person(h);
    const { call, carried } = await startLost(h, { contactId: who.id, channelAccountId: number.id });
    await h.clock.advance(4 * HOUR + MINUTE);
    const before = await callRow(h, call.id);
    const first = await report(h, 'Acme', { callId: call.id, carrierCallId: carried.id, event: 'ringing' });
    const after = await callRow(h, call.id);
    expect({
      waited: Math.round((h.clock.now() - Date.parse(String(before.data['startedAt']))) / MINUTE),
      before: before.data['status'],
      first: answerOf(first),
      unchanged: same(before, after),
      held: await holders(h, carried.id),
      entries: (await entriesOf(h, who.id, call.id)).map((e) => e.result),
    }).toEqual({ waited: 241, before: 'queued', first: '404 not_found', unchanged: true, held: [], entries: [] });
    await h.fakes.voice.hangup(carried.id);
  }, 300_000);
});

describe('a call whose carrier answer was lost, with the carrier behind the relay', () => {
  let h: Harness;
  beforeAll(async () => {
    h = await bootPhone({ relay: { phone: true } });
  }, 10 * 60_000);
  afterAll(async () => {
    await h?.close();
  });

  it("waits and then goes on from the carrier's ringing, answered and completed reports naming it, as it does directly", async () => {
    expect(h.fakes.relay.relayed(h.fakes.carrierProvider.provider), 'the carrier is behind the relay').toBe(true);
    const at = h.fakes.relay.calls.length;
    expect(await lostAnswerThenReports(h)).toEqual(WENT_ON);
    const asks = h.fakes.relay.calls.slice(at).filter((c) => c.seam === 'phone.carrier' && c.method === 'call');
    expect(asks.map((c) => `${c.status ?? 'none'}${c.ran ? '+' : ''}`), 'the relay ran the one ask, and its answer never came back').toEqual(['none+']);
  }, 300_000);
});

describe('a call whose carrier answer was lost, with the workflow engine running', () => {
  let h: Harness;
  beforeAll(async () => {
    h = await established(await boot({ tools: defaultTools, engine: true }));
    ok(await rest(h, OWNER, null).call('wallet.topups.create', { amount: { amountMicros: 500_000_000, currency: 'USD' } }), "topping up Harbor's Wallet");
  }, 10 * 60_000);
  afterAll(async () => {
    await h?.close();
  });

  it('regression: a workflow that starts when a call ends runs once for a call whose carrier answer was lost: when it really ends, with how it ended', async () => {
    const number = await buy(h, 'Acme');
    const step = note(`A call ended ${key('n')}`);
    const wf = await live(h, { format: 1, triggers: [{ id: key('t'), kind: 'call.ended', options: { direction: 'outbound' }, filter: null, start: step.id }], steps: [step], settings: { reentry: true } });
    const runs = async (contactId: string) => {
      const until = Date.now() + 20_000;
      while ((await enrollmentRows(h, wf.id, contactId)).length < 1 && Date.now() < until) await sleep(100);
      await h.engine?.settle();
      await sleep(1_500);
      await h.engine?.settle();
      const { rows } = await h.pools.admin.query<{ outcome: string | null }>(
        "SELECT log -> 0 -> 'input' ->> 'outcome' AS outcome FROM workflow_enrollments WHERE workflow_id = $1 AND record_id = $2 AND deleted_at IS NULL AND NOT test ORDER BY started_at",
        [wf.id, contactId],
      );
      return rows.map((r) => r.outcome);
    };
    const one = await person(h);
    const confirmed = await start(h, { contactId: one.id, channelAccountId: number.id });
    if (!confirmed.carried) throw new Error('the confirmed call was not dialled');
    await h.fakes.voice.answer(confirmed.carried.id);
    await h.fakes.voice.talk(confirmed.carried.id, 30);
    await h.fakes.voice.hangup(confirmed.carried.id);
    const once = await runs(one.id);
    if (once.join() !== 'answered') throw new Error(`a call the carrier confirmed started the workflow ${JSON.stringify(once)}, not once as it ended answered`);
    const two = await person(h);
    const lost = await startLost(h, { contactId: two.id, channelAccountId: number.id });
    await h.engine?.settle();
    const whileWaiting = await endings(h, lost.call.id);
    await h.fakes.voice.answer(lost.carried.id);
    await h.fakes.voice.talk(lost.carried.id, 30);
    await h.fakes.voice.hangup(lost.carried.id);
    expect({ whileWaiting, runs: await runs(two.id), endings: await endings(h, lost.call.id) }).toEqual({ whileWaiting: [], runs: ['answered'], endings: ['calls.ended answered 30'] });
  }, 300_000);

  it('regression: a call that waits holds its first Wallet block, so an empty Wallet refuses a second call meanwhile, and once its report takes it on it gets the warning tone and ends as its minutes run out', async () => {
    const JUNIPER = 'Owner of Juniper';
    const fund = async (micros: number) => ok(await rest(h, JUNIPER, null).call('wallet.topups.create', { amount: { amountMicros: micros, currency: 'USD' } }), "topping up Juniper's Wallet");
    const available = async () =>
      (await h.pools.admin.query<{ available: string }>('SELECT coalesce(sum(available), 0)::text AS available FROM wallet.balance_row WHERE account_id = $1', [h.world.account('Juniper').id])).rows[0]?.available;
    await fund(1_250_000 + 70_000);
    const number = await buy(h, 'Juniper', fresh(), JUNIPER);
    if ((await available()) !== '70000') throw new Error(`Juniper's Wallet holds ${String(await available())}, not one block`);
    const confirmed = await start(h, { contactId: (await person(h, 'Juniper', JUNIPER)).id, channelAccountId: number.id }, JUNIPER, 'Juniper');
    if (!confirmed.carried) throw new Error(`the confirmed call was not dialled: ${confirmed.call.statusDetail ?? ''}`);
    await h.fakes.voice.answer(confirmed.carried.id);
    await h.clock.advance(4 * MINUTE + 40_000);
    const warned = confirmed.carried.heard.includes('warning-tone');
    await h.clock.advance(MINUTE);
    const over = shape(await callRow(h, confirmed.call.id));
    if (!warned || over['statusDetail'] !== 'The call ended: the Wallet could not cover more minutes.') throw new Error(`the confirmed call was not ended by the Wallet: warned ${String(warned)}, ${JSON.stringify(over)}`);
    await usageSettled(h, confirmed.call.id, 1);
    await fund(70_000);
    if ((await available()) !== '70000') throw new Error(`Juniper's Wallet holds ${String(await available())}, not one block`);
    const lost = await startLost(h, { contactId: (await person(h, 'Juniper', JUNIPER)).id, channelAccountId: number.id }, JUNIPER, 'Juniper');
    try {
      const second = await start(h, { contactId: (await person(h, 'Juniper', JUNIPER)).id, channelAccountId: number.id }, JUNIPER, 'Juniper');
      await h.fakes.voice.answer(lost.carried.id);
      await h.clock.advance(4 * MINUTE + 40_000);
      const tone = lost.carried.heard.includes('warning-tone');
      await h.clock.advance(MINUTE);
      const now = shape(await callRow(h, lost.call.id));
      expect({
        second: { status: second.call.status, reason: second.call.blockedReason, dialled: second.carried !== null },
        tone,
        status: now['status'],
        statusDetail: now['statusDetail'],
        durationSeconds: now['durationSeconds'],
        usage: brief(await usageSettled(h, lost.call.id, 1)),
        left: await available(),
      }).toEqual({
        second: { status: 'blocked', reason: 'wallet-empty', dialled: false },
        tone: true,
        status: 'completed',
        statusDetail: 'The call ended: the Wallet could not cover more minutes.',
        durationSeconds: 300,
        usage: ['phone:call:<id> 5 settled'],
        left: '0',
      });
    } finally {
      await h.fakes.voice.hangup(lost.carried.id).catch(() => undefined);
    }
  }, 300_000);

  it("a workflow's call step whose call to the Contact was placed with its answer lost: the User's softphone stays on the call, which waits; the Contact's answered report joins them, and the step takes its answered branch, not user-no-answer", async () => {
    const number = await buy(h, 'Acme');
    const who = await person(h);
    const sam = h.world.user('Sam').id;
    ok(await rest(h, 'Acme Admin').call('consent.record', { contactId: who.id, destination: { phone: who.phone }, channel: 'call', purpose: 'marketing', source: 'attack', wording: 'Yes, you may call me.' }), 'recording consent to calls');
    const branches = ['answered', 'voicemail', 'busy', 'user-no-answer', 'no-answer'];
    const mark = key('rang');
    const tags = branches.map((id) => tag(`${mark}-${id}`));
    const step = { id: key('call'), kind: 'call', channelAccountId: number.id, ringFirst: { userId: sam }, detectVoicemail: true, branches: branches.map((id, i) => ({ id, next: tags[i]?.id ?? null })) };
    const wf = await live(h, { format: 1, triggers: [], steps: [step, ...tags], settings: {} });
    const placed = h.fakes.voice.calls.length;
    const enrollment = await enrol(h, wf.id, who.id);
    const until = async <T>(check: () => T | null | Promise<T | null>, what: string): Promise<T> => {
      const end = Date.now() + 40_000;
      for (;;) {
        await h.engine?.settle();
        const value = await check();
        if (value !== null) return value;
        if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
        await sleep(100);
      }
    };
    const stepNow = async () => {
      const e = ok<{ status: string; log: { stepId: string | null; outcome: string; branch: string | null }[] }>(await rest(h).call('workflows.enrollments.get', { id: enrollment.id }), 'reading the Enrollment');
      const entry = e.log.filter((l) => l.stepId === step.id).at(-1);
      return { outcome: entry?.outcome ?? null, branch: entry?.branch ?? null };
    };
    const softphone = await until(() => placedSince(h, placed).find((c) => c.to === `user:${sam}`) ?? null, "Sam's softphone to ring");
    const callId = softphone.named ?? '';
    const dialledFrom = h.fakes.voice.calls.length;
    const taken = await losingTheAnswer(h, () => rest(h, 'Sam').call('calls.answer', { id: callId }));
    const contactCall = placedSince(h, dialledFrom).find((c) => c.to === who.phone) ?? null;
    if (contactCall === null) throw new Error(`the carrier was not asked to call the Contact: ${said(taken)}`);
    await h.engine?.settle();
    const waiting = await callRow(h, callId);
    const waitingStep = await stepNow();
    const whileWaiting = { softphone: softphone.outcome, endings: await endings(h, callId), hold: await holdOf(h, callId) };
    const picked = await h.fakes.voice.answer(contactCall.id);
    const joined = await callRow(h, callId);
    const bridged = softphone.legs.some((l) => l.to === who.phone && l.state === 'connected');
    const took = await until(async () => ((await stepNow()).outcome === 'waiting' ? null : stepNow()), 'the call step to go on');
    await h.fakes.voice.talk(contactCall.id, 61);
    await h.fakes.voice.hangup(contactCall.id);
    await h.engine?.settle();
    const ended = await callRow(h, callId);
    const tagged = ok<{ tags: { name: string }[] }>(await rest(h).call('contacts.get', { id: who.id }), 'reading the Contact').tags.map((t) => t.name).filter((name) => name.startsWith(`${mark}-`));
    expect({
      taken: said(taken),
      asked: { named: contactCall.named === callId, detection: contactCall.detectMachine === true },
      waiting: { status: waiting.data['status'], notConfirmed: notConfirmed(waiting.data['statusDetail']), contactRef: waiting.data['contactRef'] ?? null, waits: typeof waiting.data['awaitsUntil'] === 'string', ended: waiting.data['endedAt'] !== null },
      waitingStep,
      whileWaiting,
      picked: picked.status,
      joined: { status: joined.data['status'], contactRef: joined.data['contactRef'] === contactCall.id, answeredBy: joined.data['answeredBy'] === sam, statusDetail: joined.data['statusDetail'], waits: joined.data['awaitsUntil'] ?? null },
      bridged,
      took: took.branch,
      tagged: tagged.map((name) => name.slice(mark.length + 1)),
      ended: { status: ended.data['status'], durationSeconds: ended.data['durationSeconds'] },
      softphone: softphone.outcome,
      usage: brief(await usageSettled(h, callId, 1)),
      endings: await endings(h, callId),
    }).toEqual({
      taken: 'ok',
      asked: { named: true, detection: true },
      waiting: { status: 'ringing', notConfirmed: true, contactRef: null, waits: true, ended: false },
      waitingStep: { outcome: 'waiting', branch: null },
      whileWaiting: { softphone: 'connected', endings: [], hold: 'open' },
      picked: 200,
      joined: { status: 'in-progress', contactRef: true, answeredBy: true, statusDetail: null, waits: null },
      bridged: true,
      took: 'answered',
      tagged: ['answered'],
      ended: { status: 'completed', durationSeconds: 61 },
      softphone: 'ended',
      usage: ['phone:call:<id> 2 settled', 'phone:call:<id>:amd 1 settled', 'phone:call:<id>:app 2 settled', 'phone:call:<id>:conference 2 settled', 'phone:call:<id>:conference:contact 2 settled'],
      endings: ['calls.ended answered 61'],
    });
  }, 300_000);

  it('at 3 hours 59 minutes a first report is still taken, on the block held since the start; with none, the call is given up at 4 hours: failed, its block released, calls.ended raised once, and a report after that refused not found', async () => {
    const number = await buy(h, 'Acme');
    const one = await person(h);
    const two = await person(h);
    const reported = await startLost(h, { contactId: one.id, channelAccountId: number.id });
    const silent = await startLost(h, { contactId: two.id, channelAccountId: number.id });
    await h.clock.advance(4 * HOUR - MINUTE);
    const atTheEdge = { statuses: [(await callRow(h, reported.call.id)).data['status'], (await callRow(h, silent.call.id)).data['status']], holds: [await holdOf(h, reported.call.id), await holdOf(h, silent.call.id)], endings: await endings(h, silent.call.id) };
    const inTime = await report(h, 'Acme', { callId: reported.call.id, carrierCallId: reported.carried.id, event: 'ringing' });
    const takenOn = await callRow(h, reported.call.id);
    await h.clock.advance(2 * MINUTE);
    const gone = await callRow(h, silent.call.id);
    const late = await report(h, 'Acme', { callId: silent.call.id, carrierCallId: silent.carried.id, event: 'ringing' });
    const after = await callRow(h, silent.call.id);
    await h.fakes.voice.answer(reported.carried.id);
    await h.fakes.voice.talk(reported.carried.id, 30);
    await h.fakes.voice.hangup(reported.carried.id);
    expect({
      atTheEdge,
      inTime: answerOf(inTime),
      takenOn: { status: takenOn.data['status'], underTheCarriersId: takenOn.data['carrierRef'] === reported.carried.id },
      wentOn: { status: (await callRow(h, reported.call.id)).data['status'], usage: brief(await usageSettled(h, reported.call.id, 1)), endings: await endings(h, reported.call.id) },
      gone: { status: gone.data['status'], statusDetail: gone.data['statusDetail'], ended: gone.data['endedAt'] !== null, carrierRef: gone.data['carrierRef'], waits: gone.data['awaitsUntil'] ?? null },
      givenBack: { usage: brief(await usageSettled(h, silent.call.id, 1)), hold: await holdOf(h, silent.call.id), endings: await endings(h, silent.call.id) },
      late: answerOf(late),
      unchanged: same(gone, after),
      held: await holders(h, silent.carried.id),
    }).toEqual({
      atTheEdge: { statuses: ['queued', 'queued'], holds: ['open', 'open'], endings: [] },
      inTime: '200',
      takenOn: { status: 'ringing', underTheCarriersId: true },
      wentOn: { status: 'completed', usage: ['phone:call:<id> 1 settled', 'phone:call:<id>:app 1 settled'], endings: ['calls.ended answered 30'] },
      gone: { status: 'failed', statusDetail: 'The carrier never confirmed the call, so it was marked failed.', ended: true, carrierRef: null, waits: null },
      givenBack: { usage: ['phone:call:<id> 0 released'], hold: 'settled', endings: ['calls.ended failed 0'] },
      late: '404 not_found',
      unchanged: true,
      held: [],
    });
    await h.fakes.voice.hangup(silent.carried.id);
  }, 300_000);

  it('open: a 911 call whose carrier answer was lost and is never reported is still queued after the 4 hours, with no end planned, and a report naming it then is refused not found', async () => {
    const number = await buy(h, 'Acme');
    const { call, carried } = await startLost(h, { to: '911', channelAccountId: number.id });
    const kept = await callRow(h, call.id);
    await h.clock.advance(4 * HOUR + MINUTE);
    const still = await callRow(h, call.id);
    const late = await report(h, 'Acme', { callId: call.id, carrierCallId: carried.id, event: 'ringing' });
    const after = await callRow(h, call.id);
    expect({
      asked: { to: carried.to, named: carried.named === call.id },
      answer: { status: call.status, notConfirmed: notConfirmed(call.statusDetail), emergency: kept.data['emergency'], hold: await holdOf(h, call.id) },
      still: { status: still.data['status'], ended: still.data['endedAt'] !== null, unchanged: same(kept, still) },
      endings: await endings(h, call.id),
      late: answerOf(late),
      unchanged: same(still, after),
    }).toEqual({
      asked: { to: '911', named: true },
      answer: { status: 'queued', notConfirmed: true, emergency: true, hold: 'none' },
      still: { status: 'queued', ended: false, unchanged: true },
      endings: [],
      late: '404 not_found',
      unchanged: true,
    });
    await h.fakes.voice.hangup(carried.id);
  }, 300_000);
});
