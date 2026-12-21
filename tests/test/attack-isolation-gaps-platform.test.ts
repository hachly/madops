// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Driver, Harness, Outcome } from '../src/index.ts';
import { deliver } from './attack-payments.ts';
import { OWNER, bootRecords, ok, rest } from './attack-records.ts';

const KESTREL = 'Owner of Kestrel';
const LEE = 'Lee';
const HARBOR_DIGITAL = 'Harbor Digital';

let h: Harness;
beforeAll(async () => {
  h = await bootRecords({ engine: true });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const tag = (): string => randomUUID().slice(0, 6);
const sub = (name: string): string => h.world.subAccount(name).id;

const told = (o: Outcome): string =>
  o.ok ? `ok ${JSON.stringify(o.data).slice(0, 300)}` : `${o.error.code}: ${[o.error.message, ...(o.error.fields ?? []).map((f) => `${f.path}: ${f.message}`)].join(' | ')}`;

interface Attempt {
  who: string;
  driver: () => Driver;
  input: Record<string, unknown>;
  unknown: Record<string, unknown>;
}

const SAME = 'refused as an unknown id';

async function attempts(tool: string, list: readonly Attempt[], unknownCode = 'not_found'): Promise<Record<string, string>> {
  const seen: Record<string, string> = {};
  for (const a of list) {
    const d = a.driver();
    const unknown = told(await d.call(tool, a.unknown));
    const real = told(await d.call(tool, a.input));
    const label = `${a.who}: ${JSON.stringify(a.input)}`;
    seen[label] = real === unknown && unknown.startsWith(`${unknownCode}:`) ? SAME : `${real}  <-- an unknown id: ${unknown}`;
  }
  return seen;
}

const leaks = (seen: Record<string, string>): Record<string, string> => Object.fromEntries(Object.entries(seen).filter(([, v]) => v !== SAME));

function noLeaks(seen: Record<string, string>, what: string): void {
  const found = leaks(seen);
  expect(found, `${what}: ${JSON.stringify(found, null, 1).slice(0, 3000)}`).toEqual({});
}

async function movedToAnotherBrand<T>(names: readonly string[], fn: () => Promise<T>): Promise<T> {
  const brand = ok<{ id: string }>(await rest(h, OWNER, null).call('brands.create', { name: `Moved ${tag()}` }), 'a second Brand of Harbor');
  const homes = names.map((n) => [sub(n), h.world.subAccount(n).brandId] as const);
  for (const [id] of homes) await h.pools.admin.query('UPDATE sub_accounts SET brand_id = $2 WHERE id = $1', [id, brand.id]);
  try {
    return await fn();
  } finally {
    for (const [id, home] of homes) await h.pools.admin.query('UPDATE sub_accounts SET brand_id = $2 WHERE id = $1', [id, home]);
  }
}

async function leeAdminOfBirch<T>(fn: () => Promise<T>): Promise<T> {
  const lee = h.world.user(LEE).id;
  await h.roles.assign(await h.tenant(OWNER, 'Birch'), lee, { builtIn: 'admin' });
  try {
    return await fn();
  } finally {
    await h.roles.unassign(await h.tenant(OWNER, 'Birch'), lee);
  }
}

async function rowsOf(sql: string, values: unknown[]): Promise<string> {
  return JSON.stringify((await h.pools.admin.query(sql, values)).rows);
}

describe("an Operator's access request of Harbor, decided or revoked from elsewhere", () => {
  async function ask(where: 'Acme' | null): Promise<string> {
    const op = h.operator('Harbor', where === null ? { approved: false } : { subAccount: where, approved: false });
    return ok<{ id: string }>(
      await op.driver('internal').call('operator-access.request', { subAccountIds: [sub('Acme')], scope: 'read', hours: 4, reason: 'Looking into a support request.' }),
      `an Operator asking for access to Acme${where === null ? ' at Account scope' : ' in Acme'}`,
    ).id;
  }
  const stored = (ids: readonly string[]) => rowsOf('SELECT id, version, data FROM platform_objects WHERE id = ANY($1::uuid[]) ORDER BY id', [ids]);

  const callers = (ids: readonly string[], decision: Record<string, unknown>): Attempt[] =>
    ids.flatMap((id) => [
      { who: 'Owner of Harbor in Birch', driver: () => rest(h, OWNER, 'Birch'), input: { id, ...decision }, unknown: { id: randomUUID(), ...decision } },
      { who: 'Lee, Admin of Birch, in Birch', driver: () => rest(h, LEE, 'Birch'), input: { id, ...decision }, unknown: { id: randomUUID(), ...decision } },
      { who: 'Owner of Kestrel at Account scope', driver: () => rest(h, KESTREL, null), input: { id, ...decision }, unknown: { id: randomUUID(), ...decision } },
      { who: 'Owner of Kestrel in Kestrel', driver: () => rest(h, KESTREL, 'Kestrel'), input: { id, ...decision }, unknown: { id: randomUUID(), ...decision } },
    ]);

  it('operator-access.decide on a waiting request of Harbor for Acme: refused from Birch, Kestrel and another Brand, by id (it takes no name), and the request still waits', async () => {
    const waiting = [await ask('Acme'), await ask(null)];
    const before = await stored(waiting);
    const seen: Record<string, string> = {};
    await leeAdminOfBirch(async () => {
      for (const decision of ['approve', 'decline'] as const) Object.assign(seen, await attempts('operator-access.decide', callers(waiting, { decision })));
      await movedToAnotherBrand(['Birch'], async () => {
        for (const decision of ['approve', 'decline'] as const) {
          const moved = callers(waiting, { decision })
            .filter((a) => a.who.includes('Birch'))
            .map((a) => ({ ...a, who: `${a.who}, Birch moved to another Brand` }));
          Object.assign(seen, await attempts('operator-access.decide', moved));
        }
      });
    });
    noLeaks(seen, 'decisions on Harbor’s requests that read unlike an unknown id');
    expect(await stored(waiting), 'the requests as they were').toBe(before);
    const decided = ok<{ status: string }>(await rest(h, OWNER, null).call('operator-access.decide', { id: waiting[0], decision: 'approve' }), "Harbor's Owner approving it");
    expect(decided.status).toBe('approved');
  }, 300_000);

  it('operator-access.revoke on an approved request of Harbor for Acme: refused from Birch, Kestrel and another Brand, by id (it takes no name), and the access stands', async () => {
    const approved = [await ask('Acme'), await ask(null)];
    for (const id of approved) ok(await rest(h, OWNER, null).call('operator-access.decide', { id, decision: 'approve' }), "Harbor's Owner approving the request");
    const before = await stored(approved);
    const seen: Record<string, string> = {};
    await leeAdminOfBirch(async () => {
      Object.assign(seen, await attempts('operator-access.revoke', callers(approved, {})));
      await movedToAnotherBrand(['Birch'], async () => {
        const moved = callers(approved, {})
          .filter((a) => a.who.includes('Birch'))
          .map((a) => ({ ...a, who: `${a.who}, Birch moved to another Brand` }));
        Object.assign(seen, await attempts('operator-access.revoke', moved));
      });
    });
    noLeaks(seen, 'revokes of Harbor’s approvals that read unlike an unknown id');
    expect(await stored(approved), 'the approvals as they were').toBe(before);
    const revoked = ok<{ status: string }>(await rest(h, OWNER, null).call('operator-access.revoke', { id: approved[0] }), "Harbor's Owner revoking it");
    expect(revoked.status).toBe('revoked');
  }, 300_000);
});

describe("Acme's resold product, cancelled from elsewhere", () => {
  it('reselling.cancel on Acme’s paid subscription: refused from Birch, Kestrel and another Brand, by id (it takes no name), and it runs on, here and at the provider', async () => {
    const owner = rest(h, OWNER, null);
    const brandId = h.world.brand(HARBOR_DIGITAL).id;
    const pay = ok<{ account: { id: string } }>(await owner.call('payments.accounts.connect', { provider: 'fake' }), "connecting Harbor's Payment account").account.id;
    ok(await deliver(h, pay, { type: 'account.updated', data: { requirements: [], ready: true, lossesCarriedBy: 'provider' } }), 'the Payment account ready');
    ok(await owner.call('brands.payment-account.set', { brandId, paymentAccountId: pay }), 'Harbor Digital sells through it');
    const price = { amountMicros: 49_000_000, currency: 'USD' };
    ok(await owner.call('reselling.price.set', { productKey: 'reputation-ai', brandId, price, interval: 'month' }), 'Harbor reselling the branded app');
    const bought = ok<{ id: string; checkoutId: string }>(await rest(h, OWNER, 'Acme').call('reselling.subscribe', { productKey: 'reputation-ai' }), 'Acme buying it');
    ok(await deliver(h, pay, { type: 'payment.succeeded', data: { paymentId: `pay_${randomUUID()}`, checkoutId: bought.checkoutId, ...price } }), "the provider reporting Acme's first month paid");
    await h.engine?.settle();
    const atProvider = () => [...h.fakes.payments.subscriptions.values()].filter((s) => s.reference.id === bought.checkoutId).map((s) => s.ended ?? 'runs');
    const stored = async () => `${await rowsOf('SELECT status, cancel_at, version FROM resale_subscriptions WHERE id = $1', [bought.id])} ${JSON.stringify(atProvider())}`;
    const before = await stored();
    const input = { id: bought.id };
    const callers = (suffix = ''): Attempt[] => [
      { who: `Owner of Harbor in Birch${suffix}`, driver: () => rest(h, OWNER, 'Birch'), input, unknown: { id: randomUUID() } },
      { who: `Lee, Admin of Birch, in Birch${suffix}`, driver: () => rest(h, LEE, 'Birch'), input, unknown: { id: randomUUID() } },
    ];
    const seen: Record<string, string> = {};
    await leeAdminOfBirch(async () => {
      Object.assign(seen, await attempts('reselling.cancel', [...callers(), { who: 'Owner of Kestrel in Kestrel', driver: () => rest(h, KESTREL, 'Kestrel'), input, unknown: { id: randomUUID() } }]));
      await movedToAnotherBrand(['Birch'], async () => Object.assign(seen, await attempts('reselling.cancel', callers(', Birch moved to another Brand'))));
    });
    noLeaks(seen, 'cancels of Acme’s subscription that read unlike an unknown id');
    expect(await stored(), 'the subscription as it was, here and at the provider').toBe(before);
    const cancelled = ok<{ status: string }>(await rest(h, OWNER, 'Acme').call('reselling.cancel', input), "Acme's own cancel");
    expect(cancelled.status).not.toBe('active');
  }, 300_000);
});

describe('Account scripts, called from where they do not run', () => {
  const HOST = 'chat.harbor.example';
  let acmeOnly = '';
  let brandOnly = '';

  beforeAll(async () => {
    const owner = rest(h, OWNER, null);
    const make = async (name: string): Promise<string> =>
      ok<{ id: string }>(await owner.call('scripts.create', { name, source: 'app.ready();', hosts: [HOST], scopes: ['contacts.view'], slots: [] }), `the Owner adding the script ${name}`).id;
    acmeOnly = await make(`Acme only ${tag()}`);
    ok(await owner.call('scripts.switches.set', { id: acmeOnly, subAccounts: { only: [sub('Acme')] } }), 'the script runs in Acme alone');
    brandOnly = await make(`Harbor Digital only ${tag()}`);
    ok(await owner.call('scripts.switches.set', { id: brandOnly, brandIds: [h.world.brand(HARBOR_DIGITAL).id] }), 'the script runs in Harbor Digital alone');
  }, 120_000);

  const stored = () => rowsOf('SELECT id, version, data FROM platform_objects WHERE id = ANY($1::uuid[]) ORDER BY id', [[acmeOnly, brandOnly]]);

  type Input = (id: string) => Record<string, unknown>;

  async function attacked(tool: string, input: Input): Promise<Record<string, string>> {
    const from = (who: string, driver: () => Driver, id: string): Attempt => ({ who, driver, input: input(id), unknown: input(randomUUID()) });
    const seen: Record<string, string> = {};
    await leeAdminOfBirch(async () => {
      Object.assign(
        seen,
        await attempts(tool, [
          from('Lee, Admin of Birch, in Birch', () => rest(h, LEE, 'Birch'), acmeOnly),
          from('Owner of Harbor in Birch', () => rest(h, OWNER, 'Birch'), acmeOnly),
          from('Owner of Kestrel in Kestrel', () => rest(h, KESTREL, 'Kestrel'), acmeOnly),
          from('Owner of Kestrel at Account scope', () => rest(h, KESTREL, null), acmeOnly),
          from('Owner of Kestrel in Kestrel, the Harbor Digital script', () => rest(h, KESTREL, 'Kestrel'), brandOnly),
        ]),
      );
      await movedToAnotherBrand(['Birch'], async () =>
        Object.assign(
          seen,
          await attempts(tool, [
            from('Lee, Admin of Birch, in Birch moved to another Brand', () => rest(h, LEE, 'Birch'), brandOnly),
            from('Owner of Harbor in Birch moved to another Brand', () => rest(h, OWNER, 'Birch'), brandOnly),
          ]),
        ),
      );
    });
    return seen;
  }

  async function answersWhereItRuns(tool: string, input: Input): Promise<void> {
    expect(told(await rest(h, OWNER, 'Acme').call(tool, input(acmeOnly))), `guard: ${tool} in Acme`).toMatch(/^ok /);
    await leeAdminOfBirch(async () => {
      expect(told(await rest(h, LEE, 'Birch').call(tool, input(brandOnly))), `guard: ${tool} as Lee in Birch, of the Harbor Digital script`).toMatch(/^ok /);
    });
  }

  it('scripts.identity.assert: refused from Birch, Kestrel and another Brand, by id (it takes no name), and nothing changes', async () => {
    const input: Input = (id) => ({ scriptId: id, host: HOST });
    const before = await stored();
    const seen = await attacked('scripts.identity.assert', input);
    noLeaks(seen, 'identity tokens for a script that does not run there, read unlike an unknown id');
    expect(await stored(), 'the scripts as they were').toBe(before);
    await answersWhereItRuns('scripts.identity.assert', input);
  }, 300_000);

  it('scripts.tools.call: refused from Birch, Kestrel and another Brand, by id (it takes no name), and nothing changes', async () => {
    const input: Input = (id) => ({ scriptId: id, name: 'contacts.list', input: {} });
    const before = await stored();
    const seen = await attacked('scripts.tools.call', input);
    noLeaks(seen, 'tool calls through a script that does not run there, read unlike an unknown id');
    expect(await stored(), 'the scripts as they were').toBe(before);
    await answersWhereItRuns('scripts.tools.call', input);
  }, 300_000);

  it("scripts.source.get of the running version: refused from Birch, Kestrel and another Brand, by id (it takes no name); another Account's Owner naming a version is refused too", async () => {
    const before = await stored();
    const seen = await attacked('scripts.source.get', (id) => ({ id }));
    Object.assign(
      seen,
      await attempts('scripts.source.get', [
        { who: 'Owner of Kestrel at Account scope', driver: () => rest(h, KESTREL, null), input: { id: acmeOnly, version: 1 }, unknown: { id: randomUUID(), version: 1 } },
        { who: 'Owner of Kestrel in Kestrel', driver: () => rest(h, KESTREL, 'Kestrel'), input: { id: acmeOnly, version: 1 }, unknown: { id: randomUUID(), version: 1 } },
      ]),
    );
    noLeaks(seen, 'reads of the code of a script that does not run there, unlike an unknown id');
    expect(await stored(), 'the scripts as they were').toBe(before);
    await answersWhereItRuns('scripts.source.get', (id) => ({ id }));
  }, 300_000);

  it('regression: scripts.source.get with a version number answers a Sub-account Admin (Lee, Admin of Birch alone) the code of an Account script whose switches exclude Birch, and of one whose switches name another Brand', async () => {
    await leeAdminOfBirch(async () => {
      const lee = rest(h, LEE, 'Birch');
      expect(told(await lee.call('scripts.source.get', { id: acmeOnly }))).toBe(told(await lee.call('scripts.source.get', { id: randomUUID() })));
    });
    const seen: Record<string, string> = {};
    await leeAdminOfBirch(async () => {
      Object.assign(
        seen,
        await attempts('scripts.source.get', [{ who: 'Lee, Admin of Birch, in Birch', driver: () => rest(h, LEE, 'Birch'), input: { id: acmeOnly, version: 1 }, unknown: { id: randomUUID(), version: 1 } }]),
      );
      await movedToAnotherBrand(['Birch'], async () =>
        Object.assign(
          seen,
          await attempts('scripts.source.get', [
            { who: 'Lee, Admin of Birch, in Birch moved to another Brand', driver: () => rest(h, LEE, 'Birch'), input: { id: brandOnly, version: 1 }, unknown: { id: randomUUID(), version: 1 } },
          ]),
        ),
      );
    });
    noLeaks(seen, "a script's code read, by its version, where it does not run");
  }, 300_000);
});

describe("Acme's Sending business, shared from elsewhere", () => {
  const ADDRESS = { lines: ['1 Harbor Street'], city: 'Washington', region: 'DC', postalCode: '20001', country: 'US' };

  async function setUp(who: string, where: string, companyNumber: string): Promise<string> {
    const d = rest(h, who, where);
    const listed = ok<{ sendingBusinesses: { id: string; setUp: boolean; subAccountIds: string[] }[] }>(await d.call('sending-businesses.list', {}), `${where}'s Sending business`);
    const own = listed.sendingBusinesses.find((b) => b.subAccountIds.includes(sub(where)));
    const out =
      own?.setUp === true
        ? ok<{ id: string }>(await d.call('sending-businesses.update', { companyNumber }), `changing ${where}'s Sending business`)
        : ok<{ id: string }>(await d.call('sending-businesses.create', { name: `${where} Ltd`, companyNumber, country: 'US', postalAddress: ADDRESS }), `setting up ${where}'s Sending business`);
    return out.id;
  }

  it('sending-businesses.share of Acme’s business, or into Acme: refused from Birch, Kestrel and another Brand, by id (it takes no name), and every Sub-account sends under what it did', async () => {
    const number = `US-${tag()}`;
    const acme = await setUp(OWNER, 'Acme', number);
    const birch = await setUp(OWNER, 'Birch', number);
    const kestrel = await setUp(KESTREL, 'Kestrel', number);
    const subs = [sub('Acme'), sub('Birch'), sub('Cedar'), sub('Kestrel')];
    const stored = () =>
      rowsOf(
        `SELECT s.id, u.sending_business_id, u.version FROM sub_accounts s LEFT JOIN sending_business_uses u ON u.sub_account_id = s.id AND u.account_id = s.account_id
          WHERE s.id = ANY($1::uuid[]) ORDER BY s.id`,
        [subs],
      );
    const before = await stored();
    const owner = await h.tenant(OWNER, null);
    const role = await h.roles.create(owner, { name: `Sending settings ${tag()}`, rights: { conversations: ['view', 'manage-settings'], contacts: ['view'] } });
    if (!role.id) throw new Error('the Role has no id');
    await h.roles.assign(owner, h.world.user(LEE).id, { roleId: role.id });
    const seen: Record<string, string> = {};
    try {
      const lee = (suffix = ''): Attempt[] => [
        { who: `Lee at Account scope${suffix}`, driver: () => rest(h, LEE, null), input: { id: acme, subAccountId: sub('Birch') }, unknown: { id: randomUUID(), subAccountId: sub('Birch') } },
        { who: `Lee at Account scope${suffix}`, driver: () => rest(h, LEE, null), input: { id: birch, subAccountId: sub('Acme') }, unknown: { id: birch, subAccountId: randomUUID() } },
      ];
      Object.assign(
        seen,
        await attempts('sending-businesses.share', [
          ...lee(),
          { who: 'Owner of Kestrel at Account scope', driver: () => rest(h, KESTREL, null), input: { id: acme, subAccountId: sub('Kestrel') }, unknown: { id: randomUUID(), subAccountId: sub('Kestrel') } },
          { who: 'Owner of Kestrel at Account scope', driver: () => rest(h, KESTREL, null), input: { id: kestrel, subAccountId: sub('Acme') }, unknown: { id: kestrel, subAccountId: randomUUID() } },
        ]),
      );
      await movedToAnotherBrand(['Acme'], async () => Object.assign(seen, await attempts('sending-businesses.share', lee(', Acme moved to another Brand'))));
      const fromBirch = told(await rest(h, OWNER, 'Birch').call('sending-businesses.share', { id: acme, subAccountId: sub('Birch') }));
      const unknownFromBirch = told(await rest(h, OWNER, 'Birch').call('sending-businesses.share', { id: randomUUID(), subAccountId: sub('Birch') }));
      seen['Owner of Harbor in Birch'] = fromBirch === unknownFromBirch && !fromBirch.startsWith('ok') ? SAME : `${fromBirch}  <-- an unknown id: ${unknownFromBirch}`;
    } finally {
      await h.roles.assign(await h.tenant(OWNER, null), h.world.user(LEE).id, { builtIn: 'user' });
    }
    noLeaks(seen, 'shares across Sub-accounts or Accounts that read unlike an unknown id');
    expect(await stored(), 'every Sub-account sends under the business it did').toBe(before);
    ok(await rest(h, OWNER, null).call('sending-businesses.share', { id: acme, subAccountId: sub('Birch') }), "Harbor's Owner sharing Acme's business into Birch");
  }, 300_000);
});

describe("Acme's copy of a Shared item, overridden from elsewhere", () => {
  it('shared-items.override of an item linked to Acme alone: refused from Birch, Kestrel and another Brand, by id (it takes no name), and the copy still follows', async () => {
    const owner = rest(h, OWNER, null);
    const item = ok<{ id: string }>(
      await owner.call('shared-items.create', { kind: 'setting', name: `Duplicates ${tag()}`, key: 'contacts.duplicates', definition: { value: 'allowed' } }),
      'the Owner making a Shared item',
    );
    ok(await owner.call('shared-items.link', { id: item.id, subAccountIds: [sub('Acme')] }), 'linking it to Acme alone');
    const stored = () => rowsOf('SELECT sub_account_id, state, version FROM shared_item_copies WHERE item_id = $1 ORDER BY sub_account_id', [item.id]);
    const before = await stored();
    expect(before, 'guard: Acme holds a copy').toContain(sub('Acme'));
    const input = { id: item.id };
    const birch = (suffix = ''): Attempt[] => [
      { who: `Owner of Harbor in Birch${suffix}`, driver: () => rest(h, OWNER, 'Birch'), input, unknown: { id: randomUUID() } },
      { who: `Lee, Admin of Birch, in Birch${suffix}`, driver: () => rest(h, LEE, 'Birch'), input, unknown: { id: randomUUID() } },
    ];
    const seen: Record<string, string> = {};
    await leeAdminOfBirch(async () => {
      Object.assign(seen, await attempts('shared-items.override', [...birch(), { who: 'Owner of Kestrel in Kestrel', driver: () => rest(h, KESTREL, 'Kestrel'), input, unknown: { id: randomUUID() } }]));
      await movedToAnotherBrand(['Birch'], async () => Object.assign(seen, await attempts('shared-items.override', birch(', Birch moved to another Brand'))));
    });
    noLeaks(seen, "overrides of Acme's copy that read unlike an unknown id");
    expect(await stored(), 'the copies as they were').toBe(before);
    const overridden = ok<{ state: string }>(await rest(h, OWNER, 'Acme').call('shared-items.override', input), "Acme's own override");
    expect(overridden.state).toBe('overridden');
  }, 300_000);
});
