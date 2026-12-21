// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { defineHarnessModule } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

export default defineHarnessModule({
  name: 'tasks',
  after: ['records', 'contacts'],
  compose() {
    return { tools: moduleTools('tasks') };
  },
});
