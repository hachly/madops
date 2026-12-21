// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Icon, Notice, SheetContent, Sheet, Skeleton, cn } from '@mados/ui';
import { ChevronRight, Image as ImageIcon, Lightbulb, Users, Wallet } from 'lucide-react';
import type { CSSProperties } from 'react';
import type { Query } from '../../../api/api-context.tsx';
import type { ToolOutput } from '../../../api/tools.generated.ts';
import { useApp } from '../../../app-context.tsx';
import type { MessageKey } from '../../../i18n/translator.ts';
import { bandOf } from './editor-model.ts';

export type Score = ToolOutput<'ad-campaigns.score'>;
export type ScoreFix = NonNullable<Score['parts'][number]['fix']>;

const BAND_TONE = { low: 'danger', medium: 'warning', high: 'success' } as const;
const BAND_STROKE = { low: 'stroke-danger', medium: 'stroke-warning', high: 'stroke-success' } as const;
const BAND_FILL = { low: 'bg-danger', medium: 'bg-warning', high: 'bg-success' } as const;
const BAND_TEXT = { low: 'text-danger', medium: 'text-warning', high: 'text-success' } as const;
const PART_ICON = { audience: Users, budget: Wallet, creative: ImageIcon } as const;

export function ScoreRow({ query, onOpen }: { query: Query<Score>; onOpen: () => void }) {
  const { t, format } = useApp();
  const score = query.data;
  if (!score) {
    return query.error ? <Notice tone="danger" title={t('ads.editor.scoreError')} description={query.error.message} /> : <Skeleton className="h-control-lg w-full" />;
  }
  const band = bandOf(score.score);
  return (
    <button type="button" onClick={onOpen} className="flex h-control-lg w-full items-center gap-3 rounded-md border border-border bg-surface px-3 text-start shadow-xs transition-colors hover:bg-hover" data-testid="ads-editor-score">
      <span className={cn('inline-flex h-7 min-w-7 items-center justify-center rounded-sm border px-1 text-body-strong tabular-nums', BAND_TEXT[band], 'border-current')}>{format.number(score.score)}</span>
      <span className="min-w-0 flex-1 truncate text-body-medium text-text">{t('ads.editor.score')}</span>
      <span className={cn('text-body-medium', BAND_TEXT[band])}>{t(`ads.editor.band.${band}` as MessageKey)}</span>
      <Icon icon={ChevronRight} size="sm" className="text-text-muted rtl:-scale-x-100" />
    </button>
  );
}

function Gauge({ score }: { score: number }) {
  const { t, format } = useApp();
  const band = bandOf(score);
  return (
    <svg viewBox="0 0 120 68" className="h-16 w-28 shrink-0" role="img" aria-label={t('ads.editor.scoreOf', { score: format.number(score) })}>
      <path d="M10 60 A50 50 0 0 1 110 60" fill="none" strokeWidth="10" strokeLinecap="round" className="stroke-chip" />
      <path d="M10 60 A50 50 0 0 1 110 60" fill="none" strokeWidth="10" strokeLinecap="round" pathLength={100} strokeDasharray={`${String(Math.max(score, 1))} 100`} className={BAND_STROKE[band]} />
      <text x="60" y="58" textAnchor="middle" className={cn('fill-current text-title-sm', BAND_TEXT[band])}>
        {t('ads.editor.percent', { value: format.number(score) })}
      </text>
    </svg>
  );
}

export function ScoreDrawer({ open, onOpenChange, query, onFix }: { open: boolean; onOpenChange: (open: boolean) => void; query: Query<Score>; onFix: (fix: ScoreFix) => void }) {
  const { t, format } = useApp();
  const score = query.data;
  return (
    <Sheet open={open} onOpenChange={onOpenChange}>
      <SheetContent title={t('ads.editor.score')} closeLabel={t('shell.close')} data-testid="ads-editor-score-drawer">
        {score ? (
          <div className="flex flex-col gap-4">
            <div className="flex items-center gap-3">
              <Gauge score={score.score} />
              <div className="flex flex-col gap-1">
                <span className="text-heading text-text">{t('ads.editor.scoreOf', { score: format.number(score.score) })}</span>
                <Badge tone={BAND_TONE[bandOf(score.score)]} className="w-fit">
                  {t('ads.editor.bandNamed', { band: t(`ads.editor.band.${bandOf(score.score)}` as MessageKey) })}
                </Badge>
              </div>
            </div>
            <ul className="flex flex-col gap-3">
              {score.parts.map((p) => {
                const band = bandOf(p.score);
                return (
                  <li key={p.part} className="flex flex-col gap-2 rounded-md border border-border p-3" data-testid={`ads-editor-score-${p.part}`}>
                    <div className="flex items-center gap-2">
                      <Icon icon={PART_ICON[p.part]} size="sm" className="text-text-muted" />
                      <span className="flex-1 text-body-medium text-text">{t(`ads.editor.part.${p.part}` as MessageKey)}</span>
                      <Badge tone={BAND_TONE[band]}>{t(`ads.editor.band.${band}` as MessageKey)}</Badge>
                      <span className={cn('text-body-medium tabular-nums', BAND_TEXT[band])}>{t('ads.editor.percent', { value: format.number(p.score) })}</span>
                    </div>
                    <div className="h-1.5 overflow-hidden rounded-full bg-chip">
                      <div className={cn('h-full w-(--part) rounded-full', BAND_FILL[band])} style={{ '--part': `${String(p.score)}%` } as CSSProperties} />
                    </div>
                    <p className="text-body text-text-secondary">{p.reason}</p>
                    <div className="flex items-center justify-between gap-2">
                      {p.fix ? (
                        <Button size="sm" variant="ghost" className="-ms-2.5 text-text-accent" onClick={() => onFix(p.fix as ScoreFix)} data-testid={`ads-editor-score-fix-${p.part}`}>
                          {p.fix.label}
                          <Icon icon={ChevronRight} size="sm" className="rtl:-scale-x-100" />
                        </Button>
                      ) : (
                        <span />
                      )}
                      <span className="flex items-center gap-1.5 text-small text-text-secondary">
                        <span className={cn('size-dot rounded-full', p.impact === 'high' ? 'bg-danger' : p.impact === 'medium' ? 'bg-warning' : 'bg-text-muted')} />
                        {t(`ads.editor.impact.${p.impact}` as MessageKey)}
                      </span>
                    </div>
                  </li>
                );
              })}
            </ul>
            {score.toFix.length > 0 ? (
              <section className="flex flex-col gap-2 border-t border-border pt-4" data-testid="ads-editor-score-first">
                <h3 className="flex items-center gap-2 text-heading text-text">
                  <Icon icon={Lightbulb} size="sm" className="text-warning" />
                  {t('ads.editor.fixFirst')}
                </h3>
                <ol className="flex flex-col gap-2">
                  {score.toFix.map((p, i) => (
                    <li key={p.part} className="flex items-center gap-3 rounded-md border border-border px-3 py-2">
                      <span className="inline-flex size-6 items-center justify-center rounded-full bg-chip text-small-medium text-text-secondary tabular-nums">{format.number(i + 1)}</span>
                      <span className="min-w-0 flex-1 truncate text-body text-text">{p.fix?.label ?? t(`ads.editor.part.${p.part}` as MessageKey)}</span>
                      {p.fix ? (
                        <Button size="sm" variant="ghost" className="text-text-accent" onClick={() => onFix(p.fix as ScoreFix)} data-testid={`ads-editor-score-first-fix-${p.part}`}>
                          {t('ads.editor.fix')}
                        </Button>
                      ) : null}
                    </li>
                  ))}
                </ol>
              </section>
            ) : null}
          </div>
        ) : (
          <Skeleton className="h-40 w-full" />
        )}
      </SheetContent>
    </Sheet>
  );
}
