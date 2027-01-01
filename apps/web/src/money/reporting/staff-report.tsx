// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Notice, PageHeader, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import type { ReactNode } from 'react';
import { useToolQuery, type Query } from '../../api/api-context.tsx';
import { useMetric } from '../../api/metric-reads.ts';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { AdPeriodPicker, useAdPeriod } from '../../marketing/ads/campaigns-parts.tsx';
import { periodInput } from '../../marketing/figures.tsx';
import { usePeople } from '../../shared/people.tsx';
import type { ReportingSearch, ReportingSearchChange } from '../search.ts';
import { BreakdownChart, EmptyFigure, useFigureText, useRowLabel } from './charts.tsx';
import { hiddenByRole, type MetricResult } from './types.ts';

type Filter = NonNullable<ToolInput<'metrics.query'>['filter']>;

const COLUMNS = [
  { id: 'calls', metric: 'calls.count', by: 'userId', status: null },
  { id: 'answered', metric: 'calls.count', by: 'userId', status: 'answered' },
  { id: 'talk-time', metric: 'calls.talk-seconds', by: 'userId', status: null },
  { id: 'appointments', metric: 'calendars.bookings', by: 'userId', status: null },
  { id: 'showed', metric: 'calendars.bookings', by: 'userId', status: 'showed' },
  { id: 'show-rate', metric: 'calendars.show-rate', by: 'userId', status: null },
  { id: 'new-contacts', metric: 'contacts.new', by: 'ownerId', status: null },
  { id: 'won', metric: 'opportunities.won', by: 'ownerId', status: null },
  { id: 'won-revenue', metric: 'opportunities.won-revenue', by: 'ownerId', status: null },
] as const;

const SHOWN = [...COLUMNS, { id: 'reply-time' }] as const;

type Column = Pick<MetricResult, 'rows' | 'unit'>;

function repliesOf(report: ToolOutput<'conversations.response-report'>, nameOf: (userId: string) => string | undefined): Column {
  const people = report.byResponder.filter((r) => r.authorKind === 'user' && r.medianSeconds !== null);
  return { unit: 'seconds', rows: people.map((r) => ({ key: { userId: r.authorId }, names: { userId: nameOf(r.authorId) ?? '' }, value: r.medianSeconds, currency: null, byCurrency: [] })) };
}

const CHARTS = [
  { id: 'won-revenue', column: 8 },
  { id: 'appointments', column: 3 },
] as const;

const filterOf = (status: string | null): Filter | undefined => (status ? { field: 'status', op: 'is', value: status } : undefined);

const personOf = (key: Record<string, string | null>): string | null => key['userId'] ?? key['ownerId'] ?? null;

const hasValue = (row: MetricResult['rows'][number]) => Boolean(row.value) || row.byCurrency.some((m) => m.amountMicros);

export function StaffReport({ search, go }: { search: ReportingSearch; go: (next: ReportingSearchChange) => void }) {
  const { t } = useApp();
  const figure = useFigureText();
  const period = useAdPeriod(search);
  const span = periodInput({ from: period.from, to: period.to }, period.zone);
  const base = span ? { period: span, timeZone: period.zone } : null;
  const replies = useToolQuery('conversations.response-report', span && 'from' in span ? { from: span.from, to: span.to } : null);
  const { byId } = usePeople();
  const metrics = COLUMNS.map((column) => {
    const filter = filterOf(column.status);
    return useMetric(base ? { ...base, metric: column.metric, breakdowns: [column.by], ...(filter ? { filter } : {}) } : null);
  });
  const reads: readonly Query<unknown>[] = [...metrics, replies];
  const results: (Column | undefined)[] = [...metrics.map((q) => q.data as MetricResult | undefined), replies.data && repliesOf(replies.data, (id) => byId(id)?.name)];
  const failed = reads.find((q) => q.error && q.data === undefined && !hiddenByRole(q))?.error;
  const refused = SHOWN.filter((_, i) => hiddenByRole(reads[i]));
  const shown = SHOWN.map((column, i) => ({ column, i })).filter(({ i }) => !(reads[i]?.error && reads[i]?.data === undefined));
  const loading = shown.some(({ i }) => results[i] === undefined);
  const people: (string | null)[] = [];
  for (const { i } of shown) for (const row of results[i]?.rows ?? []) if (hasValue(row) && !people.includes(personOf(row.key))) people.push(personOf(row.key));
  const label = useRowLabel(null);
  const nameOf = (person: string | null) => {
    const row = results.flatMap((result) => result?.rows ?? []).find((r) => personOf(r.key) === person);
    const names = Object.values(row?.names ?? {});
    return label({ key: { userId: person }, ...(names[0] ? { names: { userId: names[0] } } : {}) });
  };
  const cell = (i: number, person: string | null) => {
    const result = results[i];
    if (result === undefined) return '';
    const match = result.rows.find((row) => personOf(row.key) === person);
    return match ? figure(match, result.unit) : '—';
  };

  return (
    <div className="flex min-h-full flex-col" data-testid="staff-report">
      <PageHeader title={t('money.command.staffReport')} actions={<AdPeriodPicker search={search} set={(change) => go({ period: change.period, from: change.from, to: change.to })} testId="staff-report-period" />} />
      <div className="flex flex-col gap-4 px-4 pb-6 md:px-6">
        {failed ? (
          <Notice
            tone="danger"
            title={t('money.staff.readError')}
            description={failed.message}
            action={
              <Button size="sm" onClick={() => reads.forEach((q) => void q.refresh())}>
                {t('records.retry')}
              </Button>
            }
            data-testid="staff-report-error"
          />
        ) : null}
        {refused.length ? (
          <p className="text-small text-text-muted" data-testid="staff-report-left-out">
            {t('money.staff.leftOut', { columns: refused.map((c) => t(`money.staff.col.${c.id}` as MessageKey)).join(', ') })}
          </p>
        ) : null}
        <Card title={t('money.staff.table')} data-testid="staff-report-table">
          {loading && people.length === 0 ? (
            <Skeleton className="m-4 h-24" />
          ) : shown.length === 0 ? null : people.length === 0 ? (
            <div className="p-4" data-testid="staff-report-empty">
              <EmptyFigure />
            </div>
          ) : (
            <div className="overflow-x-auto">
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>{t('money.staff.col.person')}</TableHead>
                    {shown.map(({ column }) => (
                      <TableHead key={column.id} className="h-auto whitespace-normal py-2 text-end">
                        {t(`money.staff.col.${column.id}` as MessageKey)}
                      </TableHead>
                    ))}
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {people.map((person) => (
                    <TableRow key={String(person)} data-testid="staff-report-row">
                      <TableCell className="max-w-56 truncate">{nameOf(person)}</TableCell>
                      {shown.map(({ column, i }) => (
                        <TableCell key={column.id} className="whitespace-nowrap text-end tabular-nums">
                          {cell(i, person)}
                        </TableCell>
                      ))}
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </div>
          )}
        </Card>
        <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
          {CHARTS.map((chart) => (
            <ChartCard key={chart.id} title={t(`money.staff.chart.${chart.id}` as MessageKey)} query={reads[chart.column]} testId={`staff-report-chart-${chart.id}`} />
          ))}
        </div>
      </div>
    </div>
  );
}

function ChartCard({ title, query, testId }: { title: string; query: Query<unknown> | undefined; testId: string }) {
  const result = query?.data as MetricResult | undefined;
  if (result === undefined && query?.error) return null;
  let body: ReactNode;
  if (result === undefined) body = <Skeleton className="h-40 w-full" />;
  else if (!result.rows.some(hasValue)) body = <EmptyFigure />;
  else body = <BreakdownChart result={result} caption={title} kind="bar" />;
  return (
    <Card title={title} className="min-h-64" data-testid={testId}>
      <div className="flex-1 p-4 pt-3">{body}</div>
    </Card>
  );
}
