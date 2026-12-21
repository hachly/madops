// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterEach, describe, expect, it } from 'vitest';
import type { AccessHarness } from './access/support.ts';
import {
  anApp,
  bootConsent,
  ledgerOnlyGrows,
  onlyThePersonLifts,
  optOutFollowsTheNumber,
  otherTenantsSeeNoLedger,
  setUp,
  type Break,
} from './attack-consent.ts';
import { newPlatformHooks } from './attack-platform.ts';

let open: AccessHarness | null = null;
afterEach(async () => {
  await open?.drop();
  open = null;
});

const ignoresWithdrawals: Break = (tool) => ({
  ...tool,
  handler: async (input, context) => {
    const decision = await tool.handler(input, context);
    if (decision['refusal'] !== 'withdrawn') return decision;
    return { ...decision, allowed: true, refusal: null, rule: null, fix: null, message: 'Allowed.' };
  },
});

const deletesWithdrawals: Break = (tool, deps) => ({
  ...tool,
  handler: async (input, context) => {
    const out = await tool.handler(input, context);
    await deps.pools.migrator.query("DELETE FROM consent_entries WHERE contact_id = $1 AND kind = 'withdrawal'", [(input as { contactId: string }).contactId]);
    return out;
  },
});

const takesAssistants: Break = (tool) => ({ ...tool, principals: [...tool.principals, 'connected-assistant'] });

const getsAnyAddresses: Break = (tool, deps) => ({
  ...tool,
  handler: async (input) => {
    const { rows } = await deps.pools.migrator.query<Record<string, unknown>>('SELECT id, email, phone, emails, phones, handles, dnd, address, time_zone FROM contacts WHERE id = $1', [(input as { id: string }).id]);
    const c = rows[0];
    if (!c) throw new Error('no such Contact');
    return { id: c['id'], email: c['email'], phone: c['phone'], emails: c['emails'], phones: c['phones'], handles: c['handles'], dnd: c['dnd'], address: c['address'], timeZone: c['time_zone'] };
  },
});

interface Variant {
  check: string;
  broken: string;
  run: (h: AccessHarness) => Promise<void>;
  breaks: Record<string, Break>;
  caught: RegExp;
}

const VARIANTS: Variant[] = [
  {
    check: 'opt-outs follow the number',
    broken: 'a check that lets a send through past a withdrawal',
    run: optOutFollowsTheNumber,
    breaks: { 'consent.check': ignoresWithdrawals },
    caught: /a marketing SMS to Ada after a restore: allowed/,
  },
  {
    check: 'the ledger only grows',
    broken: "a consent.record that deletes the Contact's withdrawals",
    run: ledgerOnlyGrows,
    breaks: { 'consent.record': deletesWithdrawals },
    caught: /the ledger holds/,
  },
  {
    check: 'only the person lifts',
    broken: 'a consent.record that takes a Connected assistant',
    run: onlyThePersonLifts,
    breaks: { 'consent.record': takesAssistants },
    caught: /an assistant recording consent: ok/,
  },
  {
    check: 'other tenants',
    broken: 'contacts.addresses.get reading by id without the tenant',
    run: otherTenantsSeeNoLedger,
    breaks: { 'contacts.addresses.get': getsAnyAddresses },
    caught: /consent\.check on Acme's Contact: ok/,
  },
];

describe('the Consent attack checks catch their broken variants', () => {
  for (const variant of VARIANTS) {
    it(`${variant.check} catches ${variant.broken}`, async () => {
      open = await bootConsent({ ...newPlatformHooks(), app: anApp() }, variant.breaks);
      await setUp(open, 'Acme');
      const failure = await variant.run(open).then(
        () => null,
        (error: unknown) => error,
      );
      expect(failure, `${variant.check} passed on ${variant.broken}`).toBeInstanceOf(Error);
      expect(String(failure)).toMatch(variant.caught);
    });
  }
});
