// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Notice, Skeleton } from '@mados/ui';
import type { ReactNode } from 'react';
import type { Query } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { ChangePill, EmptyFigure, SeriesChart, useFigureText as useMetricText } from '../../money/reporting/charts.tsx';
import { MetricStat } from '../../money/reporting/widgets.tsx';
import { useMetrics, type MetricResult } from '../figures.tsx';
import { metricsInput, type AdFilter, type AdPeriod } from './campaigns-parts.tsx';

const TILES = [
  { metric: 'ads.spend', label: 'ads.statistics.spend', riseIsGood: false, testId: 'spend' },
  { metric: 'ads.impressions', label: 'ads.statistics.impressions', riseIsGood: true, testId: 'impressions' },
  { metric: 'ads.clicks', label: 'ads.statistics.clicks', riseIsGood: true, testId: 'clicks' },
  { metric: 'ads.results', label: 'ads.statistics.results', riseIsGood: true, testId: 'results' },
  { metric: 'ads.cpc', label: 'ads.statistics.cpc', riseIsGood: false, testId: 'cpc' },
  { metric: 'ads.cost-per-result', label: 'ads.statistics.costPerResult', riseIsGood: false, testId: 'cost-per-result' },
  { metric: 'ads.cpm', label: 'ads.statistics.cpm', riseIsGood: false, testId: 'cpm' },
  { metric: 'ads.ctr', label: 'ads.statistics.ctr', riseIsGood: true, testId: 'ctr' },
] as const;

const CHARTS = [
  { metric: 'ads.impressions', title: 'ads.statistics.chart.impressions', testId: 'impressions' },
  { metric: 'ads.clicks', title: 'ads.statistics.chart.clicks', testId: 'clicks' },
  { metric: 'ads.conversions', title: 'ads.statistics.chart.conversions', testId: 'conversions' },
] as const;

export const SUMMARY_METRICS: readonly string[] = TILES.map((tile) => tile.metric);

export const PAGE_METRICS: readonly string[] = [...new Set([...SUMMARY_METRICS, ...CHARTS.map((chart) => chart.metric)])];

export type AdReads = ReadonlyMap<string, Query<MetricResult>>;

export function useAdMetrics(metrics: readonly string[], period: AdPeriod, filter: AdFilter | undefined): AdReads {
  const queries = useMetrics(metrics, metricsInput(period, filter));
  return new Map(metrics.flatMap((metric, i) => {
    const query = queries[i];
    return query ? [[metric, query] as const] : [];
  }));
}

export function AdSummary({ reads, testId }: { reads: AdReads; testId: string }) {
  const { t } = useApp();
  const failed = TILES.flatMap((tile) => {
    const query = reads.get(tile.metric);
    return query && query.error && query.data === undefined ? [query] : [];
  });
  const problem = failed[0]?.error;
  if (problem)
    return (
      <Notice
        tone="danger"
        title={t('ads.statistics.readError')}
        description={problem.message}
        action={
          <Button size="sm" onClick={() => failed.forEach((query) => void query.refresh())}>
            {t('records.retry')}
          </Button>
        }
        data-testid={`${testId}-error`}
      />
    );
  return (
    <section className="grid grid-cols-2 gap-3 lg:grid-cols-4" aria-label={t('ads.statistics.summary')} data-testid={testId}>
      {TILES.map((tile) => (
        <MetricStat key={tile.metric} label={t(tile.label)} result={reads.get(tile.metric)?.data ?? null} riseIsGood={tile.riseIsGood} testId={`ads-statistics-${tile.testId}`} />
      ))}
    </section>
  );
}

export function AdTrends({ reads }: { reads: AdReads }) {
  const { t } = useApp();
  return (
    <div className="grid grid-cols-1 gap-4 lg:grid-cols-3">
      {CHARTS.map((chart) => (
        <TrendCard key={chart.metric} title={t(chart.title)} query={reads.get(chart.metric)} testId={chart.testId} />
      ))}
    </div>
  );
}

const isEmpty = (result: MetricResult) => !result.total.value && result.total.byCurrency.every((m) => !m.amountMicros) && result.series.every((p) => !p.value);

function TrendCard({ title, query, testId }: { title: string; query: Query<MetricResult> | undefined; testId: string }) {
  const { t } = useApp();
  const figure = useMetricText();
  const result = query?.data;
  const problem = result === undefined ? query?.error : null;
  let body: ReactNode;
  if (query && problem)
    body = (
      <Notice
        tone="danger"
        title={t('ads.statistics.chartError')}
        description={problem.message}
        action={
          <Button size="sm" onClick={() => void query.refresh()}>
            {t('records.retry')}
          </Button>
        }
      />
    );
  else if (result === undefined) body = <Skeleton className="h-52 w-full" />;
  else if (isEmpty(result)) body = <EmptyFigure />;
  else
    body = (
      <div className="flex h-full flex-col">
        <div className="flex flex-wrap items-baseline gap-x-3 gap-y-1 pb-2">
          <span className="text-title-sm text-text tabular-nums" data-testid={`ads-chart-${testId}-total`}>
            {figure(result.total, result.unit)}
          </span>
          {result.previous ? (
            <span className="flex items-center gap-2 text-small text-text-muted">
              <ChangePill change={result.previous.change} trend={result.previous.trend} riseIsGood />
              <span className="tabular-nums">{t('ads.statistics.vsBefore', { value: figure(result.previous.total, result.unit) })}</span>
            </span>
          ) : null}
        </div>
        <SeriesChart result={result} caption={title} riseIsGood />
      </div>
    );
  return (
    <Card title={title} className="min-h-64" data-testid={`ads-chart-${testId}`}>
      <div className="flex-1 p-4 pt-3">
        {body}
        {result?.gaps.length ? <p className="pt-2 text-small text-text-muted">{t('ads.statistics.gaps', { reason: result.gaps[0]?.reason ?? '' })}</p> : null}
      </div>
    </Card>
  );
}
