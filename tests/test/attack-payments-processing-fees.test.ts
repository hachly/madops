// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { ROLE_ACTIONS } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Driver, Harness, Outcome } from '../src/index.ts';
import { OWNER, code, deliver, ok, rest, said, usd, type Money } from './attack-payments.ts';
import { DAY, bootLifecycle, emailsTo } from './attack-payments-lifecycle.ts';
import { asRole } from './attack-records.ts';
import {
  FEE_GET,
  FEE_UPDATE,
  type FeeRow,
  type Invoice,
  type Paid,
  type Terms,
  accountIdOf,
  chargedSince,
  feeColumns,
  feeOff,
  invoiceOf,
  invoiceRead,
  micros,
  money,
  owner as ownerOf,
  pageOf,
  payAsShown,
  payer,
  payOnPage,
  paymentsOfInvoice,
  refundedSince,
  setFee,
  usdMicros,
} from './attack-payments-processing-fees.ts';

let h: Harness;
let acme = '';
beforeAll(async () => {
  h = await bootLifecycle();
  acme = await accountIdOf(h);
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const LONG = 5 * 60_000;
const owner = (subAccount = 'Acme'): Driver => ownerOf(h, subAccount);
const settle = async () => {
  for (let i = 0; i < 3; i++) await h.engine?.settle();
};
const sub = (name: string): string => h.world.subAccount(name).id;
const entryOf = (outcome: Outcome): string | undefined => (outcome.ok ? outcome.operation?.entryId : undefined);
const paths = (outcome: Outcome): string[] => (outcome.ok ? [] : (outcome.error.fields ?? []).map((f) => f.path));
const soft = <T>(outcome: Outcome): T | null => (outcome.ok ? (outcome.data as T) : null);
const names = (outcome: Outcome, field: string): boolean => paths(outcome).some((p) => p === field || p.startsWith(`${field}.`));
const RESTRICTED = /restricted or not allowed in some countries/;
const NO_FEE: Terms = { on: false, basisPoints: 0, flat: null, methods: ['card'] };
const termsOf = (row: FeeRow | undefined | null): Terms | null => (row ? { on: row.on, basisPoints: row.basisPoints, flat: row.flat, methods: row.methods } : null);

async function feesOf(subAccount = 'Acme', who: Driver = owner(subAccount)): Promise<{ fees: FeeRow[]; notice: string }> {
  return ok<{ fees: FeeRow[]; notice: string }>(await who.call(FEE_GET, {}), `reading ${subAccount}'s processing fees`);
}
async function acmeFee(): Promise<Terms | null> {
  return termsOf((await feesOf()).fees.find((f) => f.paymentAccountId === acme));
}
async function rowOf(id: string): Promise<{ version: number; fee: unknown }> {
  const { rows } = await h.pools.admin.query<{ version: string; processing_fee: unknown }>('SELECT version, processing_fee FROM payments.accounts WHERE id = $1', [id]);
  return { version: Number(rows[0]?.version ?? -1), fee: rows[0]?.processing_fee ?? null };
}
async function entriesIn(subAccount = 'Acme'): Promise<number> {
  const { rows } = await h.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM activity_log WHERE action = $1 AND sub_account_id = $2', [FEE_UPDATE, sub(subAccount)]);
  return rows[0]?.n ?? -1;
}
async function linesOf(entryId: string | undefined): Promise<number> {
  if (!entryId) return -1;
  const { rows } = await h.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM activity_log_lines WHERE entry_id = $1', [entryId]);
  return rows[0]?.n ?? -1;
}

describe('reading and changing a fee', () => {
  const seen = {
    first: null as { fee: FeeRow | undefined; notice: string } | null,
    stored0: null as unknown,
    set: null as { fee: FeeRow; warnings: string[] } | null,
    read: null as Terms | null,
    stored: null as unknown,
    entries: 0,
    lines: 0,
    leftOut: null as Terms | null,
    before: { entries: 0, version: 0 },
    repeats: [] as { said: string; entry: string | undefined; entries: number; version: number; warned: boolean }[],
    off: null as { fee: Terms | null; warnings: string[] } | null,
    undone: null as Terms | null,
    storedUndone: null as unknown,
  };
  beforeAll(async () => {
    const got = await feesOf();
    seen.first = { fee: got.fees.find((f) => f.paymentAccountId === acme), notice: got.notice };
    seen.stored0 = (await rowOf(acme)).fee;
    const before = await entriesIn();
    const set = await owner().call(FEE_UPDATE, { paymentAccountId: acme, on: true, basisPoints: 290, flat: { amount: 0.3, currency: 'USD' } });
    seen.set = ok<{ fee: FeeRow; warnings: string[] }>(set, 'switching a 2.9% + 0.30 fee on');
    seen.read = await acmeFee();
    seen.stored = (await rowOf(acme)).fee;
    seen.entries = (await entriesIn()) - before;
    seen.lines = await linesOf(entryOf(set));
    seen.leftOut = termsOf(ok<{ fee: FeeRow }>(await owner().call(FEE_UPDATE, { paymentAccountId: acme, methods: ['card', 'apple-pay'] }), 'naming Apple Pay too').fee);
    seen.before = { entries: await entriesIn(), version: (await rowOf(acme)).version };
    for (const input of [
      { methods: ['card', 'apple-pay'] },
      { methods: ['card', 'card', 'apple-pay'] },
      { on: true, basisPoints: 290, flat: { amountMicros: 300_000, currency: 'USD' }, methods: ['card', 'apple-pay'] },
      { on: true },
      { flat: { amountMicros: 300_000, currency: 'USD' } },
    ]) {
      const again = await owner().call(FEE_UPDATE, { paymentAccountId: acme, ...input });
      seen.repeats.push({ said: code(again), entry: entryOf(again), entries: await entriesIn(), version: (await rowOf(acme)).version, warned: again.ok && (again.data as { warnings: string[] }).warnings.some((w) => RESTRICTED.test(w)) });
    }
    const off = await owner().call(FEE_UPDATE, { paymentAccountId: acme, on: false });
    const offOut = ok<{ fee: FeeRow; warnings: string[] }>(off, 'switching it off');
    seen.off = { fee: termsOf(offOut.fee), warnings: offOut.warnings };
    ok(await owner().call('activity-log.undo', { entryId: entryOf(off) }), 'undoing the switch off');
    seen.undone = await acmeFee();
    seen.storedUndone = (await rowOf(acme)).fee;
    await feeOff(h);
  }, LONG);

  it('each Payment account of the place is listed off, on cards, with the methods its provider takes, and the notice says where passing fees on is restricted', () => {
    expect({ fee: seen.first?.fee ? { ...termsOf(seen.first.fee), offers: seen.first.fee.offers, provider: seen.first.fee.provider } : null, notice: RESTRICTED.test(seen.first?.notice ?? ''), stored: seen.stored0 }).toEqual({
      fee: { ...NO_FEE, offers: ['card', 'apple-pay', 'google-pay', 'bank-debit'], provider: 'fake' },
      notice: true,
      stored: {},
    });
  });
  it('switching a fee on (2.9% and 0.30 typed in dollars) answers it with the surcharging warning, and the read and the stored row then say the same', () => {
    const want = { on: true, basisPoints: 290, flat: usdMicros(300_000), methods: ['card'] };
    expect({ set: termsOf(seen.set?.fee), warned: seen.set?.warnings.length === 1 && RESTRICTED.test(seen.set.warnings[0] ?? ''), read: seen.read, stored: seen.stored }).toEqual({ set: want, warned: true, read: want, stored: want });
  });
  it('one change is one Activity log entry of one line', () => {
    expect({ entries: seen.entries, lines: seen.lines }).toEqual({ entries: 1, lines: 1 });
  });
  it('a part left out stays as it was', () => {
    expect(seen.leftOut).toEqual({ on: true, basisPoints: 290, flat: usdMicros(300_000), methods: ['card', 'apple-pay'] });
  });
  it('the same input again (a method named twice, the whole fee, on alone, the flat in millionths) succeeds and changes nothing: no entry, no new version, still warned', () => {
    expect(seen.repeats).toEqual(seen.repeats.map(() => ({ said: 'ok', entry: undefined, entries: seen.before.entries, version: seen.before.version, warned: true })));
    expect(seen.repeats.length).toBe(5);
  });
  it('switched off it answers no warning and keeps its share, flat amount and methods for next time', () => {
    expect(seen.off).toEqual({ fee: { on: false, basisPoints: 290, flat: usdMicros(300_000), methods: ['card', 'apple-pay'] }, warnings: [] });
  });
  it('undo puts the fee back on as it was, in the read and the stored row', () => {
    const want = { on: true, basisPoints: 290, flat: usdMicros(300_000), methods: ['card', 'apple-pay'] };
    expect({ read: seen.undone, stored: seen.storedUndone }).toEqual({ read: want, stored: want });
  });
});

describe('over the CLI and MCP', () => {
  const seen = {
    cli: null as Terms | null,
    cliNull: null as Terms | null,
    cliRead: null as Terms | null,
    mcpRead: null as Terms | null,
    asked: { code: '', kind: '' as string | undefined, entries: 0, before: 0, fee: null as Terms | null },
    approved: null as Terms | null,
    approvedEntries: 0,
    undone: null as Terms | null,
  };
  beforeAll(async () => {
    await feeOff(h);
    const cli = h.as(OWNER, { subAccount: 'Acme' }).driver('cli');
    seen.cli = termsOf(ok<{ fee: FeeRow }>(await cli.call(FEE_UPDATE, { paymentAccountId: acme, on: true, basisPoints: 250, flat: { amountMicros: 300_000, currency: 'USD' }, methods: ['card', 'google-pay'] }), 'switching a fee on over the CLI').fee);
    seen.cliNull = termsOf(ok<{ fee: FeeRow }>(await cli.call(FEE_UPDATE, { paymentAccountId: acme, flat: null }), 'taking the flat amount off over the CLI').fee);
    seen.cliRead = termsOf(ok<{ fees: FeeRow[] }>(await cli.call(FEE_GET, {}), 'reading over the CLI').fees.find((f) => f.paymentAccountId === acme));
    const mcp = h.assistant(OWNER, { subAccount: 'Acme' }).driver('mcp');
    seen.mcpRead = termsOf(ok<{ fees: FeeRow[] }>(await mcp.call(FEE_GET, {}), 'reading over MCP').fees.find((f) => f.paymentAccountId === acme));
    seen.asked.before = await entriesIn();
    const asked = await mcp.call(FEE_UPDATE, { paymentAccountId: acme, basisPoints: 350 });
    seen.asked = { ...seen.asked, code: code(asked), kind: asked.ok ? '' : asked.error.approval?.kind, entries: await entriesIn(), fee: await acmeFee() };
    const id = asked.ok ? '' : (asked.error.approval?.id ?? '');
    ok(await rest(h, OWNER, 'Acme').call('approvals.decide', { id, decision: 'approve' }), 'the Owner approves');
    const approved = await mcp.call(FEE_UPDATE, { paymentAccountId: acme, basisPoints: 350 }, { approvalId: id });
    seen.approved = termsOf(ok<{ fee: FeeRow }>(approved, 'the approved change over MCP').fee);
    seen.approvedEntries = (await entriesIn()) - seen.asked.before;
    ok(await owner().call('activity-log.undo', { entryId: entryOf(approved) }), "undoing the assistant's change");
    seen.undone = await acmeFee();
    await feeOff(h);
  }, LONG);

  it('the CLI switches a fee on with a flat amount and two methods, takes the flat amount off with null (never the words "null"), and reads it', () => {
    expect({ cli: seen.cli, cleared: seen.cliNull, read: seen.cliRead }).toEqual({
      cli: { on: true, basisPoints: 250, flat: usdMicros(300_000), methods: ['card', 'google-pay'] },
      cleared: { on: true, basisPoints: 250, flat: null, methods: ['card', 'google-pay'] },
      read: { on: true, basisPoints: 250, flat: null, methods: ['card', 'google-pay'] },
    });
  });
  it('an assistant over MCP reads it, and its change waits for a person (keys-permissions-payments) with nothing written', () => {
    expect({ read: seen.mcpRead, asked: seen.asked }).toEqual({
      read: { on: true, basisPoints: 250, flat: null, methods: ['card', 'google-pay'] },
      asked: { code: 'approval_required', kind: 'keys-permissions-payments', entries: seen.asked.before, before: seen.asked.before, fee: { on: true, basisPoints: 250, flat: null, methods: ['card', 'google-pay'] } },
    });
  });
  it('once a person approves, the same change goes through as one entry, which undo puts back', () => {
    expect({ approved: seen.approved, entries: seen.approvedEntries, undone: seen.undone }).toEqual({
      approved: { on: true, basisPoints: 350, flat: null, methods: ['card', 'google-pay'] },
      entries: 1,
      undone: { on: true, basisPoints: 250, flat: null, methods: ['card', 'google-pay'] },
    });
  });
});

const REFUSED: [string, Record<string, unknown>, string][] = [
  ['a share past 10% (1001 basis points)', { on: true, basisPoints: 1001 }, 'basisPoints'],
  ['a share below nothing', { basisPoints: -1 }, 'basisPoints'],
  ['a share in part basis points (2.5)', { basisPoints: 2.5 }, 'basisPoints'],
  ['a share as text', { basisPoints: '250' }, 'basisPoints'],
  ['a flat amount below nothing', { flat: { amountMicros: -300_000, currency: 'USD' } }, 'flat'],
  ['a flat amount in part cents (0.305)', { flat: { amountMicros: 305_000, currency: 'USD' } }, 'flat'],
  ['a flat amount in part yen', { flat: { amountMicros: 1_500_000 + 500, currency: 'JPY' } }, 'flat'],
  ['a flat amount in part fils (0.0005 KWD)', { flat: { amountMicros: 500, currency: 'KWD' } }, 'flat'],
  ['a flat amount with no currency', { flat: { amountMicros: 300_000 } }, 'flat'],
  ['no methods', { methods: [] }, 'methods'],
  ['a method the provider does not take (pay-later)', { methods: ['card', 'pay-later'] }, 'methods'],
  ['a manual method (cash)', { methods: ['cash'] }, 'methods'],
  ['a method that does not exist', { methods: ['card', 'crypto'] }, 'methods'],
  ['switched on with no share and no flat amount', { on: true, basisPoints: 0, flat: null }, 'basisPoints'],
  ['switched on with no share and a flat amount of 0 (which is none)', { on: true, basisPoints: 0, flat: { amountMicros: 0, currency: 'USD' } }, 'basisPoints'],
  ['on as text', { on: 'yes' }, 'on'],
  ['nothing to change', {}, 'on'],
];

describe('refusals, and what is taken', () => {
  const seen: Record<string, { code: string; names: boolean; said: string }> = {};
  const state = { before: null as Terms | null, after: null as Terms | null, rowBefore: null as unknown, rowAfter: null as unknown, entriesBefore: 0, entriesAfter: 0 };
  const caps = { ten: null as Terms | null, hundred: null as Terms | null, past: null as Terms | null, yen: null as Terms | null, million: null as Terms | null, fils: null as Terms | null };
  const zero = {
    kept: null as { code: string; flat: unknown; entries: number; version: number; said: string } | null,
    keptBefore: { entries: 0, version: 0 },
    takenOff: null as { code: string; fee: Terms | null; entries: number; said: string } | null,
  };
  const elsewhere = { birchReads: [] as string[], birchChanges: '', unknown: '', acmeAfter: null as Terms | null };
  beforeAll(async () => {
    await feeOff(h);
    state.before = await acmeFee();
    state.rowBefore = await rowOf(acme);
    state.entriesBefore = await entriesIn();
    for (const [name, input, field] of REFUSED) {
      const out = await owner().call(FEE_UPDATE, { paymentAccountId: acme, ...input });
      seen[name] = { code: code(out), names: names(out, field), said: said(out).slice(0, 240) };
    }
    state.after = await acmeFee();
    state.rowAfter = await rowOf(acme);
    state.entriesAfter = await entriesIn();
    const taken = async (terms: Partial<Terms>): Promise<Terms | null> => termsOf(soft<{ fee: FeeRow }>(await owner().call(FEE_UPDATE, { paymentAccountId: acme, on: true, basisPoints: 0, flat: null, methods: ['card'], ...terms }))?.fee);
    caps.ten = await taken({ basisPoints: 1000 });
    caps.hundred = await taken({ flat: usd(100) });
    caps.past = await taken({ flat: { amount: 100.01, currency: 'USD' } as unknown as Money });
    caps.yen = await taken({ flat: money(101_000_000, 'JPY') });
    caps.million = await taken({ basisPoints: 290, flat: usd(1_000_000) });
    caps.fils = await taken({ flat: money(1_000, 'KWD') });
    await feeOff(h);
    zero.keptBefore = { entries: await entriesIn(), version: (await rowOf(acme)).version };
    const keep = await owner().call(FEE_UPDATE, { paymentAccountId: acme, flat: { amountMicros: 0, currency: 'USD' } });
    zero.kept = { code: code(keep), flat: keep.ok ? (keep.data as { fee: FeeRow }).fee.flat : 'unanswered', entries: await entriesIn(), version: (await rowOf(acme)).version, said: said(keep).slice(0, 240) };
    await setFee(h, { basisPoints: 250, flat: usd(0.3) });
    const offBefore = await entriesIn();
    const takeOff = await owner().call(FEE_UPDATE, { paymentAccountId: acme, flat: { amount: 0, currency: 'USD' } });
    zero.takenOff = { code: code(takeOff), fee: termsOf(soft<{ fee: FeeRow }>(takeOff)?.fee), entries: (await entriesIn()) - offBefore, said: said(takeOff).slice(0, 240) };
    await feeOff(h);
    await accountIdOf(h, 'Birch');
    elsewhere.birchReads = (await feesOf('Birch')).fees.map((f) => f.paymentAccountId);
    elsewhere.birchChanges = code(await owner('Birch').call(FEE_UPDATE, { paymentAccountId: acme, on: true, basisPoints: 500 }));
    elsewhere.unknown = code(await owner().call(FEE_UPDATE, { paymentAccountId: randomUUID(), on: true, basisPoints: 500 }));
    elsewhere.acmeAfter = await acmeFee();
  }, LONG);

  for (const [name, , field] of REFUSED) {
    it(`${name} is invalid_input naming ${field}`, () => {
      expect(seen[name], seen[name]?.said).toEqual({ code: 'invalid_input', names: true, said: seen[name]?.said });
    });
  }
  it('none of them wrote anything: the fee, its row and version, and the Activity log are as before', () => {
    expect({ fee: state.after, row: state.rowAfter, entries: state.entriesAfter }).toEqual({ fee: state.before, row: state.rowBefore, entries: state.entriesBefore });
  });
  it('the share at its most (10%, 1000 basis points) is taken, and a flat amount has no upper bound: 100.00, 100.01 typed in dollars, 101 yen, 1,000,000.00 with 2.9%, 1.000 KWD', () => {
    expect(caps).toEqual({
      ten: { on: true, basisPoints: 1000, flat: null, methods: ['card'] },
      hundred: { on: true, basisPoints: 0, flat: usd(100), methods: ['card'] },
      past: { on: true, basisPoints: 0, flat: usdMicros(100_010_000), methods: ['card'] },
      yen: { on: true, basisPoints: 0, flat: money(101_000_000, 'JPY'), methods: ['card'] },
      million: { on: true, basisPoints: 290, flat: usdMicros(1_000_000_000_000), methods: ['card'] },
      fils: { on: true, basisPoints: 0, flat: money(1_000, 'KWD'), methods: ['card'] },
    });
  });
  it('a flat amount of 0 is taken as none: on a fee with no flat amount it changes nothing (answered null, no entry, no new version)', () => {
    expect(zero.kept, zero.kept?.said).toEqual({ code: 'ok', flat: null, entries: zero.keptBefore.entries, version: zero.keptBefore.version, said: zero.kept?.said });
  });
  it('a flat amount of 0 typed in dollars takes a 0.30 flat amount off, as one entry, the share kept', () => {
    expect(zero.takenOff, zero.takenOff?.said).toEqual({ code: 'ok', fee: { on: true, basisPoints: 250, flat: null, methods: ['card'] }, entries: 1, said: zero.takenOff?.said });
  });
  it("Birch reads only its own Payment accounts, and Acme's account (or an id that is no account) is not found from there; Acme's fee is unchanged", () => {
    expect({ acmeListed: elsewhere.birchReads.includes(acme), birchListsOne: elsewhere.birchReads.length >= 1, birch: elsewhere.birchChanges, unknown: elsewhere.unknown, acme: elsewhere.acmeAfter }).toEqual({ acmeListed: false, birchListsOne: true, birch: 'not_found', unknown: 'not_found', acme: { ...NO_FEE } });
  });
});

describe('who may change it', () => {
  const seen = { read: null as Terms | null, refused: '', builtIn: '', after: null as Terms | null, entries: { before: 0, after: 0 }, allowed: null as Terms | null };
  beforeAll(async () => {
    await feeOff(h);
    seen.entries.before = await entriesIn();
    const sam = () => rest(h, 'Sam', 'Acme');
    await asRole(h, 'Sam', { rights: { payments: ROLE_ACTIONS.filter((a) => a !== 'manage-settings') } }, async () => {
      seen.read = termsOf((await feesOf('Acme', sam())).fees.find((f) => f.paymentAccountId === acme));
      seen.refused = code(await sam().call(FEE_UPDATE, { paymentAccountId: acme, on: true, basisPoints: 300 }));
    });
    seen.builtIn = code(await sam().call(FEE_UPDATE, { paymentAccountId: acme, on: true, basisPoints: 300 }));
    seen.after = await acmeFee();
    seen.entries.after = await entriesIn();
    await asRole(h, 'Sam', { rights: { payments: ['view', 'manage-settings'] } }, async () => {
      seen.allowed = termsOf(ok<{ fee: FeeRow }>(await sam().call(FEE_UPDATE, { paymentAccountId: acme, on: true, basisPoints: 300 }), 'Sam with the settings right switching a fee on').fee);
    });
    await feeOff(h);
  }, LONG);

  it('a User with every Payments right but manage-settings reads the fee and is forbidden to change it', () => {
    expect({ read: seen.read, refused: seen.refused }).toEqual({ read: NO_FEE, refused: 'forbidden' });
  });
  it('the built-in User Role cannot change it either, and nothing was written', () => {
    expect({ builtIn: seen.builtIn, after: seen.after, entries: seen.entries.after }).toEqual({ builtIn: 'forbidden', after: NO_FEE, entries: seen.entries.before });
  });
  it('with view and manage-settings in Payments the same User changes it', () => {
    expect(seen.allowed).toEqual({ on: true, basisPoints: 300, flat: null, methods: ['card'] });
  });
});

interface Case {
  name: string;
  terms: Partial<Terms>;
  amount: Money;
  fee: number;
}
const jpy = (yen: number): Money => money(yen * 1_000_000, 'JPY');
const kwd = (fils: number): Money => money(fils * 1_000, 'KWD');
const CASES: Case[] = [
  { name: '100.00 at 2.9% + 0.30 is 3.20', terms: { basisPoints: 290, flat: usd(0.3) }, amount: usd(100), fee: 3_200_000 },
  { name: '0.20 at 2.5% is 0.005, up to 0.01', terms: { basisPoints: 250 }, amount: usd(0.2), fee: 10_000 },
  { name: '0.19 at 2.5% is 0.00475, down to nothing', terms: { basisPoints: 250 }, amount: usd(0.19), fee: 0 },
  { name: '1.00 at 2.5% is 0.025, up to 0.03 (never half-even\'s 0.02)', terms: { basisPoints: 250 }, amount: usd(1), fee: 30_000 },
  { name: '0.30 at 2.5% is 0.0075, up to 0.01', terms: { basisPoints: 250 }, amount: usd(0.3), fee: 10_000 },
  { name: '12,345.67 at 2.5% is 308.64175, down to 308.64', terms: { basisPoints: 250 }, amount: usd(12_345.67), fee: 308_640_000 },
  { name: 'a flat amount alone, 0.30 on 50.00', terms: { basisPoints: 0, flat: usd(0.3) }, amount: usd(50), fee: 300_000 },
  { name: 'a flat amount in dollars bears nothing on a euro invoice', terms: { basisPoints: 0, flat: usd(0.3) }, amount: money(50_000_000, 'EUR'), fee: 0 },
  { name: 'a flat amount in euros is not added to a dollar invoice: 100.00 at 2.5% + 0.30 EUR is 2.50', terms: { basisPoints: 250, flat: money(300_000, 'EUR') }, amount: usd(100), fee: 2_500_000 },
  { name: '10% and a flat 100.00 on 100.00 would be 110.00: the whole fee is at most 10% of it, 10.00', terms: { basisPoints: 1000, flat: usd(100) }, amount: usd(100), fee: 10_000_000 },
  { name: 'a flat 25.00 alone on 100.00 is capped at 10% of it, 10.00', terms: { basisPoints: 0, flat: usd(25) }, amount: usd(100), fee: 10_000_000 },
  { name: '2.00 at 2.9% + 0.30 would be 0.36: capped at 10% of it, 0.20', terms: { basisPoints: 290, flat: usd(0.3) }, amount: usd(2), fee: 200_000 },
  { name: '5.00 at 2.9% + 0.30 is 0.145, up to 0.15, and 0.30: 0.45, under the 10% cap of 0.50', terms: { basisPoints: 290, flat: usd(0.3) }, amount: usd(5), fee: 450_000 },
  { name: '0.05 with a 0.30 flat amount is capped at 10%, 0.005, up to 0.01', terms: { basisPoints: 0, flat: usd(0.3) }, amount: usd(0.05), fee: 10_000 },
  { name: '0.04 with a 0.30 flat amount is capped at 10%, 0.004, down to nothing', terms: { basisPoints: 0, flat: usd(0.3) }, amount: usd(0.04), fee: 0 },
  { name: '1,000 yen with a 500 yen flat amount is capped at 10%, 100 yen', terms: { basisPoints: 250, flat: jpy(500) }, amount: jpy(1000), fee: 100_000_000 },
  { name: '0.999 KWD with a 1.000 KWD flat amount is capped at 10%, 99.9 fils, up to 0.100', terms: { basisPoints: 0, flat: kwd(1_000) }, amount: kwd(999), fee: 100_000 },
  { name: '1,020 yen at 2.5% is 25.5, up to 26 yen (a dollar flat amount left out)', terms: { basisPoints: 250, flat: usd(0.3) }, amount: jpy(1020), fee: 26_000_000 },
  { name: '1,019 yen at 2.5% is 25.475, down to 25 yen', terms: { basisPoints: 250 }, amount: jpy(1019), fee: 25_000_000 },
  { name: 'a flat 30 yen alone on 1,000 yen', terms: { basisPoints: 0, flat: jpy(30) }, amount: jpy(1000), fee: 30_000_000 },
  { name: '0.999 KWD at 0.05% is 0.4995 fils, down to nothing (one division; rounding to millionths first would make it 0.001)', terms: { basisPoints: 5 }, amount: kwd(999), fee: 0 },
  { name: '12.345 KWD at 0.05% is 6.1725 fils, down to 0.006', terms: { basisPoints: 5 }, amount: kwd(12_345), fee: 6_000 },
  { name: '0.020 KWD at 2.5% is 0.5 fils, up to 0.001', terms: { basisPoints: 250 }, amount: kwd(20), fee: 1_000 },
  { name: '12.345 KWD at 2.5% is 308.625 fils, up to 0.309', terms: { basisPoints: 250 }, amount: kwd(12_345), fee: 309_000 },
];

describe('the fee on the invoice pay page: rounded half up to the minor unit once, the flat amount in its own currency, the whole at most 10% of what is paid', () => {
  const seen: Record<string, { shown: number | null; charged: number[]; fee: number | null; amount: number | null; paid: number | null; due: number | null; status: string; said: string }> = {};
  beforeAll(async () => {
    for (const c of CASES) {
      const set = await owner().call(FEE_UPDATE, { paymentAccountId: acme, on: true, basisPoints: 0, flat: null, methods: ['card'], ...c.terms });
      if (!set.ok) {
        seen[c.name] = { shown: null, charged: [], fee: null, amount: null, paid: null, due: null, status: '', said: `setting the fee: ${said(set).slice(0, 280)}` };
        continue;
      }
      const invoice = await invoiceOf(h, c.amount);
      const page = await pageOf(h, invoice);
      const mark = h.fakes.payments.sent.length;
      const out = await payOnPage(h, invoice, page.processingFee && page.processingFee.onDueNow.amountMicros > 0 ? page.processingFee.onDueNow : null);
      const paid = out.ok ? (out.data as Paid) : null;
      seen[c.name] = {
        shown: micros(page.processingFee?.onDueNow),
        charged: chargedSince(h, mark),
        fee: micros(paid?.payment.fee),
        amount: micros(paid?.payment.amount),
        paid: micros(paid?.invoice.amountPaid),
        due: micros(paid?.invoice.amountDue),
        status: paid?.invoice.status ?? '',
        said: said(out).slice(0, 300),
      };
    }
    await feeOff(h);
  }, 2 * LONG);

  for (const c of CASES) {
    it(`${c.name}: the page shows it, the provider is asked the amount plus it, the payment keeps it apart and the invoice is paid with the amount alone`, () => {
      const want = c.amount.amountMicros;
      expect(seen[c.name], seen[c.name]?.said).toEqual({ shown: c.fee, charged: [want + c.fee], fee: c.fee, amount: want + c.fee, paid: want, due: 0, status: 'paid', said: seen[c.name]?.said });
    });
  }
});

const REFUSED_CONFIRMS: [string, Money | null][] = [
  ['none, with a fee due', null],
  ['a cent less', usdMicros(3_190_000)],
  ['the amount in euros (another currency)', money(3_200_000, 'EUR')],
  ['a dollar more in euros (another currency, more than the fee)', money(4_200_000, 'EUR')],
  ['nothing', usdMicros(0)],
];

describe('confirmFee: the payer never pays more than the fee they were shown', () => {
  const seen = {
    shown: null as number | null,
    refused: {} as Record<string, { code: string; names: boolean; said: string }>,
    afterRefused: { charged: [] as number[], payments: -1, due: null as number | null },
    paid: { charged: [] as number[], fee: null as number | null },
    more: { code: '', charged: [] as number[], fee: null as number | null, paid: null as number | null, status: '', said: '' },
    stale: { shown: null as number | null, code: '', names: false, says: false, charged: [] as number[], payments: -1, reshown: null as number | null, charged2: [] as number[], fee: null as number | null },
    lowered: { shown: null as number | null, code: '', charged: [] as number[], fee: null as number | null, payments: [] as { status: string; amount: number; fee: number }[], paid: null as number | null, said: '' },
    loweredEuros: { code: '', names: false, charged: [] as number[], payments: -1 },
    off: { shown: null as number | null, code: '', charged: [] as number[], fee: null as number | null, paid: null as number | null, status: '', said: '' },
    offReshown: 'x' as unknown,
    zero: { code: '', charged: [] as number[] },
  };
  beforeAll(async () => {
    await setFee(h, { basisPoints: 290, flat: usd(0.3) });
    const invoice = await invoiceOf(h, usd(100));
    seen.shown = micros((await pageOf(h, invoice)).processingFee?.onDueNow);
    const mark = h.fakes.payments.sent.length;
    for (const [name, fee] of REFUSED_CONFIRMS) {
      const out = await payOnPage(h, invoice, fee);
      seen.refused[name] = { code: code(out), names: names(out, 'confirmFee'), said: said(out).slice(0, 240) };
    }
    seen.afterRefused = { charged: chargedSince(h, mark), payments: (await paymentsOfInvoice(h, invoice.id)).length, due: micros((await invoiceRead(h, invoice.id)).amountDue) };
    const paid = soft<Paid>(await payOnPage(h, invoice, { amount: 3.2, currency: 'USD' } as unknown as Money));
    seen.paid = { charged: chargedSince(h, mark), fee: micros(paid?.payment.fee) };

    const above = await invoiceOf(h, usd(100));
    await pageOf(h, above);
    const mMore = h.fakes.payments.sent.length;
    const moreOut = await payOnPage(h, above, usdMicros(3_210_000));
    const moreAfter = await invoiceRead(h, above.id);
    seen.more = { code: code(moreOut), charged: chargedSince(h, mMore), fee: micros(soft<Paid>(moreOut)?.payment.fee), paid: micros(moreAfter.amountPaid), status: moreAfter.status, said: said(moreOut).slice(0, 240) };

    const stale = await invoiceOf(h, usd(100));
    seen.stale.shown = micros((await pageOf(h, stale)).processingFee?.onDueNow);
    await setFee(h, { basisPoints: 300, flat: usd(0.3) });
    const m2 = h.fakes.payments.sent.length;
    const refused = await payOnPage(h, stale, usdMicros(3_200_000));
    seen.stale = {
      ...seen.stale,
      code: code(refused),
      names: names(refused, 'confirmFee'),
      says: !refused.ok && refused.error.message.includes('3.30'),
      charged: chargedSince(h, m2),
      payments: (await paymentsOfInvoice(h, stale.id)).length,
    };
    const again = await pageOf(h, stale);
    seen.stale.reshown = micros(again.processingFee?.onDueNow);
    const m3 = h.fakes.payments.sent.length;
    seen.stale.fee = micros(soft<Paid>(await payOnPage(h, stale, again.processingFee?.onDueNow ?? null))?.payment.fee);
    seen.stale.charged2 = chargedSince(h, m3);

    const lowered = await invoiceOf(h, usd(100));
    seen.lowered.shown = micros((await pageOf(h, lowered)).processingFee?.onDueNow);
    await setFee(h, { basisPoints: 290, flat: usd(0.3) });
    const mLow = h.fakes.payments.sent.length;
    const lowOut = await payOnPage(h, lowered, usdMicros(3_300_000));
    seen.lowered = { ...seen.lowered, code: code(lowOut), charged: chargedSince(h, mLow), fee: micros(soft<Paid>(lowOut)?.payment.fee), payments: await paymentsOfInvoice(h, lowered.id), paid: micros((await invoiceRead(h, lowered.id)).amountPaid), said: said(lowOut).slice(0, 240) };

    const euros = await invoiceOf(h, usd(100));
    await pageOf(h, euros);
    await setFee(h, { basisPoints: 250, flat: usd(0.3) });
    const mEur = h.fakes.payments.sent.length;
    const eurOut = await payOnPage(h, euros, money(3_200_000, 'EUR'));
    seen.loweredEuros = { code: code(eurOut), names: names(eurOut, 'confirmFee'), charged: chargedSince(h, mEur), payments: (await paymentsOfInvoice(h, euros.id)).length };

    const off = await invoiceOf(h, usd(100));
    const offShown = (await pageOf(h, off)).processingFee?.onDueNow ?? null;
    await feeOff(h);
    seen.offReshown = (await pageOf(h, off)).processingFee;
    const m4 = h.fakes.payments.sent.length;
    const offOut = await payOnPage(h, off, offShown);
    const offAfter = await invoiceRead(h, off.id);
    seen.off = { shown: micros(offShown), code: code(offOut), charged: chargedSince(h, m4), fee: micros(soft<Paid>(offOut)?.payment.fee), paid: micros(offAfter.amountPaid), status: offAfter.status, said: said(offOut).slice(0, 240) };

    const zero = await invoiceOf(h, usd(40));
    const m6 = h.fakes.payments.sent.length;
    seen.zero = { code: code(await payOnPage(h, zero, usdMicros(0))), charged: chargedSince(h, m6) };
  }, LONG);

  for (const [name] of REFUSED_CONFIRMS) {
    it(`a fee of 3.20 confirmed as ${name} is invalid_input naming confirmFee`, () => {
      expect(seen.refused[name], seen.refused[name]?.said).toEqual({ code: 'invalid_input', names: true, said: seen.refused[name]?.said });
    });
  }
  it('none of them charged or recorded anything, and the invoice is still due in full', () => {
    expect(seen.afterRefused).toEqual({ charged: [], payments: 0, due: 100_000_000 });
  });
  it('confirming the 3.20 shown (typed in dollars) charges 103.20 once', () => {
    expect({ shown: seen.shown, paid: seen.paid }).toEqual({ shown: 3_200_000, paid: { charged: [103_200_000], fee: 3_200_000 } });
  });
  it('a cent more than the fee confirmed (3.21 for 3.20) is charged the fee as it is: 103.20, the payment keeping 3.20, the invoice paid', () => {
    expect(seen.more, seen.more.said).toEqual({ code: 'ok', charged: [103_200_000], fee: 3_200_000, paid: 100_000_000, status: 'paid', said: seen.more.said });
  });
  it('a fee raised by staff after the page was read (3.20 to 3.30) is refused naming confirmFee and the new fee, nothing charged or recorded; the page then shows 3.30, which pays 103.30', () => {
    expect(seen.stale).toEqual({ shown: 3_200_000, code: 'invalid_input', names: true, says: true, charged: [], payments: 0, reshown: 3_300_000, charged2: [103_300_000], fee: 3_300_000 });
  });
  it('a fee lowered by staff after the page was read (3.30 to 3.20) is charged as it is now: the 3.30 confirmed pays 103.20 once, the payment keeping 3.20, the invoice counting 100.00', () => {
    expect(seen.lowered, seen.lowered.said).toEqual({ shown: 3_300_000, code: 'ok', charged: [103_200_000], fee: 3_200_000, payments: [{ status: 'succeeded', amount: 103_200_000, fee: 3_200_000 }], paid: 100_000_000, said: seen.lowered.said });
  });
  it('a fee lowered since the page was read but confirmed in euros is still refused naming confirmFee, with nothing charged or recorded', () => {
    expect(seen.loweredEuros).toEqual({ code: 'invalid_input', names: true, charged: [], payments: 0 });
  });
  it('a fee switched off after the page was read: the page read again shows none, and the 2.80 first shown, confirmed, pays 100.00 with no fee', () => {
    expect({ reshown: seen.offReshown, off: seen.off }, seen.off.said).toEqual({ reshown: null, off: { shown: 2_800_000, code: 'ok', charged: [100_000_000], fee: 0, paid: 100_000_000, status: 'paid', said: seen.off.said } });
  });
  it('with no fee, confirming nothing pays the amount alone', () => {
    expect(seen.zero).toEqual({ code: 'ok', charged: [40_000_000] });
  });
});

describe('what the fee is worked out on: what is paid now, before the tip', () => {
  const seen = {
    tip: null as { shown: number | null; charged: number[]; fee: number | null; tip: number | null; paid: number | null } | null,
    fixedTip: null as { charged: number[]; fee: number | null; tip: number | null } | null,
    part: null as { shownWhole: number | null; wrong: string; charged: number[]; fees: (number | null)[]; shownRest: number | null; paid: number | null; status: string } | null,
    schedule: null as { dueNow: number | null; shown: number | null; charged: number[]; fee: number | null; paid: number | null; status: string } | null,
  };
  beforeAll(async () => {
    await setFee(h, { basisPoints: 290, flat: usd(0.3) });
    const tipped = await invoiceOf(h, usd(100), { tips: { percentBps: [1000] } });
    const shown = micros((await pageOf(h, tipped)).processingFee?.onDueNow);
    let mark = h.fakes.payments.sent.length;
    const t = await payAsShown(h, tipped, { tip: 0 });
    seen.tip = { shown, charged: chargedSince(h, mark), fee: micros(t.payment.fee), tip: micros(t.payment.tip), paid: micros(t.invoice.amountPaid) };
    const fixed = await invoiceOf(h, usd(100), { tips: { amounts: [usd(5)] } });
    mark = h.fakes.payments.sent.length;
    const f = await payAsShown(h, fixed, { tip: 0 });
    seen.fixedTip = { charged: chargedSince(h, mark), fee: micros(f.payment.fee), tip: micros(f.payment.tip) };

    const part = await invoiceOf(h, usd(100), { allowPartial: true });
    const shownWhole = micros((await pageOf(h, part)).processingFee?.onDueNow);
    mark = h.fakes.payments.sent.length;
    const wrong = code(await payOnPage(h, part, usdMicros(1_450_000), { amount: usd(40) }));
    const first = soft<Paid>(await payOnPage(h, part, usdMicros(3_200_000), { amount: usd(40) }));
    const shownRest = micros((await pageOf(h, part)).processingFee?.onDueNow);
    const second = soft<Paid>(await payOnPage(h, part, usdMicros(2_040_000)));
    seen.part = { shownWhole, wrong, charged: chargedSince(h, mark), fees: [micros(first?.payment.fee), micros(second?.payment.fee)], shownRest, paid: micros(second?.invoice.amountPaid), status: second?.invoice.status ?? '' };

    const day = (n: number) => new Date(h.clock.now() + n * DAY).toISOString().slice(0, 10);
    const scheduled = await invoiceOf(h, usd(100), { paymentSchedule: [{ dueOn: day(0), amount: usd(40) }, { dueOn: day(20), amount: usd(60) }] });
    const page = await pageOf(h, scheduled);
    mark = h.fakes.payments.sent.length;
    const s = await payAsShown(h, scheduled);
    seen.schedule = { dueNow: micros(page.invoice.dueNow), shown: micros(page.processingFee?.onDueNow), charged: chargedSince(h, mark), fee: micros(s.payment.fee), paid: micros(s.invoice.amountPaid), status: s.invoice.status };
    await feeOff(h);
  }, LONG);

  it('a 10% tip on 100.00 bears no fee: the page shows 3.20, the provider is asked 113.20, and the invoice counts 100.00', () => {
    expect(seen.tip).toEqual({ shown: 3_200_000, charged: [113_200_000], fee: 3_200_000, tip: 10_000_000, paid: 100_000_000 });
  });
  it('a fixed 5.00 tip bears none either: 108.20', () => {
    expect(seen.fixedTip).toEqual({ charged: [108_200_000], fee: 3_200_000, tip: 5_000_000 });
  });
  it("a part payment bears the fee on what it pays: 1.45 confirmed for 40.00 is refused (its fee is 1.46); confirming the whole invoice's 3.20 the page showed, 40.00 pays 41.46, the lower; then the page shows 2.04 on the 60.00 left, which pays 62.04, and the invoice counts 100.00", () => {
    expect(seen.part).toEqual({ shownWhole: 3_200_000, wrong: 'invalid_input', charged: [41_460_000, 62_040_000], fees: [1_460_000, 2_040_000], shownRest: 2_040_000, paid: 100_000_000, status: 'paid' });
  });
  it("a payment schedule's part due now bears the fee on that part: 40.00 due now shows 1.46 and pays 41.46", () => {
    expect(seen.schedule).toEqual({ dueNow: 40_000_000, shown: 1_460_000, charged: [41_460_000], fee: 1_460_000, paid: 40_000_000, status: 'partly-paid' });
  });
});

describe('the 10% cap on a large flat amount (25.00): the page, the charge, the receipt, a part, a tip and refunds', () => {
  const seen = {
    whole: null as { shown: unknown; charged: number[]; amount: number | null; fee: number | null; paid: number | null; status: string; said: string } | null,
    receipt: '',
    overstated: null as { code: string; charged: number[]; fee: number | null; said: string } | null,
    part: null as { shownWhole: number | null; charged: number[]; fees: (number | null)[]; shownRest: number | null; paid: number | null; status: string } | null,
    tip: null as { shown: number | null; charged: number[]; fee: number | null; tip: number | null; paid: number | null } | null,
    refunds: null as { back: unknown[]; provider: number[]; columns: unknown; refunded: number | null; status: string } | null,
  };
  beforeAll(async () => {
    await setFee(h, { basisPoints: 0, flat: usd(25) });
    const who = await payer(h);
    const draft = ok<Invoice>(await owner().call('payments.invoices.create', { contactId: who.id, lines: [{ description: 'Implant crown', unitAmount: usd(100), quantity: 1 }] }), 'drafting');
    const invoice = ok<{ invoices: { invoice: Invoice }[] }>(await owner().call('payments.invoices.send', { ids: [draft.id], channels: ['email'] }), 'sending').invoices[0]?.invoice as Invoice;
    const page = await pageOf(h, invoice);
    let mark = h.fakes.payments.sent.length;
    const emails = h.fakes.email.sent.length;
    const out = await payOnPage(h, invoice, page.processingFee?.onDueNow ?? null);
    const paid = soft<Paid>(out);
    seen.whole = { shown: page.processingFee, charged: chargedSince(h, mark), amount: micros(paid?.payment.amount), fee: micros(paid?.payment.fee), paid: micros(paid?.invoice.amountPaid), status: paid?.invoice.status ?? '', said: said(out).slice(0, 240) };
    await settle();
    seen.receipt = emailsTo(h, who.email, emails).map((m) => `${m.subject}\n${m.text ?? ''}`).join('\n---\n');

    const over = await invoiceOf(h, usd(100));
    mark = h.fakes.payments.sent.length;
    const overOut = await payOnPage(h, over, usd(25));
    seen.overstated = { code: code(overOut), charged: chargedSince(h, mark), fee: micros(soft<Paid>(overOut)?.payment.fee), said: said(overOut).slice(0, 240) };

    const part = await invoiceOf(h, usd(100), { allowPartial: true });
    const shownWhole = micros((await pageOf(h, part)).processingFee?.onDueNow);
    mark = h.fakes.payments.sent.length;
    const first = soft<Paid>(await payOnPage(h, part, usdMicros(4_000_000), { amount: usd(40) }));
    const shownRest = micros((await pageOf(h, part)).processingFee?.onDueNow);
    const second = soft<Paid>(await payOnPage(h, part, usdMicros(6_000_000)));
    seen.part = { shownWhole, charged: chargedSince(h, mark), fees: [micros(first?.payment.fee), micros(second?.payment.fee)], shownRest, paid: micros(second?.invoice.amountPaid), status: second?.invoice.status ?? '' };

    const tipped = await invoiceOf(h, usd(100), { tips: { percentBps: [1000] } });
    const tipShown = micros((await pageOf(h, tipped)).processingFee?.onDueNow);
    mark = h.fakes.payments.sent.length;
    const t = soft<Paid>(await payOnPage(h, tipped, usdMicros(10_000_000), { tip: 0 }));
    seen.tip = { shown: tipShown, charged: chargedSince(h, mark), fee: micros(t?.payment.fee), tip: micros(t?.payment.tip), paid: micros(t?.invoice.amountPaid) };

    if (paid) {
      const refundMark = h.fakes.payments.refunds.length;
      const backOf = (o: Outcome) => (o.ok ? { amount: micros((o.data as { refund: { amount: Money } }).refund.amount), fee: micros((o.data as { refund: { fee: Money } }).refund.fee) } : code(o));
      const r1 = await owner().call('payments.refunds.create', { paymentId: paid.payment.id, amount: usd(33.33) });
      const r2 = await owner().call('payments.refunds.create', { paymentId: paid.payment.id });
      const inv = await invoiceRead(h, invoice.id);
      seen.refunds = { back: [backOf(r1), backOf(r2)], provider: refundedSince(h, refundMark), columns: await feeColumns(h, paid.payment.id), refunded: micros(inv.amountRefunded), status: inv.status };
    }
    await feeOff(h);
  }, LONG);

  it('100.00 with a 25.00 flat amount: the page shows 10.00, the provider is asked 110.00, the payment keeps 10.00 apart and the invoice counts 100.00', () => {
    expect(seen.whole, seen.whole?.said).toEqual({
      shown: { basisPoints: 0, flat: usdMicros(25_000_000), methods: ['card'], onDueNow: usdMicros(10_000_000) },
      charged: [110_000_000],
      amount: 110_000_000,
      fee: 10_000_000,
      paid: 100_000_000,
      status: 'paid',
      said: seen.whole?.said,
    });
  });
  it("the payer's receipt says the capped fee, 10.00, as its own line in the 110.00 received", () => {
    expect({ received: seen.receipt.includes('We received $110.00'), fee: seen.receipt.includes('Processing fee: $10.00, included in $110.00.'), uncapped: seen.receipt.includes('25.00') }, seen.receipt).toEqual({ received: true, fee: true, uncapped: false });
  });
  it('a client confirming the 25.00 uncapped is charged the capped fee: 110.00, the payment keeping 10.00', () => {
    expect(seen.overstated, seen.overstated?.said).toEqual({ code: 'ok', charged: [110_000_000], fee: 10_000_000, said: seen.overstated?.said });
  });
  it('a part payment is capped on what it pays: the page shows 10.00 on the whole, 40.00 pays 44.00, then the page shows 6.00 on the 60.00 left, which pays 66.00', () => {
    expect(seen.part).toEqual({ shownWhole: 10_000_000, charged: [44_000_000, 66_000_000], fees: [4_000_000, 6_000_000], shownRest: 6_000_000, paid: 100_000_000, status: 'paid' });
  });
  it('with a 10% tip the cap is 10% of the 100.00 paid for, never of the tip: 120.00 charged, the fee 10.00', () => {
    expect(seen.tip).toEqual({ shown: 10_000_000, charged: [120_000_000], fee: 10_000_000, tip: 10_000_000, paid: 100_000_000 });
  });
  it('the capped fee goes back in proportion: 33.33 gives back 36.66 (3.33 of the fee), the rest 73.34 (the 6.67 left), and the invoice counts 100.00 refunded', () => {
    expect(seen.refunds).toEqual({
      back: [
        { amount: 36_660_000, fee: 3_330_000 },
        { amount: 73_340_000, fee: 6_670_000 },
      ],
      provider: [36_660_000, 73_340_000],
      columns: { amount: 110_000_000, fee: 10_000_000, feeRefunded: 10_000_000, refunded: 110_000_000 },
      refunded: 100_000_000,
      status: 'refunded',
    });
  });
});

describe('the methods a fee names', () => {
  const seen = {
    walletOnly: null as { shown: unknown; card: number[]; cardFee: number | null; wallet: number[]; walletFee: number | null; method: string } | null,
    cardOnly: null as { offersNone: unknown } | null,
    notNamed: null as { charged: number[]; fee: number | null } | null,
    perAccount: null as { acme: number | null; birch: number | null } | null,
  };
  beforeAll(async () => {
    await setFee(h, { basisPoints: 250, methods: ['apple-pay'] });
    const both = await invoiceOf(h, usd(100), { methods: ['card', 'apple-pay'] });
    const shown = (await pageOf(h, both)).processingFee;
    let mark = h.fakes.payments.sent.length;
    const byCard = ok<Paid>(await payOnPage(h, both, null), 'paying by card');
    const card = chargedSince(h, mark);
    const other = await invoiceOf(h, usd(100), { methods: ['card', 'apple-pay'] });
    mark = h.fakes.payments.sent.length;
    const byWallet = ok<Paid>(await payOnPage(h, other, usdMicros(2_500_000), { method: 'apple-pay' }), 'paying by Apple Pay');
    seen.walletOnly = { shown, card, cardFee: micros(byCard.payment.fee), wallet: chargedSince(h, mark), walletFee: micros(byWallet.payment.fee), method: byWallet.payment.method };
    const cardInvoice = await invoiceOf(h, usd(100), { methods: ['card'] });
    seen.cardOnly = { offersNone: (await pageOf(h, cardInvoice)).processingFee };
    await setFee(h, { basisPoints: 250, methods: ['card'] });
    const wallet = await invoiceOf(h, usd(100), { methods: ['card', 'apple-pay'] });
    mark = h.fakes.payments.sent.length;
    const w = ok<Paid>(await payOnPage(h, wallet, null, { method: 'apple-pay' }), 'paying by Apple Pay with cards bearing the fee');
    seen.notNamed = { charged: chargedSince(h, mark), fee: micros(w.payment.fee) };
    await setFee(h, { basisPoints: 500 }, 'Birch');
    await setFee(h, { basisPoints: 290, flat: usd(0.3) });
    const acmeInvoice = await invoiceOf(h, usd(100));
    const birchInvoice = await invoiceOf(h, usd(100), {}, 'Birch');
    seen.perAccount = { acme: micros((await pageOf(h, acmeInvoice)).processingFee?.onDueNow), birch: micros((await pageOf(h, birchInvoice, 'Birch')).processingFee?.onDueNow) };
    await feeOff(h, 'Birch');
    await feeOff(h);
  }, LONG);

  it('with Apple Pay alone named, the page shows the fee for Apple Pay; a card pays 100.00 with none, Apple Pay pays 102.50', () => {
    expect(seen.walletOnly).toEqual({ shown: { basisPoints: 250, flat: null, methods: ['apple-pay'], onDueNow: usdMicros(2_500_000) }, card: [100_000_000], cardFee: 0, wallet: [102_500_000], walletFee: 2_500_000, method: 'apple-pay' });
  });
  it('an invoice that offers no method the fee names shows no fee', () => {
    expect(seen.cardOnly).toEqual({ offersNone: null });
  });
  it('a wallet the fee does not name bears none: cards alone named, Apple Pay pays 100.00', () => {
    expect(seen.notNamed).toEqual({ charged: [100_000_000], fee: 0 });
  });
  it("each Payment account's fee is its own: Birch's 5% on Birch's invoice, Acme's 3.20 on Acme's", () => {
    expect(seen.perAccount).toEqual({ acme: 3_200_000, birch: 5_000_000 });
  });
});

describe('a bank debit that bears the fee', () => {
  const seen = { waiting: null as unknown, succeeded: null as unknown, failed: null as unknown, refusedRepay: '' };
  beforeAll(async () => {
    await setFee(h, { basisPoints: 290, flat: usd(0.3), methods: ['card', 'bank-debit'] });
    const settle = async (paymentId: string, type: 'payment.succeeded' | 'payment.failed') => {
      const { rows } = await h.pools.admin.query<{ provider_payment_id: string; provider_key: string; amount_micros: string; currency: string; payment_account_id: string }>(
        'SELECT provider_payment_id, provider_key, amount_micros, currency, payment_account_id FROM payments.payments WHERE id = $1',
        [paymentId],
      );
      const r = rows[0];
      const data = { paymentId: r?.provider_payment_id, idempotencyKey: r?.provider_key, amountMicros: Number(r?.amount_micros), currency: r?.currency, ...(type === 'payment.failed' ? { reason: 'The bank returned the debit.' } : {}) };
      ok(await deliver(h, r?.payment_account_id ?? '', { type, data }), `the ${type} event`);
    };
    const view = async (invoice: Invoice, paymentId: string) => {
      const inv = await invoiceRead(h, invoice.id);
      const p = (await paymentsOfInvoice(h, invoice.id)).at(-1);
      return { status: inv.status, paid: micros(inv.amountPaid), due: micros(inv.amountDue), payment: p ? { status: p.status, amount: p.amount, fee: p.fee } : null, id: paymentId !== '' };
    };
    const ok1 = await invoiceOf(h, usd(100), { methods: ['card', 'bank-debit'] });
    const mark = h.fakes.payments.sent.length;
    const p1 = ok<Paid>(await payOnPage(h, ok1, usdMicros(3_200_000), { method: 'bank-debit', card: undefined }), 'paying by bank debit');
    seen.waiting = { ...(await view(ok1, p1.payment.id)), charged: chargedSince(h, mark) };
    await settle(p1.payment.id, 'payment.succeeded');
    seen.succeeded = await view(ok1, p1.payment.id);
    const bad = await invoiceOf(h, usd(100), { methods: ['card', 'bank-debit'] });
    const p2 = ok<Paid>(await payOnPage(h, bad, usdMicros(3_200_000), { method: 'bank-debit', card: undefined }), 'paying by bank debit');
    await settle(p2.payment.id, 'payment.failed');
    seen.failed = await view(bad, p2.payment.id);
    await feeOff(h);
  }, LONG);

  it('while it is on its way the provider was asked 103.20, the payment holds the 3.20 fee, and the invoice waits for 100.00 (processing), nothing paid', () => {
    expect(seen.waiting).toEqual({ status: 'processing', paid: 0, due: 0, payment: { status: 'processing', amount: 103_200_000, fee: 3_200_000 }, id: true, charged: [103_200_000] });
  });
  it('once the provider says it succeeded the invoice counts 100.00 paid, never the fee', () => {
    expect(seen.succeeded).toEqual({ status: 'paid', paid: 100_000_000, due: 0, payment: { status: 'succeeded', amount: 103_200_000, fee: 3_200_000 }, id: true });
  });
  it('once the provider says it failed the invoice is due 100.00 again, exactly', () => {
    expect(seen.failed).toEqual({ status: 'sent', paid: 0, due: 100_000_000, payment: { status: 'failed', amount: 103_200_000, fee: 3_200_000 }, id: true });
  });
});
