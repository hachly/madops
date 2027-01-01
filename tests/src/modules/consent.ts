// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { defineHarnessModule } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

type Call = (tool: string, input: unknown) => Promise<Record<string, unknown>>;

const ADDRESS = { lines: ['1 Harbor Street'], city: 'Washington', region: 'DC', postalCode: '20001', country: 'US' };

async function setUpHere(call: Call): Promise<string> {
  const listed = await call('sending-businesses.list', {});
  const [own] = (listed['sendingBusinesses'] as { id: string; setUp: boolean }[] | undefined) ?? [];
  if (own?.setUp === true) return own.id;
  const made = await call('sending-businesses.create', { name: 'Checks Ltd', companyNumber: `US-${randomUUID().slice(0, 8)}`, country: 'US', postalAddress: ADDRESS });
  return String(made['id']);
}

export default defineHarnessModule({
  name: 'consent',
  after: ['contacts'],
  compose({ pools, harness }) {
    return {
      tools: moduleTools('consent'),
      makers: {
        'consent.text-opt-outs:subAccount': () => Promise.resolve(harness().world.subAccount('Acme').id),
        'consent.opt-outs:entry': async ({ call }) => {
          const destination = { email: `opted-out-${randomUUID().slice(0, 8)}@example.com` };
          return ((await call('consent.withdraw', { destination, method: 'staff-request' })) as { entry: { id: string } }).entry.id;
        },
        'sending-businesses:setup': async ({ subAccountId }) => {
          const place = subAccountId ?? harness().world.subAccount('Acme').id;
          await pools.migrator.query(
            `UPDATE sending_businesses SET set_up = false, company_number = NULL, tax_id = NULL, country = NULL, postal_address = NULL, version = version + 1
              WHERE id = $1 AND home_sub_account_id = $1 AND set_up`,
            [place],
          );
          return '';
        },
        'sending-businesses:businesse': async ({ call, subAccountId }) => {
          if (subAccountId !== null) return setUpHere(call);
          const birch = harness().as('Owner of Harbor', { subAccount: 'Birch' }).driver('rest');
          return setUpHere(async (tool, input) => {
            const outcome = await birch.call(tool, input);
            if (!outcome.ok) throw new Error(`${tool} in Birch failed: ${JSON.stringify(outcome.error)}`);
            return outcome.data as Record<string, unknown>;
          });
        },
        'sending-businesses:subAccount': async ({ call, made }) => {
          const { rows } = await pools.migrator.query<{ company_number: string | null; tax_id: string | null }>('SELECT company_number, tax_id FROM sending_businesses WHERE id = $1', [made['id']]);
          const legal = rows[0];
          if (!legal) throw new Error('no Sending business was made to share');
          const client = await call('clients.create', { name: `Same entity ${randomUUID().slice(0, 8)}`, timeZone: 'UTC' });
          const id = String(client['id']);
          const same = { ...(legal.company_number === null ? {} : { companyNumber: legal.company_number }), ...(legal.tax_id === null ? {} : { taxId: legal.tax_id }) };
          await call('sending-businesses.update', { id, ...same });
          return id;
        },
      },
    };
  },
});
