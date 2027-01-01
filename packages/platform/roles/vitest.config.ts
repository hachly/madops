// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { defineConfig } from 'vitest/config';
import { testOptions } from '../../../tools/dev/vitest-plan.mjs';

export default defineConfig({
  test: {
    ...testOptions(),
    globalSetup: ['./test/global-setup.ts'],
    fileParallelism: false,
    testTimeout: 30_000,
    hookTimeout: 60_000,
  },
});
