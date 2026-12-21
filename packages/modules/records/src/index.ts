// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { TenantDatabase } from '@mados/db';
import { type FileOwner, type RecordUndoTarget } from '@mados/record-core';
import type { AnyTool, PermissionCheck, Runtime } from '@mados/tools';
import type { Pool } from 'pg';
import type { FileStore } from './types.ts';

export interface RecordsOptions {
  pools: { app: Pool; migrator: Pool };
  db: TenantDatabase;
  fileOrigin?: string;
  fileSecret?: Buffer;
  now?: () => number;
  fileStore?: FileStore;
  undoTargets?: Readonly<Record<string, RecordUndoTarget>>;
  fileOwners?: Readonly<Record<string, FileOwner>>;
  tools?: Readonly<Record<string, AnyTool>>;
  bulkPollMs?: number;
  runtime?: () => Runtime;
  permissions?: PermissionCheck;
  onError?: (error: unknown) => void;
}

export const DEFAULT_FILE_ORIGIN = 'https://files.mados.localhost';

export { fileLinks, fileServer, postgresFileStore } from './files.ts';
export type { FileLinks } from './types.ts';
