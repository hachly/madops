// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { defineConfig } from 'vitest/config';
import { testOptions } from '../dev/vitest-plan.mjs';

export default defineConfig({ test: { ...testOptions() } });
