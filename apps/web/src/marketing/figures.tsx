// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, cn } from '@mados/ui';
import type { CSSProperties } from 'react';
import { today as todayIn } from '../i18n/format.ts';
import { ZoneNote } from '../shared/date-input.tsx';
import type { Query } from '../api/api-context.tsx';
import { useMetric } from '../api/metric-reads.ts';
import type { ToolInput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import type { Money } from '../money/common.tsx';
import { addDays, instantOf } from './common.tsx';

export interface Figure {
  value: number | null;
  currency: string | null;
  byCurrency: Money[];
}

export interface MetricResult {
  metric: string;
  period: { from: string; to: string };
  timeZone: string;
  unit: 'count' | 'money' | 'seconds' | 'ratio';
  exact: boolean;
  total: Figure;
  previous: { period: { from: string; to: string }; total: Figure; change: number | null; trend: 'up' | 'down' | 'flat' } | null;
  rows: (Figure & { key: Record<string, string | null> })[];
  series: (Figure & { date: string })[];
  gaps: { from: string; to: string; reason: string }[];
}

export const PRESETS = ['this-month', 'last-month', 'last-7-days', 'last-30-days', 'last-90-days', 'this-week', 'last-week'] as const;
export type PeriodChoice = { preset: (typeof PRESETS)[number] } | { from: string; to: string };

export function periodInput(choice: PeriodChoice, zone: string): ToolInput<'metrics.query'>['period'] | null {
  if ('preset' in choice) return { preset: choice.preset };
  if (!choice.from || !choice.to) return null;
  return { from: instantOf(choice.from, '00:00', zone), to: instantOf(addDays(choice.to, 1), '00:00', zone) };
}

const CUSTOM = 'custom';

export function PeriodPicker({ value, onChange, zone, testId, presets = PRESETS }: { value: PeriodChoice; onChange: (choice: PeriodChoice) => void; zone: string; testId?: string; presets?: readonly (typeof PRESETS)[number][] }) {
  const { t } = useApp();
  const today = todayIn(zone);
  return (
    <div className="flex flex-wrap items-center gap-2">
      <Select value={'preset' in value ? value.preset : CUSTOM} onValueChange={(v) => onChange(v === CUSTOM ? { from: addDays(today, -29), to: today } : { preset: v as (typeof PRESETS)[number] })}>
        <SelectTrigger className="w-40" aria-label={t('marketing.figures.period')} {...(testId ? { 'data-testid': testId } : {})}>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {presets.map((p) => (
            <SelectItem key={p} value={p}>
              {t(`marketing.figures.preset.${p}` as MessageKey)}
            </SelectItem>
          ))}
          <SelectItem value={CUSTOM}>{t('marketing.figures.custom')}</SelectItem>
        </SelectContent>
      </Select>
      {'from' in value ? (
        <>
          <Input className="w-36" type="date" aria-label={t('marketing.figures.from')} value={value.from} onChange={(e) => onChange({ ...value, from: e.target.value })} {...(testId ? { 'data-testid': `${testId}-from` } : {})} />
          <Input className="w-36" type="date" aria-label={t('marketing.figures.to')} value={value.to} onChange={(e) => onChange({ ...value, to: e.target.value })} {...(testId ? { 'data-testid': `${testId}-to` } : {})} />
          <ZoneNote zone={zone} />
        </>
      ) : null}
    </div>
  );
}

export function useMetrics(metrics: readonly string[], input: Omit<ToolInput<'metrics.query'>, 'metric'> | null): Query<MetricResult>[] {
  return metrics.map((metric) => useMetric(input ? { ...input, metric } : null));
}

export function useFigureText(): (figure: Figure | undefined, unit: MetricResult['unit']) => string {
  const { t, format } = useApp();
  return (figure, unit) => {
    if (!figure) return '—';
    if (unit === 'money') {
      if (figure.byCurrency.length) return figure.byCurrency.map((m) => format.micros(m.amountMicros, m.currency)).join(' + ');
      return figure.value === null ? '—' : format.micros(Math.round(figure.value * 1_000_000), figure.currency ?? 'USD');
    }
    if (figure.value === null) return '—';
    if (unit === 'ratio') return `${format.number(Math.round(figure.value * 1000) / 10)}%`;
    if (unit === 'seconds') {
      const hours = figure.value / 3600;
      return hours >= 24 ? t('marketing.figures.days', { days: format.number(Math.round((hours / 24) * 10) / 10) }) : t('marketing.figures.hours', { hours: format.number(Math.round(hours * 10) / 10) });
    }
    return format.number(Math.round(figure.value * 100) / 100);
  };
}

export function changeOf(result: MetricResult | undefined, riseIsGood = true): { text: string; direction: 'up' | 'down'; tone: 'good' | 'bad' | 'neutral' } | undefined {
  const change = result?.previous?.change;
  if (change === undefined || change === null) return undefined;
  const up = change >= 0;
  return { text: `${up ? '+' : ''}${String(Math.round(change * 100))}%`, direction: up ? 'up' : 'down', tone: change === 0 ? 'neutral' : up === riseIsGood ? 'good' : 'bad' };
}

export function SeriesColumns({ result, label, testId }: { result: MetricResult | undefined; label: string; testId: string }) {
  const { format } = useApp();
  if (!result) return <p className="text-body text-text-muted">—</p>;
  const top = result.series.reduce((most, s) => Math.max(most, s.value ?? 0), 1);
  const day = (date: string | undefined) => (date ? format.calendarDate(new Date(`${date}T12:00:00Z`)) : '');
  return (
    <div className="flex flex-col gap-1">
      <div className="flex h-28 items-end gap-px" role="img" aria-label={label} data-testid={testId}>
        {result.series.map((s) => (
          <span
            key={s.date}
            title={`${day(s.date)}: ${s.value === null ? '—' : format.number(s.value)}`}
            className={cn('h-(--bar) min-h-px min-w-0 flex-1 rounded-t-2xs', (s.value ?? 0) > 0 ? 'bg-accent' : 'bg-chip')}
            style={{ '--bar': `${String(((s.value ?? 0) / top) * 100)}%` } as CSSProperties}
          />
        ))}
      </div>
      {result.series.length ? (
        <div className="flex justify-between text-small text-text-muted">
          <span>{day(result.series[0]?.date)}</span>
          <span>{day(result.series[result.series.length - 1]?.date)}</span>
        </div>
      ) : null}
    </div>
  );
}
