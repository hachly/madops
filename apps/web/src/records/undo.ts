// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Api } from '../api/api-context.tsx';
import { ReadCache } from '../api/read-cache.ts';
import { BOOT_INPUT } from '../api/shell-tools.ts';
import { ToolCallError } from '../api/tools.ts';
import type { ToolInput, ToolOutput } from '../api/tools.generated.ts';

export interface UndoResult {
  entryId: string;
  undoOf: string;
  conflicts: { recordId: string; reason: string }[];
}

const OPPORTUNITY_SETTINGS = /^opportunities\.(add-panel|board|lost-reasons|settings|smart-tags)\./;

export function mayUndo(cache: ReadCache, tool = ''): boolean {
  const may = cache.get<ToolOutput<'session.boot'>>(ReadCache.key('session.boot', BOOT_INPUT))?.data.may;
  return may === undefined || may.includes('activity-log.undo') || (may.includes(undoToolOf(tool)) && !OPPORTUNITY_SETTINGS.test(tool));
}

function undoToolOf(tool: string | undefined): 'activity-log.undo' | 'opportunities.undo' {
  return tool?.startsWith('opportunities.') ? 'opportunities.undo' : 'activity-log.undo';
}

export type UndoChoice = Omit<ToolInput<'activity-log.undo'>, 'entryId'>;

export async function undoEntry(api: Api, entryId: string, tool?: string, choice: UndoChoice = {}): Promise<UndoResult> {
  if (!api.accountScope && undoToolOf(tool) === 'opportunities.undo') {
    try {
      return await api.call('opportunities.undo', { entryId });
    } catch (error) {
      if (!(error instanceof ToolCallError && error.body.code === 'not_found')) throw error;
    }
  }
  return api.call('activity-log.undo', { entryId, ...choice });
}
