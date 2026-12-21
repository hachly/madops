// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { boot, type Harness } from '../../tests/src/boot.ts';
import { SETUP_TOKEN } from '../../tests/src/modules/account.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { ADMIN, MISSING, OWNER, call, done, refused, rest } from '../_support/steps.ts';
import { subId } from '../_support/account.ts';
import { A, PASSWORD, accountsNamed, accountsOf, asMissing, eleventhNumber, firstClient, fundThroughBilling, linkIn, mailTo, neutral, signedInAs, staffOperator, visitorOn, whole } from './helpers-accounts.ts';
import * as B from '../contracts/brands.ts';
import * as C from '../contracts/contacts.ts';
import * as P from '../contracts/platform.ts';
import type { Out } from '../contracts/shared.ts';

const NAME = 'Dunmore Digital';
const OWNER_EMAIL = 'owner@dunmore.example';

async function dunmore(h: Harness, expect: Expect): Promise<Out<typeof A.AccountsCreate>> {
  return done(expect, staffOperator(h), A.AccountsCreate, { name: NAME, ownerEmail: OWNER_EMAIL }, `creating '${NAME}'`);
}

async function accepted(h: Harness, expect: Expect): Promise<{ account: Out<typeof A.AccountsCreate>; userId: string }> {
  const mark = h.fakes.email.sent.length;
  const account = await dunmore(h, expect);
  const existing = (await accountsNamed(h, NAME))[0]?.users.find((u) => u.email === OWNER_EMAIL);
  if (existing) return { account, userId: existing.id };
  const mail = (await mailTo(h, 0, OWNER_EMAIL)).at(-1) ?? (await mailTo(h, mark, OWNER_EMAIL))[0];
  const link = linkIn(mail);
  if (!link) throw new Error(`the invitation to ${OWNER_EMAIL} carries no link with a token`);
  const out = expect.done<{ userId: string }>(await visitorOn(h, account.brand.host).call('auth.invitations.accept', { token: link.token, password: PASSWORD }), 'accepting the invitation on its Brand\'s host');
  return { account, userId: out.userId };
}

export const uses: BindingFile['uses'] = {
  'account.create.ac2': ['auth.invitations.accept'],
  'account.create.ac6': ['auth.invitations.accept', 'clients.list', 'brands.list', 'users.list', 'contacts.list'],
  'account.first-run.ac1': ['auth.sessions.create'],
  'account.create.ac7': ['auth.invitations.accept', 'billing.payment-methods.set', 'wallet.topups.create', 'clients.create', 'phone-numbers.search', 'phone-numbers.buy'],
};

const NORTHWIND = { name: 'Northwind Digital', ownerEmail: 'pat@northwind.example', password: PASSWORD, setupToken: SETUP_TOKEN };

async function emptyInstall(fn: (e: Harness) => Promise<void>): Promise<void> {
  const e = await boot({ empty: true });
  try {
    await fn(e);
  } finally {
    await e.close();
  }
}

const accountCount = async (x: Harness) => (await x.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM accounts')).rows[0]?.n ?? 0;
const messageOf = (outcome: { ok: boolean; error?: { message: string } }) => (outcome.ok ? null : (outcome.error?.message ?? null));

export default {
  'account.create.ac1': async ({ h, expect }) => {
    expect.equal((await accountsNamed(h, NAME)).length, 0, `no Account is named '${NAME}' yet`);
    const mark = h.fakes.email.sent.length;
    const made = await dunmore(h, expect);
    expect.equal([made.name, made.brand.name, made.owner.email], [NAME, NAME, OWNER_EMAIL], 'the answer names the Account, its Brand and its Owner');
    const [account] = await accountsNamed(h, NAME);
    whole(expect, account, NAME, `'${NAME}'`);
    expect.equal(account?.id, made.id, 'the Account answered is the one made');
    const mails = await mailTo(h, mark, OWNER_EMAIL);
    expect.equal(mails.length, 1, `one email to ${OWNER_EMAIL}`);
    expect.ok(linkIn(mails[0]) !== null, 'with an invitation link');
    const { rows } = await h.pools.admin.query<{ principal_kind: string; n: number }>(
      'SELECT principal_kind, count(*)::int AS n FROM activity_log WHERE account_id = $1 GROUP BY 1',
      [made.id],
    );
    expect.equal(rows.map((r) => [r.principal_kind, r.n]), [['operator', 1]], 'one Activity log entry, naming the Operator');
  },
  'account.create.ac2': async ({ h, expect }) => {
    const { account, userId } = await accepted(h, expect);
    const [made] = await accountsNamed(h, NAME);
    const owner = made?.users.find((u) => u.id === userId);
    expect.equal([owner?.email, owner?.reach], [OWNER_EMAIL, 'all'], 'they are a User of the Account reaching all of it');
    const { rows } = await h.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM sub_accounts WHERE account_id = $1', [account.id]);
    expect.equal(rows[0]?.n, 0, 'and its client list is empty');
  },
  'account.create.ac3': async ({ h, expect }) => {
    const before = (await accountsNamed(h, 'Not Made By Harbor')).length;
    for (const [who, place] of [[OWNER, null], [ADMIN, 'Acme']] as const) {
      const unknown = await call(rest(h, who, place), A.AccountsCreate, { name: 'Not Made By Harbor', ownerEmail: 'someone@nowhere.example' });
      const missing = await rest(h, who, place).call('accounts.no-such-tool', {});
      expect.equal(asMissing(unknown, 'create'), asMissing(missing, 'no-such-tool'), `${who} creating an Account is answered exactly as a tool that does not exist`);
    }
    expect.equal((await accountsNamed(h, 'Not Made By Harbor')).length, before, 'no Account is made');
    expect.equal(await accountsOf(h, 'someone@nowhere.example'), [], 'and no User or invitation for its Owner');
  },
  'account.create.ac4': async ({ h, expect }) => {
    const first = await dunmore(h, expect);
    const entries = async () => (await h.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM activity_log WHERE account_id = $1', [first.id])).rows[0]?.n ?? 0;
    const before = { accounts: (await accountsNamed(h, NAME)).length, entries: await entries(), mails: h.fakes.email.sent.length };
    const again = await done(expect, staffOperator(h), A.AccountsCreate, { name: NAME, ownerEmail: OWNER_EMAIL }, 'creating it again for the same email');
    const renamed = await done(expect, staffOperator(h), A.AccountsCreate, { name: 'Dunmore Again', ownerEmail: OWNER_EMAIL }, 'and under another name');
    expect.equal([again.id, renamed.id], [first.id, first.id], 'both answer the Account made first');
    expect.equal((await accountsNamed(h, NAME)).length, before.accounts, `still one '${NAME}'`);
    expect.equal((await accountsNamed(h, 'Dunmore Again')).length, 0, 'and none under the other name');
    expect.equal(await entries(), before.entries, 'no new Activity log entry');
    expect.equal((await mailTo(h, before.mails, OWNER_EMAIL, 0)).length, 0, 'and no second email');
  },
  'account.create.ac5': async ({ h, expect }) => {
    const before = (await accountsNamed(h, 'Bad Input Digital')).length;
    refused(expect, await call(staffOperator(h), A.AccountsCreate, { name: 'Bad Input Digital', ownerEmail: 'not-an-email' }), 'invalid_input', 'an owner email that is not one', 'ownerEmail');
    refused(expect, await call(staffOperator(h), A.AccountsCreate, { name: '', ownerEmail: 'owner@bad-input.example' }), 'invalid_input', 'an empty name', 'name');
    expect.equal((await accountsNamed(h, 'Bad Input Digital')).length, before, 'nothing is made');
    expect.equal(await accountsOf(h, 'owner@bad-input.example'), [], 'for either');
  },
  'account.create.ac7': async ({ h, expect }) => {
    const { account } = await accepted(h, expect);
    await h.clock.advance(24 * 3_600_000);
    const owner = await signedInAs(h, OWNER_EMAIL);
    await fundThroughBilling(expect, owner);
    const client = await firstClient(h, expect, owner, account.id);
    const { outcome, held } = await eleventhNumber(h, expect, await signedInAs(h, OWNER_EMAIL, client), account.id);
    expect.ok(!outcome.ok, `the 11th number is refused: ${JSON.stringify(outcome).slice(0, 300)}`);
    if (!outcome.ok) {
      expect.equal(outcome.error.code, 'quota_exceeded', `it is refused as a limit: ${outcome.error.message}`);
      expect.ok(outcome.error.message.includes('10'), `the refusal names the new-Account limit of 10 numbers: ${outcome.error.message}`);
      expect.ok(/lifts on \d{1,2} \w+/.test(outcome.error.message), `the refusal names the day the limit lifts: ${outcome.error.message}`);
    }
    expect.equal(held, 10, 'and the Account holds ten numbers, as every new Account may');
  },
  'account.create.ac6': async ({ h, expect }) => {
    await accepted(h, expect);
    const own = await signedInAs(h, OWNER_EMAIL);
    const clients = await done(expect, own, A.ClientsList, {}, 'the new Owner listing clients');
    expect.equal(clients.clients.map((c) => c.id), [], 'they see no client: their Account has none, and none of Harbor or Juniper');
    const brands = await done(expect, own, B.BrandList, {}, 'and Brands');
    expect.equal(brands.brands.map((b) => b.name), [NAME], 'only their own Brand');
    const users = await done(expect, own, P.UsersList, {}, 'and Users');
    expect.equal(users.users.map((u) => u.email), [OWNER_EMAIL], 'only themselves');
    const acme = await call(await signedInAs(h, OWNER_EMAIL, subId(h, 'Acme')), C.ContactList, {});
    const missing = await call(await signedInAs(h, OWNER_EMAIL, MISSING), C.ContactList, {});
    refused(expect, acme, 'not_found', "opening Acme's id");
    expect.equal(messageOf(acme), messageOf(missing), 'answered exactly as a missing one');
    const harbor = rest(h, OWNER, null);
    expect.ok(!(await done(expect, harbor, B.BrandList, {}, "Harbor's Owner listing Brands")).brands.some((b) => b.name === NAME), `Harbor's Owner sees no '${NAME}' Brand`);
    expect.ok(!(await done(expect, harbor, P.UsersList, {}, "Harbor's Owner listing Users")).users.some((u) => u.email === OWNER_EMAIL), `nor ${OWNER_EMAIL} among Users`);
  },
  'account.create.ac8': async ({ h, expect }) => {
    const assistant = h.assistant(OWNER, { subAccount: null }).driver('mcp');
    const unknown = await call(assistant, A.AccountsCreate, { name: 'Made By An Assistant', ownerEmail: 'assistant-made@nowhere.example' });
    const missing = await assistant.call('accounts.no-such-tool', {});
    expect.equal(asMissing(unknown, 'accounts.create'), asMissing(missing, 'accounts.no-such-tool'), "an assistant on Harbor's Owner's Grant creating an Account is answered exactly as a tool that does not exist");
    expect.equal((await accountsNamed(h, 'Made By An Assistant')).length, 0, 'nothing is made');
    expect.equal(await accountsOf(h, 'assistant-made@nowhere.example'), [], 'and no User or invitation');
  },
  'account.first-run.ac2': async ({ h, expect }) => {
    const count = async () => (await h.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM accounts')).rows[0]?.n ?? 0;
    const before = await count();
    const out = await call(neutral(h), A.FirstRunCreate, { name: 'Northwind Digital', ownerEmail: 'pat@northwind.example', password: PASSWORD, setupToken: SETUP_TOKEN });
    const missing = await neutral(h).call('accounts.no-such-tool', {});
    expect.equal(asMissing(out, 'first-run'), asMissing(missing, 'no-such-tool'), 'the first-run page on an install that holds Harbor is answered exactly as a page that does not exist');
    expect.equal(await count(), before, 'no Account is made');
  },
  'account.first-run.ac1': async ({ expect }) => {
    await emptyInstall(async (e) => {
      const made = await done(expect, neutral(e), A.FirstRunCreate, NORTHWIND, "completing the first-run page for 'Northwind Digital'");
      const [account] = await accountsNamed(e, NORTHWIND.name);
      whole(expect, account, NORTHWIND.name, `'${NORTHWIND.name}'`);
      expect.equal(account?.users.map((u) => [u.email, u.reach]), [[NORTHWIND.ownerEmail, 'all']], 'with them as its Owner, reaching all of it');
      expect.ok(made.next.startsWith(`https://${made.brand.host}`), `they land on its app host (${made.next})`);
      const signedIn = await call(visitorOn(e, made.brand.host), P.SessionCreate, { email: NORTHWIND.ownerEmail, password: NORTHWIND.password });
      expect.ok(signedIn.ok, `their password signs them in on its app host: ${JSON.stringify(signedIn)}`);
    });
  },
  'account.first-run.ac3': async ({ expect }) => {
    await emptyInstall(async (e) => {
      await done(expect, neutral(e), A.FirstRunCreate, NORTHWIND, 'the first run');
      const before = await accountCount(e);
      const missing = await neutral(e).call('accounts.no-such-tool', {});
      for (const [input, what] of [
        [NORTHWIND, 'the same details'],
        [{ name: 'Southwind Digital', ownerEmail: 'sam@southwind.example', password: PASSWORD, setupToken: SETUP_TOKEN }, 'other details'],
      ] as const) {
        const again = await call(neutral(e), A.FirstRunCreate, input);
        expect.equal(asMissing(again, 'first-run'), asMissing(missing, 'no-such-tool'), `the first-run page again, with ${what}: answered exactly as a page that does not exist`);
      }
      expect.equal(await accountCount(e), before, 'still one Account');
      expect.equal((await accountsNamed(e, 'Southwind Digital')).length, 0, "and no 'Southwind Digital'");
    });
  },
  'account.first-run.ac5': async ({ expect }) => {
    await emptyInstall(async (e) => {
      const before = await accountCount(e);
      const noToken = { name: NORTHWIND.name, ownerEmail: NORTHWIND.ownerEmail, password: NORTHWIND.password };
      refused(expect, await neutral(e).call('accounts.first-run', noToken), 'invalid_input', 'no setup token', 'setupToken');
      refused(expect, await call(neutral(e), A.FirstRunCreate, { ...NORTHWIND, setupToken: 'not-this-install-setup-token' }), 'invalid_input', "a setup token that is not this install's", 'setupToken');
      expect.equal(await accountCount(e), before, 'no Account is made');
      await done(expect, neutral(e), A.FirstRunCreate, NORTHWIND, "the page stays open: the installer's token then makes the Account");
    });
  },
  'account.first-run.ac4': async ({ expect }) => {
    await emptyInstall(async (e) => {
      const before = await accountCount(e);
      refused(expect, await call(neutral(e), A.FirstRunCreate, { ...NORTHWIND, ownerEmail: 'not-an-email' }), 'invalid_input', 'an email that is not an address', 'ownerEmail');
      refused(expect, await call(neutral(e), A.FirstRunCreate, { ...NORTHWIND, name: '' }), 'invalid_input', 'an empty name', 'name');
      expect.equal(await accountCount(e), before, 'no Account is made');
      await done(expect, neutral(e), A.FirstRunCreate, NORTHWIND, 'the page stays open: a good try then makes the Account');
    });
  },
} satisfies Bindings;
