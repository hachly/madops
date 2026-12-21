// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { A, SALE_TOOLS, juniperOwner, lastAction, owner, pro, subId, subscribe, unsubscribe } from '../_support/account.ts';
import { HARBOR_ADMIN, JUNIPER_OWNER, accountScope } from '../_support/money.ts';
import { C, R, approvalOf, call, clock, done, mentions, passTo, refused, rest } from '../_support/steps.ts';
import { funded } from '../_support/email.ts';

const DAY = 86_400_000;
const JUNIPER_ADMIN = 'Juniper Admin';

async function reopen(h: Harness, expect: Expect): Promise<void> {
  const reopened = await call(juniperOwner(h), A.AccountsReopen, {});
  if (!reopened.ok && reopened.error.code !== 'invalid_input') throw new Error(`reopening Juniper: ${JSON.stringify(reopened)}`);
  const page = await done(expect, juniperOwner(h), A.ClientsList, {}, "Juniper's client list");
  for (const c of page.clients) if (c.pausedAt) await done(expect, juniperOwner(h), A.ClientsResume, { id: c.id }, `resuming ${c.name}`);
}

async function juniperWallet(h: Harness): Promise<string> {
  const outcome = await juniperOwner(h).call('wallet.get', {});
  if (!outcome.ok) throw new Error(`reading Juniper's Wallet: ${JSON.stringify(outcome.error)}`);
  return JSON.stringify(outcome.data);
}

export const uses: BindingFile['uses'] = {
  'account.close.ac1': ['contacts.list', 'clients.list', 'clients.resume', 'accounts.reopen'],
  'account.close.ac3': [...SALE_TOOLS, 'client-plans.cancel'],
  'account.close.ac5': ['approvals.get', 'contacts.list'],
  'account.close.ac7': ['accounts.close', 'clients.list', 'clients.resume', 'wallet.get'],
  'account.close.ac4': ['contacts.list'],
  'account.close.ac8': ['contacts.create', 'contacts.list'],
  'account.close.ac6': ['wallet.topups.create', 'wallet.get', 'data-exports.get'],
};

async function topOf(locator: { boundingBox(): Promise<{ y: number } | null> }): Promise<number> {
  return (await locator.boundingBox())?.y ?? Number.NaN;
}

export default {
  'account.close.ac6': async ({ h, expect }) => {
    await funded(h, expect, 'Juniper');
    const balance = JSON.parse(await juniperWallet(h)) as { account?: { balance?: { amountMicros?: number } } | null };
    expect.ok((balance.account?.balance?.amountMicros ?? 0) > 0, `Juniper holds unused Wallet balance: ${JSON.stringify(balance).slice(0, 200)}`);
    const browser = await h.browser();
    const page = await browser.page({ as: JUNIPER_OWNER });
    await page.goto('/agency/settings/close-account');
    await page.getByTestId('close-account-start').click({ timeout: 20_000 });
    const dialog = page.getByTestId('close-account-dialog');
    await dialog.waitFor({ state: 'visible', timeout: 10_000 });
    const submit = page.getByTestId('close-account-dialog-submit');
    const exportOffer = dialog.getByTestId('close-export');
    const wallet = dialog.getByTestId('close-wallet-notice');
    await wallet.waitFor({ state: 'visible', timeout: 10_000 });
    expect.ok(await exportOffer.isVisible(), 'the screen offers the data export');
    expect.ok(await dialog.getByTestId('close-export-start').isVisible(), 'with a button to start it');
    const said = (await dialog.innerText()).replace(/\s+/g, ' ');
    expect.ok(/not refunded/i.test(said) && /holds/.test(await wallet.innerText()), `and says the Wallet balance will not be refunded: '${said}'`);
    const [offerTop, walletTop, submitTop] = [await topOf(exportOffer), await topOf(wallet), await topOf(submit)];
    expect.ok(offerTop < submitTop && walletTop < submitTop, `both come before the confirm button (export ${offerTop}, Wallet ${walletTop}, confirm ${submitTop})`);
    expect.ok(await submit.isDisabled(), 'and the confirm button waits for the name to be typed');
    await done(expect, rest(h, JUNIPER_ADMIN, 'Juniper'), C.ContactList, { limit: 1 }, "Juniper's staff are still signed in: starting closes nothing");
  },
  'account.close.ac1': async ({ h, expect }) => {
    await done(expect, rest(h, JUNIPER_ADMIN, 'Juniper'), C.ContactList, { limit: 1 }, "Juniper's staff are signed in");
    try {
      const closed = await done(expect, juniperOwner(h), A.AccountsClose, { confirmName: 'Juniper' }, 'closing Juniper, typing its name');
      expect.ok(closed.closedAt !== null, 'the Account shows as closed');
      const purge = Date.parse(closed.purgeAt ?? '') - Date.parse(closed.closedAt ?? '');
      expect.ok(Math.abs(purge - 30 * DAY) < DAY, `with its purge date 30 days away (${closed.purgeAt})`);
      const outcome = await call(rest(h, JUNIPER_ADMIN, 'Juniper'), C.ContactList, { limit: 1 });
      expect.ok(!outcome.ok && ['unauthenticated', 'forbidden'].includes(outcome.error.code), `Juniper's staff are signed out: ${JSON.stringify(outcome)}`);
      const entry = await lastAction(h, 'accounts.close', 'Juniper');
      expect.equal({ kind: entry.principalKind, id: entry.principalId }, { kind: 'user', id: h.world.user(JUNIPER_OWNER).id }, 'the Activity log names the Owner');
    } finally {
      await reopen(h, expect);
    }
  },
  'account.close.ac2': async ({ h, expect }) => {
    const message = refused(expect, await call(accountScope(h, HARBOR_ADMIN), A.AccountsClose, { confirmName: 'Harbor' }), 'forbidden', 'the Admin of Harbor closes Harbor');
    mentions(expect, message, ['Owner'], 'only an Owner can close an Account');
    await done(expect, owner(h), A.ClientsList, { limit: 1 }, 'Harbor is still open');
  },
  'account.close.ac3': async ({ h, expect }) => {
    await subscribe(h, expect, 'Birch', (await pro(h, expect)).id);
    try {
      const message = refused(expect, await call(owner(h), A.AccountsClose, { confirmName: 'Harbor' }), 'invalid_input', 'closing Harbor while Birch pays for a plan', 'confirmName');
      mentions(expect, message, ['Birch'], "the error names Birch's subscription to cancel first");
      await done(expect, owner(h), A.ClientsList, { limit: 1 }, 'nothing changes');
    } finally {
      await unsubscribe(h, expect, 'Birch');
    }
  },
  'account.close.ac4': async ({ h, expect }) => {
    refused(expect, await call(juniperOwner(h), A.AccountsClose, { confirmName: 'Junipr' }), 'invalid_input', 'closing Juniper with the wrong name', 'confirmName');
    await done(expect, rest(h, JUNIPER_ADMIN, 'Juniper'), C.ContactList, { limit: 1 }, 'nothing changes: its staff still work');
  },
  'account.close.ac5': async ({ h, expect }) => {
    const assistant = h.assistant(JUNIPER_OWNER, { subAccount: null }).driver('mcp');
    const approvalId = approvalOf(expect, await call(assistant, A.AccountsClose, { confirmName: 'Juniper' }), 'the assistant closes Juniper');
    expect.equal((await done(expect, assistant, R.ApprovalGet, { id: approvalId }, 'polling')).status, 'waiting', 'it waits in the Approvals list');
    await done(expect, rest(h, JUNIPER_ADMIN, 'Juniper'), C.ContactList, { limit: 1 }, 'Juniper stays open until someone approves');
  },
  'account.close.ac7': async ({ h, expect }) => {
    const wallet = await juniperWallet(h);
    await done(expect, juniperOwner(h), A.AccountsClose, { confirmName: 'Juniper' }, 'Juniper was closed');
    try {
      const back = await done(expect, juniperOwner(h), A.AccountsReopen, {}, 'they reopen it');
      expect.ok(back.closedAt === null && back.purgeAt === null, 'Juniper is back');
      const page = await done(expect, juniperOwner(h), A.ClientsList, {}, "Juniper's client list");
      expect.ok(page.clients.some((c) => c.id === subId(h, 'Juniper') && c.pausedAt !== null), 'with its Sub-account still paused');
      expect.equal(await juniperWallet(h), wallet, 'and its Wallet balance');
      const entry = await lastAction(h, 'accounts.reopen', 'Juniper');
      expect.equal(entry.principalId, h.world.user(JUNIPER_OWNER).id, 'the reopening is logged');
    } finally {
      await reopen(h, expect);
    }
  },
  'account.close.ac8': async ({ h, expect }) => {
    await done(expect, rest(h, JUNIPER_ADMIN, 'Juniper'), C.ContactCreate, { firstName: 'Juniper', lastName: 'Client', email: `juniper-${Date.now()}@example.com` }, 'a Contact of Juniper');
    await done(expect, juniperOwner(h), A.AccountsClose, { confirmName: 'Juniper' }, 'Juniper is closed');
    await passTo(h, clock(h) + 31 * DAY);
    const reopened = await call(juniperOwner(h), A.AccountsReopen, {});
    expect.ok(!reopened.ok, `it cannot be reopened 31 days on: ${JSON.stringify(reopened)}`);
    const { rows } = await h.pools.migrator.query<{ n: string }>("SELECT count(*) AS n FROM records WHERE account_id = $1 AND kind = 'contact'", [h.world.account('Juniper').id]);
    expect.equal(Number(rows[0]?.n ?? -1), 0, "only the financial records and opt-outs the law requires remain: Juniper's Contacts are gone");
  },
} satisfies Bindings;
