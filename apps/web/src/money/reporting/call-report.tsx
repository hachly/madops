// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Icon, Notice, PageHeader, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { PhoneCall } from 'lucide-react';
import type { ReactNode } from 'react';
import { useToolQuery, type Query } from '../../api/api-context.tsx';
import { useMetric } from '../../api/metric-reads.ts';
import type { ToolInput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { AppLink } from '../../account/parts.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { AdPeriodPicker, useAdPeriod } from '../../marketing/ads/campaigns-parts.tsx';
import { periodInput } from '../../marketing/figures.tsx';
import type { ReportingSearch, ReportingSearchChange } from '../search.ts';
import { BreakdownChart, EmptyFigure, SeriesChart, useFigureText, useRowLabel } from './charts.tsx';
import type { MetricResult } from './types.ts';
import { MetricStat } from './widgets.tsx';

type Filter = NonNullable<ToolInput<'metrics.query'>['filter']>;
type Direction = 'inbound' | 'outbound';

const TAKES_DIRECTION: Readonly<Record<string, boolean>> = { 'calls.count': true, 'calls.talk-seconds': true, 'calls.answer-rate': false, 'calls.first-time-callers': false };

type Status = string | readonly string[] | null;

const TILES = [
  { id: 'calls', metric: 'calls.count', status: null, riseIsGood: true, inboundOnly: false },
  { id: 'answered', metric: 'calls.count', status: 'answered', riseIsGood: true, inboundOnly: false },
  { id: 'missed', metric: 'calls.count', status: 'missed', riseIsGood: false, inboundOnly: false },
  { id: 'voicemail', metric: 'calls.count', status: 'voicemail', riseIsGood: false, inboundOnly: false },
  { id: 'busy-failed', metric: 'calls.count', status: ['busy', 'failed'], riseIsGood: false, inboundOnly: false },
  { id: 'answer-rate', metric: 'calls.answer-rate', status: null, riseIsGood: true, inboundOnly: true },
  { id: 'first-time', metric: 'calls.first-time-callers', status: null, riseIsGood: true, inboundOnly: true },
  { id: 'talk-time', metric: 'calls.talk-seconds', status: null, riseIsGood: true, inboundOnly: false },
] as const satisfies readonly { id: string; metric: string; status: Status; riseIsGood: boolean; inboundOnly: boolean }[];

const COLUMNS = [
  { id: 'calls', metric: 'calls.count', status: null },
  { id: 'answered', metric: 'calls.count', status: 'answered' },
  { id: 'answer-rate', metric: 'calls.answer-rate', status: null },
  { id: 'first-time', metric: 'calls.first-time-callers', status: null },
  { id: 'talk-time', metric: 'calls.talk-seconds', status: null },
] as const;

type ColumnId = (typeof COLUMNS)[number]['id'];

const INBOUND_ONLY: ReadonlySet<ColumnId> = new Set(['answer-rate', 'first-time']);

const TABLES: readonly { id: string; breakdown: string; columns: readonly ColumnId[] }[] = [
  { id: 'source', breakdown: 'source', columns: ['calls', 'answered', 'answer-rate', 'first-time', 'talk-time'] },
  { id: 'staff', breakdown: 'userId', columns: ['calls', 'answered', 'answer-rate', 'talk-time'] },
  { id: 'number', breakdown: 'numberId', columns: ['calls', 'answered', 'answer-rate', 'first-time', 'talk-time'] },
];

const ALL = 'all';

function filterOf(metric: string, direction: Direction | undefined, number: string | undefined, status: Status): Filter | undefined {
  const parts: Filter[] = [];
  if (direction && TAKES_DIRECTION[metric]) parts.push({ field: 'direction', op: 'is', value: direction });
  if (number) parts.push({ field: 'numberId', op: 'is', value: number });
  if (typeof status === 'string') parts.push({ field: 'status', op: 'is', value: status });
  else if (status) parts.push({ any: status.map((value) => ({ field: 'status', op: 'is', value })) });
  if (parts.length === 0) return undefined;
  return parts.length === 1 ? parts[0] : { all: parts };
}

export function CallReport({ search, go }: { search: ReportingSearch; go: (next: ReportingSearchChange) => void }) {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const period = useAdPeriod(search);
  const numbers = useToolQuery('phone-numbers.list', {});
  const span = periodInput({ from: period.from, to: period.to }, period.zone);
  const base = span ? { period: span, timeZone: period.zone } : null;
  const { direction, number } = search;
  const tiles = TILES.map((tile) => {
    const filter = filterOf(tile.metric, direction, number, tile.status);
    return useMetric(base ? { ...base, metric: tile.metric, compare: 'previous-period', interval: 'day', ...(filter ? { filter } : {}) } : null, { immediate: tile === TILES[0] });
  });
  const statusFilter = filterOf('calls.count', direction, number, null);
  const byStatus = useMetric(base ? { ...base, metric: 'calls.count', breakdowns: ['status'], ...(statusFilter ? { filter: statusFilter } : {}) } : null);
  const reads: Query<unknown>[] = [...tiles, byStatus];
  const failed = reads.find((q) => q.error && q.data === undefined);
  const calls = tiles[0]?.data as MetricResult | undefined;

  return (
    <div className="flex min-h-full flex-col" data-testid="call-report">
      <PageHeader
        title={t('money.command.callReport')}
        actions={
          <>
            <AdPeriodPicker search={search} set={(change) => go({ period: change.period, from: change.from, to: change.to })} testId="call-report-period" />
            <Select value={direction ?? ALL} onValueChange={(v) => go({ direction: v === 'inbound' || v === 'outbound' ? v : undefined })}>
              <SelectTrigger className="w-40" aria-label={t('money.calls.direction')} data-testid="call-report-direction">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={ALL}>{t('money.calls.direction.all')}</SelectItem>
                <SelectItem value="inbound">{t('money.calls.direction.inbound')}</SelectItem>
                <SelectItem value="outbound">{t('money.calls.direction.outbound')}</SelectItem>
              </SelectContent>
            </Select>
            <Select value={number ?? ALL} onValueChange={(v) => go({ number: v === ALL ? undefined : v })}>
              <SelectTrigger className="w-48" aria-label={t('money.calls.number')} data-testid="call-report-number">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={ALL}>{t('money.calls.anyNumber')}</SelectItem>
                {(numbers.data?.numbers ?? [])
                  .filter((n) => n.abilities.includes('voice') || n.id === number)
                  .map((n) => (
                    <SelectItem key={n.id} value={n.id}>
                      {n.name || n.number}
                    </SelectItem>
                  ))}
              </SelectContent>
            </Select>
            {subAccountId ? (
              <Button asChild variant="ghost">
                <AppLink href={`/s/${subAccountId}/conversations/calls`} data-testid="call-report-log">
                  <Icon icon={PhoneCall} size="sm" />
                  {t('money.calls.log')}
                </AppLink>
              </Button>
            ) : null}
          </>
        }
      />
      <div className="flex flex-col gap-4 px-4 pb-6 md:px-6">
        {failed?.error ? (
          <Notice
            tone="danger"
            title={t('money.calls.readError')}
            description={failed.error.message}
            action={
              <Button size="sm" onClick={() => reads.forEach((q) => void q.refresh())}>
                {t('records.retry')}
              </Button>
            }
            data-testid="call-report-error"
          />
        ) : null}
        <section className="grid grid-cols-2 gap-3 lg:grid-cols-4" aria-label={t('money.calls.figures')} data-testid="call-report-figures">
          {TILES.map((tile, i) => (
            <MetricStat
              key={tile.id}
              label={t(`money.calls.tile.${tile.id}` as MessageKey)}
              result={(tiles[i]?.data as MetricResult | undefined) ?? null}
              riseIsGood={tile.riseIsGood}
              {...(tile.inboundOnly && direction !== 'inbound' ? { note: t('money.calls.inboundOnly') } : {})}
              testId={`call-report-${tile.id}`}
            />
          ))}
        </section>
        <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
          <Card title={t('money.calls.chart.byDay')} className="min-h-64" data-testid="call-report-chart-day">
            <div className="flex-1 p-4 pt-3">
              {calls === undefined ? (
                tiles[0]?.error ? null : <Skeleton className="h-40 w-full" />
              ) : calls.series.every((p) => !p.value) && !calls.total.value ? (
                <EmptyFigure />
              ) : (
                <SeriesChart result={calls} caption={t('money.calls.chart.byDay')} />
              )}
            </div>
          </Card>
          <ChartCard title={t('money.calls.chart.byStatus')} query={byStatus} testId="call-report-chart-status" />
        </div>
        {TABLES.map((table) => (
          <BreakdownTable key={table.id} id={table.id} breakdown={table.breakdown} columns={table.columns} base={base} direction={direction} number={number} />
        ))}
      </div>
    </div>
  );
}

function ChartCard({ title, query, testId }: { title: string; query: Query<unknown>; testId: string }) {
  const result = query.data as MetricResult | undefined;
  let body: ReactNode;
  if (result === undefined) body = query.error ? null : <Skeleton className="h-40 w-full" />;
  else if (result.rows.every((r) => !r.value)) body = <EmptyFigure />;
  else body = <BreakdownChart result={result} caption={title} kind="pie" />;
  return (
    <Card title={title} className="min-h-64" data-testid={testId}>
      <div className="flex-1 p-4 pt-3">{body}</div>
    </Card>
  );
}

type Base = { period: NonNullable<ReturnType<typeof periodInput>>; timeZone: string } | null;

function BreakdownTable({ id, breakdown, columns, base, direction, number }: { id: string; breakdown: string; columns: readonly ColumnId[]; base: Base; direction: Direction | undefined; number: string | undefined }) {
  const { t } = useApp();
  const figure = useFigureText();
  const reads = COLUMNS.map((column) => {
    const shown = columns.includes(column.id) && !(direction === 'outbound' && INBOUND_ONLY.has(column.id));
    const filter = filterOf(column.metric, direction, number, column.status);
    return useMetric(base && shown ? { ...base, metric: column.metric, breakdowns: [breakdown], ...(filter ? { filter } : {}) } : null);
  });
  const results = reads.map((q) => q.data as MetricResult | undefined);
  const calls = results[0];
  const label = useRowLabel(calls ?? null);
  const shownColumns = COLUMNS.filter((c) => columns.includes(c.id) && !(direction === 'outbound' && INBOUND_ONLY.has(c.id)));
  const keyOf = (key: Record<string, string | null>) => key[breakdown] ?? null;
  const rows = (calls?.rows ?? []).filter((r) => r.value);
  return (
    <Card title={t(`money.calls.table.${id}` as MessageKey)} data-testid={`call-report-table-${id}`}>
      {calls === undefined ? (
        reads[0]?.error ? null : <Skeleton className="m-4 h-24" />
      ) : rows.length === 0 ? (
        <div className="p-4">
          <EmptyFigure />
        </div>
      ) : (
        <div className="overflow-x-auto">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t(`money.calls.col.${id}` as MessageKey)}</TableHead>
                {shownColumns.map((c) => (
                  <TableHead key={c.id} className="text-end">
                    {t(`money.calls.tile.${c.id}` as MessageKey)}
                  </TableHead>
                ))}
              </TableRow>
            </TableHeader>
            <TableBody>
              {rows.map((row) => (
                <TableRow key={String(keyOf(row.key))} data-testid={`call-report-row-${id}`}>
                  <TableCell className="max-w-64 truncate">{label(row.key)}</TableCell>
                  {shownColumns.map((c) => {
                    const result = results[COLUMNS.findIndex((x) => x.id === c.id)];
                    const match = result?.rows.find((r) => keyOf(r.key) === keyOf(row.key));
                    return (
                      <TableCell key={c.id} className="whitespace-nowrap text-end tabular-nums">
                        {result === undefined ? '' : match ? figure(match, result.unit) : '—'}
                      </TableCell>
                    );
                  })}
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      )}
    </Card>
  );
}
