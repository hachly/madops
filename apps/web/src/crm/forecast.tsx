// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { PipelineReport } from './pipeline-report.tsx';
import { Button, Card, cn, Icon, Notice, PageHeader, Skeleton, Stat, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Tabs, TabsContent, TabsList, TabsTrigger } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { CalendarClock, CalendarX, CircleAlert, CircleDollarSign, EyeOff, Hourglass, TriangleAlert, type LucideIcon } from 'lucide-react';
import { useState, type CSSProperties, type ReactNode } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { addMicros } from '../i18n/format.ts';
import type { Pipeline } from '../opportunities/shared.tsx';
import { OPPORTUNITY_STATUSES, type OpportunityStatus } from '../records/kinds.ts';

type Money = { amountMicros: number; currency: string };

const SHOWN = 5;

const BAR: Record<OpportunityStatus, string> = { open: 'bg-chart-1', won: 'bg-success', lost: 'bg-danger', abandoned: 'bg-warning' };

const RISK_TIERS = ['high', 'medium', 'low'] as const;
const RISK_ICONS: Record<(typeof RISK_TIERS)[number], LucideIcon> = { high: TriangleAlert, medium: Hourglass, low: CircleAlert };

const unweighted = (p: Pipeline) => !p.ownProbability && p.stages.every((s) => !s.probability);

export function ForecastView({ pipeline, pipelines, subAccountId, top }: { pipeline: Pipeline | null; pipelines: readonly Pipeline[]; subAccountId: string; top: ReactNode }) {
  const { t, format } = useApp();
  const [tab, setTab] = useState('summary');
  const forecast = useToolQuery('opportunities.forecast', pipeline ? { pipelineId: pipeline.id } : {});
  const openFilter = pipeline ? { all: [{ field: 'pipelineId', op: 'is', value: pipeline.id }, { field: 'status', op: 'is', value: 'open' }] } : { field: 'status', op: 'is', value: 'open' };
  const open = useToolQuery('opportunities.list', { filter: openFilter, limit: 200 });
  const data = forecast.data;
  const datesHidden = data !== undefined && data.months === undefined;
  const months = data?.months ?? [];
  const undated = data?.undated ?? null;
  const totals = Object.fromEntries(
    OPPORTUNITY_STATUSES.map((status) => {
      const s = data?.statuses[status];
      return [status, s ? { count: s.count, total: s.total.amountMicros, currency: s.total.currency } : null];
    }),
  ) as Record<OpportunityStatus, { count: number; total: number; currency: string } | null>;
  const sum = (amounts: readonly Money[]) => {
    const currency = amounts[0]?.currency ?? 'USD';
    return format.micros(addMicros(...amounts.filter((m) => m.currency === currency).map((m) => m.amountMicros)), currency);
  };
  const thisMonth = new Date().toISOString().slice(0, 7);
  const today = new Date().toISOString().slice(0, 10);
  const rows = open.data?.opportunities ?? [];
  const noDate = rows.filter((o) => o.expectedCloseDate === null);
  const noValue = rows.filter((o) => o.value?.amountMicros === 0);
  const overdue = rows.filter((o) => typeof o.expectedCloseDate === 'string' && o.expectedCloseDate < today);
  const monthName = (month: string) => format.month(new Date(`${month}-15T12:00:00Z`));
  const expectedNow = data ? sum(months.filter((m) => m.month === thisMonth).map((m) => m.weighted)) : '';

  return (
    <div className="flex min-h-full flex-col" data-testid="opportunities-forecast">
      <PageHeader title={t('module.opportunities')} />
      {top}
      <Tabs value={tab} onValueChange={setTab} className="flex flex-col">
        <TabsList className="mx-4 md:mx-6" aria-label={t('opportunities.view.forecast')}>
          <TabsTrigger value="summary">{t('opportunities.forecast.summary')}</TabsTrigger>
          <TabsTrigger value="timeline">{t('opportunities.forecast.timeline')}</TabsTrigger>
          {pipeline ? (
            <TabsTrigger value="conversion" data-testid="forecast-conversion-tab">
              {t('opportunities.report.tab')}
            </TabsTrigger>
          ) : null}
        </TabsList>
        <TabsContent value="summary" className="flex flex-col gap-4 px-4 pt-4 pb-8 md:px-6">
          {forecast.error && !data ? <Notice tone="danger" title={t('opportunities.forecast.error')} description={forecast.error.message} data-testid="forecast-error" /> : null}
          {(pipeline ? unweighted(pipeline) : pipelines.every(unweighted)) ? (
            <Notice
              tone="info"
              title={pipeline ? t('opportunities.forecast.noProbability') : t('opportunities.forecast.noProbabilityAll')}
              data-testid="forecast-no-probability"
              action={
                <Button asChild size="sm" variant="secondary">
                  <Link to="/s/$subAccountId/opportunities/pipelines" params={{ subAccountId }} search={pipeline ? { edit: pipeline.id } : {}}>
                    {t('opportunities.forecast.setProbability')}
                  </Link>
                </Button>
              }
            />
          ) : null}
          <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4">
            <Stat label={t('opportunities.forecast.open')} value={totals.open ? format.micros(totals.open.total, totals.open.currency) : ''} loading={!data} />
            <Stat
              label={t('opportunities.forecast.weighted')}
              value={data ? format.micros(data.weighted.amountMicros, data.weighted.currency) : ''}
              hint={datesHidden ? t('opportunities.forecast.monthsHiddenHint') : data ? t('opportunities.forecast.thisMonthHint', { amount: expectedNow }) : ''}
              loading={!data}
            />
            <Stat label={t('opportunities.forecast.won')} value={totals.won ? format.micros(totals.won.total, totals.won.currency) : ''} loading={!totals.won} />
            <Stat label={t('opportunities.forecast.openCount')} value={totals.open ? format.number(totals.open.count) : ''} loading={!totals.open} />
          </div>
          <div className="grid grid-cols-1 items-start gap-4 lg:grid-cols-2">
            <Card title={t('opportunities.forecast.byStatus')} data-testid="forecast-status">
              <ul className="flex flex-col gap-3 p-4">
                {OPPORTUNITY_STATUSES.map((status) => {
                  const row = totals[status];
                  const max = OPPORTUNITY_STATUSES.reduce((m, s) => Math.max(m, totals[s]?.total ?? 0), 0);
                  const share = row && max > 0 ? Math.max(row.total / max, row.total > 0 ? 0.02 : 0) : 0;
                  return (
                    <li key={status} className="grid grid-cols-12 items-center gap-3" data-testid="forecast-status-row" data-status={status}>
                      <span className="col-span-4 flex min-w-0 items-baseline gap-2 sm:col-span-3">
                        <span className="truncate text-body text-text">{t(`records.opportunity.status.${status}`)}</span>
                        {row ? (
                          <span className="text-small text-text-muted tabular-nums">
                            <span aria-hidden>{format.number(row.count)}</span>
                            <span className="sr-only">{t('opportunities.count', { count: format.number(row.count) })}</span>
                          </span>
                        ) : null}
                      </span>
                      <span className="col-span-4 h-2 overflow-hidden rounded-full bg-chip sm:col-span-6" aria-hidden>
                        <span className={cn('block h-full w-(--share) rounded-full', BAR[status])} style={{ '--share': `${(share * 100).toFixed(1)}%` } as CSSProperties} />
                      </span>
                      {row ? (
                        <span className="col-span-4 truncate text-end text-body-medium text-text tabular-nums sm:col-span-3" dir="ltr">
                          {format.micros(row.total, row.currency)}
                        </span>
                      ) : (
                        <Skeleton className="col-span-4 sm:col-span-3" />
                      )}
                    </li>
                  );
                })}
              </ul>
            </Card>
            <Card title={t('opportunities.forecast.fix')} data-testid="forecast-fix">
              <ul className="flex flex-col divide-y divide-border px-4 pb-1">
                {datesHidden ? (
                  <li className="flex gap-3 py-3" data-testid="forecast-no-date">
                    <span className="inline-flex size-8 shrink-0 items-center justify-center rounded-full bg-chip text-text-muted">
                      <Icon icon={EyeOff} size="sm" />
                    </span>
                    <div className="flex min-w-0 flex-1 flex-col gap-1">
                      <span className="text-body-medium text-text">{t('opportunities.forecast.datesHidden')}</span>
                    </div>
                  </li>
                ) : (
                  <FixRow icon={CalendarX} title={t('opportunities.forecast.noDate')} items={noDate} loading={!open.data} subAccountId={subAccountId} testId="forecast-no-date" />
                )}
                <FixRow icon={CircleDollarSign} title={t('opportunities.forecast.noValue')} items={noValue} loading={!open.data} subAccountId={subAccountId} testId="forecast-no-value" />
                {datesHidden ? null : (
                  <FixRow icon={CalendarClock} title={t('opportunities.forecast.overdue')} items={overdue} loading={!open.data} subAccountId={subAccountId} testId="forecast-overdue" />
                )}
              </ul>
            </Card>
          </div>
          <Card title={t('opportunities.forecast.atRisk')} data-testid="forecast-at-risk">
            <ul className="grid grid-cols-1 divide-y divide-border px-4 pb-1 lg:grid-cols-3 lg:gap-6 lg:divide-y-0">
              {RISK_TIERS.map((tier) => {
                const answer = data?.atRisk[tier];
                const th = data?.atRisk.thresholds;
                const hint = !th
                  ? ''
                  : tier === 'low'
                    ? t('opportunities.forecast.risk.lowHint')
                    : t('opportunities.forecast.risk.hint', { slips: format.number(tier === 'high' ? th.slipsHigh : th.slipsMedium), days: format.number(tier === 'high' ? th.daysHigh : th.daysMedium) });
                return (
                  <FixRow
                    key={tier}
                    icon={RISK_ICONS[tier]}
                    title={t(`opportunities.forecast.risk.${tier}`)}
                    hint={hint}
                    items={answer?.opportunities ?? []}
                    count={answer?.count ?? 0}
                    {...(answer && answer.count > 0 ? { detail: t('opportunities.forecast.riskValue', { amount: format.micros(answer.value.amountMicros, answer.value.currency) }) } : {})}
                    loading={!data}
                    subAccountId={subAccountId}
                    testId={`forecast-risk-${tier}`}
                  />
                );
              })}
            </ul>
          </Card>
        </TabsContent>
        <TabsContent value="timeline" className="px-4 pt-4 pb-8 md:px-6">
          <Card title={t('opportunities.forecast.byMonth')} data-flat className="-mx-4">
            {data && months.length > 0 ? (
              <Table data-testid="forecast-months">
                <TableHeader>
                  <TableRow>
                    <TableHead>{t('opportunities.forecast.month')}</TableHead>
                    <TableHead className="text-end">{t('opportunities.forecast.open')}</TableHead>
                    <TableHead className="text-end">{t('opportunities.forecast.weighted')}</TableHead>
                    <TableHead className="text-end">{t('opportunities.forecast.won')}</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {months.map((m) => {
                    const current = m.month === thisMonth;
                    return (
                      <TableRow key={m.month} aria-current={current ? 'date' : undefined}>
                        <TableCell
                          className={cn(
                            'relative',
                            current && 'text-body-medium before:absolute before:inset-y-1.5 before:start-0 before:w-0.75 before:rounded-e-full before:bg-accent',
                          )}
                        >
                          {current ? t('opportunities.forecast.thisMonth', { month: monthName(m.month) }) : monthName(m.month)}
                        </TableCell>
                        <TableCell className="text-end tabular-nums" dir="ltr">
                          {format.micros(m.open.amountMicros, m.open.currency)}
                        </TableCell>
                        <TableCell className="text-end tabular-nums" dir="ltr">
                          {format.micros(m.weighted.amountMicros, m.weighted.currency)}
                        </TableCell>
                        <TableCell className="text-end tabular-nums" dir="ltr">
                          {format.micros(m.won.amountMicros, m.won.currency)}
                        </TableCell>
                      </TableRow>
                    );
                  })}
                  {undated && undated.open.amountMicros !== 0 ? (
                    <TableRow data-testid="forecast-undated">
                      <TableCell className="text-text-muted">{t('opportunities.forecast.noDate')}</TableCell>
                      <TableCell className="text-end tabular-nums" dir="ltr">
                        {format.micros(undated.open.amountMicros, undated.open.currency)}
                      </TableCell>
                      <TableCell className="text-end tabular-nums" dir="ltr">
                        {format.micros(undated.weighted.amountMicros, undated.weighted.currency)}
                      </TableCell>
                      <TableCell />
                    </TableRow>
                  ) : null}
                </TableBody>
              </Table>
            ) : (
              <p className="p-4 text-body text-text-muted" data-testid={datesHidden ? 'forecast-dates-hidden' : undefined}>
                {datesHidden ? t('opportunities.forecast.monthsHidden') : data ? t('opportunities.forecast.noMonths') : ''}
              </p>
            )}
          </Card>
        </TabsContent>
        {pipeline ? (
          <TabsContent value="conversion" className="px-4 pt-4 pb-8 md:px-6">
            <PipelineReport pipeline={pipeline} />
          </TabsContent>
        ) : null}
      </Tabs>
    </div>
  );
}

function FixRow({
  icon,
  title,
  hint,
  items,
  count,
  detail,
  loading,
  subAccountId,
  testId,
}: {
  icon: LucideIcon;
  title: string;
  hint?: string;
  items: readonly { id: string; name: string }[];
  count?: number;
  detail?: string;
  loading: boolean;
  subAccountId: string;
  testId: string;
}) {
  const { t, format } = useApp();
  const total = count ?? items.length;
  const shown = items.slice(0, SHOWN);
  return (
    <li className="flex gap-3 py-3" data-testid={testId}>
      <span className={cn('inline-flex size-8 shrink-0 items-center justify-center rounded-full', total ? 'bg-warning-soft text-warning' : 'bg-chip text-text-muted')}>
        <Icon icon={icon} size="sm" />
      </span>
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <div className="flex items-baseline justify-between gap-3">
          <span className="text-body-medium text-text">{title}</span>
          {loading ? <Skeleton className="w-6" /> : <span className="text-body-medium text-text tabular-nums">{format.number(total)}</span>}
        </div>
        {hint ? <span className="text-small text-text-muted">{hint}</span> : null}
        {detail ? <span className="text-small text-text tabular-nums">{detail}</span> : null}
        {shown.length ? (
          <ul className="flex flex-wrap gap-x-3 gap-y-1 pt-1 text-small">
            {shown.map((o) => (
              <li key={o.id}>
                <Link to="/s/$subAccountId/opportunities/$recordId" params={{ subAccountId, recordId: o.id }} className="text-text-accent hover:underline">
                  {o.name || t('records.unnamed')}
                </Link>
              </li>
            ))}
            {total > shown.length ? <li className="text-text-muted">{t('opportunities.forecast.more', { count: String(total - shown.length) })}</li> : null}
          </ul>
        ) : null}
      </div>
    </li>
  );
}
