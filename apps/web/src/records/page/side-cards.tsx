// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Link } from '@tanstack/react-router';
import { useApi } from '../../api/api-context.tsx';
import type { ToolInput, ToolName, ToolOutput } from '../../api/tools.generated.ts';
import { ToolCallError, type ChangeResult } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { routeOfKind } from '../routes.ts';
import { undoEntry } from '../undo.ts';

interface ChangeShow<T> {
  tool?: string;
  done: string;
  after: (result: T | null) => void;
  onError?: (error: ToolCallError) => boolean | Promise<boolean>;
}

function useShownChange() {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  return {
    api,
    run: async <T,>(call: () => Promise<ChangeResult<T>>, options: ChangeShow<T>): Promise<T | null> => {
      try {
        const { data: result, entryId } = await call();
        options.after(result);
        if (entryId === null) {
          toast({ message: options.done });
          return result;
        }
        toast({
          message: options.done,
          actionLabel: t('records.undo'),
          onAction: () =>
            void undoEntry(api, entryId, options.tool)
              .then((undone) => {
                options.after(null);
                toast({ message: undone.conflicts.length ? t('records.undoConflict', { reason: undone.conflicts.map((c) => c.reason).join(' ') }) : t('records.undone') });
              })
              .catch((error: Error) => toast({ message: error.message, tone: 'danger' })),
        });
        return result;
      } catch (caught) {
        const error = caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) });
        if (!(await options.onError?.(error))) toast({ message: error.message, tone: 'danger' });
        return null;
      }
    },
  };
}

export function useChange() {
  const { api, run } = useShownChange();
  return <N extends ToolName>(options: { tool: N; input: ToolInput<N> } & ChangeShow<ToolOutput<N>>): Promise<ToolOutput<N> | null> => run(() => api.change(options.tool, options.input), options);
}

export function useNamedChange() {
  const { api, run } = useShownChange();
  return <T,>(options: { tool: string; input: object } & ChangeShow<T>): Promise<T | null> => run(() => api.changeNamed<T>(options.tool, options.input), options);
}

export function RecordLinkText({ kind, id, name, subAccountId }: { kind: string; id: string; name: string; subAccountId: string }) {
  const route = routeOfKind(kind);
  return route ? (
    <Link to={route} params={{ subAccountId, recordId: id }} className="truncate text-body-medium text-text hover:underline">
      {name}
    </Link>
  ) : (
    <span className="truncate text-body-medium text-text">{name}</span>
  );
}
