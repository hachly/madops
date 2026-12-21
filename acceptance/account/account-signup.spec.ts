// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings } from '../../tests/src/acceptance/types.ts';
import { signUpInput, type SignUpInput } from '../../tests/src/sign-up.ts';
import { P } from '../_support/platform.ts';
import { C, call, done, ident, refused } from '../_support/steps.ts';
import { randomUUID } from 'node:crypto';
import * as BL from '../contracts/billing.ts';
import * as B from '../contracts/brands.ts';
import { V, freshPhone } from '../_support/messaging.ts';
import { walletHolds, withEmptyWallet } from '../_support/wallet.ts';
import { A, accountsNamed, accountsOf, eleventhNumber, firstClient, fundThroughBilling, mailTo, neutral, signedUp, signedInAs, textingNumber, whole } from './helpers-accounts.ts';

const HOUR = 3_600_000;

function signUp(h: Harness, input: SignUpInput, address?: string) {
  return neutral(h, address).call(A.SignupCreate.name, signUpInput(input));
}

export const uses: BindingFile['uses'] = {
  'account.signup.ac2': ['billing.get', 'billing.invoices.list', 'clients.create', 'phone-numbers.search', 'phone-numbers.buy', 'a2p-brands.create', 'a2p-campaigns.create', 'phone-numbers.link-campaign', 'contacts.create', 'conversations.send'],
  'account.signup.ac7': ['clients.list', 'brands.list', 'users.list', 'contacts.list'],
  'account.signup.ac8': ['billing.payment-methods.set', 'wallet.topups.create', 'clients.create', 'phone-numbers.search', 'phone-numbers.buy'],
};

export default {
  'account.signup.ac1': async ({ h, expect }) => {
    const email = ident(h, 'pat@northwind.example');
    const name = `Northwind Digital ${email.split('@')[0]}`;
    expect.equal((await accountsNamed(h, name)).length, 0, 'before the sign-up no Account exists');
    const made = await signedUp(h, { accountName: name, email });
    const [account] = await accountsNamed(h, name);
    whole(expect, account, name, 'the new Account');
    expect.equal(account?.users.map((u) => [u.email, u.reach]), [[email, 'all']], 'they are its one User, its Owner, reaching all of it');
    const next = new URL(made.next);
    expect.equal(made.answered, 'confirm-email', 'the answer signs nobody in: the link we email them does');
    expect.ok(account?.hosts.includes(next.host) === true, `they land on the new Account's app host (${made.next})`);
    expect.ok(next.pathname === '/sign-in' && next.searchParams.has('handover'), `signed in there once, by a handover (${made.next})`);
    const { rows } = await h.pools.admin.query<{ principal_kind: string; principal_id: string }>('SELECT principal_kind, principal_id FROM activity_log WHERE account_id = $1', [made.id]);
    expect.ok(rows.length >= 1, 'the Activity log records the creation');
  },
  'account.signup.ac2': async ({ h, expect }) => {
    const email = ident(h, 'trial@northwind.example');
    const name = `Northwind Digital ${email.split('@')[0]}`;
    const charges = h.fakes.payments.sent.length;
    const made = await signedUp(h, { accountName: name, email, kind: 'single-business' });
    await h.clock.advance(48 * HOUR);
    const owner = await signedInAs(h, email);
    const pays = await done(expect, owner, BL.BillingGet, {}, 'reading what the Account pays');
    expect.equal(
      [pays.status, pays.plan?.id, pays.plan?.price.amountMicros, pays.card?.last4, pays.trialEndsAt, pays.trialUsed],
      ['active', 'free', 0, '4242', null, false],
      'on Free at 0 USD with the card on file, no trial running and its trial kept for a paid Plan',
    );
    const invoices = await done(expect, owner, BL.InvoicesList, { limit: 50 }, 'its invoices');
    expect.equal([invoices.invoices.filter((i) => i.status === 'paid' && i.total.amountMicros > 0).length, h.fakes.payments.sent.slice(charges).filter((c) => c.customer === made.id).length], [0, 0], 'nothing has been charged');
    const client = await firstClient(h, expect, owner, made.id);
    const inClient = await signedInAs(h, email, client);
    await walletHolds(h, made.id, 100_000_000n);
    const channelAccountId = await textingNumber(h, expect, inClient, `${name} LLC`);
    const contact = await done(expect, inClient, C.ContactCreate, { firstName: 'Ada', phone: freshPhone() }, 'adding a Contact');
    const sent = h.fakes.sms.sent.length;
    await withEmptyWallet(
      h,
      async () => {
        const message = await done(expect, inClient, V.Send, { contactId: contact.id, channel: 'sms', channelAccountId, body: 'Hello from Northwind' }, 'texting a Contact with an empty Wallet');
        expect.equal(message.status, 'blocked', 'the text is refused: it is not sent');
        const why = message.statusDetail ?? '';
        for (const word of ['Wallet', 'top up']) expect.ok(why.toLowerCase().includes(word.toLowerCase()), `it is refused for the Wallet, naming a top-up ("${word}"): ${why}`);
      },
      { accountId: made.id },
    );
    expect.equal(h.fakes.sms.sent.length, sent, 'and no text is sent');
    expect.equal(h.fakes.payments.sent.slice(charges).filter((c) => c.customer === made.id).length, 0, 'still nothing charged: usage is paid only through the Wallet');
  },
  'account.signup.ac3': async ({ h, expect }) => {
    const address = '203.0.113.66';
    for (let i = 0; i < 5; i++) expect.done(await signUp(h, { accountName: `Busy Address ${i}`, email: ident(h, `busy${i}@address.example`) }, address), `sign-up ${i + 1} from ${address}`);
    const sixth = await signUp(h, { accountName: 'Busy Address 6', email: ident(h, 'busy6@address.example') }, address);
    refused(expect, sixth, 'quota_exceeded', `a 6th sign-up from ${address} within the hour`);
    expect.ok(!sixth.ok && typeof (sixth.error as { retryAfterSeconds?: unknown }).retryAfterSeconds === 'number', 'saying when to try again');
    expect.equal([(await accountsNamed(h, 'Busy Address 6')).length, await accountsOf(h, ident(h, 'busy6@address.example'))], [0, []], 'and no Account is made');
    expect.done(await signUp(h, { accountName: 'Other Address', email: ident(h, 'other@address.example') }, '198.51.100.7'), 'a sign-up from another address goes through');
  },
  'account.signup.ac4': async ({ h, expect }) => {
    const email = ident(h, 'again@mass.example');
    for (let i = 0; i < 5; i++) expect.done(await signUp(h, { accountName: `Again ${i}`, email }, `198.18.0.${i + 1}`), `sign-up ${i + 1} with that email, from its own address`);
    const mark = h.fakes.email.sent.length;
    const sixth = await signUp(h, { accountName: 'Again 6', email }, '198.18.1.1');
    refused(expect, sixth, 'quota_exceeded', 'a 6th sign-up with that email today');
    expect.ok(!sixth.ok && typeof (sixth.error as { retryAfterSeconds?: unknown }).retryAfterSeconds === 'number', 'saying when to try again');
    expect.equal((await mailTo(h, mark, email, 0)).length, 0, 'and nothing is emailed');
    expect.done(await signUp(h, { accountName: 'Same Domain', email: ident(h, 'another@mass.example') }, '198.18.1.2'), 'a sign-up with another email at the same domain goes through');
  },
  'account.signup.ac5': async ({ h, expect }) => {
    const signedUpEmail = ident(h, 'verified@northwind.example');
    await signedUp(h, { accountName: `Verified Digital ${signedUpEmail.split('@')[0]}`, email: signedUpEmail });
    const ownerEmail = h.world.users.find((u) => u.name === 'Owner of Harbor')?.email ?? '';
    for (const [whose, email] of [
      ["Harbor's Owner", ownerEmail],
      ['an email that signed up', signedUpEmail],
    ] as const) {
      const before = await accountsOf(h, email);
      const charges = h.fakes.payments.sent.length;
      const mark = h.fakes.email.sent.length;
      const again = expect.done<{ status: string; next?: string }>(await signUp(h, { accountName: `Taken ${whose}`, email }), `signing up with ${whose}`);
      expect.equal([again.status, again.next], ['check-email', undefined], `${whose}: nothing to land on, only an email to check`);
      const mail = (await mailTo(h, mark, email))[0];
      const text = `${mail?.text ?? ''} ${mail?.html ?? ''}`;
      expect.ok(mail !== undefined && !text.includes('handover='), `an email goes to ${whose}, offering to sign in, with no handover in it`);
      expect.equal(await accountsOf(h, email), before, `no Account or User is made for ${whose}`);
      expect.equal((await accountsNamed(h, `Taken ${whose}`)).length, 0, 'under that name either');
      expect.equal(h.fakes.payments.sent.length, charges, 'and nothing is charged');
    }
  },
  'account.signup.ac6': async ({ h, expect }) => {
    const mark = h.fakes.email.sent.length;
    refused(expect, await signUp(h, { accountName: 'Bad Email Digital', email: 'not-an-address' }), 'invalid_input', 'an email that is not an address', 'email');
    const noName = ident(h, 'noname@northwind.example');
    refused(expect, await signUp(h, { accountName: '', email: noName }), 'invalid_input', 'an empty business name', 'accountName');
    expect.equal(h.fakes.email.sent.length, mark, 'nothing is emailed for either');
    expect.equal(await accountsOf(h, noName), [], 'and nothing is made');
  },
  'account.signup.ac7': async ({ h, expect }) => {
    const email = ident(h, 'apart@northwind.example');
    const name = `Northwind Digital ${email.split('@')[0]}`;
    const made = await signedUp(h, { accountName: name, email });
    const owner = await signedInAs(h, email);
    const theirs = await h.pools.admin.query<{ id: string; name: string }>(
      `SELECT id::text, name FROM sub_accounts WHERE account_id <> $1
       UNION ALL SELECT id::text, name FROM brands WHERE account_id <> $1
       UNION ALL SELECT id::text, email AS name FROM users WHERE account_id <> $1`,
      [made.id],
    );
    expect.ok(theirs.rows.length >= 8, `Harbor and Juniper hold Sub-accounts, Brands and Users (${theirs.rows.length} rows)`);
    const clients = await done(expect, owner, A.ClientsList, {}, 'listing clients');
    const brands = await done(expect, owner, B.BrandList, {}, 'listing Brands');
    const users = await done(expect, owner, P.UsersList, {}, 'listing Users');
    const seen = JSON.stringify([clients, brands, users]);
    const leaked = theirs.rows.filter((r) => seen.includes(r.id) || seen.includes(JSON.stringify(r.name)));
    expect.equal(leaked.map((r) => r.name), [], "nothing of another Account's is in their lists");
    expect.equal(users.users.map((u) => u.email), [email], 'the Users are their own one');
    const [account] = await accountsNamed(h, name);
    expect.equal(brands.brands.map((b) => b.id), [account?.brand?.id], 'the Brands are their own one');
    const acme = h.world.subAccount('Acme').id;
    const inAcme = await call(await signedInAs(h, email, acme), C.ContactList, { limit: 1 });
    const inNowhere = await call(await signedInAs(h, email, randomUUID()), C.ContactList, { limit: 1 });
    refused(expect, inAcme, 'not_found', "opening Acme's id");
    expect.equal(!inAcme.ok && [inAcme.status, inAcme.error.code, inAcme.error.message], !inNowhere.ok && [inNowhere.status, inNowhere.error.code, inNowhere.error.message], 'as a missing one does');
  },
  'account.signup.ac8': async ({ h, expect }) => {
    const email = ident(h, 'numbers@northwind.example');
    const made = await signedUp(h, { accountName: `Northwind Digital ${email.split('@')[0]}`, email });
    await h.clock.advance(24 * HOUR);
    const owner = await signedInAs(h, email);
    await fundThroughBilling(expect, owner);
    const client = await firstClient(h, expect, owner, made.id);
    const { outcome, held } = await eleventhNumber(h, expect, await signedInAs(h, email, client), made.id);
    expect.ok(!outcome.ok, `the 11th number is refused: ${JSON.stringify(outcome).slice(0, 300)}`);
    if (!outcome.ok) {
      expect.equal(outcome.error.code, 'quota_exceeded', `it is refused as a limit: ${outcome.error.message}`);
      expect.ok(outcome.error.message.includes('10'), `the refusal names the new-Account limit of 10 numbers: ${outcome.error.message}`);
      expect.ok(/lifts on \d{1,2} \w+/.test(outcome.error.message), `the refusal names the day the limit lifts: ${outcome.error.message}`);
    }
    expect.equal(held, 10, 'and the Account holds ten numbers');
  },
} satisfies Bindings;

