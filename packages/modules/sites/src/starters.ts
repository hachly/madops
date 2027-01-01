// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { type PageFile } from './format.ts';

interface StartPage {
  name: string;
  path: string;
  file: PageFile;
}

export type { StartPage };
