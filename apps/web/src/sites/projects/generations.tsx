// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Notice } from '@mados/ui';
import { useEffect, type CSSProperties } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { PROJECT_READS } from '../common.tsx';

export type Generation = ToolOutput<'sites.generations.get'>;
const READS = ['sites.generations.get', 'sites.generations.list', ...PROJECT_READS] as const;

export function useEvery(running: boolean, refresh: () => Promise<void>): void {
  useEffect(() => {
    if (!running) return;
    const every = window.setInterval(() => void refresh(), 2_000);
    return () => window.clearInterval(every);
  }, [running, refresh]);
}

export function Bar({ g }: { g: Generation }) {
  const percent = g.total === 0 ? 0 : Math.min(100, Math.round((g.done / g.total) * 100));
  return (
    <div className="h-progress w-full overflow-hidden rounded-2xs bg-chip" role="progressbar" aria-valuenow={percent} aria-valuemin={0} aria-valuemax={100}>
      <div className="h-full w-(--progress) bg-accent" style={{ '--progress': `${percent}%` } as CSSProperties} />
    </div>
  );
}

export function Stopped({ g }: { g: Generation }) {
  const { t } = useApp();
  const api = useApi();
  const act = async (tool: 'sites.generations.retry' | 'sites.generations.discard') => {
    await api.change(tool, { id: g.id });
    api.cache.invalidate(...READS);
  };
  return (
    <div className="flex flex-col gap-2">
      <Notice tone="danger" title={t('sites.generation.stopped')} description={g.error ?? ''} />
      <div className="flex gap-2">
        <Button size="sm" variant="primary" onClick={() => void act('sites.generations.retry')} data-testid="generation-retry">
          {t('sites.generation.retry')}
        </Button>
        <Button size="sm" variant="ghost" onClick={() => void act('sites.generations.discard')} data-testid="generation-discard">
          {t('sites.generation.discard')}
        </Button>
      </div>
    </div>
  );
}

export function GenerationsStrip({ onOpen, heading, run, className = 'px-4 pb-3 md:px-6' }: { run?: string | undefined; onOpen: (projectId: string, type: Generation['type']) => void; heading?: string; className?: string }) {
  const { t } = useApp();
  const query = useToolQuery('sites.generations.list', {});
  const linked = useToolQuery('sites.generations.get', run ? { id: run } : null);
  const all = [...(linked.data ? [linked.data] : []), ...(query.data?.generations ?? []).filter((g) => g.id !== linked.data?.id)];
  useEvery(linked.data?.status === 'running', linked.refresh);
  useEvery(all.some((g) => g.status === 'running'), query.refresh);
  if (all.length === 0) return null;
  return (
    <section className={`flex flex-col gap-3 ${className}`} aria-label={heading ?? t('sites.generation.title')} data-testid="generations">
      {heading ? <h2 className="text-title-sm text-text">{heading}</h2> : null}
      {all.map((g) => (
        <div key={g.id} className="flex flex-col gap-2 rounded-md border border-border bg-surface p-4" data-testid="generation" data-status={g.status}>
          <div className="flex items-center justify-between gap-3">
            <p className="text-body-medium text-text">{t(g.status === 'done' ? 'sites.generation.drafted' : 'sites.generation.drafting', { name: g.name })}</p>
            <div className="flex shrink-0 items-center gap-3">
              {g.status === 'done' ? null : <span className="text-small text-text-muted">{g.status === 'running' ? `${g.doing}…` : g.doing}</span>}
              {(g.status === 'done' || g.status === 'running') && g.projectId !== null ? (
                <Button size="sm" variant="secondary" onClick={() => onOpen(g.projectId ?? '', g.type)} data-testid="generation-open">
                  {t('sites.generation.open')}
                </Button>
              ) : null}
            </div>
          </div>
          {g.status === 'running' ? <Bar g={g} /> : null}
          {g.status === 'done' && g.notes.length > 0 ? <Notice tone="warning" title={t('sites.generation.toFinish')} description={g.notes.join(' ')} /> : null}
          {g.status === 'failed' ? <Stopped g={g} /> : null}
        </div>
      ))}
    </section>
  );
}
