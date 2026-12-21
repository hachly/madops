// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ChangeLine } from '@mados/outbox';
import { type RecordVisibility, type RoleAction, type ToolContext } from '@mados/tools';
import type { ClientBase } from 'pg';
import { type Place } from './util.ts';

export interface RecordUndoTarget {
  includes?: readonly string[];
  lockVersion(db: ClientBase, place: Place, recordId: string): Promise<number | null>;
  historyKinds?: readonly string[];
  judgesItself?: true;
  restore(
    db: ClientBase,
    place: Place,
    recordId: string,
    state: unknown,
    was?: unknown,
    context?: ToolContext,
  ): Promise<{ version: number; alsoChanged?: readonly ChangeLine[] | undefined; put?: { before: ChangeLine['before']; after: ChangeLine['after'] } | undefined }>;
  provider?(db: ClientBase, place: Place, recordId: string, state: unknown, context?: ToolContext): Promise<(() => Promise<void>) | null>;
  describe?(db: ClientBase, place: Place, recordId: string, visibility: RecordVisibility): Promise<string>;
  account?: { module: string; action: RoleAction };
  ownerOf?(state: unknown): string | null;
  after?: readonly string[];
  right?: { module: string; action: RoleAction };
  owner?: true;
  mayUndo?(context: ToolContext, place: Place, recordId: string): Promise<void>;
  afterUndo?(context: ToolContext, place: Place, items: readonly { recordId: string; was: unknown }[]): Promise<void>;
  lockVersions?(db: ClientBase, place: Place, recordIds: readonly string[]): Promise<Map<string, number>>;
  restoreMany?(db: ClientBase, place: Place, items: readonly { recordId: string; state: unknown; was?: unknown }[]): Promise<Map<string, number | RestoredMany>>;
}

export interface RestoredMany {
  version: number;
  put?: { before: ChangeLine['before']; after: ChangeLine['after'] } | undefined;
}
