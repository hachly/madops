// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { defineHarnessModule } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

export default defineHarnessModule({
  name: 'contacts',
  after: ['records'],
  compose({ harness }) {
    return {
      tools: moduleTools('contacts'),
      recordProducer: 'contacts.create',
      makers: {
        'contacts:fromSubAccount': () => Promise.resolve(harness().world.subAccount('Acme').id),
        'contacts:toSubAccount': () => Promise.resolve(harness().world.subAccount('Birch').id),
        'contacts.merge.previews:preview': async ({ call }) => {
          const keep = await call('contacts.create', { firstName: 'Ada', lastName: 'Kept' });
          const other = await call('contacts.create', { firstName: 'Ada', lastName: 'Merged' });
          return String((await call('contacts.merge.preview', { keepId: keep['id'], mergeId: other['id'] }))['id']);
        },
      },
      exampleFills: { 'contacts.merge.many': ({ input }) => Promise.resolve({ pick: { firstName: (input['mergeIds'] as string[])[0] } }) },
    };
  },
});
