// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { MANIFEST_FILE, fileKind, visibleFile } from './format.ts';

export interface RepositoryShape {
  holds(path: string): boolean;
  bytes(path: string): boolean;
}

export const PROJECT_SHAPE: RepositoryShape = {
  holds: (path) => path === MANIFEST_FILE || (visibleFile(path) && fileKind(path) !== null),
  bytes: (path) => fileKind(path) === 'asset',
};

