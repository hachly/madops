// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { Reporter } from 'vitest/node';

export interface CheckTestOptions {
  include: string[];
  includeTaskLocation: boolean;
  reporters: ('default' | Reporter)[];
  outputFile: { json: string };
  passWithNoTests?: boolean;
}

export declare function testOptions(packageDir?: string): CheckTestOptions;
export declare function writeServerFixture(root: string): void;
