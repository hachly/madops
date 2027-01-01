// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Stat } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { useState } from 'react';
import { today as todayIn } from '../../i18n/format.ts';
import { useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import { ToolCallError } from '../../api/tools.ts';
import type { ToolInput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { addDays, useBusinessZone, useZone } from '../../marketing/common.tsx';
import { PeriodPicker, periodInput, SeriesColumns, useFigureText, useMetrics, type MetricResult, type PeriodChoice } from '../../marketing/figures.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { ReadNotice } from '../../settings/access.tsx';

type MetricInput = Omit<ToolInput<'metrics.query'>, 'metric'>;

const TOTALS = ['workflows.count', 'workflows.published', 'workflows.enrollments'] as const;
const ERRORS = ['workflows.with-errors', 'workflows.step-errors'] as const;
const WEEKLY = ['workflows.enrollments'] as const;
const TRIGGERS = ['workflows.trigger-attempts', 'workflows.trigger-matched', 'workflows.trigger-unmatched'] as const;
const UNMATCHED = ['workflows.trigger-unmatched'] as const;
const ERRORS_BY_WORKFLOW = ['workflows.step-errors'] as const;

function useOverviewFigures(metrics: readonly string[], input: MetricInput | null) {
  const read = useToolQuery('metrics.query-many', input ? { ...input, metrics: [...metrics] } : null);
  return metrics.map((_, index) => {
    const figure = read.data?.figures[index];
    return {
      data: figure?.ok ? figure.data : undefined,
      error: figure && !figure.ok ? new ToolCallError(figure.error) : read.error,
    };
  });
}

const EVER = '2020-01-01';
const SHOWN = 5;

export function WorkflowsOverviewScreen() {
  const { subAccountId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId) return <ModulePage module="automation" />;
  return <Overview subAccountId={subAccountId} />;
}

function GapNotice({ results }: { results: readonly (MetricResult | undefined)[] }) {
  const { t, format } = useApp();
  const gap = results.flatMap((r) => r?.gaps ?? [])[0];
  if (!gap) return null;
  return <Notice tone="info" title={t('automation.overview.notCounted', { from: format.date(new Date(gap.from)), to: format.date(new Date(gap.to)) })} description={gap.reason} />;
}

function Overview({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  const { zone, loading: zoneLoading } = useBusinessZone();
  const text = useFigureText();
  const today = todayIn(zone);

  const ever = zoneLoading ? null : periodInput({ from: EVER, to: today }, zone);
  const totals = useOverviewFigures(TOTALS, ever ? { period: ever } : null);
  const last30: MetricInput = { period: { preset: 'last-30-days' } };
  const errors = useOverviewFigures(ERRORS, { ...last30, compare: 'previous-period' });
  const [byWorkflow] = useMetrics(ERRORS_BY_WORKFLOW, { ...last30, breakdowns: ['workflowId'] });
  const weeks = zoneLoading ? null : periodInput({ from: addDays(today, -48), to: today }, zone);
  const [weekly] = useMetrics(WEEKLY, weeks ? { period: weeks, interval: 'week' } : null);
  const names = useToolQuery('workflows.map.get', byWorkflow?.data?.rows.some(row => row.key['workflowId']) ? {} : null);
  const nameOf = (id: string | null) => names.data?.workflows.find((w) => w.id === id)?.name ?? t('automation.list.review.unnamed');

  const worst = [...(byWorkflow?.data?.rows ?? [])].sort((a, b) => (b.value ?? 0) - (a.value ?? 0)).slice(0, SHOWN);

  return (
    <div className="flex flex-col gap-4 p-4 md:p-6" data-testid="workflows-overview">
      <h2 className="sr-only">{t('automation.tab.overview')}</h2>
      <div className="grid grid-cols-1 gap-2 sm:grid-cols-3" data-testid="overview-totals">
        {TOTALS.map((metric, i) => {
          const q = totals[i];
          return (
            <Stat
              key={metric}
              label={t(i === 0 ? 'automation.overview.total' : i === 1 ? 'automation.overview.published' : 'automation.overview.enrollments')}
              value={q?.data ? text(q.data.total, q.data.unit) : ''}
              loading={!q?.data && !q?.error}
            />
          );
        })}
      </div>
      {totals.map((q, i) => (q.error ? <ReadNotice key={TOTALS[i]} title={t('automation.overview.readError')} error={q.error} /> : null))}

      <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
        <Card
          title={t('automation.overview.errors')}
          actions={
            <Button asChild size="sm" variant="ghost">
              <Link to="/s/$subAccountId/automation" params={{ subAccountId }} data-testid="overview-review">
                {t('automation.overview.review')}
              </Link>
            </Button>
          }
          data-testid="overview-errors"
        >
          <div className="flex flex-col gap-3 px-4 pb-4">
            <p className="text-small text-text-muted">{t('automation.overview.last30')}</p>
            <div className="grid grid-cols-2 gap-2">
              {ERRORS.map((metric, i) => {
                const q = errors[i];
                return (
                  <Stat
                    key={metric}
                    label={t(i === 0 ? 'automation.overview.withErrors' : 'automation.overview.stepErrors')}
                    value={q?.data ? text(q.data.total, q.data.unit) : ''}
                    loading={!q?.data && !q?.error}
                  />
                );
              })}
            </div>
            {errors.map((q, i) => (q.error ? <ReadNotice key={ERRORS[i]} title={t('automation.overview.readError')} error={q.error} /> : null))}
            {worst.length ? (
              <ol className="flex flex-col divide-y divide-border" aria-label={t('automation.overview.mostErrors')} data-testid="overview-worst">
                {worst.map((row) => {
                  const id = row.key['workflowId'] ?? null;
                  return (
                    <li key={id ?? 'none'} className="flex items-center justify-between gap-2 py-2 text-body">
                      {id ? (
                        <Link to="/s/$subAccountId/automation/workflows/$workflowId" params={{ subAccountId, workflowId: id }} search={{ tab: 'logs', outcome: 'failed' }} className="truncate text-text hover:underline">
                          {nameOf(id)}
                        </Link>
                      ) : (
                        <span className="truncate text-text">{nameOf(null)}</span>
                      )}
                      <span className="shrink-0 font-mono text-mono text-text-secondary">{text(row, 'count')}</span>
                    </li>
                  );
                })}
              </ol>
            ) : byWorkflow?.data ? (
              <p className="text-body text-text-muted">{t('automation.overview.noErrors')}</p>
            ) : null}
          </div>
        </Card>

        <Card title={t('automation.overview.weekly')} data-testid="overview-weekly">
          <div className="flex flex-col gap-2 px-4 pb-4">
            <p className="text-small text-text-muted">{t('automation.overview.last7Weeks')}</p>
            {weekly?.error ? <ReadNotice title={t('automation.overview.readError')} error={weekly.error} /> : null}
            {weekly?.data ? <SeriesColumns result={weekly.data} label={t('automation.overview.weekly')} testId="overview-weekly-series" /> : weekly?.error ? null : <Skeleton className="h-28 w-full" />}
          </div>
        </Card>
      </div>

      <TriggerAnalysis />
    </div>
  );
}

const ALL = 'all';
type FilterBy = 'none' | 'triggerKind' | 'workflowId';

function TriggerAnalysis() {
  const { t } = useApp();
  const zone = useZone();
  const text = useFigureText();
  const [period, setPeriod] = useState<PeriodChoice>({ preset: 'last-30-days' });
  const [by, setBy] = useState<FilterBy>('none');
  const [value, setValue] = useState<string>(ALL);
  const kinds = useToolQuery('workflows.triggers.list', by === 'triggerKind' ? {} : null);
  const names = useToolQuery('workflows.map.get', by === 'workflowId' ? {} : null);
  const shown = periodInput(period, zone);
  const filter = by !== 'none' && value !== ALL ? { filter: { field: by, op: 'is' as const, value } } : {};
  const input: MetricInput | null = shown ? { period: shown, ...filter } : null;
  const figures = useOverviewFigures(TRIGGERS, input);
  const [reasons] = useMetrics(UNMATCHED, input ? { ...input, breakdowns: ['reason'] } : null);
  const values = by === 'triggerKind' ? (kinds.data?.triggers ?? []).map((k) => ({ id: k.kind, name: k.description })) : by === 'workflowId' ? (names.data?.workflows ?? []).map((w) => ({ id: w.id, name: w.name })) : [];
  const why = [...(reasons?.data?.rows ?? [])].filter((r) => (r.value ?? 0) > 0).sort((a, b) => (b.value ?? 0) - (a.value ?? 0));

  return (
    <Card title={t('automation.overview.triggers')} data-testid="overview-triggers">
      <div className="flex flex-col gap-3 px-4 pb-4">
        <div className="flex flex-wrap items-center gap-2" role="group" aria-label={t('automation.overview.triggersFilter')}>
          <Select
            value={by}
            onValueChange={(v) => {
              setBy(v as FilterBy);
              setValue(ALL);
            }}
          >
            <SelectTrigger className="w-44" aria-label={t('automation.overview.filterBy')} data-testid="overview-filter-by">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="none">{t('automation.overview.everyTrigger')}</SelectItem>
              <SelectItem value="triggerKind">{t('automation.overview.byKind')}</SelectItem>
              <SelectItem value="workflowId">{t('automation.overview.byWorkflow')}</SelectItem>
            </SelectContent>
          </Select>
          {by !== 'none' ? (
            <Select value={value} onValueChange={setValue}>
              <SelectTrigger className="w-60" aria-label={t('automation.overview.filterValue')} data-testid="overview-filter-value">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={ALL}>{t(by === 'triggerKind' ? 'automation.overview.anyKind' : 'automation.overview.anyWorkflow')}</SelectItem>
                {values.map((v) => (
                  <SelectItem key={v.id} value={v.id}>
                    {v.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          ) : null}
          <PeriodPicker value={period} onChange={setPeriod} zone={zone} testId="overview-period" />
        </div>
        <GapNotice results={figures.map((q) => q.data)} />
        <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
          {TRIGGERS.map((metric, i) => {
            const q = figures[i];
            return (
              <Stat
                key={metric}
                label={t(i === 0 ? 'automation.overview.attempted' : i === 1 ? 'automation.overview.matched' : 'automation.overview.unmatched')}
                value={q?.data ? text(q.data.total, q.data.unit) : ''}
                loading={!q?.data && !q?.error && input !== null}
              />
            );
          })}
        </div>
        {figures.map((q, i) => (q.error ? <ReadNotice key={TRIGGERS[i]} title={t('automation.overview.readError')} error={q.error} /> : null))}
        {why.length ? (
          <div className="flex flex-col gap-1" data-testid="overview-unmatched-why">
            <h3 className="text-small text-text-secondary">{t('automation.overview.whyNot')}</h3>
            <ul className="flex flex-col divide-y divide-border">
              {why.map((row) => (
                <li key={row.key['reason'] ?? 'none'} className="flex items-center justify-between gap-2 py-1.5 text-body">
                  <span className="min-w-0 text-text">{t(`automation.overview.reason.${row.key['reason'] ?? ''}` as MessageKey) || t('automation.overview.noReason')}</span>
                  <span className="shrink-0 font-mono text-mono text-text-secondary">{text(row, 'count')}</span>
                </li>
              ))}
            </ul>
          </div>
        ) : null}
      </div>
    </Card>
  );
}
