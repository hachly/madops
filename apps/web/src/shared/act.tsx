// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useCallback, useMemo, useRef } from 'react';
import { useApi } from '../api/api-context.tsx';
import type { ToolInput, ToolName, ToolOutput } from '../api/tools.generated.ts';
import { type ToolCallError, mayHaveGone, newOperationId, errorOf } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { useToast, type ToastMessage } from '../shell/toasts.tsx';
import { useUndoEntry } from './undo-ahead.tsx';

export interface Intent {
  operationFor(input: unknown): string;
  after(error?: ToolCallError): void;
  pending(): { id: string; input: unknown } | null;
  forget(): void;
}

export function useIntent(resumed: { id: string; input: unknown } | null = null): Intent {
  const held = useRef<{ input: string; id: string } | null>(resumed === null ? null : { input: JSON.stringify(resumed.input), id: resumed.id });
  return useMemo(
    () => ({
      operationFor(input) {
        const snapshot = JSON.stringify(input);
        if (held.current?.input !== snapshot) held.current = { input: snapshot, id: newOperationId() };
        return held.current.id;
      },
      after(error) {
        if (!mayHaveGone(error)) held.current = null;
      },
      pending() {
        const now = held.current;
        return now === null ? null : { id: now.id, input: JSON.parse(now.input) as unknown };
      },
      forget() {
        held.current = null;
      },
    }),
    [],
  );
}

export interface ActOptions<N extends ToolName> {
  tool: N;
  input: ToolInput<N>;
  done: (result: ToolOutput<N>) => string;
  onDone?: (notice: ToastMessage) => void;
  refresh: readonly string[];
  onError?: (error: ToolCallError) => boolean;
  undoable?: boolean;
  apply?: (result: ToolOutput<N>) => void;
  intent?: Intent;
}

const REASONS_SHOWN = 3;

export function undoneWords(t: ReturnType<typeof useApp>['t'], reasons: readonly string[]): string {
  const left = [...new Set(reasons)];
  const more = left.length - REASONS_SHOWN;
  return left.length ? t('records.undoConflict', { reason: [...left.slice(0, REASONS_SHOWN), ...(more > 0 ? [t('records.undoMore', { count: more })] : [])].join(' ') }) : t('records.undone');
}

export function useUndo() {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const undoEntry = useUndoEntry();
  return useCallback(
    async (entryIds: readonly string[], refresh: readonly string[] | (() => Promise<void>), tool?: string): Promise<boolean> => {
      const left: string[] = [];
      let undone = 0;
      let refusal = '';
      for (const entryId of entryIds) {
        try {
          const result = await undoEntry(api, entryId, tool);
          if (!result) break;
          for (const conflict of result.conflicts) left.push(conflict.reason);
          undone += 1;
        } catch (caught) {
          const error = errorOf(caught);
          const reason = error.fieldMessage('entryId') ?? error.message;
          refusal ||= reason;
          left.push(reason);
          if (error.code !== 'invalid_input') break;
        }
      }
      if (typeof refresh === 'function') await refresh();
      else api.cache.invalidate(...refresh);
      if (undone === 0 && !refusal) return false;
      toast(undone === 0 ? { message: refusal, tone: 'danger' } : { message: undoneWords(t, left) });
      return undone > 0;
    },
    [api, t, toast, undoEntry],
  );
}

export function useAct() {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const undo = useUndo();
  return useCallback(
    async <N extends ToolName>(options: ActOptions<N>): Promise<ToolOutput<N> | null> => {
      try {
        const { data, entryId } = await api.change(options.tool, options.input, options.intent ? { operationId: options.intent.operationFor(options.input) } : {});
        options.intent?.after();
        options.apply?.(data);
        api.cache.invalidate(...options.refresh);
        const confirm = options.onDone ?? toast;
        confirm({
          message: options.done(data),
          ...(entryId && options.undoable !== false ? { actionLabel: t('records.undo'), onAction: () => void undo([entryId], options.refresh, options.tool) } : {}),
        });
        return data;
      } catch (caught) {
        const error = errorOf(caught);
        options.intent?.after(error);
        if (!options.onError?.(error)) toast({ message: error.message, tone: 'danger', reason: error.body.reason });
        return null;
      }
    },
    [api, t, toast, undo],
  );
}
