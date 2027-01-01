// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Notice, PageHeader, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import type { ReactNode } from 'react';
import type { Query } from '../../api/api-context.tsx';
import { useMetric } from '../../api/metric-reads.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { AdPeriodPicker, useAdPeriod } from '../../marketing/ads/campaigns-parts.tsx';
import { periodInput } from '../../marketing/figures.tsx';
import type { ReportingSearch, ReportingSearchChange } from '../search.ts';
import { BreakdownChart, EmptyFigure, useFigureText, useRowLabel } from './charts.tsx';
import { hiddenByRole, intervalOf, type MetricResult } from './types.ts';
import { MetricStat } from './widgets.tsx';

const TILES = [
  { id: 'new-contacts', metric: 'contacts.new', riseIsGood: true },
  { id: 'sales', metric: 'payments.net', riseIsGood: true },
  { id: 'won-revenue', metric: 'opportunities.won-revenue', riseIsGood: true },
  { id: 'won', metric: 'opportunities.won', riseIsGood: true },
  { id: 'win-rate', metric: 'opportunities.win-rate', riseIsGood: true },
] as const;

const BY_SOURCE = [
  { id: 'new-contacts', metric: 'contacts.new', kind: 'pie' },
  { id: 'sales', metric: 'payments.net', kind: 'bar' },
  { id: 'won-revenue', metric: 'opportunities.won-revenue', kind: 'bar' },
] as const;

type Model = 'first' | 'latest';

export function AttributionReport({ search, go }: { search: ReportingSearch; go: (next: ReportingSearchChange) => void }) {
  const { t } = useApp();
  const period = useAdPeriod(search);
  const model: Model = search.model === 'latest' ? 'latest' : 'first';
  const span = periodInput({ from: period.from, to: period.to }, period.zone);
  const base = span ? { period: span, timeZone: period.zone } : null;
  const compare = search.compare ?? 'previous-period';
  const interval = span && 'from' in span ? intervalOf(span) : 'day';
  const tiles = TILES.map((tile) => useMetric(base ? { ...base, metric: tile.metric, compare, interval } : null, { immediate: tile === TILES[0] }));
  const bySource = BY_SOURCE.map((part) => useMetric(base ? { ...base, metric: part.metric, breakdowns: ['source'], model } : null));
  const byCampaign = useMetric(base ? { ...base, metric: 'contacts.new', breakdowns: ['utmSource', 'utmCampaign'] } : null);
  const salesByCampaign = useMetric(base ? { ...base, metric: 'payments.net', breakdowns: ['utmSource', 'utmCampaign'] } : null);
  const reads: Query<unknown>[] = [...tiles, ...bySource, byCampaign, salesByCampaign];
  const failed = reads.find((q) => q.error && q.data === undefined && !hiddenByRole(q));
  const refused = reads.find(hiddenByRole)?.error;

  return (
    <div className="flex min-h-full flex-col" data-testid="attribution-report">
      <PageHeader
        title={t('money.command.attributionReport')}
        actions={
          <>
            <AdPeriodPicker
              search={search}
              set={(change) => go({ period: change.period, from: change.from, to: change.to })}
              compare={{ value: compare, onChange: (c) => go({ compare: c === 'previous-year' ? c : undefined }) }}
              testId="attribution-report-period"
            />
            <Select value={model} onValueChange={(v) => go({ model: v === 'latest' ? 'latest' : undefined })}>
              <SelectTrigger className="w-44" aria-label={t('money.attribution.model')} data-testid="attribution-report-model">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="first">{t('money.attribution.model.first')}</SelectItem>
                <SelectItem value="latest">{t('money.attribution.model.latest')}</SelectItem>
              </SelectContent>
            </Select>
          </>
        }
      />
      <div className="flex flex-col gap-4 px-4 pb-6 md:px-6">
        <p className="text-body text-text-muted" data-testid="attribution-report-about">
          {t(`money.attribution.model.${model}.about` as MessageKey)}
        </p>
        {failed?.error ? (
          <Notice
            tone="danger"
            title={t('money.attribution.readError')}
            description={failed.error.message}
            action={
              <Button size="sm" onClick={() => reads.forEach((q) => void q.refresh())}>
                {t('records.retry')}
              </Button>
            }
            data-testid="attribution-report-error"
          />
        ) : refused ? (
          <Notice tone="info" title={refused.code === 'forbidden' ? refused.message : t('approvals.hidden')} data-testid="read-no-access" />
        ) : null}
        <section className="grid grid-cols-2 gap-3 lg:grid-cols-5" aria-label={t('money.attribution.figures')} data-testid="attribution-report-figures">
          {TILES.map((tile, i) => hiddenByRole(tiles[i]) ? null : (
            <MetricStat key={tile.id} label={t(`money.attribution.tile.${tile.id}` as MessageKey)} result={(tiles[i]?.data as MetricResult | undefined) ?? null} riseIsGood={tile.riseIsGood} testId={`attribution-report-${tile.id}`} />
          ))}
        </section>
        <div className="grid grid-cols-1 gap-4 lg:grid-cols-3">
          {BY_SOURCE.map((part, i) => (
            <ChartCard key={part.id} title={t(`money.attribution.chart.${part.id}` as MessageKey)} query={bySource[i]} kind={part.kind} testId={`attribution-report-chart-${part.id}`} />
          ))}
        </div>
        <SourceTable queries={bySource} />
        <CampaignTable contacts={byCampaign} sales={salesByCampaign} />
      </div>
    </div>
  );
}

function ChartCard({ title, query, kind, testId }: { title: string; query: Query<unknown> | undefined; kind: 'bar' | 'pie'; testId: string }) {
  if (hiddenByRole(query)) return null;
  const result = query?.data as MetricResult | undefined;
  let body: ReactNode;
  if (result === undefined) body = query?.error ? null : <Skeleton className="h-40 w-full" />;
  else if (result.rows.every((r) => !r.value && r.byCurrency.every((m) => !m.amountMicros))) body = <EmptyFigure />;
  else body = <BreakdownChart result={result} caption={title} kind={kind} />;
  return (
    <Card title={title} className="min-h-64" data-testid={testId}>
      <div className="flex-1 p-4 pt-3">{body}</div>
    </Card>
  );
}

type Row = MetricResult['rows'][number];

const hasValue = (row: Row) => Boolean(row.value) || row.byCurrency.some((m) => m.amountMicros);

function SourceTable({ queries }: { queries: Query<unknown>[] }) {
  const { t } = useApp();
  const figure = useFigureText();
  const results = queries.map((q) => q.data as MetricResult | undefined);
  const label = useRowLabel(results.find((r) => r !== undefined) ?? null);
  const sources = [...new Set(results.flatMap((r) => (r?.rows ?? []).filter(hasValue).map((row) => row.key['source'] ?? null)))];
  return (
    <Card title={t('money.attribution.table.source')} data-testid="attribution-report-table-source">
      {results.every((r) => r === undefined) ? (
        queries.every((q) => q.error) ? null : <Skeleton className="m-4 h-24" />
      ) : sources.length === 0 ? (
        <div className="p-4">
          <EmptyFigure />
        </div>
      ) : (
        <div className="overflow-x-auto">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t('money.attribution.col.source')}</TableHead>
                {BY_SOURCE.map((part, i) => hiddenByRole(queries[i]) ? null : (
                  <TableHead key={part.id} className="text-end">
                    {t(`money.attribution.tile.${part.id}` as MessageKey)}
                  </TableHead>
                ))}
              </TableRow>
            </TableHeader>
            <TableBody>
              {sources.map((source) => (
                <TableRow key={String(source)} data-testid="attribution-report-row-source">
                  <TableCell className="max-w-64 truncate">{label({ key: { source } })}</TableCell>
                  {results.map((result, i) => {
                    if (hiddenByRole(queries[i])) return null;
                    const row = result?.rows.find((r) => (r.key['source'] ?? null) === source);
                    return (
                      <TableCell key={BY_SOURCE[i]?.id} className="whitespace-nowrap text-end tabular-nums">
                        {result === undefined ? '' : row ? figure(row, result.unit) : '—'}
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

const campaignOf = (row: Row) => JSON.stringify([row.key['utmSource'] ?? null, row.key['utmCampaign'] ?? null]);

function CampaignTable({ contacts, sales }: { contacts: Query<unknown>; sales: Query<unknown> }) {
  const { t, format } = useApp();
  const figure = useFigureText();
  const made = contacts.data as MetricResult | undefined;
  const sold = sales.data as MetricResult | undefined;
  const label = useRowLabel(made ?? sold ?? null);
  const rows = new Map([...(sold?.rows ?? []), ...(made?.rows ?? [])].filter((row) => hasValue(row) && (row.key['utmSource'] != null || row.key['utmCampaign'] != null)).map((row) => [campaignOf(row), row]));
  return (
    <Card title={t('money.attribution.table.campaign')} data-testid="attribution-report-table-campaign">
      {made === undefined && sold === undefined ? (
        contacts.error && sales.error ? null : <Skeleton className="m-4 h-24" />
      ) : rows.size === 0 ? (
        <div className="p-4" data-testid="attribution-report-no-campaign">
          <EmptyFigure />
        </div>
      ) : (
        <div className="overflow-x-auto">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t('money.attribution.col.utmSource')}</TableHead>
                <TableHead>{t('money.attribution.col.utmCampaign')}</TableHead>
                {hiddenByRole(contacts) ? null : <TableHead className="text-end">{t('money.attribution.tile.new-contacts')}</TableHead>}
                {hiddenByRole(sales) ? null : <TableHead className="text-end">{t('money.attribution.tile.sales')}</TableHead>}
              </TableRow>
            </TableHeader>
            <TableBody>
              {[...rows].map(([campaign, row]) => {
                const paid = sold?.rows.find((r) => campaignOf(r) === campaign);
                return (
                  <TableRow key={campaign} data-testid="attribution-report-row-campaign">
                    <TableCell className="max-w-48 truncate">{label({ key: { utmSource: row.key['utmSource'] ?? null } })}</TableCell>
                    <TableCell className="max-w-64 truncate">{label({ key: { utmCampaign: row.key['utmCampaign'] ?? null } })}</TableCell>
                    {hiddenByRole(contacts) ? null : <TableCell className="whitespace-nowrap text-end tabular-nums">{format.number(made?.rows.find((r) => campaignOf(r) === campaign)?.value ?? 0)}</TableCell>}
                    {hiddenByRole(sales) ? null : <TableCell className="whitespace-nowrap text-end tabular-nums">{paid && sold ? figure(paid, sold.unit) : '—'}</TableCell>}
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        </div>
      )}
    </Card>
  );
}
