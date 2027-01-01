// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Card, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Stat, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { useState } from 'react';
import { addDays, type LocalDate } from '@mados/shared/local-time';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { Pipeline } from '../opportunities/shared.tsx';
import { useBusinessToday } from '../shared/business-zone.ts';

const PERIODS = ['all', '30', '90', 'year'] as const;
type Period = (typeof PERIODS)[number];

function rangeOf(period: Period, today: LocalDate): { from?: string } {
  if (period === 'all') return {};
  if (period === 'year') return { from: `${today.slice(0, 4)}-01-01` };
  return { from: addDays(today, -Number(period)) };
}

export function PipelineReport({ pipeline }: { pipeline: Pipeline }) {
  const { t, format, prefs } = useApp();
  const share = new Intl.NumberFormat(prefs.locale, { style: 'percent', maximumFractionDigits: 1 });
  const [period, setPeriod] = useState<Period>('all');
  const report = useToolQuery('opportunities.report', { pipelineId: pipeline.id, ...rangeOf(period, useBusinessToday()) });
  const data = report.data;
  const percent = (n: number | null) => (n === null ? '—' : share.format(n));
  const stageName = new Map(pipeline.stages.map((s) => [s.id, s.name]));

  return (
    <div className="flex flex-col gap-4" data-testid="pipeline-report">
      <div className="flex items-center justify-end">
        <Select value={period} onValueChange={(next) => setPeriod(next as Period)}>
          <SelectTrigger className="w-48" aria-label={t('opportunities.report.period')} data-testid="report-period">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {PERIODS.map((p) => (
              <SelectItem key={p} value={p}>
                {t(`opportunities.report.period.${p}`)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>
      <div className="grid grid-cols-2 gap-3 lg:grid-cols-4">
        <Stat label={t('opportunities.report.winRate')} value={data ? percent(data.winRate) : ''} hint={data?.closed ? t('opportunities.report.closedHint', { won: format.number(data.closed.won), lost: format.number(data.closed.lost) }) : ''} loading={!data} />
        <Stat label={t('opportunities.report.averageWon')} value={data ? (data.averageWon ? format.micros(data.averageWon.amountMicros, data.averageWon.currency) : '—') : ''} loading={!data} />
        <Stat label={t('opportunities.report.daysToWin')} value={data ? (data.averageDaysToWin === null ? '—' : format.number(data.averageDaysToWin)) : ''} loading={!data} />
        <Stat label={t('opportunities.report.added')} value={data ? format.number(data.total) : ''} hint={data ? t('opportunities.report.addedHint', { open: format.number(data.statuses.open) }) : ''} loading={!data} />
      </div>
      <Card title={t('opportunities.report.byStage')} data-testid="report-stages">
        {data ? (
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t('records.opportunity.field.stage')}</TableHead>
                <TableHead className="text-end">{t('opportunities.report.reached')}</TableHead>
                <TableHead className="text-end">{t('opportunities.report.movedOn')}</TableHead>
                <TableHead className="text-end">{t('opportunities.report.conversion')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {data.stages.map((s) => (
                <TableRow key={s.stageId} data-testid="report-stage">
                  <TableCell>{stageName.get(s.stageId) ?? ''}</TableCell>
                  <TableCell className="text-end tabular-nums">{format.number(s.reached)}</TableCell>
                  <TableCell className="text-end tabular-nums">{format.number(s.movedOn)}</TableCell>
                  <TableCell className="text-end tabular-nums">{s.reached ? share.format(s.movedOn / s.reached) : '—'}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        ) : (
          <div className="p-4">
            <Skeleton className="w-1/2" />
          </div>
        )}
      </Card>
      <Card title={t('opportunities.report.lostReasons')} data-testid="report-lost">
        {data && data.lostReasons.length ? (
          <Table>
            <TableBody>
              {data.lostReasons.map((r) => (
                <TableRow key={r.reason ?? ''} data-testid="report-lost-reason">
                  <TableCell>{r.reason ?? t('opportunities.lost.noReason')}</TableCell>
                  <TableCell className="text-end tabular-nums">{format.number(r.count)}</TableCell>
                  <TableCell className="text-end tabular-nums" dir="ltr">
                    {format.micros(r.value.amountMicros, r.value.currency)}
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        ) : (
          <p className="p-4 text-body text-text-muted">{data ? t(data.closed ? 'opportunities.report.noneLost' : 'opportunities.forecast.datesHidden') : ''}</p>
        )}
      </Card>
    </div>
  );
}
