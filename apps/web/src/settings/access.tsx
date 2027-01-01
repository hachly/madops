// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Notice } from '@mados/ui';
import { useLocation } from '@tanstack/react-router';
import { useCallback, useEffect, useState } from 'react';
import { ReadCache, useApi } from '../api/api-context.tsx';
import type { ToolInput, ToolName, ToolOutput } from '../api/tools.generated.ts';
import { type ToolCallError, errorOf } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { useUndo, type Intent } from '../shared/act.tsx';
import { plainOf } from '../shared/provider-text.tsx';
import { useToast } from '../shell/toasts.tsx';

export { SectionHeader } from './section.tsx';

export function useSettingsAccess(): { refused: string | null; refuse: (message: string) => void } {
  const api = useApi();
  const page = useLocation({ select: (location) => location.pathname });
  const key = ReadCache.key('settings.refused', { page });
  const [, rerender] = useState(0);
  useEffect(() => api.cache.subscribe(key, () => rerender((n) => n + 1)), [api.cache, key]);
  const refuse = useCallback((message: string) => api.cache.set(key, message), [api.cache, key]);
  return { refused: api.cache.get<string>(key)?.data ?? null, refuse };
}

export function ReadOnlyNotice() {
  const { t } = useApp();
  const { refused } = useSettingsAccess();
  if (refused === null) return null;
  return <Notice tone="warning" data-testid="settings-read-only" title={t('settings.readOnly.title')} description={refused} />;
}

export type ChangeResult<T> = { ok: true; value: T; entryId: string | null } | { ok: false; error: ToolCallError };

export interface ChangeOptions<N extends ToolName> {
  tool: N;
  input: ToolInput<N>;
  done: (result: ToolOutput<N>) => string;
  refresh: readonly string[];
  manage?: boolean;
  apply?: (result: ToolOutput<N>) => void;
  onError?: (error: ToolCallError) => boolean;
  undoable?: boolean;
  intent?: Intent;
}

export function useSettingsChange() {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const { refuse } = useSettingsAccess();

  const undo = useUndo();

  const change = useCallback(
    async <N extends ToolName>(options: ChangeOptions<N>): Promise<ChangeResult<ToolOutput<N>>> => {
      try {
        const { data: value, entryId } = await api.change(options.tool, options.input, options.intent ? { operationId: options.intent.operationFor(options.input) } : {});
        options.intent?.after();
        options.apply?.(value);
        api.cache.invalidate(...options.refresh);
        if (entryId === null || options.undoable === false) toast({ message: options.done(value) });
        else toast({ message: options.done(value), actionLabel: t('records.undo'), onAction: () => void undo([entryId], options.refresh, options.tool) });
        return { ok: true, value, entryId };
      } catch (caught) {
        const error = errorOf(caught);
        options.intent?.after(error);
        if (error.code === 'forbidden' && options.manage !== false) refuse(error.message);
        if (!options.onError?.(error)) toast({ message: plainOf(error.message), tone: 'danger', reason: error.body.reason });
        return { ok: false, error };
      }
    },
    [api, refuse, t, toast, undo],
  );

  return { change, undo };
}

export function ReadNotice({ title, error, className }: { title: string; error: ToolCallError; className?: string }) {
  if (error.code === 'forbidden') return <Notice tone="info" title={error.message} {...(className ? { className } : {})} data-testid="read-no-access" />;
  return <Notice tone="danger" title={title} description={error.message} {...(className ? { className } : {})} />;
}

export function ReadError({ error, onRetry }: { error: ToolCallError; onRetry: () => void }) {
  const { t } = useApp();
  if (error.code === 'forbidden') return <Notice tone="info" title={error.message} data-testid="read-no-access" />;
  return (
    <Notice
      tone="danger"
      title={t('settings.readError')}
      description={error.message}
      action={
        <Button size="sm" onClick={onRetry}>
          {t('records.retry')}
        </Button>
      }
    />
  );
}
