// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { microsToDecimal } from '../../i18n/format.ts';
import { useApp } from '../../app-context.tsx';
import { useFigureText as useMetricText } from '../../money/reporting/charts.tsx';
import { MetricStat } from '../../money/reporting/widgets.tsx';
import { periodInput, useMetrics, type MetricResult } from '../figures.tsx';
import { metricsInput, type AdFilter, type AdPeriod } from './campaigns-parts.tsx';
import type { StatColumn } from './statistics-table.tsx';

const SALES = [
  { key: 'revenue', label: 'ads.campaigns.figure.revenue', metric: 'ads.revenue', riseIsGood: true },
  { key: 'roi', label: 'ads.campaigns.figure.roi', metric: 'ads.roi', riseIsGood: true },
  { key: 'sales', label: 'ads.campaigns.figure.sales', metric: 'ads.sales', riseIsGood: true },
  { key: 'costPerSale', label: 'ads.campaigns.figure.costPerSale', metric: 'ads.cost-per-sale', riseIsGood: false },
] as const;
const METRICS = SALES.map((s) => s.metric);

type Row = MetricResult['rows'][number];

const noBuyerOfItsOwn = (buyers: number | null | undefined, revenue: number | null | undefined) => !buyers && (revenue ?? 0) > 0;

function saleCell(row: Row | undefined, unit: MetricResult['unit']): string {
  if (!row || row.value === null) return '';
  if (unit === 'money') return microsToDecimal(Math.round(row.value));
  if (unit === 'ratio') return String(Math.round(row.value * 1000) / 10);
  return String(row.value);
}

export function useSaleColumns<R extends { id: string; currency: string }>(period: AdPeriod, filter: AdFilter | undefined): StatColumn<R>[] {
  const { t } = useApp();
  const text = useMetricText();
  const span = periodInput({ from: period.from, to: period.to }, period.zone);
  const reads = useMetrics(METRICS, span ? { period: span, timeZone: period.zone, breakdowns: ['adCampaignId'], ...(filter ? { filter } : {}) } : null);
  return SALES.flatMap((sale, i): StatColumn<R>[] => {
    const result = reads[i]?.data;
    if (!result) return [];
    const rows = new Map(result.rows.map((r) => [r.key['adCampaignId'] ?? '', r]));
    const nothing = (r: R): Row | undefined => (sale.key === 'sales' || sale.key === 'revenue' ? { key: {}, value: 0, currency: r.currency, byCurrency: [] } : undefined);
    const rowOf = (r: R) => rows.get(r.id) ?? nothing(r);
    return [
      {
        key: sale.key,
        label: t(sale.label),
        numeric: true,
        cell: (r) => {
          const row = rowOf(r);
          const revenue = sale.key === 'sales' ? reads[0]?.data?.rows.find((x) => x.key['adCampaignId'] === r.id) : undefined;
          return (
            <span data-testid={`ads-sale-${sale.key}`}>
              {row ? text(row, result.unit) : '—'}
              {revenue && noBuyerOfItsOwn(row?.value, revenue.value) ? <span className="block text-small text-text-muted">{t('ads.campaigns.figure.buyerCounted')}</span> : null}
            </span>
          );
        },
        csv: (r) => saleCell(rowOf(r), result.unit),
      },
    ];
  });
}

export function SaleTiles({ period, campaignId, testId }: { period: AdPeriod; campaignId: string; testId: string }) {
  const { t } = useApp();
  const reads = useMetrics(METRICS, metricsInput(period, { field: 'adCampaignId', op: 'is', value: campaignId }));
  const shown = SALES.flatMap((sale, i) => {
    const result = reads[i]?.data;
    return result ? [{ ...sale, result }] : [];
  });
  if (shown.length === 0) return null;
  return (
    <section className="grid grid-cols-2 gap-3 lg:grid-cols-4" aria-label={t('ads.statistics.sales')} data-testid={testId}>
      {shown.map((s) => (
        <MetricStat key={s.metric} label={t(s.label)} result={s.result} riseIsGood={s.riseIsGood} testId={`ads-statistics-${s.key}`} {...(s.key === 'sales' && noBuyerOfItsOwn(s.result.total.value, reads[0]?.data?.total.value) ? { note: t('ads.campaigns.figure.buyerCounted') } : {})} />
      ))}
    </section>
  );
}
