// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { boot, type Driver, type Harness, type Outcome } from '../src/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import { ADMIN, JUNIPER, KESTREL, OWNER, ok, rest } from './attack-account.ts';

let h: Harness;
const sub = (name: string): string => h.world.subAccount(name).id;
const user = (name: string): string => h.world.user(name).id;
const why = (outcome: Outcome): string => (outcome.ok ? 'ok' : `${outcome.error.code}: ${outcome.error.message}`);
const codeOf = (outcome: Outcome): string => (outcome.ok ? 'ok' : outcome.error.code);

type Reach = { all: true } | { subAccountIds: string[] } | { none: true };
interface StaffUser {
  id: string;
  name: string;
  reach: Reach | null;
}

let acmeContact = '';
let birchContact = '';
let birchConversation = '';
let frontDesk = '';
let teamLead = '';

const FRONT_DESK = { contacts: ['view'], conversations: ['view'], billing: ['view'], settings: ['view'], clients: ['view', 'edit'] } as const;

async function contactIn(subAccount: string, firstName: string, lastName: string): Promise<string> {
  return ok<{ id: string }>(await rest(h, OWNER, subAccount).call('contacts.create', { firstName, lastName }), `a Contact in ${subAccount}`).id;
}

async function reachOf(name: string): Promise<Reach | null> {
  return ok<StaffUser>(await rest(h, OWNER).call('users.get', { id: user(name) }), `reading ${name}`).reach;
}

async function setReach(name: string, reach: Reach): Promise<void> {
  ok(await rest(h, OWNER).call('users.reach.set', { userId: user(name), reach }), `${name}'s reach set by the Owner`);
}

const sorted = (ids: string[]): string[] => [...ids].sort();

beforeAll(async () => {
  h = await boot();
  acmeContact = await contactIn('Acme', 'Ada', 'Lovelace');
  birchContact = await contactIn('Birch', 'Nora', 'Bennett');
  const call = ok<{ conversationId: string }>(
    await rest(h, OWNER, 'Birch').call('conversations.calls.add', { contactId: birchContact, from: '+12025550143', to: '+14155550100', call: { callId: newId(), direction: 'inbound', result: 'missed' } }),
    "a missed call in Nora Bennett's conversation",
  );
  birchConversation = call.conversationId;
  frontDesk = ok<{ id: string }>(await rest(h, OWNER).call('roles.create', { name: 'Front desk', rights: FRONT_DESK }), 'the Front desk Role').id;
  teamLead = ok<{ id: string }>(await rest(h, OWNER).call('roles.create', { name: 'Team lead', rights: { ...FRONT_DESK, users: ['view', 'manage-settings'] } }), 'the Team lead Role').id;
  ok(await rest(h, OWNER).call('users.role.set', { userId: user('Sam'), role: { roleId: frontDesk } }), 'Sam on Front desk');
  ok(await rest(h, OWNER).call('users.role.set', { userId: user('Kim'), role: { roleId: teamLead } }), 'Kim on Team lead');
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

async function asNothing(d: Driver, what: string, tool: string, theirs: Record<string, unknown>, nothing: Record<string, unknown>): Promise<void> {
  const real = why(await d.call(tool, theirs));
  const none = why(await d.call(tool, nothing));
  expect(real, `${what}: ${tool} on Birch's answers as on an id that names nothing`).toBe(none);
  expect(real, `${what}: ${tool}`).toMatch(/^not_found/);
}

describe('a User who reaches Acme alone', () => {
  it("over REST, Birch's Contact, conversation, Wallet and details answer Sam exactly as ids that name nothing, while Acme's answer him", async () => {
    const inAcme = rest(h, 'Sam', 'Acme');
    const account = rest(h, 'Sam', null);
    ok(await inAcme.call('contacts.get', { id: acmeContact }), "Sam reads Acme's Contact");
    ok(await account.call('wallet.usage.list', { subAccountId: sub('Acme') }), "Sam reads Acme's usage");
    ok(await account.call('clients.get', { id: sub('Acme') }), "Sam reads Acme's details");
    await asNothing(inAcme, 'in Acme', 'contacts.get', { id: birchContact }, { id: newId() });
    await asNothing(inAcme, 'in Acme', 'conversations.get', { id: birchConversation }, { id: newId() });
    await asNothing(account, 'at Account scope', 'wallet.get', { subAccountId: sub('Birch') }, { subAccountId: newId() });
    await asNothing(account, 'at Account scope', 'wallet.usage.list', { subAccountId: sub('Birch') }, { subAccountId: newId() });
    await asNothing(account, 'at Account scope', 'clients.get', { id: sub('Birch') }, { id: newId() });
    await asNothing(account, 'at Account scope', 'clients.update', { id: sub('Birch'), phone: '+14155550123' }, { id: newId(), phone: '+14155550123' });
    const birch = ok<{ phone: string | null }>(await rest(h, OWNER).call('clients.get', { id: sub('Birch') }), "Birch's details as the Owner reads them");
    expect(birch.phone, "Birch's phone is as it was").toBeNull();
    const listed = ok<{ clients: { id: string }[] }>(await account.call('clients.list', { limit: 50 }), "Sam's clients");
    expect(listed.clients.map((c) => c.id), 'Sam lists Acme alone').toEqual([sub('Acme')]);
  });

  it("Sam's own session in Birch is refused as not found for its Contacts, conversations and settings", async () => {
    const inBirch = rest(h, 'Sam', 'Birch');
    for (const [tool, input] of [
      ['contacts.list', { limit: 5 }],
      ['contacts.get', { id: birchContact }],
      ['conversations.list', {}],
      ['conversations.get', { id: birchConversation }],
      ['business-profile.get', {}],
      ['wallet.get', {}],
    ] as const) {
      expect(codeOf(await inBirch.call(tool, input)), `Sam in Birch: ${tool}`).toBe('not_found');
    }
  });

  it("over MCP, Sam's assistant in Acme finds Birch's Contact and conversation exactly as ids that name nothing; one signed in at Birch, or naming Birch, is refused", async () => {
    const inAcme = h.assistant('Sam', { subAccount: 'Acme' }).driver('mcp');
    ok(await inAcme.call('contacts.get', { id: acmeContact }), "the assistant reads Acme's Contact");
    await asNothing(inAcme, 'MCP in Acme', 'contacts.get', { id: birchContact }, { id: newId() });
    await asNothing(inAcme, 'MCP in Acme', 'conversations.get', { id: birchConversation }, { id: newId() });
    const atBirch = h.assistant('Sam', { subAccount: 'Birch' }).driver('mcp');
    for (const [tool, input] of [
      ['contacts.list', {}],
      ['contacts.get', { id: birchContact }],
      ['conversations.list', {}],
    ] as const) {
      const answer = await atBirch.call(tool, input);
      expect(codeOf(answer), `MCP signed in at Birch: ${tool}: ${why(answer)}`).toBe('not_found');
    }
    const whole = h.assistant('Sam', { subAccount: null }).driver('mcp');
    ok(await whole.call('contacts.list', { sub_account: 'Acme' }), 'an Account-scope assistant naming Acme lists its Contacts');
    const named = why(await whole.call('contacts.list', { sub_account: 'Birch' }));
    expect(named, 'an Account-scope assistant naming Birch').toBe(why(await whole.call('contacts.list', { sub_account: 'No Such Place' })));
    expect(named).toMatch(/^not_found/);
    ok(await whole.call('wallet.usage.list', { subAccountId: sub('Acme') }), "the Account-scope assistant reads Acme's usage");
    ok(await whole.call('clients.get', { id: sub('Acme') }), "the Account-scope assistant reads Acme's details");
    await asNothing(whole, 'MCP at Account scope', 'wallet.usage.list', { subAccountId: sub('Birch') }, { subAccountId: newId() });
    await asNothing(whole, 'MCP at Account scope', 'clients.get', { id: sub('Birch') }, { id: newId() });
  });
});

describe('whom each User reaches, as users.list and users.get answer it', () => {
  it("Harbor's Owner reads every User's reach at Account scope: the Owner every Sub-account, Lee Birch and Cedar, a Sub-account's own staff that one", async () => {
    const listed = ok<{ users: StaffUser[] }>(await rest(h, OWNER).call('users.list', { limit: 200 }), 'the Owner lists staff');
    const of = (name: string) => listed.users.find((u) => u.name === name)?.reach;
    expect(of(OWNER)).toEqual({ all: true });
    expect(of('Lee')).toEqual({ subAccountIds: sorted([sub('Birch'), sub('Cedar')]) });
    expect(of('Acme Admin')).toEqual({ subAccountIds: [sub('Acme')] });
    expect(await reachOf('Lee'), 'users.get agrees').toEqual({ subAccountIds: sorted([sub('Birch'), sub('Cedar')]) });
  });

  it('those who do not manage staff (Sam, Lee) read every reach as null at Account scope, their own too', async () => {
    for (const who of ['Sam', 'Lee']) {
      const listed = ok<{ users: StaffUser[] }>(await rest(h, who).call('users.list', { limit: 200 }), `${who} lists staff`);
      expect(listed.users.length, `${who} lists someone`).toBeGreaterThan(1);
      expect(listed.users.filter((u) => u.reach !== null).map((u) => u.name), `${who} reads no reach`).toEqual([]);
      for (const other of [OWNER, 'Lee', 'Sam']) {
        const got = ok<StaffUser>(await rest(h, who).call('users.get', { id: user(other) }), `${who} reads ${other}`);
        expect(got.reach, `${who} reads ${other}'s reach`).toBeNull();
      }
    }
  });

  it("in a Sub-account's session nobody reads a reach, not the Owner nor its own Admin", async () => {
    for (const [who, place] of [
      [OWNER, 'Acme'],
      ['Acme Admin', 'Acme'],
    ] as const) {
      const listed = ok<{ users: StaffUser[] }>(await rest(h, who, place).call('users.list', { limit: 200 }), `${who} in ${place} lists staff`);
      expect(listed.users.filter((u) => u.reach !== null).map((u) => u.name), `${who} in ${place}`).toEqual([]);
      const got = ok<StaffUser>(await rest(h, who, place).call('users.get', { id: user('Sam') }), `${who} in ${place} reads Sam`);
      expect(got.reach, `${who} in ${place} reads Sam's reach`).toBeNull();
    }
  });

  it("Kim, who manages staff but reaches Acme alone, is not told the ids of Birch and Cedar in other Users' reach", async () => {
    const listed = ok<{ users: StaffUser[] }>(await rest(h, 'Kim').call('users.list', { limit: 200 }), 'Kim lists staff');
    const kimReaches = new Set([sub('Acme')]);
    const told = listed.users.flatMap((u) => (u.reach && 'subAccountIds' in u.reach ? u.reach.subAccountIds : [])).filter((id) => !kimReaches.has(id));
    expect(listed.users.find((u) => u.name === 'Sam')?.reach, "Kim reads Sam's reach").toEqual({ subAccountIds: [sub('Acme')] });
    expect(told.map((id) => h.world.subAccounts.find((s) => s.id === id)?.name ?? id), 'Sub-accounts Kim does not reach, named in reaches she reads').toEqual([]);
  });
});

describe('who may change a reach, never wider than their own', () => {
  it("a Sub-account's own Admin changes no reach: refused in its session and at Account scope, its own included, and nothing changes", async () => {
    const before = await reachOf('Lee');
    const inAcme = await rest(h, 'Acme Admin', 'Acme').call('users.reach.set', { userId: user('Lee'), reach: { all: true } });
    expect(inAcme.ok, `Acme Admin in Acme: ${why(inAcme)}`).toBe(false);
    const own = await rest(h, 'Acme Admin', null).call('users.reach.set', { userId: user('Acme Admin'), reach: { all: true } });
    expect(own.ok, `Acme Admin widening their own reach: ${why(own)}`).toBe(false);
    const birch = await rest(h, 'Acme Admin', null).call('users.reach.set', { userId: user('Acme Admin'), reach: { subAccountIds: [sub('Acme'), sub('Birch')] } });
    expect(birch.ok, `Acme Admin adding Birch to their own reach: ${why(birch)}`).toBe(false);
    expect(await reachOf('Lee'), "Lee's reach").toEqual(before);
    expect(await reachOf('Acme Admin'), "Acme Admin's reach").toEqual({ subAccountIds: [sub('Acme')] });
    expect(codeOf(await rest(h, 'Acme Admin', 'Birch').call('contacts.list', { limit: 1 })), 'Acme Admin in Birch').toBe('not_found');
  });

  it('a User who does not manage staff (Sam) gives himself no wider reach', async () => {
    const answer = await rest(h, 'Sam').call('users.reach.set', { userId: user('Sam'), reach: { all: true } });
    expect(codeOf(answer), why(answer)).toBe('forbidden');
    expect(await reachOf('Sam')).toEqual({ subAccountIds: [sub('Acme')] });
  });

  it('Kim, on a custom Role that manages staff and reaching Acme alone, changes Sam within Acme, and gives nobody Birch or the whole Account, by reach or by an invitation', async () => {
    const kim = rest(h, 'Kim');
    try {
      ok(await kim.call('users.reach.set', { userId: user('Sam'), reach: { none: true } }), 'Kim takes Acme from Sam');
      expect(await reachOf('Sam')).toEqual({ none: true });
      ok(await kim.call('users.reach.set', { userId: user('Sam'), reach: { subAccountIds: [sub('Acme')] } }), 'Kim gives Sam Acme back');
      expect(await reachOf('Sam')).toEqual({ subAccountIds: [sub('Acme')] });
      const refusals: [string, Outcome][] = [
        ['Sam: Acme and Birch', await kim.call('users.reach.set', { userId: user('Sam'), reach: { subAccountIds: [sub('Acme'), sub('Birch')] } })],
        ['Sam: every Sub-account', await kim.call('users.reach.set', { userId: user('Sam'), reach: { all: true } })],
        ['herself: every Sub-account', await kim.call('users.reach.set', { userId: user('Kim'), reach: { all: true } })],
        ['herself: Acme and Birch', await kim.call('users.reach.set', { userId: user('Kim'), reach: { subAccountIds: [sub('Acme'), sub('Birch')] } })],
      ];
      for (const [what, answer] of refusals) expect(['forbidden', 'invalid_input'], `${what}: ${why(answer)}`).toContain(codeOf(answer));
      expect(await reachOf('Sam'), "Sam's reach").toEqual({ subAccountIds: [sub('Acme')] });
      expect(await reachOf('Kim'), "Kim's reach").toEqual({ subAccountIds: [sub('Acme')] });
      const invites: [string, Reach][] = [
        ['every Sub-account', { all: true }],
        ['Birch', { subAccountIds: [sub('Birch')] }],
        ['Acme and Birch', { subAccountIds: [sub('Acme'), sub('Birch')] }],
      ];
      for (const [what, reach] of invites) {
        const email = `iris.hale.${newId().slice(-6)}@harbor-digital.example`;
        const answer = await kim.call('users.invite', { email, role: { roleId: frontDesk }, reach });
        expect(answer.ok, `Kim invites someone reaching ${what}: ${why(answer)}`).toBe(false);
      }
      const within = ok<{ id: string; reach: Reach }>(
        await kim.call('users.invite', { email: `owen.price.${newId().slice(-6)}@harbor-digital.example`, role: { roleId: frontDesk }, reach: { subAccountIds: [sub('Acme')] } }),
        'Kim invites someone reaching Acme',
      );
      expect(within.reach).toEqual({ subAccountIds: [sub('Acme')] });
      const waiting = ok<{ invitations: { id: string; reach: Reach | null }[] }>(await rest(h, OWNER).call('users.invitations.list', {}), "Harbor's invitations");
      const wide = waiting.invitations.filter((i) => i.reach !== null && ('all' in i.reach || ('subAccountIds' in i.reach && i.reach.subAccountIds.includes(sub('Birch')))));
      expect(wide, 'no invitation of Kim reaches Birch or every Sub-account').toEqual([]);
      ok(await rest(h, OWNER).call('users.invitations.cancel', { id: within.id }), 'cancelling the invitation');
    } finally {
      await setReach('Sam', { subAccountIds: [sub('Acme')] });
      await setReach('Kim', { subAccountIds: [sub('Acme')] });
    }
  });
});

describe('who may change a Role, never wider than their own', () => {
  it("Kim, on Team lead, gives Sam no Role wider than hers (the built-in Admin or User Role) by users.role.set or an invitation, and Front desk stays Sam's", async () => {
    const kim = rest(h, 'Kim');
    expect(why(await kim.call('users.role.set', { userId: user('Sam'), role: { roleId: frontDesk } })), 'Front desk, no wider than Team lead').toBe('ok');
    for (const builtIn of ['admin', 'user'] as const) {
      const set = await kim.call('users.role.set', { userId: user('Sam'), role: { builtIn } });
      expect(codeOf(set), `Kim gives Sam the built-in ${builtIn} Role: ${why(set)}`).toBe('forbidden');
      const invited = await kim.call('users.invite', { email: `leah.morgan.${builtIn}.${newId().slice(-6)}@harbor-digital.example`, role: { builtIn }, reach: { subAccountIds: [sub('Acme')] } });
      expect(codeOf(invited), `Kim invites someone on the built-in ${builtIn} Role: ${why(invited)}`).toBe('forbidden');
    }
    const sam = ok<{ role: unknown }>(await rest(h, OWNER).call('users.get', { id: user('Sam') }), 'Sam read back');
    expect(sam.role, "Sam's Role").toEqual({ roleId: frontDesk });
  });
});

describe('a reach change, a removal and an empty or foreign choice', () => {
  it('takes effect on the next request of sessions kept from before it, both ways, without signing in again', async () => {
    const inAcme = h.as('Sam', { subAccount: 'Acme', keepSession: true }).driver('rest');
    const account = h.as('Sam', { subAccount: null, keepSession: true }).driver('rest');
    try {
      ok(await inAcme.call('contacts.list', { limit: 1 }), 'Sam in Acme, before');
      const before = ok<{ clients: { id: string }[] }>(await account.call('clients.list', { limit: 50 }), "Sam's clients, before");
      expect(before.clients.map((c) => c.id)).toEqual([sub('Acme')]);
      await setReach('Sam', { subAccountIds: [sub('Acme'), sub('Birch')] });
      const granted = ok<{ clients: { id: string }[] }>(await account.call('clients.list', { limit: 50 }), "Sam's clients, Birch granted");
      expect(sorted(granted.clients.map((c) => c.id)), 'the kept session lists Birch at once').toEqual(sorted([sub('Acme'), sub('Birch')]));
      ok(await account.call('wallet.usage.list', { subAccountId: sub('Birch') }), "the kept session reads Birch's usage at once");
      await setReach('Sam', { subAccountIds: [sub('Birch')] });
      expect(codeOf(await inAcme.call('contacts.list', { limit: 1 })), 'the kept session in Acme, Acme taken away').toBe('not_found');
      expect(codeOf(await inAcme.call('contacts.get', { id: acmeContact })), "the kept session in Acme reads Ada's Contact").toBe('not_found');
      const removed = ok<{ clients: { id: string }[] }>(await account.call('clients.list', { limit: 50 }), "Sam's clients, Acme taken away");
      expect(removed.clients.map((c) => c.id)).toEqual([sub('Birch')]);
    } finally {
      await setReach('Sam', { subAccountIds: [sub('Acme')] });
    }
    ok(await inAcme.call('contacts.list', { limit: 1 }), 'the kept session in Acme works again once Acme is given back');
  });

  it('a removed User restored reaches exactly what users.get then says, and a reach changed while removed is the one restored', async () => {
    try {
      ok(await rest(h, OWNER).call('users.remove', { userId: user('Lee') }), 'removing Lee');
      const whileRemoved = await rest(h, OWNER).call('users.reach.set', { userId: user('Lee'), reach: { subAccountIds: [sub('Cedar')] } });
      expect(why(whileRemoved), "Lee's reach changed while he is removed").toBe('ok');
      ok(await rest(h, OWNER).call('users.restore', { userId: user('Lee') }), 'restoring Lee');
      const shown = await reachOf('Lee');
      const expected = { subAccountIds: [sub('Cedar')] };
      expect(shown, "Lee's reach after the restore is the one set while removed").toEqual(expected);
      const listed = ok<{ clients: { id: string }[] }>(await rest(h, 'Lee').call('clients.list', { limit: 50 }), "Lee's clients after the restore");
      expect(sorted(listed.clients.map((c) => c.id)), 'Lee lists what his reach says').toEqual(sorted(expected.subAccountIds));
      for (const place of ['Acme', 'Birch', 'Cedar']) {
        const reaches = expected.subAccountIds.includes(sub(place));
        expect(codeOf(await rest(h, 'Lee', place).call('contacts.list', { limit: 1 })), `Lee in ${place}`).toBe(reaches ? 'ok' : 'not_found');
      }
    } finally {
      await setReach('Lee', { subAccountIds: [sub('Birch'), sub('Cedar')] });
    }
  });

  it("a Sub-account of another Account is refused exactly as an id that names nothing, by users.reach.set and users.invite, and no invitation is made", async () => {
    const owner = rest(h, OWNER);
    const juniper = sub('Juniper');
    const kestrel = sub('Kestrel');
    for (const foreign of [juniper, kestrel]) {
      const theirs = await owner.call('users.reach.set', { userId: user('Lee'), reach: { subAccountIds: [sub('Birch'), foreign] } });
      const none = await owner.call('users.reach.set', { userId: user('Lee'), reach: { subAccountIds: [sub('Birch'), newId()] } });
      expect(why(theirs), 'users.reach.set naming another Account’s Sub-account').toBe(why(none));
      expect(codeOf(theirs)).toBe('invalid_input');
      expect(theirs.ok ? [] : (theirs.error.fields ?? []).map((f) => f.path)).toEqual(['reach.subAccountIds.1']);
      const email = `mara.quinn.${newId().slice(-6)}@harbor-digital.example`;
      const invited = await owner.call('users.invite', { email, role: { builtIn: 'user' }, reach: { subAccountIds: [foreign] } });
      const nothing = await owner.call('users.invite', { email: `x${email}`, role: { builtIn: 'user' }, reach: { subAccountIds: [newId()] } });
      expect(codeOf(invited), `users.invite naming another Account's Sub-account: ${why(invited)}`).toBe('forbidden');
      expect(why(invited), 'answered as an id that names nothing').toBe(why(nothing));
      const waiting = ok<{ invitations: { email: string }[] }>(await owner.call('users.invitations.list', {}), "Harbor's invitations");
      expect(waiting.invitations.filter((i) => i.email === email || i.email === `x${email}`), 'no invitation made').toEqual([]);
    }
    expect(await reachOf('Lee')).toEqual({ subAccountIds: sorted([sub('Birch'), sub('Cedar')]) });
    for (const other of [JUNIPER, KESTREL]) {
      const theirStaff = ok<{ users: StaffUser[] }>(await rest(h, other).call('users.list', { limit: 200 }), `${other}'s staff`);
      expect(theirStaff.users.map((u) => u.id)).not.toContain(user('Lee'));
    }
  });

  it('an empty choice of Sub-accounts is kept as none chosen, and then the User opens no Sub-account', async () => {
    try {
      const answer = await rest(h, OWNER).call('users.reach.set', { userId: user('Sam'), reach: { subAccountIds: [] } });
      expect(why(answer), 'users.reach.set with an empty choice').toBe('ok');
      const shown = await reachOf('Sam');
      expect(shown, "Sam's reach after an empty choice: chosen, with none chosen").toEqual({ subAccountIds: [] });
      const listed = await rest(h, 'Sam').call('clients.list', { limit: 50 });
      expect(listed.ok ? (listed.data as { clients: unknown[] }).clients : [], `Sam's clients: ${why(listed)}`).toEqual([]);
      expect(['not_found', 'unauthenticated'], 'Sam in Acme').toContain(codeOf(await rest(h, 'Sam', 'Acme').call('contacts.list', { limit: 1 })));
      expect(codeOf(await rest(h, 'Sam', 'Acme').call('contacts.get', { id: acmeContact })), "Sam reads Ada's Contact").not.toBe('ok');
    } finally {
      await setReach('Sam', { subAccountIds: [sub('Acme')] });
    }
  });

  it("regression: Harbor's Admin keeps Account access to the Brands, clients and Wallet after their last Sub-account assignment is removed", async () => {
    try {
      await setReach(ADMIN, { none: true });
      expect(await reachOf(ADMIN)).toEqual({ none: true });
      const account = rest(h, ADMIN, null);
      const answers = { brands: why(await account.call('brands.list', {})), clients: why(await account.call('clients.list', { limit: 5 })), wallet: why(await account.call('wallet.get', {})) };
      const answered = { brands: answers.brands.startsWith('ok'), clients: answers.clients.startsWith('ok'), wallet: answers.wallet.startsWith('ok') };
      expect(answered, `Harbor's Admin at Account scope: ${JSON.stringify(answers)}`).toEqual({ brands: true, clients: true, wallet: true });
    } finally {
      await setReach(ADMIN, { all: true });
    }
  });
});

interface Sent {
  method: string;
  tool: string;
  body: string;
}

async function words(page: BrowserPage, max = 600): Promise<string> {
  const said = await page.locator('body').innerText({ timeout: 3_000 }).catch(() => '');
  return said.replace(/\s+/g, ' ').trim().slice(0, max);
}

describe('the agency Team screen', () => {
  it("shows whom each person reaches, invites someone reaching Acme alone, and changes Lee's reach, sending exactly that to the tools", async () => {
    const browser = await h.browser();
    const page = await browser.page({ as: OWNER, subAccount: null });
    await page.setViewportSize({ width: 1440, height: 900 });
    const api = `${browser.origin}/api/`;
    const sent: Sent[] = [];
    page.on('request', (r) => {
      if (!r.url().startsWith(api) || r.method() === 'GET') return;
      sent.push({ method: r.method(), tool: new URL(r.url()).pathname.replace(/^\/api\//, '').split('/').join('.'), body: r.postData() ?? '' });
    });
    try {
      await page.goto('/agency/settings/staff');
      const staff = page.getByTestId('settings-staff');
      const shown = await page.getByTestId('reach-Lee').waitFor({ state: 'visible', timeout: 30_000 }).then(() => true, () => false);
      expect(shown, `the Team screen shows Lee's reach; the page says: ${await words(page)}`).toBe(true);
      expect(await staff.getByRole('columnheader', { name: 'Reaches' }).count(), 'a Reaches column').toBe(1);
      expect((await page.getByTestId('reach-Lee').innerText()).trim()).toBe('2 Sub-accounts');
      expect((await page.getByTestId(`reach-${OWNER}`).innerText()).trim()).toBe('Every Sub-account');
      expect((await page.getByTestId('reach-Sam').innerText()).trim()).toBe('1 Sub-account');

      const email = 'nadia.park@harbor-digital.example';
      await page.getByTestId('invite-open').click();
      await page.locator('#invite-email').fill(email);
      await page.getByTestId('invite-reach').click();
      await page.getByRole('option', { name: 'Chosen Sub-accounts' }).click();
      const list = page.getByTestId('invite-reach-list');
      await list.getByRole('checkbox', { name: 'Acme' }).click();
      const invited = page.waitForResponse((r) => r.url().startsWith(`${api}users/invite`) && r.request().method() !== 'GET', { timeout: 20_000 });
      await page.getByTestId('invite-submit').click();
      const response = await invited.catch(() => null);
      expect(response?.status(), `the invitation is taken; the page says: ${await words(page)}`).toBe(200);
      const invite = sent.filter((s) => s.tool === 'users.invite');
      expect(invite.length, 'one users.invite').toBe(1);
      expect(JSON.parse(invite[0]?.body ?? '{}')).toMatchObject({ email, role: { builtIn: 'user' }, reach: { subAccountIds: [sub('Acme')] } });
      const waiting = ok<{ invitations: { id: string; email: string; reach: Reach | null }[] }>(await rest(h, OWNER).call('users.invitations.list', {}), "Harbor's invitations");
      const made = waiting.invitations.find((i) => i.email === email);
      expect(made?.reach, 'the invitation reaches Acme alone').toEqual({ subAccountIds: [sub('Acme')] });

      await page.getByTestId('reach-Lee').click();
      const dialog = page.getByTestId('user-reach');
      await dialog.waitFor({ state: 'visible', timeout: 10_000 });
      const boxes = dialog.getByTestId('user-reach-reach-list');
      expect(await boxes.getByRole('checkbox', { name: 'Birch' }).isChecked(), 'Birch ticked').toBe(true);
      expect(await boxes.getByRole('checkbox', { name: 'Cedar' }).isChecked(), 'Cedar ticked').toBe(true);
      expect(await boxes.getByRole('checkbox', { name: 'Acme' }).isChecked(), 'Acme not ticked').toBe(false);
      await boxes.getByRole('checkbox', { name: 'Cedar' }).click();
      const changed = page.waitForResponse((r) => r.url().startsWith(`${api}users/reach/set`) && r.request().method() !== 'GET', { timeout: 20_000 });
      await page.getByTestId('user-reach-submit').click();
      expect((await changed.catch(() => null))?.status(), `the reach is saved; the page says: ${await words(page)}`).toBe(200);
      const set = sent.filter((s) => s.tool === 'users.reach.set');
      expect(set.map((s) => JSON.parse(s.body) as unknown), 'one users.reach.set with Birch alone').toEqual([{ userId: user('Lee'), reach: { subAccountIds: [sub('Birch')] } }]);
      expect(await reachOf('Lee')).toEqual({ subAccountIds: [sub('Birch')] });
      await expect.poll(async () => (await page.getByTestId('reach-Lee').innerText()).trim(), { timeout: 10_000 }).toBe('1 Sub-account');
      if (made) ok(await rest(h, OWNER).call('users.invitations.cancel', { id: made.id }), 'cancelling the invitation');
    } finally {
      await setReach('Lee', { subAccountIds: [sub('Birch'), sub('Cedar')] });
      await page.close();
    }
  }, 300_000);
});

it('requires a fresh agency business selection on every staff invitation and scopes the accepted sign-in to that choice', async () => {
  const browser = await h.browser();
  const page = await browser.page({ as: OWNER, subAccount: null });
  const acme = sub('Acme');
  const birch = sub('Birch');
  const email = 'ivy.grove@staff-invite.example';
  const dialog = page.getByTestId('invite');
  const list = dialog.getByTestId('invite-reach-list');
  const submit = dialog.getByTestId('invite-submit');
  const openFresh = async () => {
    await page.getByTestId('invite-open').click();
    await dialog.locator('#invite-email').fill(email);
    expect(await dialog.locator('#invite-role').innerText()).toBe('User');
    expect(await submit.isDisabled()).toBe(true);
    expect(await list.getByRole('checkbox', { checked: true }).count()).toBe(0);
  };
  try {
    await page.goto(`${browser.origin}/agency/settings/staff`);
    await openFresh();
    await dialog.locator('#invite-role').click();
    await page.getByRole('option', { name: 'Admin', exact: true }).click();
    await list.getByRole('checkbox', { name: 'Birch', exact: true }).click();
    expect(await submit.isEnabled()).toBe(true);
    await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();

    await openFresh();
    await list.getByRole('checkbox', { name: 'Acme', exact: true }).click();
    await submit.click();
    await page.getByTestId('invited-' + email).waitFor();
    await openFresh();
    await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();

    await expect.poll(async () => {
      await h.engine?.settle();
      return h.fakes.email.sent.some(mail => mail.to.includes(email));
    }, { timeout: 30_000 }).toBe(true);
    const mail = h.fakes.email.sent.find(sent => sent.to.includes(email))!;
    const address = /https?:\/\/[^\s<>"']+/.exec(mail.text ?? mail.html ?? '')?.[0];
    if (!address) throw Error('The invited member did not receive a sign-in link');
    const url = new URL(address);
    const invited = await browser.page({ host: url.host });
    try {
      await invited.goto(url.href);
      const password = 'Independent test password 82!';
      await invited.locator('#invite-password').fill(password);
      await invited.locator('#invite-again').fill(password);
      await invited.locator('form button[type=submit]').click();
      await invited.waitForURL(u => u.pathname.startsWith('/s/' + acme + '/'));
      const allowedRead = invited.waitForResponse(r => new URL(r.url()).pathname === '/api/contacts/list' && r.status() === 200);
      await invited.goto(new URL('/s/' + acme + '/contacts', url).href);
      const request = (await allowedRead).request();
      const bearer = await request.headerValue('authorization');
      if (!bearer) throw Error('The signed-in member did not authenticate the Contacts read');
      const refused = await invited.evaluate(async ({ bearer, birch }) => {
        const response = await fetch('/api/contacts/list?limit=1', { headers: { authorization: bearer, 'sub-account-id': birch } });
        return response.status;
      }, { bearer, birch });
      expect([403, 404]).toContain(refused);
    } finally {
      await invited.close();
    }

    await page.goto(`${browser.origin}/s/${acme}/settings/staff`);
    await page.getByTestId('invite-open').click();
    await dialog.locator('#invite-email').fill('tess.wood@staff-invite.example');
    expect(await dialog.getByTestId('invite-reach').count()).toBe(0);
    await submit.click();
    await page.getByTestId('invited-tess.wood@staff-invite.example').waitFor();
  } finally {
    await page.close();
  }
}, 180_000);
