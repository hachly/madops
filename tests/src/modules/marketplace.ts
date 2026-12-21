// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { defineHarnessModule } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

export default defineHarnessModule({
  name: 'marketplace',
  after: ['records', 'platform'],
  compose() {
    return {
      tools: moduleTools('marketplace'),
      makers: {
        'marketplace.reviews:developerApp': async ({ call }) => {
          const made = await call('developer-apps.create', {
            name: `reviewed app ${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
            redirectUris: ['https://apps.example/callback'],
            scopes: ['contacts.view'],
          });
          await call('apps.install', { developerAppId: made['id'] });
          return String(made['id']);
        },
      },
    };
  },
});
