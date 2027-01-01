// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Card, cn, Mono, Notice, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { BreakdownChart, ChangePill, EmptyFigure, Heatmap, KpiTile, Leaderboard, SeriesChart, useFigureText, useMetricValue, vsKey } from './charts.tsx';
import { isLive, LiveWidget } from './live-lists.tsx';
import { shownComparison, type DashboardFigure, type MetricResult, type Widget } from './types.ts';

const SPAN: Record<number, string> = {
  1: 'lg:col-span-1',
  2: 'lg:col-span-2',
  3: 'md:col-span-3 lg:col-span-3',
  4: 'md:col-span-3 lg:col-span-4',
  5: 'md:col-span-3 lg:col-span-5',
  6: 'md:col-span-6 lg:col-span-6',
  7: 'md:col-span-6 lg:col-span-7',
  8: 'md:col-span-6 lg:col-span-8',
  9: 'md:col-span-6 lg:col-span-9',
  10: 'md:col-span-6 lg:col-span-10',
  11: 'md:col-span-6 lg:col-span-11',
  12: 'md:col-span-6 lg:col-span-12',
};

export function MetricStat({ label, note, result, riseIsGood, testId }: { label: string; note?: string; result: MetricResult | null; riseIsGood: boolean; testId?: string }) {
  return (
    <div data-testid={testId} className="h-full">
      <KpiTile label={label} result={result} riseIsGood={riseIsGood} loading={result === null} {...(note ? { note } : {})} />
    </div>
  );
}

const isEmpty = (result: MetricResult) => !result.total.value && result.total.byCurrency.every((m) => !m.amountMicros) && result.rows.every((r) => !r.value) && result.series.every((p) => !p.value);

function TrendHead({ result, riseIsGood }: { result: MetricResult; riseIsGood: boolean }) {
  const { t } = useApp();
  const figure = useFigureText();
  const previous = shownComparison(result);
  return (
    <div className="flex flex-wrap items-baseline gap-x-3 gap-y-1 pb-2">
      <span className="text-title-sm text-text tabular-nums" data-testid="trend-total">
        {figure(result.total, result.unit)}
      </span>
      {previous ? (
        <span className="flex items-center gap-2 text-small text-text-muted">
          <ChangePill change={previous.change} trend={previous.trend} riseIsGood={riseIsGood} testId="trend-change" />
          <span className="tabular-nums">{t(vsKey(previous), { value: figure(previous.total, result.unit) })}</span>
        </span>
      ) : null}
    </div>
  );
}

function ImageWidget({ fileId, alt }: { fileId: string; alt: string }) {
  const found = useToolQuery('media.files.get', { id: fileId });
  return found.data ? <img src={found.data.link.url} alt={alt} className="max-h-64 w-full rounded-sm object-contain" /> : null;
}

export function spanOf(widget: Widget): string {
  return SPAN[Math.min(12, Math.max(1, widget.layout.w))] ?? SPAN[6] ?? '';
}

export function useMetricTitle(): (widget: Widget) => string {
  const { t } = useApp();
  const metrics = useToolQuery('metrics.list', {});
  return (widget) => widget.title ?? (metrics.data?.metrics.find((m) => m.key === widget.metric)?.name ?? (metrics.data && widget.metric ? t('money.report.goneMetric') : ''));
}

export function WidgetCard({ widget, figure, fill = false }: { widget: Widget; figure: DashboardFigure | null; fill?: boolean }) {
  const { t, format } = useApp();
  const show = useMetricValue();
  const span = fill ? 'h-full' : spanOf(widget);
  const named = useMetricTitle()(widget);
  const result = figure?.result ?? null;
  const by = result?.dateName ? t('money.metric.byDate', { date: result.dateName }) : result?.dateBy === 'booked' ? t('money.metric.byDayBooked') : '';
  const title = by && !named.toLowerCase().includes(by.toLowerCase()) ? `${named}, ${by}` : named;
  const problem = figure && (figure.state === 'broken' || figure.state === 'missing-metric') ? <Notice tone="warning" title={t('money.report.broken')} description={figure.problem ?? ''} /> : null;

  const words = { ownerId: t('money.report.owner'), source: t('money.report.source'), calendarId: t('money.report.calendar') };
  const notFiltered = figure?.ignored?.length ? t('money.report.notFiltered', { filters: figure.ignored.map((f) => words[f]).join(', ') }) : null;

  if (isLive(widget.type)) return <LiveWidget widget={widget} type={widget.type} className={fill ? 'h-full' : cn('min-h-64', span)} />;
  if (widget.type === 'heading')
    return (
      <h2 className={cn('col-span-full pt-2 text-title-sm text-text', span)} data-testid="widget-heading">
        {widget.text ?? widget.title}
      </h2>
    );
  if (widget.type === 'number')
    return <div className={span}>{problem ?? <MetricStat label={title} result={result} riseIsGood={widget.riseIsGood} testId={`widget-${widget.id}`} {...(notFiltered ? { note: notFiltered } : {})} />}</div>;

  let body = problem;
  if (!body) {
    if (widget.type === 'text') body = <p className="whitespace-pre-wrap text-body text-text-secondary">{widget.text}</p>;
    else if (widget.type === 'image' && widget.imageFileId) body = <ImageWidget fileId={widget.imageFileId} alt={title} />;
    else if (widget.type === 'embed' && figure?.embed) body = <iframe title={title} src={figure.embed.src} sandbox={figure.embed.sandbox} className="block h-full min-h-64 w-full rounded-sm border border-border" />;
    else if (!result) body = null;
    else if (isEmpty(result)) body = <EmptyFigure />;
    else if (widget.type === 'table' && result.rows.length) body = <Leaderboard result={result} caption={title} />;
    else if (widget.type === 'table')
      body = (
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>{t('money.report.date')}</TableHead>
              <TableHead className="text-end">{t('money.report.value')}</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {result.series.map((r) => (
              <TableRow key={r.date}>
                <TableCell>{format.calendarDate(new Date(`${r.date}T12:00:00Z`))}</TableCell>
                <TableCell className="text-end">
                  <Mono>{show(r.value, result.unit, result.total.currency)}</Mono>
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      );
    else if (widget.type === 'heatmap' && result.rows.length) body = <Heatmap result={result} caption={title} />;
    else if ((widget.type === 'bar' || widget.type === 'pie' || widget.type === 'funnel') && result.rows.length) body = <BreakdownChart result={result} caption={title} kind={widget.type} />;
    else if (widget.breakdowns.length > 0 && widget.type !== 'line') body = <EmptyFigure />;
    else
      body = (
        <div className="flex h-full flex-col">
          <TrendHead result={result} riseIsGood={widget.riseIsGood} />
          <SeriesChart result={result} caption={title} kind={widget.type === 'bar' ? 'bar' : 'line'} riseIsGood={widget.riseIsGood} />
        </div>
      );
  }
  return (
    <Card title={result?.note ? <span title={result.note}>{title}</span> : title} className={fill ? 'h-full' : cn('min-h-64', span)} data-testid={`widget-${widget.id}`} data-type={widget.type}>
      <div className={cn('flex-1 p-4 pt-3', fill && 'min-h-0 overflow-y-auto scrollbar-quiet')}>
        {body}
        {notFiltered ? <p className="pt-2 text-small text-text-muted">{notFiltered}</p> : null}
        {result && result.gaps.length ? <p className="pt-2 text-small text-text-muted">{t('money.report.gaps', { reason: result.gaps[0]?.reason ?? '' })}</p> : null}
        {result && !result.exact ? <p className="pt-1 text-small text-text-muted">{t('money.report.approximate')}</p> : null}
      </div>
    </Card>
  );
}
