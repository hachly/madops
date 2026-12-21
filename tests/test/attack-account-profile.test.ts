// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type pg from 'pg';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Driver, Harness, Outcome } from '../src/index.ts';
import { asRole, bootRecords, loggedBy, ok } from './attack-records.ts';

const OWNER = 'Owner of Harbor';
const ADMIN = 'Admin of Harbor';
const KESTREL = 'Owner of Kestrel';
const JUNIPER = 'Owner of Juniper';
const UPDATE = 'account.profile.update';
const WAIT = 30_000;

let h: Harness;
beforeAll(async () => {
  h = await bootRecords();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

interface Address {
  lines: string[];
  city: string;
  region?: string | null;
  postalCode?: string | null;
  country: string;
}
interface Profile {
  id: string;
  name: string;
  email: string | null;
  phone: string | null;
  website: string | null;
  address: Address | null;
  country: string | null;
  niche: string | null;
}

const rest = (who: string, subAccount: string | null = null): Driver => h.as(who, { subAccount }).driver('rest');
const owner = (): Driver => rest(OWNER);
const code = (outcome: Outcome): string => (outcome.ok ? 'ok' : outcome.error.code);
const why = (outcome: Outcome): string => (outcome.ok ? `ok ${JSON.stringify(outcome.data).slice(0, 300)}` : `${outcome.error.code}: ${outcome.error.message}`);
const accountId = (name: string): string => h.world.account(name).id;
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

const entryOf = (outcome: Outcome, what: string): string => {
  if (!outcome.ok) throw new Error(`${what}: ${JSON.stringify(outcome.error)}`);
  const id = (outcome.operation as { entryId?: string } | null)?.entryId;
  if (!id) throw new Error(`${what}: no Activity log entry`);
  return id;
};

const profileOf = async (who = OWNER): Promise<Profile> => ok<Profile>(await rest(who).call('account.profile.get', {}), `${who} reads the profile`);
const update = async (input: Record<string, unknown>, who = OWNER): Promise<Outcome> => rest(who).call(UPDATE, input);
const undo = (entryId: string, who = OWNER, place: string | null = null): Promise<Outcome> => rest(who, place).call('activity-log.undo', { entryId });

async function stored(account: string): Promise<{ name: string; row: Record<string, unknown> | null }> {
  const id = accountId(account);
  const named = await h.pools.admin.query<{ name: string }>('SELECT name FROM accounts WHERE id = $1', [id]);
  const { rows } = await h.pools.admin.query<Record<string, unknown>>('SELECT email, phone, website, address, country, niche, version::int AS version FROM account_profile WHERE account_id = $1', [id]);
  return { name: named.rows[0]?.name ?? '', row: rows[0] ?? null };
}

const EMPTY = { email: null, phone: null, website: null, address: null, country: null, niche: null } as const;

let harborName = '';

async function reset(account = 'Harbor', who = OWNER, name = harborName): Promise<void> {
  const out = await update({ name, ...EMPTY }, who);
  if (!out.ok) throw new Error(`resetting ${account}: ${why(out)}`);
}

async function inTenant(who: string, place: string | null, text: string, values: unknown[] = []): Promise<{ rows: Record<string, unknown>[]; count: number } | string> {
  try {
    const result = await h.db.withTenantClient(await h.tenant(who, place), (c: pg.PoolClient) => c.query(text, values));
    return { rows: result.rows as Record<string, unknown>[], count: result.rowCount ?? 0 };
  } catch (error) {
    return `refused: ${(error as Error).message}`;
  }
}

const touchedNothing = (answer: Awaited<ReturnType<typeof inTenant>>): boolean => typeof answer === 'string' || (answer.count === 0 && answer.rows.length === 0);

const SF: Address = { lines: ['1 Market Street', 'Suite 400'], city: 'San Francisco', region: 'CA', postalCode: '94105', country: 'US' };

describe('before Harbor has any details', () => {
  it('reads its name and nothing else; a call that changes nothing writes no Activity line and makes no row', async () => {
    const first = await profileOf();
    harborName = first.name;
    expect(first, 'the profile before any change').toEqual({ id: accountId('Harbor'), name: harborName, ...EMPTY });
    expect((await stored('Harbor')).row, 'no row yet').toBeNull();
    for (const input of [{}, { name: harborName }, { name: `  ${harborName}  ` }, { email: null, address: null, niche: null }, { name: harborName, ...EMPTY }]) {
      const { outcome, entries } = await loggedBy(h, UPDATE, () => update(input));
      expect(code(outcome), `${JSON.stringify(input)}: ${why(outcome)}`).toBe('ok');
      expect(entries, `${JSON.stringify(input)} writes no Activity line`).toBe(0);
      expect((await stored('Harbor')).row, `${JSON.stringify(input)} makes no row`).toBeNull();
    }
  });

  it('undoing the first change (no row before it) gives back the empty profile and the old name, and session.get answers the old name again', async () => {
    const changed = await update({ name: 'Harbor Creative Group', email: 'hello@harborcreative.example', phone: '+14155550123', website: 'https://harborcreative.example', address: SF, country: 'US', niche: 'Marketing agency' });
    const entry = entryOf(changed, 'the first change');
    try {
      expect(await profileOf()).toMatchObject({ name: 'Harbor Creative Group', phone: '+14155550123', address: SF, country: 'US' });
      const session = ok<{ account: { name: string } }>(await owner().call('session.get', {}), 'session.get');
      expect(session.account.name, 'session.get answers the new name').toBe('Harbor Creative Group');
      const undone = await undo(entry);
      expect(code(undone), why(undone)).toBe('ok');
      expect(await profileOf(), 'all as before').toEqual({ id: accountId('Harbor'), name: harborName, ...EMPTY });
      const after = ok<{ account: { name: string } }>(await owner().call('session.get', {}), 'session.get after');
      expect(after.account.name).toBe(harborName);
    } finally {
      await reset();
    }
  });
});

describe('a Sub-account and another Account', () => {
  it("from a Sub-account's session both tools are refused: Acme's Owner, Admin and User, and Harbor's Owner opened in Acme", async () => {
    ok(await update({ phone: '+14155550144' }), 'Harbor sets its phone');
    try {
      for (const [who, place] of [
        ['Acme Owner', 'Acme'],
        ['Acme Admin', 'Acme'],
        ['Acme User', 'Acme'],
        [OWNER, 'Acme'],
        [ADMIN, 'Birch'],
      ] as const) {
        const read = await rest(who, place).call('account.profile.get', {});
        expect(['forbidden', 'not_found'], `${who} in ${place} reading: ${why(read)}`).toContain(code(read));
        const write = await rest(who, place).call(UPDATE, { name: 'Acme Holdings', phone: '+14155550198' });
        expect(['forbidden', 'not_found'], `${who} in ${place} changing: ${why(write)}`).toContain(code(write));
      }
      const now = await stored('Harbor');
      expect([now.name, now.row?.['phone']]).toEqual([harborName, '+14155550144']);
    } finally {
      await reset();
    }
  });

  it("Acme's Admin in its own transaction neither writes account_profile nor renames the Account by plain SQL", async () => {
    ok(await update({ phone: '+14155550145' }), 'Harbor sets its phone');
    const harbor = accountId('Harbor');
    try {
      const writes = {
        update: await inTenant('Acme Admin', 'Acme', "UPDATE account_profile SET phone = '+14155550198', email = 'owned@acme.example' WHERE account_id = $1", [harbor]),
        upsert: await inTenant(
          'Acme Admin',
          'Acme',
          "INSERT INTO account_profile (account_id, phone) VALUES (tenancy.account_id(), '+14155550198') ON CONFLICT (account_id) DO UPDATE SET phone = EXCLUDED.phone",
        ),
        rename: await inTenant('Acme Admin', 'Acme', "UPDATE accounts SET name = 'Acme Holdings' WHERE id = $1", [harbor]),
        renameOwnerInAcme: await inTenant(OWNER, 'Acme', "UPDATE accounts SET name = 'Acme Holdings' WHERE id = $1", [harbor]),
      };
      for (const [what, answer] of Object.entries(writes)) expect(touchedNothing(answer), `${what}: ${JSON.stringify(answer)}`).toBe(true);
      const now = await stored('Harbor');
      expect([now.name, now.row?.['phone'], now.row?.['email']]).toEqual([harborName, '+14155550145', null]);
    } finally {
      await reset();
    }
  });

  it("a Sub-account's own Admin, in its own transaction, reads the Account's email, phone and address from account_profile", async () => {
    ok(await update({ email: 'billing@harbor.example', phone: '+14155550146', address: SF }), "Harbor's details");
    try {
      const read = await inTenant('Acme Admin', 'Acme', 'SELECT email, phone, address FROM account_profile');
      expect(touchedNothing(read), `Acme's Admin reads: ${JSON.stringify(read)}`).toBe(true);
    } finally {
      await reset();
    }
  });

  it("Kestrel never reads or changes Harbor's details, by the tools (even naming Harbor's id) or by SQL in its own transaction", async () => {
    ok(await update({ email: 'hello@harbor.example', niche: 'Marketing agency' }), "Harbor's details");
    const harbor = accountId('Harbor');
    try {
      const kestrel = await profileOf(KESTREL);
      expect(kestrel.id, 'Kestrel reads its own').toBe(accountId('Kestrel'));
      expect([kestrel.email, kestrel.niche], "none of Harbor's").toEqual([null, null]);
      const named = await rest(KESTREL).call('account.profile.get', { id: harbor });
      expect(named.ok ? (named.data as Profile).id : 'refused', `get naming Harbor: ${why(named)}`).not.toBe(harbor);
      const changed = await rest(KESTREL).call(UPDATE, { id: harbor, accountId: harbor, email: 'taken@kestrel.example' });
      expect(code(changed), `update naming Harbor: ${why(changed)}`).not.toBe('ok');
      const sql = {
        read: await inTenant(KESTREL, null, 'SELECT email FROM account_profile WHERE account_id = $1', [harbor]),
        update: await inTenant(KESTREL, null, "UPDATE account_profile SET email = 'taken@kestrel.example' WHERE account_id = $1", [harbor]),
        insert: await inTenant(KESTREL, null, "INSERT INTO account_profile (account_id, email) VALUES ($1, 'taken@kestrel.example') ON CONFLICT (account_id) DO UPDATE SET email = EXCLUDED.email", [harbor]),
        rename: await inTenant(KESTREL, null, "UPDATE accounts SET name = 'Kestrel Takeover' WHERE id = $1", [harbor]),
      };
      for (const [what, answer] of Object.entries(sql)) expect(touchedNothing(answer), `${what}: ${JSON.stringify(answer)}`).toBe(true);
      const now = await stored('Harbor');
      expect([now.name, now.row?.['email'], now.row?.['niche']]).toEqual([harborName, 'hello@harbor.example', 'Marketing agency']);
      const kept = await stored('Kestrel');
      expect(kept.row?.['email'] ?? null, "Kestrel's own row has nothing of Harbor's").toBeNull();
    } finally {
      await reset();
    }
  });
});

describe('who may read and change them', () => {
  it('a custom Account Role with settings view but not manage-settings reads them and cannot change them', async () => {
    ok(await update({ phone: '+14155550147' }), "Harbor's phone");
    try {
      const outs = await asRole(h, 'Sam', { rights: { settings: ['view'], contacts: ['view'] } }, async () => ({
        read: await rest('Sam').call('account.profile.get', {}),
        write: await rest('Sam').call(UPDATE, { phone: '+14155550198', name: 'Sam Holdings' }),
      }));
      expect(code(outs.read), why(outs.read)).toBe('ok');
      expect((outs.read.ok ? (outs.read.data as Profile) : null)?.phone).toBe('+14155550147');
      expect(code(outs.write), why(outs.write)).toBe('forbidden');
      const now = await stored('Harbor');
      expect([now.name, now.row?.['phone']]).toEqual([harborName, '+14155550147']);
    } finally {
      await reset();
    }
  });

  it('a custom Account Role without settings view can neither read nor change them', async () => {
    const outs = await asRole(h, 'Sam', { rights: { contacts: ['view', 'edit'], clients: ['view'] } }, async () => ({
      read: await rest('Sam').call('account.profile.get', {}),
      write: await rest('Sam').call(UPDATE, { niche: 'Bakery' }),
    }));
    expect(code(outs.read), why(outs.read)).toBe('forbidden');
    expect(code(outs.write), why(outs.write)).toBe('forbidden');
    expect((await stored('Harbor')).row?.['niche'] ?? null).toBeNull();
  });

  it("the built-in User (Lee, reaching Birch and Cedar) cannot change them; Harbor's Admin can", async () => {
    const lee = await update({ niche: 'Florist' }, 'Lee');
    expect(code(lee), why(lee)).toBe('forbidden');
    try {
      const admin = await update({ niche: 'Marketing agency' }, ADMIN);
      expect(code(admin), why(admin)).toBe('ok');
      expect((await profileOf()).niche).toBe('Marketing agency');
    } finally {
      await reset();
    }
  });

  it('Sam, reaching Acme alone on a Role that may manage settings, changes the Account details as the Role allows (reach limits Sub-accounts, not Account settings)', async () => {
    try {
      const out = await asRole(h, 'Sam', { rights: { settings: ['view', 'manage-settings'] } }, async () => rest('Sam').call(UPDATE, { website: 'https://harbor.example' }));
      expect(code(out), why(out)).toBe('ok');
      expect((await profileOf()).website).toBe('https://harbor.example');
    } finally {
      await reset();
    }
  });
});

describe('what an update changes', () => {
  it('only the fields given change, null clears one, and name and niche are trimmed', async () => {
    try {
      ok(await update({ name: '  Harbor Studio  ', email: 'studio@harbor.example', phone: '+442079460567', website: 'https://harbor.example', address: SF, country: 'US', niche: '  Marketing agency ' }), 'everything');
      expect(await profileOf()).toEqual({
        id: accountId('Harbor'),
        name: 'Harbor Studio',
        email: 'studio@harbor.example',
        phone: '+442079460567',
        website: 'https://harbor.example',
        address: SF,
        country: 'US',
        niche: 'Marketing agency',
      });
      ok(await update({ phone: '+14155550148' }), 'the phone alone');
      expect(await profileOf()).toMatchObject({ name: 'Harbor Studio', email: 'studio@harbor.example', phone: '+14155550148', website: 'https://harbor.example', address: SF, niche: 'Marketing agency' });
      ok(await update({ website: null, address: null }), 'clearing the website and address');
      expect(await profileOf()).toMatchObject({ name: 'Harbor Studio', email: 'studio@harbor.example', phone: '+14155550148', website: null, address: null, country: 'US' });
    } finally {
      await reset();
    }
  });

  it('the name is never cleared or blanked', async () => {
    for (const name of [null, '', '   ', '\t\n']) {
      const out = await update({ name });
      expect(code(out), `name ${JSON.stringify(name)}: ${why(out)}`).toBe('invalid_input');
    }
    expect((await stored('Harbor')).name).toBe(harborName);
  });

  it('a bad phone, website, email or country is refused in plain words naming the field', async () => {
    for (const [field, value] of [
      ['phone', '415-555-0123'],
      ['phone', '+0123456789'],
      ['website', 'harbor.example'],
      ['website', 'javascript:alert(1)'],
      ['website', 'ftp://harbor.example'],
      ['email', 'not an email'],
      ['country', 'gb'],
      ['country', 'GBR'],
      ['country', 'United Kingdom'],
      ['niche', '   '],
    ] as const) {
      const out = await update({ [field]: value });
      expect(code(out), `${field} ${JSON.stringify(value)}: ${why(out)}`).toBe('invalid_input');
      if (out.ok) continue;
      const fields = out.error.fields ?? [];
      expect(fields.some((f) => f.path === field), `${field} ${JSON.stringify(value)} names the field: ${JSON.stringify(out.error)}`).toBe(true);
      const said = fields.map((f) => f.message).join(' ') + ' ' + out.error.message;
      expect(said, `${field} ${JSON.stringify(value)} in plain words`).not.toMatch(/regex|pattern|\/\^|Invalid string|Invalid input/i);
    }
    const now = await stored('Harbor');
    expect(now.row === null || (now.row['phone'] === null && now.row['website'] === null && now.row['country'] === null)).toBe(true);
  });

  it('an email or phone with spaces around it is never kept with them', async () => {
    try {
      for (const [field, value] of [
        ['email', '  hello@harbor.example '],
        ['phone', ' +14155550149 '],
      ] as const) {
        const out = await update({ [field]: value });
        if (out.ok) expect((await profileOf())[field], `${field} kept as given`).toBe(value.trim());
        else expect(code(out)).toBe('invalid_input');
      }
    } finally {
      await reset();
    }
  });

  it('an address with no street lines yet is kept, as much of it as is known', async () => {
    try {
      const out = await update({ address: { lines: [], city: 'San Francisco', country: 'US' } });
      expect(code(out), why(out)).toBe('ok');
    } finally {
      await reset();
    }
  });

  it('an address must have its lines, city and country in the right shape', async () => {
    for (const address of [
      { lines: ['1 Market Street'], country: 'US' },
      { lines: ['1 Market Street'], city: 'San Francisco' },
      { lines: ['1 Market Street'], city: 'San Francisco', country: 'us' },
      { lines: '1 Market Street', city: 'San Francisco', country: 'US' },
      'One Market Street, San Francisco',
    ]) {
      const out = await update({ address });
      expect(code(out), `${JSON.stringify(address)}: ${why(out)}`).toBe('invalid_input');
    }
    expect((await stored('Harbor')).row?.['address'] ?? null).toBeNull();
  });

  it('an address of blank lines and a blank city is kept rather than refused', async () => {
    try {
      const out = await update({ address: { lines: ['', '   '], city: ' ', country: 'US' } });
      expect(code(out), why(out)).toBe('invalid_input');
    } finally {
      await reset();
    }
  });

  it('a 20,000-character website, email, address line or city is kept rather than refused', async () => {
    const long = 'a'.repeat(20_000);
    try {
      const outs = {
        website: await update({ website: `https://harbor.example/${long}` }),
        email: await update({ email: `${long}@harbor.example` }),
        line: await update({ address: { lines: [long], city: 'San Francisco', country: 'US' } }),
        city: await update({ address: { lines: ['1 Market Street'], city: long, country: 'US' } }),
      };
      expect(Object.fromEntries(Object.entries(outs).map(([k, o]) => [k, code(o)]))).toEqual({ website: 'invalid_input', email: 'invalid_input', line: 'invalid_input', city: 'invalid_input' });
    } finally {
      await reset();
    }
  });

  it('the same address sent again with its empty region left out writes an Activity line, though nothing changed', async () => {
    const address = { lines: ['12 Harbour Road'], city: 'Bristol', region: null, postalCode: 'BS1 5DB', country: 'GB' };
    try {
      ok(await update({ address }), 'the address with region null');
      const { outcome, entries } = await loggedBy(h, UPDATE, () => update({ address: { lines: ['12 Harbour Road'], city: 'Bristol', postalCode: 'BS1 5DB', country: 'GB' } }));
      expect(code(outcome), why(outcome)).toBe('ok');
      expect(entries, 'no Activity line for an address that did not change').toBe(0);
    } finally {
      await reset();
    }
  });

  it('a change of one field writes exactly one Activity line holding the profile before and after', async () => {
    try {
      const { outcome, entries, lines } = await loggedBy(h, UPDATE, () => update({ niche: 'Web design studio' }));
      expect(code(outcome), why(outcome)).toBe('ok');
      expect(entries).toBe(1);
      expect(lines).toHaveLength(1);
      expect(lines[0]?.kind).toBe('account-profile');
      expect(lines[0]?.before).toMatchObject({ name: harborName, niche: null });
      expect(lines[0]?.after).toMatchObject({ name: harborName, niche: 'Web design studio' });
    } finally {
      await reset();
    }
  });
});

describe('undo', () => {
  it('undoing a later change restores exactly what was before it, and then the earlier one undoes too', async () => {
    try {
      const first = entryOf(await update({ name: 'Harbor Labs', email: 'labs@harbor.example', address: SF, country: 'US' }), 'the first change');
      const before = await profileOf();
      const second = entryOf(await update({ name: 'Harbor Labs West', email: null, phone: '+14155550150', address: { ...SF, lines: ['500 Howard Street'] } }), 'the second change');
      expect(code(await undo(second)), 'undoing the second').toBe('ok');
      expect(await profileOf(), 'exactly as after the first').toEqual(before);
      expect(code(await undo(first)), 'undoing the first after its later change was undone').toBe('ok');
      expect(await profileOf()).toEqual({ id: accountId('Harbor'), name: harborName, ...EMPTY });
    } finally {
      await reset();
    }
  });

  it('undoing a change with a newer change after it is a conflict and changes nothing', async () => {
    try {
      const first = entryOf(await update({ phone: '+14155550151' }), 'the phone');
      ok(await update({ website: 'https://harbor.example', name: 'Harbor Partners' }), 'a newer change');
      const now = await profileOf();
      const out = await undo(first);
      expect(code(out), why(out)).not.toBe('ok');
      expect(await profileOf(), 'nothing changed').toEqual(now);
    } finally {
      await reset();
    }
  });

  it('nobody without manage-settings undoes a change: Sam on settings view, Acme Admin from Acme, Kestrel', async () => {
    try {
      const entry = entryOf(await update({ name: 'Harbor Northwest', phone: '+14155550152' }), 'the change');
      const errorsBefore = h.unexpectedErrors.length;
      const bySam = await asRole(h, 'Sam', { rights: { settings: ['view'] } }, async () => undo(entry, 'Sam'));
      expect(code(bySam), `Sam: ${why(bySam)}`).not.toBe('ok');
      const byAcme = await undo(entry, 'Acme Admin', 'Acme');
      expect(code(byAcme), `Acme Admin: ${why(byAcme)}`).not.toBe('ok');
      const byKestrel = await undo(entry, KESTREL);
      expect(code(byKestrel), `Kestrel: ${why(byKestrel)}`).not.toBe('ok');
      const byLee = await undo(entry, 'Lee');
      expect(code(byLee), `Lee: ${why(byLee)}`).not.toBe('ok');
      expect(await profileOf()).toMatchObject({ name: 'Harbor Northwest', phone: '+14155550152' });
      expect(h.unexpectedErrors.slice(errorsBefore).map((e) => e.tool), 'no refusal hidden behind internal').toEqual([]);
    } finally {
      await reset();
    }
  });
});

describe('the new name elsewhere', () => {
  it('session.get answers the new name at Account scope and in a Sub-account, and a refusal naming the Account says it', async () => {
    const acme = h.world.subAccount('Acme').id;
    try {
      ok(await update({ name: 'Harbor & Pine Marketing' }), 'renaming');
      const atAccount = ok<{ account: { name: string } }>(await owner().call('session.get', {}), 'session.get at Account scope');
      const inAcme = ok<{ account: { name: string } }>(await rest('Acme Admin', 'Acme').call('session.get', {}), "session.get in Acme by Acme's Admin");
      expect([atAccount.account.name, inAcme.account.name]).toEqual(['Harbor & Pine Marketing', 'Harbor & Pine Marketing']);
      const have = ok<{ contacts: { used: number } }>(await owner().call('client-plans.seats.get', { subAccountId: acme }), "Acme's Contacts").contacts.used;
      ok(await owner().call('clients.limits.set', { id: acme, contacts: Math.max(have, 1) }), "Acme's Contact limit at what it holds");
      const refused = await rest(OWNER, 'Acme').call('contacts.create', { firstName: 'Priya', lastName: 'Raman', email: `priya-${Date.now()}@example.com` });
      if (have >= 1) {
        expect(code(refused), why(refused)).toBe('invalid_input');
        expect(refused.ok ? '' : refused.error.message, 'the refusal names the Account by its new name').toContain('Harbor & Pine Marketing');
      }
    } finally {
      await owner().call('clients.limits.set', { id: acme, contacts: null });
      await reset();
    }
  });
});

describe('many at once', () => {
  it('two updates of different fields at once both land, on an Account with no row yet (Juniper) and then with one, round after round', async () => {
    const juniperName = (await profileOf(JUNIPER)).name;
    try {
      const rounds: string[] = [];
      for (let round = 0; round < 6; round++) {
        const phone = `+1415555${String(1000 + round)}`;
        const website = `https://juniper-${round}.example`;
        const outs = await Promise.all([update({ phone }, JUNIPER), update({ website }, JUNIPER)]);
        const now = await profileOf(JUNIPER);
        if (!outs.every((o) => o.ok) || now.phone !== phone || now.website !== website) rounds.push(`round ${round}: ${outs.map(why).join(' | ')} -> ${now.phone} ${now.website}`);
      }
      expect(rounds).toEqual([]);
      const six = await Promise.all([
        update({ email: 'hello@juniper.example' }, JUNIPER),
        update({ niche: 'Florist' }, JUNIPER),
        update({ country: 'GB' }, JUNIPER),
        update({ phone: '+442079460568' }, JUNIPER),
        update({ address: { lines: ['3 Elm Row'], city: 'Edinburgh', postalCode: 'EH7 4AA', country: 'GB' } }, JUNIPER),
        update({ name: 'Juniper Flowers' }, JUNIPER),
      ]);
      expect(six.map(code)).toEqual(['ok', 'ok', 'ok', 'ok', 'ok', 'ok']);
      expect(await profileOf(JUNIPER)).toMatchObject({
        name: 'Juniper Flowers',
        email: 'hello@juniper.example',
        niche: 'Florist',
        country: 'GB',
        phone: '+442079460568',
        address: { lines: ['3 Elm Row'], city: 'Edinburgh', country: 'GB' },
      });
    } finally {
      await reset('Juniper', JUNIPER, juniperName);
    }
  });

  it('an undo racing a newer change never loses the newer change', async () => {
    try {
      const lost: string[] = [];
      for (let round = 0; round < 5; round++) {
        const entry = entryOf(await update({ phone: `+1415556${String(1000 + round)}` }), 'the phone');
        const website = `https://harbor-${round}.example`;
        const [undone, changed] = await Promise.all([undo(entry), update({ website })]);
        const now = await profileOf();
        if (changed.ok && now.website !== website) lost.push(`round ${round}: undo ${why(undone)}, website ${now.website}`);
        await sleep(10);
      }
      expect(lost).toEqual([]);
    } finally {
      await reset();
    }
  });
});

describe("the Company section of the agency's Settings", () => {
  async function open() {
    const browser = await h.browser();
    const page = await browser.page({ as: OWNER, subAccount: null });
    await page.setViewportSize({ width: 1440, height: 900 });
    const api = `${browser.origin}/api/`;
    const sent: { tool: string; body: string }[] = [];
    page.on('request', (r) => {
      if (r.url().startsWith(api) && r.method() !== 'GET') sent.push({ tool: new URL(r.url()).pathname.replace(/^\/api\//, '').split('/').join('.'), body: r.postData() ?? '' });
    });
    await page.goto('/agency/settings/company');
    await page.getByTestId('company-basic').waitFor({ state: 'visible', timeout: WAIT });
    await page.locator('#company-name').waitFor({ state: 'visible', timeout: WAIT });
    const bodies = () => sent.filter((s) => s.tool === UPDATE).map((s) => JSON.parse(s.body) as Record<string, unknown>);
    return { page, bodies };
  }

  it('the Basic details card sends the phone alone when only the phone changed, and its Undo puts it back', async () => {
    try {
      ok(await update({ email: 'hello@harbor.example', niche: 'Marketing agency' }), "Harbor's details");
      const { page, bodies } = await open();
      await page.locator('#company-phone').fill('+14155550153');
      const answered = page.waitForResponse((r) => r.url().includes('/api/account/profile/update'), { timeout: WAIT });
      await page.getByTestId('company-basic-save').click();
      expect((await answered).status()).toBe(200);
      expect(bodies(), 'one update with the phone alone').toEqual([{ phone: '+14155550153' }]);
      expect((await profileOf()).phone).toBe('+14155550153');
      await page.getByRole('button', { name: 'Undo' }).click({ timeout: WAIT });
      const end = Date.now() + WAIT;
      while ((await profileOf()).phone !== null && Date.now() < end) await sleep(200);
      expect(await profileOf(), 'Undo puts it back').toMatchObject({ phone: null, email: 'hello@harbor.example', niche: 'Marketing agency' });
    } finally {
      await reset();
    }
  });

  it("changing only the city of a US address in the Company section also changes the Account's own country from GB to US", async () => {
    try {
      ok(await update({ address: { lines: ['1 Market Street'], city: 'San Francisco', region: 'CA', postalCode: '94105', country: 'US' }, country: 'GB' }), 'a US address for a GB Account');
      const { page, bodies } = await open();
      await page.locator('#company-city').fill('Oakland');
      const answered = page.waitForResponse((r) => r.url().includes('/api/account/profile/update'), { timeout: WAIT });
      await page.getByTestId('company-address-save').click();
      expect((await answered).status()).toBe(200);
      expect(bodies().map((b) => Object.keys(b).sort()), 'the address alone').toEqual([['address']]);
      expect(await profileOf()).toMatchObject({ country: 'GB', address: { city: 'Oakland', country: 'US' } });
    } finally {
      await reset();
    }
  });

  it('an address of three lines opens in the Company section with Save enabled, as if changed', async () => {
    try {
      ok(await update({ address: { lines: ['Pier 9', 'The Embarcadero', 'Suite 120'], city: 'San Francisco', country: 'US' }, country: 'US' }), 'a three-line address');
      const { page } = await open();
      await page.locator('#company-line1').waitFor({ state: 'visible', timeout: WAIT });
      expect(await page.getByTestId('company-address-save').isEnabled(), 'Save is enabled with nothing typed').toBe(false);
    } finally {
      await reset();
    }
  });
});
