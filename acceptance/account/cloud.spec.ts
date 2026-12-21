// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { BindingFile, Bindings } from '../../tests/src/acceptance/types.ts';
import { A, owner } from '../_support/account.ts';
import { calendar } from '../_support/calendars.ts';
import { done, rest } from '../_support/steps.ts';
import { staffOperator } from './helpers-accounts.ts';

export const uses: BindingFile['uses'] = {
  'account.cloud.ac2': ['calendars.create', 'onboarding-checklists.get'],
};

interface Accounts {
  accounts: { id: string; name: string; kind: string; ownerEmails: string[]; subAccountCount: number }[];
  nextCursor: string | null;
}

interface Details {
  subAccounts: { id: string; setup: { calendar: boolean } }[];
  nextCursor: string | null;
}

export default {
  'account.cloud.ac1': async ({ h, expect }) => {
    const staff = staffOperator(h);
    const harbor = h.world.account('Harbor').id;
    const list = expect.done<Accounts>(await staff.call('cloud.accounts.list', {}), 'listing customer Accounts');
    const account = list.accounts.find((a) => a.id === harbor);
    expect.equal([account?.name, account?.kind, account?.subAccountCount], ['Harbor', 'agency', 3], 'Harbor has three businesses');
    expect.equal(account?.ownerEmails, ['owner-of-harbor@harbor.example'], 'only the Owner is named');
    expect.equal(list.accounts.find((a) => a.name === 'Juniper')?.kind, 'single-business', 'Juniper is a single business');
    const found: string[] = [];
    let cursor: string | null = null;
    for (let n = 0; n < 3; n++) {
      const page: Details = expect.done(await staff.call('cloud.accounts.get', { accountId: harbor, limit: 1, ...(cursor ? { cursor } : {}) }), 'opening Harbor');
      expect.equal(page.subAccounts.length, 1, 'one business per page');
      found.push(...page.subAccounts.map((s) => s.id));
      cursor = page.nextCursor;
    }
    expect.equal(cursor, null, 'the last business has no next page');
    expect.equal(found, ['Acme', 'Birch', 'Cedar'].map((s) => h.world.subAccount(s).id).sort(), 'every business once');
  },
  'account.cloud.ac2': async ({ h, expect }) => {
    const staff = staffOperator(h);
    const acme = h.world.subAccount('Acme').id;
    const check = async (complete: boolean) => {
      const missing = expect.done<{ subAccounts: { id: string }[] }>(await staff.call('cloud.stuck.list', { missingStep: 'calendar' }), 'missing Calendars');
      const detail = expect.done<Details>(await staff.call('cloud.accounts.get', { accountId: h.world.account('Harbor').id }), 'setup in Harbor');
      const checklist = await done(expect, rest(h, 'Owner of Harbor', 'Acme'), A.ChecklistGet, {}, 'the onboarding checklist');
      expect.equal(checklist.steps.find((s) => s.kind === 'calendar')?.done, complete, 'checklist follows the Calendar');
      expect.equal(detail.subAccounts.find((s) => s.id === acme)?.setup.calendar, complete, 'same result in the overview');
      expect.equal(missing.subAccounts.some((s) => s.id === acme), !complete, 'the filter uses the same check');
    };
    await check(false);
    await calendar(h, expect, 'Consultations');
    await check(true);
  },
  'account.cloud.ac3': async ({ h, expect }) => {
    for (const name of ['cloud.accounts.get', 'cloud.accounts.list', 'cloud.stuck.list']) {
      expect.refused(await owner(h).call(name, name.endsWith('.get') ? { accountId: h.world.account('Harbor').id } : {}), 'unknown_tool', name);
    }
  },
  'account.cloud.ac4': async ({ h, expect }) => {
    const staff = staffOperator(h);
    const page = expect.done<Accounts>(await staff.call('cloud.accounts.list', { kind: 'agency', limit: 1 }), 'the first page');
    expect.ok(page.nextCursor, 'more Accounts follow');
    expect.refused(await staff.call('cloud.accounts.list', { kind: 'single-business', cursor: page.nextCursor }), 'invalid_input', 'a cursor for another filter');
  },
} satisfies Bindings;
