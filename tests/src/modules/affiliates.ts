// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { defineHarnessModule } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

export default defineHarnessModule({
  name: 'affiliates',
  after: ['records'],
  compose() {
    return {
      tools: moduleTools('affiliates'),
      makers: {
        affiliate: async ({ call }) => {
          const program = await call('affiliate-programs.create', { name: 'Partners', commission: { type: 'percent', percent: 20 }, waitingDays: 0 });
          const contact = await call('contacts.create', { firstName: 'Ari', email: `ari-${randomUUID()}@example.com` });
          const affiliate = await call('affiliates.create', { programId: program['id'], contactId: contact['id'] });
          await call('affiliates.sales.add', { affiliateId: affiliate['id'], amount: { amountMicros: 100_000_000, currency: 'USD' } });
          return String(affiliate['id']);
        },
      },
    };
  },
});
