// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, EmptyState, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { useNavigate, useParams } from '@tanstack/react-router';
import { Mail } from 'lucide-react';
import { useMemo, useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { SeriesChart, StackedBars, useMetricValue } from '../money/reporting/charts.tsx';
import type { MetricResult, Unit } from '../money/reporting/types.ts';
import { MetricStat } from '../money/reporting/widgets.tsx';
import { useZone } from './common.tsx';
import { PeriodPicker, type PeriodChoice } from './figures.tsx';

type Stats = ToolOutput<'email-campaigns.statistics.get'>;
type Kind = Stats['kinds'][number]['kind'];
type Measure = keyof Stats['totals'];

const KINDS: readonly Kind[] = ['campaign', 'ab-test', 'rss', 'workflow', 'bulk'];
const PRESETS = ['last-7-days', 'last-30-days', 'last-90-days'] as const;
const ALL = 'all';

const TILES: readonly { measure: Measure; unit: Unit; riseIsGood: boolean }[] = [
  { measure: 'delivered', unit: 'count', riseIsGood: true },
  { measure: 'opened', unit: 'count', riseIsGood: true },
  { measure: 'clicked', unit: 'count', riseIsGood: true },
  { measure: 'openRate', unit: 'ratio', riseIsGood: true },
  { measure: 'clickRate', unit: 'ratio', riseIsGood: true },
  { measure: 'bounced', unit: 'count', riseIsGood: false },
  { measure: 'unsubscribed', unit: 'count', riseIsGood: false },
  { measure: 'complained', unit: 'count', riseIsGood: false },
];

const ENGAGEMENT = ['delivered', 'opened', 'clicked', 'bounced', 'unsubscribed', 'complained'] as const;

const figure = (value: number | null) => ({ value, currency: null, byCurrency: [] });

function resultOf(stats: Stats, measure: Measure, unit: Unit, series: (day: Stats['days'][number]) => number | null): MetricResult {
  const total = stats.totals[measure];
  const value = total?.value ?? null;
  const before = total?.previous ?? null;
  const trend = value === null || before === null || value === before ? ('flat' as const) : value > before ? ('up' as const) : ('down' as const);
  return {
    metric: '',
    period: { from: stats.period.from, to: stats.period.to },
    unit,
    exact: true,
    total: figure(value),
    previous: before === null ? null : { total: figure(before), series: stats.previousDays.map((d) => ({ date: d.date, ...figure(series(d)) })), change: total?.change ?? null, trend },
    rows: [],
    series: stats.days.map((d) => ({ date: d.date, ...figure(series(d)) })),
    gaps: [],
  };
}

const DAILY: Partial<Record<Measure, (d: Stats['days'][number]) => number | null>> = {
  delivered: (d) => d.delivered,
  opened: (d) => d.opened,
  clicked: (d) => d.clicked,
  openRate: (d) => d.openRate,
  clickRate: (d) => d.clickRate,
};

export function EmailStatistics() {
  const { t } = useApp();
  const zone = useZone();
  const [period, setPeriod] = useState<PeriodChoice>({ preset: 'last-30-days' });
  const [kind, setKind] = useState<Kind | typeof ALL>(ALL);
  const input: ToolInput<'email-campaigns.statistics.get'> | null = useMemo(() => {
    const narrow = kind === ALL ? {} : { kind };
    if ('preset' in period) return { preset: period.preset === 'last-7-days' || period.preset === 'last-90-days' ? period.preset : 'last-30-days', ...narrow };
    return period.from && period.to ? { from: period.from, to: period.to, ...narrow } : null;
  }, [period, kind]);
  const stats = useToolQuery('email-campaigns.statistics.get', input);
  const data = stats.data;
  const nothing = data !== undefined && data.kinds.every((k) => k.sent === 0) && (data.totals['sent']?.previous ?? 0) === 0 && kind === ALL;
  return (
    <div className="flex flex-col gap-4" data-testid="email-statistics">
      <div className="flex flex-wrap items-center gap-2">
        <Select value={kind} onValueChange={(v) => setKind(v as Kind | typeof ALL)}>
          <SelectTrigger className="w-48" aria-label={t('marketing.emailStats.kind')} data-testid="email-stats-kind">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>{t('marketing.emailStats.kind.all')}</SelectItem>
            {KINDS.map((k) => (
              <SelectItem key={k} value={k}>
                {t(`marketing.emailStats.kind.${k}` as MessageKey)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <PeriodPicker value={period} onChange={setPeriod} zone={zone} presets={PRESETS} testId="email-stats-period" />
        {data ? <span className="text-small text-text-muted max-md:hidden">{t('marketing.zone', { zone: data.timeZone })}</span> : null}
      </div>
      {stats.error && !data ? (
        <Notice
          tone="danger"
          title={t('marketing.emailStats.readError')}
          description={stats.error.message}
          action={
            <Button size="sm" onClick={() => void stats.refresh()}>
              {t('records.retry')}
            </Button>
          }
          data-testid="email-stats-error"
        />
      ) : nothing ? (
        <Card>
          <EmptyState icon={Mail} title={t('marketing.emailStats.empty')} data-testid="email-stats-empty" />
        </Card>
      ) : (
        <>
          <section className="grid grid-cols-2 gap-3 lg:grid-cols-4" aria-label={t('marketing.emailStats.summary')} data-testid="email-stats-tiles">
            {TILES.map((tile) => (
              <MetricStat
                key={tile.measure}
                label={t(`marketing.emailStats.measure.${tile.measure}` as MessageKey)}
                result={data ? resultOf(data, tile.measure, tile.unit, DAILY[tile.measure] ?? (() => null)) : null}
                riseIsGood={tile.riseIsGood}
                testId={`email-stats-${tile.measure}`}
              />
            ))}
          </section>
          <div className="grid gap-4 lg:grid-cols-5">
            <Card title={t('marketing.emailStats.engagement')} className="lg:col-span-2" data-testid="email-stats-engagement">
              <div className="p-4 pt-3">{data ? <Engagement stats={data} /> : <Skeleton className="h-52 w-full" />}</div>
            </Card>
            <Card title={t('marketing.emailStats.trend')} className="min-h-64 lg:col-span-3" data-testid="email-stats-trend">
              <div className="flex-1 p-4 pt-3">{data ? <RateTrend stats={data} /> : <Skeleton className="h-52 w-full" />}</div>
            </Card>
          </div>
          <Card title={t('marketing.emailStats.top')} data-testid="email-stats-top">
            <div className="p-3">{data ? <TopCampaigns stats={data} /> : <Skeleton className="h-32 w-full" />}</div>
          </Card>
        </>
      )}
    </div>
  );
}

function Engagement({ stats }: { stats: Stats }) {
  const { t } = useApp();
  const result = useMemo<MetricResult>(() => {
    const rows = ENGAGEMENT.flatMap((measure) =>
      stats.kinds.map((k) => ({ key: { measure: t(`marketing.emailStats.measure.${measure}` as MessageKey), kind: t(`marketing.emailStats.kind.${k.kind}` as MessageKey) }, ...figure(k[measure] ?? 0) })),
    );
    return { metric: '', period: stats.period, unit: 'count', exact: true, total: figure(null), previous: null, rows, series: [], gaps: [] };
  }, [stats, t]);
  if (result.rows.every((r) => !r.value)) return <p className="text-body text-text-muted">{t('marketing.emailStats.none')}</p>;
  return <StackedBars result={result} caption={t('marketing.emailStats.engagement')} />;
}

function RateTrend({ stats }: { stats: Stats }) {
  const { t } = useApp();
  const days = useMemo(() => stats.days.filter((d) => d.delivered > 0), [stats]);
  const opens = useMemo(() => ({ ...resultOf({ ...stats, days }, 'openRate', 'ratio', (d) => d.openRate), previous: null }), [stats, days]);
  const clicks = useMemo(() => ({ ...resultOf({ ...stats, days }, 'clickRate', 'ratio', (d) => d.clickRate), previous: null }), [stats, days]);
  if (days.length === 0) return <p className="text-body text-text-muted">{t('marketing.emailStats.none')}</p>;
  if (days.length < 2) return <p className="text-body text-text-muted" data-testid="email-stats-trend-one-day">{t('marketing.emailStats.oneDay')}</p>;
  return <SeriesChart result={opens} caption={t('marketing.emailStats.measure.openRate')} extra={[{ name: t('marketing.emailStats.measure.clickRate'), result: clicks }]} />;
}

function TopCampaigns({ stats }: { stats: Stats }) {
  const { t } = useApp();
  const show = useMetricValue();
  const navigate = useNavigate();
  const { subAccountId } = useParams({ strict: false });
  const percent = (value: number | null) => show(value, 'ratio');
  const count = (value: number | null) => show(value, 'count');
  if (stats.top.length === 0) return <p className="text-body text-text-muted">{t('marketing.emailStats.noTop')}</p>;
  const open = (row: Stats['top'][number]) => {
    if (!subAccountId) return;
    if (row.kind === 'rss') void navigate({ to: '/s/$subAccountId/marketing/emails/rss/$rssId', params: { subAccountId, rssId: row.id } });
    else void navigate({ to: '/s/$subAccountId/marketing/emails/$campaignId', params: { subAccountId, campaignId: row.id } });
  };
  return (
    <Table data-testid="email-stats-top-table">
      <TableHeader>
        <TableRow>
          <TableHead>{t('marketing.col.campaign')}</TableHead>
          <TableHead className="max-md:hidden">{t('marketing.col.type')}</TableHead>
          <TableHead className="text-end max-md:hidden">{t('marketing.emailStats.measure.delivered')}</TableHead>
          <TableHead className="text-end">{t('marketing.emailStats.measure.openRate')}</TableHead>
          <TableHead className="text-end">{t('marketing.emailStats.measure.clicked')}</TableHead>
          <TableHead className="text-end max-md:hidden">{t('marketing.emailStats.measure.clickRate')}</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {stats.top.map((row) => (
          <TableRow
            key={row.id}
            tabIndex={0}
            className="cursor-pointer"
            onClick={() => open(row)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') open(row);
            }}
            data-testid={`email-stats-top-${row.id}`}
          >
            <TableCell className="max-w-36 truncate md:max-w-80">{row.name || t('marketing.untitled')}</TableCell>
            <TableCell className="max-md:hidden">{t(`marketing.emailStats.one.${row.kind}` as MessageKey)}</TableCell>
            <TableCell className="text-end max-md:hidden">
              <Mono>{count(row.delivered)}</Mono>
            </TableCell>
            <TableCell className="text-end">
              <Mono>{percent(row.openRate)}</Mono>
            </TableCell>
            <TableCell className="text-end">
              <Mono>{count(row.clicked)}</Mono>
            </TableCell>
            <TableCell className="text-end max-md:hidden">
              <Mono>{percent(row.clickRate)}</Mono>
            </TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  );
}
