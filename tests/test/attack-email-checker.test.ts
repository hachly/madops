// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash, randomUUID } from 'node:crypto';
import type { AnyTool } from '@mados/tools';
import { replayAudit, rowCheck } from '@mados/wallet';
import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, defaultTools, mcpDriver, type Driver, type Harness, type Outcome, type ToolDeps } from '../src/index.ts';
import { withEmptyWallet } from '../src/modules/wallet.ts';
import { OWNER, asAssigned, b64, code, ok, rest, said, setDuplicates } from './attack-contacts.ts';
import { STAFF_ACTIONS, asRole } from './attack-records.ts';

const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const PRICE = 2_500;
const ITEM = 'email.validation';
const DAY = 86_400_000;

const ctl = {
  down: false,
  silent: new Set<string>(),
  asked: [] as string[],
  barrier: 0,
  inside: 0,
  mostInside: 0,
  crashSecondBatch: false,
  crashed: 0,
};

type Handler = (input: unknown, context: unknown) => Promise<unknown>;
type Loose = { name: string; handler: Handler };

function tools(deps: ToolDeps): AnyTool[] {
  const fake = deps.fakes.validation;
  const original = fake.check.bind(fake);
  fake.check = async (addresses) => {
    ctl.asked.push(...addresses);
    if (ctl.barrier > 0) {
      ctl.inside += 1;
      ctl.mostInside = Math.max(ctl.mostInside, ctl.inside);
      for (const until = Date.now() + 8_000; ctl.inside < ctl.barrier && Date.now() < until; ) await pause(20);
    }
    if (ctl.down) return [];
    return (await original(addresses)).filter((a) => !ctl.silent.has(a.address));
  };
  return defaultTools(deps).map((composed) => {
    const tool = composed as unknown as Loose;
    if (tool.name === 'contacts.import.verify') {
      const handler: Handler = async (input, context) => {
        const out = await tool.handler(input, context);
        const done = (out as { done?: number }).done;
        if (ctl.crashSecondBatch && done !== undefined && done > 100) {
          ctl.crashSecondBatch = false;
          ctl.crashed += 1;
          throw new Error('the step died after the provider answered, before its transaction committed');
        }
        return out;
      };
      return { ...composed, handler } as unknown as AnyTool;
    }
    return composed;
  });
}

let h: Harness;
let baselineRowCheck: string[] = [];
let baselineReplay: string[] = [];

beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true, tools });
  await setDuplicates(h, 'allowed');
  await setDuplicates(h, 'allowed', 'Birch');
  baselineRowCheck = (await rowCheck(h.pools.migrator)).failures;
  baselineReplay = (await replayAudit(h.pools.migrator)).violations;
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const tag = randomUUID().slice(0, 6);
let n = 0;
const address = (local: string, domain = 'example.com') => `${local}.${tag}.${++n}@${domain}`;
const surname = (word: string) => `${word}${tag}${++n}`;

const owner = (subAccount = 'Acme') => rest(h, OWNER, subAccount);
const subId = (name: string) => h.world.subAccount(name).id;

function derivedId(...parts: string[]): string {
  const hex = createHash('sha256').update(parts.join('\n')).digest('hex');
  const variant = ((parseInt(hex.slice(16, 17), 16) & 0x3) | 0x8).toString(16);
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-8${hex.slice(13, 16)}-${variant}${hex.slice(17, 20)}-${hex.slice(20, 32)}`;
}

interface Person {
  id: string;
  email: string | null;
  emailStatus?: string | null;
  emailCheckedAt?: string | null;
}

async function person(firstName: string, lastName: string, email: string | null, extra: Record<string, unknown> = {}, d: Driver = owner()): Promise<Person> {
  return ok<Person>(await d.call('contacts.create', { firstName, lastName, ...(email === null ? {} : { email }), ...extra }), `adding ${firstName} ${lastName}`);
}

async function read(id: string, d: Driver = owner()): Promise<Person & Record<string, unknown>> {
  return ok(await d.call('contacts.get', { id }), `reading ${id}`);
}

interface Result {
  contactId: string;
  email: string | null;
  status: string | null;
  reason: string | null;
  checkedAt: string | null;
  charged: boolean;
}
interface Verified {
  results: Result[];
  cost: { amountMicros: number; currency: string };
}
interface RunResult {
  address: string;
  result: string;
  reason: string | null;
  checkedAt: string;
  charged: boolean;
  cost: { amountMicros: number; currency: string } | null;
}
interface Ran {
  results: RunResult[];
  unanswered: number;
}

const verify = (ids: string[], d: Driver = owner(), operationId?: string): Promise<Outcome> =>
  d.call('contacts.emails.verify', { ids }, operationId === undefined ? {} : { operationId });

const run = (addresses: string[], d: Driver = owner(), operationId?: string): Promise<Outcome> =>
  d.call('email-validation.run', { addresses }, operationId === undefined ? {} : { operationId });

async function usageApplied(): Promise<void> {
  const harbor = h.world.account('Harbor').id;
  for (const until = Date.now() + 15_000; Date.now() < until; ) {
    const { rows } = await h.pools.admin.query<{ waiting: boolean }>(
      `SELECT EXISTS (SELECT 1 FROM outbox_events e WHERE e.account_id = $1 AND e.kind = 'business' AND e.event_type = 'usage.recorded'
                        AND NOT EXISTS (SELECT 1 FROM outbox_receipts r WHERE r.consumer = 'wallet.usage' AND r.event_id = e.event_id)) AS waiting`,
      [harbor],
    );
    if (rows[0]?.waiting !== true) return;
    await pause(50);
  }
  throw new Error('the Wallet did not apply the usage waiting within 15 s');
}

async function charges(subAccount = 'Acme', item = ITEM): Promise<{ addresses: number; micros: number }> {
  await usageApplied();
  const { rows } = await h.pools.admin.query<{ q: string; m: string }>(
    `SELECT (SELECT coalesce(sum(quantity), 0) FROM wallet.usage_event WHERE sub_account_id = $1 AND item = $2)::text AS q,
            (SELECT coalesce(sum(amount), 0) FROM wallet.line WHERE sub_account_id = $1 AND item = $2 AND ledger = 'USD' AND kind IN ('settle', 'charge'))::text AS m`,
    [subId(subAccount), item],
  );
  return { addresses: Number(rows[0]?.q ?? 0), micros: Number(rows[0]?.m ?? 0) };
}

async function charged<T>(fn: () => Promise<T>, subAccount = 'Acme'): Promise<{ value: T; addresses: number; micros: number }> {
  const before = await charges(subAccount);
  const value = await fn();
  const after = await charges(subAccount);
  return { value, addresses: after.addresses - before.addresses, micros: after.micros - before.micros };
}

async function heldIds(): Promise<string[]> {
  const { rows } = await h.pools.admin.query<{ id: string }>("SELECT id::text FROM wallet.reservation WHERE sub_account_id = $1 AND item = $2 AND state = 'held'", [subId('Acme'), ITEM]);
  return rows.map((r) => r.id);
}

let heldBefore = new Set<string>();
beforeEach(async () => {
  heldBefore = new Set(await heldIds());
});

async function heldLeft(): Promise<number> {
  return (await heldIds()).filter((id) => !heldBefore.has(id)).length;
}

async function askedDuring<T>(fn: () => Promise<T>): Promise<{ value: T; asked: string[] }> {
  const from = ctl.asked.length;
  const value = await fn();
  return { value, asked: ctl.asked.slice(from) };
}

async function keptRows(addresses: string[], subAccount = 'Acme'): Promise<{ email: string[]; contacts: string[] }> {
  const email = await h.pools.admin.query<{ address: string }>('SELECT address FROM email_validations WHERE sub_account_id = $1 AND address = ANY ($2::text[]) ORDER BY address', [subId(subAccount), addresses]);
  const contacts = await h.pools.admin.query<{ address: string }>('SELECT address FROM contact_email_checks WHERE sub_account_id = $1 AND address = ANY ($2::text[]) ORDER BY address', [
    subId(subAccount),
    addresses,
  ]);
  return { email: email.rows.map((r) => r.address), contacts: contacts.rows.map((r) => r.address) };
}

interface ImportJob {
  id: string;
  added: number;
  updated: number;
  rejected: number;
  verification: { status: string; waiting: string | null; total: number; done: number; deliverable: number; undeliverable: number; risky: number; unknown: number } | null;
}

const csvOf = (rows: [string, string][], eol = '\n') => `firstName,lastName,email${eol}${rows.map(([name, email]) => `${name},Import,${email}`).join(eol)}${eol}`;
const mapping = { firstName: 'firstName', lastName: 'lastName', email: 'email' };

function startImport(csv: string, d: Driver = owner(), verifyEmails = true): Promise<Outcome> {
  return d.call('contacts.import.start', { fileName: 'people.csv', contentBase64: b64(csv), mapping, mode: 'add', tags: [], verifyEmails });
}

async function importJob(id: string, d: Driver = owner()): Promise<ImportJob> {
  return ok<ImportJob>(await d.call('contacts.import.get', { id }), 'reading the import');
}

async function verificationSettles(id: string): Promise<ImportJob> {
  for (const until = Date.now() + 30_000; ; ) {
    if (!h.engine) throw new Error('the harness was booted without the engine');
    await h.engine.settle();
    const job = await importJob(id);
    if (job.verification === null || job.verification.status !== 'pending') return job;
    if (Date.now() > until) return job;
    await pause(100);
  }
}

async function verificationFinishes(id: string, stepMs: number, moves = 6): Promise<ImportJob> {
  let job = await verificationSettles(id);
  for (let i = 0; i < moves && job.verification?.status !== 'finished'; i++) {
    await h.clock.advance(stepMs);
    job = await verificationSettles(id);
  }
  return job;
}

const seen = <T>(actual: T) => expect(actual, JSON.stringify(actual));

const PROVIDER_DOWN = 'The email verification provider did not answer; the checks try again later.';

describe('the checker is offered', () => {
  it('email-validation.settings.get and contacts.settings.get answer available at 2,500 micros an address', async () => {
    const email = ok<{ available: boolean; priceMicros: number }>(await owner().call('email-validation.settings.get', {}), 'reading Email');
    const contacts = ok<{ emailVerification: unknown }>(await owner().call('contacts.settings.get', {}), 'reading Contacts');
    seen({ email: [email.available, email.priceMicros], contacts: contacts.emailVerification }).toEqual({ email: [true, PRICE], contacts: { available: true, priceMicros: PRICE } });
  });

  it("the Sub-account's switch off does not stop the checker: email-validation.run and contacts.emails.verify still check and charge", async () => {
    ok(await owner().call('email-validation.settings.update', { enabled: false }), 'switching bulk sends\' checks off');
    const p = await person('Leopold', surname('Brenner'), address('leopold'));
    const direct = address('direct');
    const out = await charged(async () => ({ verified: ok<Verified>(await verify([p.id]), 'verifying'), ran: ok<Ran>(await run([direct]), 'checking') }));
    seen({ verified: out.value.verified.results[0]?.status, ran: out.value.ran.results[0]?.result, wallet: [out.addresses, out.micros] }).toEqual({
      verified: 'deliverable',
      ran: 'valid',
      wallet: [2, 2 * PRICE],
    });
  });
});

describe('results', () => {
  it("email-validation.run answers each verdict with the provider's reason, unanswered for the address never answered, and charges only verdicts", async () => {
    const addresses = [address('ada'), address('bert', 'nowhere.invalid'), address('cleo', 'catchall.test'), `info@hearth-${tag}-${++n}.com`, address('dora', 'unknown.test'), address('emil', 'timeout.test')];
    const out = await charged(() => askedDuring(async () => ok<Ran>(await run(addresses), 'checking six addresses')));
    const ran = out.value.value;
    seen({
      results: ran.results.map((r) => [r.address, r.result, r.reason, r.charged, r.cost?.amountMicros ?? null]),
      unanswered: ran.unanswered,
      asked: out.value.asked.length,
      wallet: [out.addresses, out.micros],
      held: await heldLeft(),
      kept: await keptRows(addresses),
    }).toEqual({
      results: [
        [addresses[0], 'valid', null, true, PRICE],
        [addresses[1], 'invalid', 'invalid', true, PRICE],
        [addresses[2], 'risky', 'catch-all', true, PRICE],
        [addresses[3], 'risky', 'role', true, PRICE],
        [addresses[4], 'unknown', null, false, null],
        [addresses[5], 'unknown', null, false, null],
      ],
      unanswered: 1,
      asked: 6,
      wallet: [4, 4 * PRICE],
      held: 0,
      kept: { email: addresses.slice(0, 4).sort(), contacts: [] },
    });
  });

  it('contacts.emails.verify maps the verdicts onto emailStatus; an unknown or unanswered address shows unknown with no checkedAt, is not kept and not charged', async () => {
    const last = surname('Okafor');
    const people = [
      await person('Grace', last, address('grace')),
      await person('Alan', last, address('alan', 'nowhere.invalid')),
      await person('Ines', last, address('ines', 'catchall.test')),
      await person('Front', last, `info@hearth-${tag}-${++n}.com`),
      await person('Umar', last, address('umar', 'unknown.test')),
      await person('Tomas', last, address('tomas', 'timeout.test')),
    ];
    const out = await charged(async () => ok<Verified>(await verify(people.map((p) => p.id)), 'verifying six Contacts'));
    expect(
      out.value.results.map((r) => [r.status, r.reason, r.charged, r.checkedAt === null]),
      'what each address came to',
    ).toEqual([
      ['deliverable', null, true, false],
      ['undeliverable', 'invalid', true, false],
      ['risky', 'catch-all', true, false],
      ['risky', 'role', true, false],
      ['unknown', null, false, true],
      ['unknown', null, false, true],
    ]);
    const shown = await Promise.all(people.map(async (p) => (await read(p.id)).emailStatus ?? null));
    const emails = people.map((p) => p.email ?? '');
    seen({ shown, cost: out.value.cost.amountMicros, wallet: [out.addresses, out.micros], held: await heldLeft(), unknownsKept: await keptRows(emails.slice(4)) }).toEqual({
      shown: ['deliverable', 'undeliverable', 'risky', 'risky', null, null],
      cost: 4 * PRICE,
      wallet: [4, 4 * PRICE],
      held: 0,
      unknownsKept: { email: [], contacts: [] },
    });
  });

  it('contacts.list filters by emailStatus and sorts by emailCheckedAt', async () => {
    const last = surname('Lindqvist');
    const grace = await person('Grace', last, address('grace'));
    const alan = await person('Alan', last, address('alan', 'nowhere.invalid'));
    const ines = await person('Ines', last, address('ines'));
    await person('Never', last, address('never'));
    ok(await verify([grace.id]), 'verifying Grace');
    await h.clock.advance(60_000);
    ok(await verify([alan.id]), 'verifying Alan');
    await h.clock.advance(60_000);
    ok(await verify([ines.id]), 'verifying Ines');
    const bySurname = { field: 'lastName', op: 'is', value: last };
    const undeliverable = ok<{ contacts: Person[] }>(await owner().call('contacts.list', { filter: { all: [bySurname, { field: 'emailStatus', op: 'is', value: 'undeliverable' }] } }), 'filtering');
    const deliverable = ok<{ contacts: Person[] }>(await owner().call('contacts.list', { filter: { all: [bySurname, { field: 'emailStatus', op: 'is', value: 'deliverable' }] } }), 'filtering');
    const sorted = ok<{ contacts: Person[] }>(
      await owner().call('contacts.list', { filter: { all: [bySurname, { field: 'emailStatus', op: 'not_empty' }] }, sort: [{ field: 'emailCheckedAt', direction: 'desc' }] }),
      'sorting',
    );
    seen({
      undeliverable: undeliverable.contacts.map((c) => c.id),
      deliverable: deliverable.contacts.map((c) => c.id).sort(),
      newestFirst: sorted.contacts.map((c) => c.id),
    }).toEqual({ undeliverable: [alan.id], deliverable: [grace.id, ines.id].sort(), newestFirst: [ines.id, alan.id, grace.id] });
  });

  it("a Contact whose primary email changes takes that address's check, or none", async () => {
    const shared = address('shared');
    const last = surname('Moreau');
    const keep = await person('Camille', last, shared);
    const moving = await person('Lucien', last, shared);
    ok(await verify([keep.id, moving.id]), 'verifying the pair');
    const fresh = address('lucien', 'nowhere.invalid');
    ok(await owner().call('contacts.update', { id: moving.id, email: fresh }), 'changing the primary email');
    const moved = await read(moving.id);
    const kept = await read(keep.id);
    const later = await person('Odile', last, shared);
    const laterShown = (await read(later.id)).emailStatus ?? null;
    const again = await charged(async () => ok<Verified>(await verify([later.id]), 'verifying the later Contact'));
    ok(await owner().call('contacts.update', { id: moving.id, email: shared }), 'changing back');
    const back = await read(moving.id);
    seen({
      moved: [moved.email, moved.emailStatus ?? null, moved.emailCheckedAt ?? null],
      kept: kept.emailStatus ?? null,
      laterShown,
      laterCharged: [again.value.results[0]?.charged, again.addresses],
      back: [back.emailStatus ?? null, back.emailCheckedAt === kept.emailCheckedAt],
    }).toEqual({ moved: [fresh, null, null], kept: 'deliverable', laterShown: 'deliverable', laterCharged: [false, 0], back: ['deliverable', true] });
  });
});

describe('money', () => {
  it('an unknown address is not charged and is asked again next time; one never answered is not charged or kept', async () => {
    const last = surname('Achterberg');
    const unknown = await person('Pieter', last, address('pieter', 'unknown.test'));
    const silent = await person('Maartje', last, address('maartje', 'timeout.test'));
    const first = await charged(() => askedDuring(async () => ok<Verified>(await verify([unknown.id, silent.id]), 'verifying')));
    const second = await charged(() => askedDuring(async () => ok<Verified>(await verify([unknown.id, silent.id]), 'verifying again')));
    seen({
      first: [first.addresses, first.value.asked.length, first.value.value.cost.amountMicros],
      second: [second.addresses, second.value.asked.length, second.value.value.cost.amountMicros],
      kept: await keptRows([unknown.email ?? '', silent.email ?? '']),
      held: await heldLeft(),
    }).toEqual({ first: [0, 2, 0], second: [0, 2, 0], kept: { email: [], contacts: [] }, held: 0 });
  });

  it('a retry with the same operation id, and one whose first reply was lost, charge once and ask the provider once', async () => {
    const ada = await person('Adaeze', surname('Nwosu'), address('adaeze'));
    const bob = await person('Bartholomew', surname('Quist'), address('bart'));
    const direct = address('direct');
    const [opA, opB, opC] = [randomUUID(), randomUUID(), randomUUID()];
    const out = await charged(() =>
      askedDuring(async () => {
        const one = await verify([ada.id], owner(), opA);
        const two = await verify([ada.id], owner(), opA);
        const lost = await owner().call('contacts.emails.verify', { ids: [bob.id] }, { operationId: opB, loseFirstReply: true });
        const retried = await verify([bob.id], owner(), opB);
        const ranOnce = await run([direct], owner(), opC);
        const ranTwice = await run([direct], owner(), opC);
        return [one, two, lost, retried, ranOnce, ranTwice].map(code);
      }),
    );
    seen({ outcomes: out.value.value, asked: out.value.asked.length, wallet: [out.addresses, out.micros], held: await heldLeft() }).toEqual({
      outcomes: ['ok', 'ok', expect.any(String), 'ok', 'ok', 'ok'],
      asked: 3,
      wallet: [3, 3 * PRICE],
      held: 0,
    });
  });

  it('two Contacts holding one address in one call: the address is charged once, on the first of them', async () => {
    const shared = address('household');
    const last = surname('Haddad');
    const a = await person('Rania', last, shared);
    const b = await person('Karim', last, shared);
    const out = await charged(async () => ok<Verified>(await verify([a.id, b.id]), 'verifying the pair'));
    seen({ flags: out.value.results.map((r) => [r.status, r.charged]), cost: out.value.cost.amountMicros, wallet: out.addresses }).toEqual({
      flags: [
        ['deliverable', true],
        ['deliverable', false],
      ],
      cost: PRICE,
      wallet: 1,
    });
  });

  it('a check within 30 days answers again free: the provider is not asked, nothing is charged, and email-validation.reused says how many, not which', async () => {
    const p = await person('Siobhan', surname('Gallagher'), address('siobhan', 'nowhere.invalid'));
    const other = address('other');
    const first = await charged(async () => ({ verified: ok<Verified>(await verify([p.id]), 'verifying'), ran: ok<Ran>(await run([other]), 'checking') }));
    await h.clock.advance(60 * 60_000);
    const since = (await h.pools.admin.query<{ seq: string }>('SELECT coalesce(max(seq), 0)::text AS seq FROM outbox_events')).rows[0]?.seq ?? '0';
    const again = await charged(() =>
      askedDuring(async () => ({ verified: ok<Verified>(await verify([p.id]), 'verifying again'), ran: ok<Ran>(await run([other, (p.email ?? '').toUpperCase()]), 'checking again') })),
    );
    const reused = await h.pools.admin.query<{ data: unknown }>("SELECT data FROM outbox_events WHERE event_type = 'email-validation.reused' AND sub_account_id = $1 AND seq > $2 ORDER BY seq", [
      subId('Acme'),
      since,
    ]);
    const v = again.value.value;
    seen({
      first: [first.addresses, first.value.verified.results[0]?.status],
      again: [again.addresses, again.value.asked.length, v.verified.cost.amountMicros, v.verified.results[0]?.charged, v.verified.results[0]?.status, v.verified.results[0]?.checkedAt],
      ran: v.ran.results.map((r) => [r.result, r.charged, r.cost]),
      reused: reused.rows.map((r) => r.data),
    }).toEqual({
      first: [2, 'undeliverable'],
      again: [0, 0, 0, false, 'undeliverable', first.value.verified.results[0]?.checkedAt],
      ran: [
        ['valid', false, null],
        ['invalid', false, null],
      ],
      reused: [{ count: 1 }, { count: 2 }],
    });
  });

  it('two contacts.emails.verify calls at once on the same Contact charge its address once', async () => {
    const p = await person('Wilhelmina', surname('Brandt'), address('wilhelmina'));
    ctl.barrier = 2;
    ctl.inside = 0;
    ctl.mostInside = 0;
    try {
      const out = await charged(() => Promise.all([verify([p.id], owner(), randomUUID()), verify([p.id], owner(), randomUUID())]));
      seen({ bothInside: ctl.mostInside, outcomes: out.value.map(code), wallet: [out.addresses, out.micros], held: await heldLeft(), shown: (await read(p.id)).emailStatus }).toEqual({
        bothInside: 2,
        outcomes: ['ok', 'ok'],
        wallet: [1, PRICE],
        held: 0,
        shown: 'deliverable',
      });
    } finally {
      ctl.barrier = 0;
      ctl.inside = 0;
    }
  });

  it('two email-validation.run calls at once on the same address charge it once', async () => {
    const one = address('concurrent');
    ctl.barrier = 2;
    ctl.inside = 0;
    ctl.mostInside = 0;
    try {
      const out = await charged(() => Promise.all([run([one], owner(), randomUUID()), run([one.toUpperCase()], owner(), randomUUID())]));
      const flags = out.value.map((o) => (o.ok ? (o.data as Ran).results[0]?.charged : null));
      seen({ bothInside: ctl.mostInside, outcomes: out.value.map(code), chargedFlags: flags.filter((f) => f === true).length, wallet: [out.addresses, out.micros], held: await heldLeft() }).toEqual({
        bothInside: 2,
        outcomes: ['ok', 'ok'],
        chargedFlags: 1,
        wallet: [1, PRICE],
        held: 0,
      });
    } finally {
      ctl.barrier = 0;
      ctl.inside = 0;
    }
  });

  it('regression: an import of 120 rows whose second batch dies after the provider answered charges each address once when it is taken up again', async () => {
    const rows: [string, string][] = Array.from({ length: 120 }, (_, i) => [`Rowan${i}`, address(`rowan${i}`)]);
    ctl.crashSecondBatch = true;
    ctl.crashed = 0;
    try {
      const out = await charged(async () => {
        const started = ok<ImportJob>(await startImport(csvOf(rows)), 'importing 120 rows');
        return verificationFinishes(started.id, 11 * 60_000);
      });
      const v = out.value.verification;
      seen({ crashed: ctl.crashed, status: v?.status, done: v?.done, deliverable: v?.deliverable, wallet: [out.addresses, out.micros], held: await heldLeft() }).toEqual({
        crashed: 1,
        status: 'finished',
        done: 120,
        deliverable: 120,
        wallet: [120, 120 * PRICE],
        held: 0,
      });
    } finally {
      ctl.crashSecondBatch = false;
    }
  }, 300_000);

  it("a check the Wallet cannot pay is refused quota_exceeded in the Wallet's words before the provider is asked, holding nothing", async () => {
    const harbor = h.world.account('Harbor').id;
    const lone = await person('Ottilie', surname('Falk'), address('ottilie'));
    const direct = address('ottilie-direct');
    const out = await charged(() =>
      withEmptyWallet(h.pools.migrator, harbor, () => askedDuring(async () => ({ verified: await verify([lone.id]), ran: await run([direct]), held: await heldLeft() }))),
    );
    const { verified, ran, held } = out.value.value;
    const words = (o: Outcome) => (o.ok ? null : o.error.message);
    seen({ codes: [code(verified), code(ran)], asked: out.value.asked.length, held, wallet: out.addresses, sameWords: words(verified) === words(ran), shown: (await read(lone.id)).emailStatus ?? null }).toEqual({
      codes: ['quota_exceeded', 'quota_exceeded'],
      asked: 0,
      held: 0,
      wallet: 0,
      sameWords: true,
      shown: null,
    });
    expect((words(verified) ?? '').length > 0, said(verified)).toBe(true);
  });

  it("regression: an import whose Wallet cannot pay waits with the Wallet's words, charges and holds nothing, and goes on once it can, charging each address once", async () => {
    const harbor = h.world.account('Harbor').id;
    const rows: [string, string][] = [
      ['Beatriz', address('beatriz')],
      ['Joaquim', address('joaquim', 'nowhere.invalid')],
      ['Leonor', address('leonor', 'catchall.test')],
    ];
    const before = await charges();
    const { started, waiting, direct } = await withEmptyWallet(h.pools.migrator, harbor, async () => {
      const job = ok<ImportJob>(await startImport(csvOf(rows)), 'importing three rows with an empty Wallet');
      const waited = await verificationSettles(job.id);
      const lone = await person('Ottilie', surname('Falk'), address('ottilie'));
      const asked = await askedDuring(() => verify([lone.id]));
      return { started: job, waiting: waited, direct: { code: code(asked.value), message: asked.value.ok ? null : asked.value.error.message, asked: asked.asked.length } };
    });
    const whileEmpty = await charges();
    const heldWhileEmpty = await heldLeft();
    const finished = await verificationFinishes(started.id, 16 * 60_000);
    const after = await charges();
    seen({
      waiting: [waiting.verification?.status, waiting.verification?.waiting, waiting.verification?.done],
      direct: [direct.code, direct.asked],
      chargedWhileEmpty: whileEmpty.addresses - before.addresses,
      heldWhileEmpty,
      finished: [finished.verification?.status, finished.verification?.deliverable, finished.verification?.undeliverable, finished.verification?.risky],
      wallet: [after.addresses - before.addresses, after.micros - before.micros],
      held: await heldLeft(),
    }).toEqual({
      waiting: ['waiting', direct.message, 0],
      direct: ['quota_exceeded', 0],
      chargedWhileEmpty: 0,
      heldWhileEmpty: 0,
      finished: ['finished', 1, 1, 1],
      wallet: [3, 3 * PRICE],
      held: 0,
    });
    expect(typeof direct.message === 'string' && direct.message.length > 0 && direct.message !== PROVIDER_DOWN, `the Wallet's words: ${String(direct.message)}`).toBe(true);
  }, 300_000);

  it('regression: an import whose provider answers none of a batch waits saying so, is not charged and releases its hold, then charges once what it checks when the provider answers', async () => {
    const rows: [string, string][] = [
      ['Henrike', address('henrike')],
      ['Matthias', address('matthias')],
    ];
    const before = await charges();
    ctl.down = true;
    const { job, waited, asked } = await (async () => {
      try {
        const from = ctl.asked.length;
        const started = ok<ImportJob>(await startImport(csvOf(rows)), 'importing with the provider down');
        const settled = await verificationSettles(started.id);
        return { job: started, waited: settled, asked: ctl.asked.length - from };
      } finally {
        ctl.down = false;
      }
    })();
    const whileDown = await charges();
    const heldWhileDown = await heldLeft();
    const from = ctl.asked.length;
    const finished = await verificationFinishes(job.id, 16 * 60_000);
    const askedAgain = ctl.asked.length - from;
    const after = await charges();
    seen({
      waiting: [waited.verification?.status, waited.verification?.waiting],
      askedWhileDown: asked,
      chargedWhileDown: whileDown.addresses - before.addresses,
      heldWhileDown,
      askedAgain,
      finished: [finished.verification?.status, finished.verification?.deliverable],
      wallet: [after.addresses - before.addresses, after.micros - before.micros],
      held: await heldLeft(),
    }).toEqual({
      waiting: ['waiting', PROVIDER_DOWN],
      askedWhileDown: 2,
      chargedWhileDown: 0,
      heldWhileDown: 0,
      askedAgain: 2,
      finished: ['finished', 2],
      wallet: [2, 2 * PRICE],
      held: 0,
    });
  }, 300_000);
});

describe('tenancy and rights', () => {
  it("another Sub-account cannot verify Acme's Contact, by a person or an assistant, and neither is charged", async () => {
    const p = await person('Anouk', surname('Dubois'), address('anouk'));
    const out = await charged(async () =>
      charged(async () => {
        const outcomes: string[] = [];
        for (const d of [rest(h, 'Birch Admin', 'Birch'), h.assistant('Birch Admin', { subAccount: 'Birch' }).driver('mcp')]) outcomes.push(code(await verify([p.id], d)));
        return outcomes;
      }, 'Birch'),
    );
    seen({ outcomes: out.value.value, birch: out.value.addresses, acme: out.addresses, shown: (await read(p.id)).emailStatus ?? null }).toEqual({
      outcomes: ['not_found', 'not_found'],
      birch: 0,
      acme: 0,
      shown: null,
    });
  });

  it("an address Acme checked is checked and charged again in Birch, through Contacts and directly, and Birch's Contact never shows Acme's check", async () => {
    const shared = address('mirela', 'nowhere.invalid');
    const sharedDirect = address('petra');
    const acme = await person('Mirela', surname('Popescu'), shared);
    ok(await verify([acme.id]), 'Acme verifying');
    ok(await run([sharedDirect]), 'Acme checking');
    const birch = await person('Mirela', surname('Popescu'), shared, {}, owner('Birch'));
    const before = (await read(birch.id, owner('Birch'))).emailStatus ?? null;
    const out = await charged(
      () =>
        charged(
          () =>
            askedDuring(async () => ({
              verified: ok<Verified>(await verify([birch.id], owner('Birch')), 'Birch verifying'),
              ran: ok<Ran>(await run([sharedDirect], owner('Birch')), 'Birch checking'),
            })),
          'Acme',
        ),
      'Birch',
    );
    const v = out.value.value.value;
    seen({
      before,
      status: v.verified.results[0]?.status,
      ran: [v.ran.results[0]?.result, v.ran.results[0]?.charged],
      asked: out.value.value.asked.length,
      birch: out.addresses,
      acme: out.value.addresses,
    }).toEqual({ before: null, status: 'undeliverable', ran: ['valid', true], asked: 2, birch: 2, acme: 0 });
  });

  it('a Role that may view and add Contacts but not edit them cannot verify, and nothing is asked, charged or held', async () => {
    const p = await person('Henrik', surname('Dahl'), address('henrik'));
    const out = await charged(() => asRole(h, 'Kim', { rights: { contacts: ['view', 'create'] } }, () => askedDuring(() => verify([p.id], rest(h, 'Kim')))));
    seen({ outcome: code(out.value.value), asked: out.value.asked.length, wallet: out.addresses, held: await heldLeft() }).toEqual({ outcome: 'forbidden', asked: 0, wallet: 0, held: 0 });
  });

  it("a Role with Contacts edit and no Email rights verifies through Contacts (the checker is part of it) and sees it offered, but cannot run Email's checker itself", async () => {
    const p = await person('Oskar', surname('Lund'), address('oskar'));
    const out = await charged(() =>
      asRole(h, 'Kim', { rights: { contacts: ['view', 'create', 'edit'] } }, () =>
        askedDuring(async () => {
          const d = rest(h, 'Kim');
          const settings = await d.call('contacts.settings.get', {});
          const verified = await verify([p.id], d);
          const direct = await run([address('kimdirect')], d);
          return { settings: settings.ok ? (settings.data as { emailVerification: unknown }).emailVerification : code(settings), verified, direct: code(direct) };
        }),
      ),
    );
    const v = out.value.value;
    seen({
      settings: v.settings,
      verified: [code(v.verified), v.verified.ok ? (v.verified.data as Verified).results[0]?.status : said(v.verified)],
      direct: v.direct,
      asked: out.value.asked.length,
      wallet: out.addresses,
      held: await heldLeft(),
    }).toEqual({ settings: { available: true, priceMicros: PRICE }, verified: ['ok', 'deliverable'], direct: 'forbidden', asked: 1, wallet: 1, held: 0 });
  });

  it('under "assigned to me only", Kim cannot verify a Contact she cannot see, alone or beside her own; her own she can', async () => {
    const kim = h.world.user('Kim').id;
    const last = surname('Sorensen');
    const hidden = await person('Frederik', last, address('frederik'));
    const mine = await person('Astrid', last, address('astrid'), { ownerId: kim });
    const out = await charged(() =>
      asAssigned(h, 'Kim', () =>
        askedDuring(async () => {
          const d = rest(h, 'Kim');
          return { alone: code(await verify([hidden.id], d)), beside: code(await verify([mine.id, hidden.id], d)) };
        }),
      ),
    );
    const own = await charged(() => asAssigned(h, 'Kim', async () => ok<Verified>(await verify([mine.id], rest(h, 'Kim')), 'Kim verifying her own')));
    seen({
      refused: out.value.value,
      asked: out.value.asked.length,
      wallet: out.addresses,
      held: await heldLeft(),
      hiddenShown: (await read(hidden.id)).emailStatus ?? null,
      own: [own.value.results[0]?.status, own.addresses],
    }).toEqual({ refused: { alone: 'not_found', beside: 'not_found' }, asked: 0, wallet: 0, held: 0, hiddenShown: null, own: ['deliverable', 1] });
  });

  async function capped(capMicros: number): Promise<Driver> {
    const clientId = `https://assistant.example/${randomUUID()}/client-metadata.json`;
    ok(await rest(h, 'Sam').call('grants.create', { clientId, access: 'full', spendingCap: { amountMicros: capMicros, currency: 'USD' } }), 'Sam connecting an assistant');
    const brand = h.world.brand('Harbor Digital');
    const user = h.world.user('Sam');
    const token = async () => (await h.provider.issue({ host: brand.host, clientId, subject: user.subject, audience: ['shared-dcr-project'] })).accessToken;
    return mcpDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host: brand.host, subAccountId: subId('Acme'), token });
  }

  it("an agent's check of more than its Grant has left waits for a person, asking and charging nothing", async () => {
    const agent = await capped(10_000);
    const last = surname('Ferreira');
    const five = await Promise.all(['Rui', 'Marta', 'Tiago', 'Ines', 'Duarte'].map((name) => person(name, last, address(name.toLowerCase()))));
    const over = await charged(() => askedDuring(() => verify(five.map((p) => p.id), agent)));
    seen({ over: [code(over.value.value), over.value.asked.length, over.addresses, await heldLeft()] }).toEqual({ over: ['approval_required', 0, 0, 0] });
  });

  it("regression: an agent's check within its Grant's cap runs, counted once toward it", async () => {
    const agent = await capped(10_000);
    const last = surname('Pereira');
    const three = await Promise.all(['Rita', 'Nuno', 'Sara'].map((name) => person(name, last, address(name.toLowerCase()))));
    const within = await charged(() => askedDuring(() => verify(three.map((p) => p.id), agent)));
    seen({ within: [code(within.value.value), within.value.value.ok ? 'ok' : said(within.value.value), within.value.asked.length, within.addresses] }).toEqual({ within: ['ok', 'ok', 3, 3] });
  });

  it("an agent on a cap far above the check's cost verifies a Contact", async () => {
    const agent = await capped(1_000_000);
    const p = await person('Joana', surname('Matos'), address('joana'));
    const one = await charged(() => askedDuring(() => verify([p.id], agent)));
    seen({ one: [code(one.value.value), one.value.value.ok ? 'ok' : said(one.value.value), one.value.asked.length, one.addresses] }).toEqual({ one: ['ok', 'ok', 1, 1] });
  });

  it("an agent's import with verifyEmails counts one check per row toward its Grant's cap", async () => {
    const agent = await capped(10_000);
    const rows: [string, string][] = Array.from({ length: 10 }, (_, i) => [`Lars${i}`, address(`lars${i}`)]);
    const out = await startImport(csvOf(rows), agent);
    expect(code(out), said(out)).toBe('approval_required');
  });

  it("an agent's import with verifyEmails of a file whose rows end in a carriage return alone counts each row toward the cap too", async () => {
    const agent = await capped(10_000);
    const rows: [string, string][] = Array.from({ length: 10 }, (_, i) => [`Ebba${i}`, address(`ebba${i}`)]);
    const out = await charged(async () => {
      const started = await startImport(csvOf(rows, '\r'), agent);
      if (started.ok) await verificationSettles((started.data as ImportJob).id);
      return started;
    });
    seen({ outcome: code(out.value), wallet: out.addresses }).toEqual({ outcome: 'approval_required', wallet: 0 });
  });
});

describe('a Role hiding email', () => {
  const HIDES = { rights: { contacts: STAFF_ACTIONS }, hiddenFields: ['email'] } as const;
  let checked: Person;
  let last: string;
  beforeAll(async () => {
    last = surname('Vasquez');
    checked = await person('Lucia', last, address('lucia', 'nowhere.invalid'));
    ok(await verify([checked.id]), 'verifying Lucia');
  });

  it('reads no emailStatus or emailCheckedAt on contacts.get or contacts.list, and cannot verify', async () => {
    const kim = await asRole(h, 'Kim', { ...HIDES, hiddenFields: [...HIDES.hiddenFields] }, async () => {
      const d = rest(h, 'Kim');
      const got = await read(checked.id, d);
      const listed = ok<{ contacts: Record<string, unknown>[] }>(await d.call('contacts.list', { filter: { field: 'lastName', op: 'is', value: last } }), 'listing');
      const column = await d.call('contacts.list', { filter: { field: 'lastName', op: 'is', value: last }, columns: ['emailStatus', 'emailCheckedAt'] });
      const columnLeaks = column.ok && JSON.stringify(column.data).includes('undeliverable');
      return {
        get: ['email', 'emailStatus', 'emailCheckedAt'].filter((k) => k in got),
        list: listed.contacts.flatMap((c) => ['email', 'emailStatus', 'emailCheckedAt'].filter((k) => k in c)),
        columnLeaks,
        verify: code(await verify([checked.id], d)),
      };
    });
    expect(kim).toEqual({ get: [], list: [], columnLeaks: false, verify: 'forbidden' });
  });

  it('cannot filter Contacts by emailStatus', async () => {
    const out = await asRole(h, 'Kim', { ...HIDES, hiddenFields: [...HIDES.hiddenFields] }, () =>
      rest(h, 'Kim').call('contacts.list', { filter: { all: [{ field: 'lastName', op: 'is', value: last }, { field: 'emailStatus', op: 'is', value: 'undeliverable' }] } }),
    );
    expect(code(out), said(out)).toBe('invalid_input');
  });

  it('cannot sort Contacts by emailCheckedAt', async () => {
    const out = await asRole(h, 'Kim', { ...HIDES, hiddenFields: [...HIDES.hiddenFields] }, () =>
      rest(h, 'Kim').call('contacts.list', { filter: { field: 'lastName', op: 'is', value: last }, sort: [{ field: 'emailCheckedAt', direction: 'desc' }] }),
    );
    expect(code(out), said(out)).toBe('invalid_input');
  });

  it("the Activity log of a check never holds the address: not on Email's or Contacts' check lines, any line of their entries, or their events", async () => {
    const local = `hidden${tag}${++n}`;
    const secret = `${local}@example.com`;
    const p = await person('Valentina', surname('Rossi'), secret);
    ok(await verify([p.id]), 'verifying');
    const direct = `${local}x@example.com`;
    ok(await run([direct]), 'checking directly');
    const account = h.world.account('Harbor').id;
    const acme = subId('Acme');
    const ids = [derivedId('email-validation', account, acme, secret), derivedId('contact-email-check', account, acme, secret), derivedId('email-validation', account, acme, direct)];
    const lines = await h.pools.admin.query<{ record_kind: string; record_id: string; entry_id: string; action: string }>(
      `SELECT l.record_kind, l.record_id::text, l.entry_id::text, e.action FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
        WHERE l.account_id = $1 AND l.record_id = ANY ($2::uuid[])`,
      [account, ids],
    );
    const entries = [...new Set(lines.rows.map((r) => r.entry_id))];
    const verifyEntries = [...new Set(lines.rows.filter((r) => r.record_id !== ids[2]).map((r) => `${r.action} ${r.entry_id}`))].map((e) => e.split(' ')[0]);
    const leaking = await h.pools.admin.query<{ record_kind: string }>(
      `SELECT record_kind FROM activity_log_lines WHERE account_id = $1 AND entry_id = ANY ($2::uuid[]) AND record_kind <> 'contact'
         AND (coalesce(before::text, '') || coalesce(after::text, '')) ILIKE $3`,
      [account, entries, `%${local}%`],
    );
    const events = await h.pools.admin.query<{ event_type: string | null }>('SELECT event_type FROM outbox_events WHERE activity_id = ANY ($1::uuid[]) AND coalesce(data::text, \'\') ILIKE $2', [
      entries,
      `%${local}%`,
    ]);
    seen({
      kinds: [...new Set(lines.rows.map((r) => r.record_kind))].sort(),
      verifyEntries,
      leakingLines: leaking.rows.map((r) => r.record_kind),
      leakingEvents: events.rows.map((r) => r.event_type),
    }).toEqual({ kinds: ['contact-email-check', 'email-validation'], verifyEntries: ['contacts.emails.verify'], leakingLines: [], leakingEvents: [] });
  });
});

describe('the Wallet afterwards', () => {
  it('every ledger adds up to zero, email.verification was never charged or held, and the row check and replay audit find nothing new', async () => {
    await usageApplied();
    const sums = await h.pools.admin.query<{ ledger: string; s: string }>(
      `WITH moves AS (SELECT ledger, -amount AS amt FROM wallet.transfer UNION ALL SELECT ledger, amount FROM wallet.transfer)
       SELECT ledger, sum(amt)::text AS s FROM moves GROUP BY ledger HAVING sum(amt) <> 0`,
    );
    const old = await h.pools.admin.query<{ usage: string; lines: string; holds: string }>(
      `SELECT (SELECT count(*) FROM wallet.usage_event WHERE item = 'email.verification')::text AS usage,
              (SELECT count(*) FROM wallet.line WHERE item = 'email.verification')::text AS lines,
              (SELECT count(*) FROM wallet.reservation WHERE item = 'email.verification')::text AS holds`,
    );
    const price = await h.pools.admin.query<{ amount: string; quantity: string }>(
      `SELECT (SELECT coalesce(sum(amount), 0) FROM wallet.line WHERE item = $1 AND ledger = 'USD' AND kind IN ('settle', 'charge'))::text AS amount,
              (SELECT coalesce(sum(quantity), 0) FROM wallet.usage_event WHERE item = $1)::text AS quantity`,
      [ITEM],
    );
    const amount = Number(price.rows[0]?.amount ?? 0);
    const quantity = Number(price.rows[0]?.quantity ?? 0);
    seen({
      unbalanced: sums.rows,
      verification: old.rows[0],
      pricePerAddress: quantity === 0 ? null : amount / quantity,
      rowCheck: (await rowCheck(h.pools.migrator)).failures.filter((f) => !baselineRowCheck.includes(f)),
      replay: (await replayAudit(h.pools.migrator)).violations.filter((v) => !baselineReplay.includes(v)),
    }).toEqual({ unbalanced: [], verification: { usage: '0', lines: '0', holds: '0' }, pricePerAddress: PRICE, rowCheck: [], replay: [] });
  });

  it('a check is free for 30 days and charged again after them; past them, an address the provider does not answer keeps what its Contact showed', async () => {
    const p = await person('Theodora', surname('Galanis'), address('theodora'));
    const q = await person('Konstantin', surname('Galanis'), address('konstantin'));
    const first = await charged(async () => ok<Verified>(await verify([p.id, q.id]), 'verifying'));
    const shownBefore = await read(q.id);
    await h.clock.advance(29 * DAY);
    const within = await charged(() => askedDuring(async () => ok<Verified>(await verify([p.id]), 'verifying on day 29')));
    await h.clock.advance(2 * DAY);
    const past = await charged(() => askedDuring(async () => ok<Verified>(await verify([p.id]), 'verifying on day 31')));
    ctl.silent.add(q.email ?? '');
    const silent = await (async () => {
      try {
        return await charged(() => askedDuring(async () => ok<Verified>(await verify([q.id]), 'verifying on day 31 with no answer')));
      } finally {
        ctl.silent.clear();
      }
    })();
    const shownAfter = await read(q.id);
    const r = silent.value.value.results[0];
    seen({
      first: first.addresses,
      within: [within.addresses, within.value.asked.length, within.value.value.results[0]?.charged],
      past: [past.addresses, past.value.asked.length, past.value.value.results[0]?.charged],
      silent: [r?.status, r?.checkedAt ?? null, r?.charged, silent.addresses, silent.value.asked.length],
      shown: [shownAfter.emailStatus, shownAfter.emailCheckedAt === shownBefore.emailCheckedAt],
      held: await heldLeft(),
    }).toEqual({
      first: 2,
      within: [0, 0, false],
      past: [1, 1, true],
      silent: ['unknown', null, false, 0, 1],
      shown: ['deliverable', true],
      held: 0,
    });
  }, 300_000);
});
