// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { cn } from '@mados/ui';
import { useId, useMemo, type CSSProperties } from 'react';
import { Area, Bar, BarChart, CartesianGrid, Cell, ComposedChart, Line, Pie, PieChart, ResponsiveContainer, Tooltip, XAxis, YAxis } from 'recharts';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { usePeople } from '../../shared/people.tsx';
import { usePipelines } from '../../shared/pipeline-picker.tsx';
import { isNothing, shownComparison, type Figure, type MetricResult, type Unit } from './types.ts';

export const CHART_COLOURS = ['var(--chart-1)', 'var(--chart-2)', 'var(--chart-3)', 'var(--chart-4)', 'var(--chart-5)'] as const;
const colour = (i: number) => CHART_COLOURS[i % CHART_COLOURS.length] ?? CHART_COLOURS[0];
const MAX_SERIES = CHART_COLOURS.length;

const TICK = { fill: 'var(--text-muted)', fontSize: 11 } as const;
const MAX_POINTS = 400;

const reducedMotion = () => typeof window !== 'undefined' && window.matchMedia?.('(prefers-reduced-motion: reduce)').matches === true;
export function roundTicks(top: number, unit: Unit): number[] {
  const scale = unit === 'money' ? 1_000_000 : 1;
  const max = top / scale;
  if (!(max > 0)) return [0, scale];
  const rough = max / 3;
  const power = 10 ** Math.floor(Math.log10(rough));
  const steps = unit === 'count' ? [1, 2, 5, 10] : [1, 2, 2.5, 5, 10];
  const step = Math.max(unit === 'count' ? 1 : 0, (steps.find((m) => m * power >= rough) ?? 10) * power);
  const ticks: number[] = [];
  for (let at = 0; ticks.length < 12; at += step) {
    ticks.push(at * scale);
    if (at >= max) break;
  }
  return ticks;
}

const drawn = (value: number | null, unit: Unit) => (value === null && (unit === 'ratio' || unit === 'seconds') ? null : (value ?? 0));

const motion = (points: number) => (points > MAX_POINTS || reducedMotion() ? { isAnimationActive: false } : { isAnimationActive: true, animationDuration: 350, animationEasing: 'ease-out' as const });

export function useMetricValue(): (value: number | null, unit: Unit, currency?: string | null) => string {
  const { format, prefs } = useApp();
  return (value, unit, currency) => {
    if (value === null) return '—';
    switch (unit) {
      case 'money':
        return currency ? format.micros(Math.round(value), currency) : format.number(value / 1_000_000);
      case 'ratio':
        return new Intl.NumberFormat(prefs.locale, { style: 'percent', maximumFractionDigits: 1 }).format(value);
      case 'seconds':
        return value >= 3600
          ? new Intl.NumberFormat(prefs.locale, { style: 'unit', unit: 'hour', maximumFractionDigits: 1 }).format(value / 3600)
          : new Intl.NumberFormat(prefs.locale, { style: 'unit', unit: 'minute', maximumFractionDigits: 1 }).format(value / 60);
      default:
        return format.number(value);
    }
  };
}

export function useFigureText(): (figure: Figure, unit: Unit) => string {
  const { format } = useApp();
  const show = useMetricValue();
  return (figure, unit) =>
    unit === 'money' && figure.value === null && figure.byCurrency.length > 0
      ? figure.byCurrency.map((m) => format.micros(m.amountMicros, m.currency)).join(' · ')
      : show(figure.value, unit, figure.currency);
}

function useTick(unit: Unit, currency: string | null): (value: number) => string {
  const { prefs } = useApp();
  return useMemo(() => {
    const compact = (v: number, extra: Intl.NumberFormatOptions = {}) => new Intl.NumberFormat(prefs.locale, { notation: 'compact', maximumFractionDigits: 1, ...extra }).format(v);
    switch (unit) {
      case 'money':
        return (v) => compact(v / 1_000_000, currency ? { style: 'currency', currency } : {});
      case 'ratio':
        return (v) => new Intl.NumberFormat(prefs.locale, { style: 'percent', maximumFractionDigits: 0 }).format(v);
      case 'seconds':
        return (v) => new Intl.NumberFormat(prefs.locale, { style: 'unit', unit: 'minute', maximumFractionDigits: 0 }).format(v / 60);
      default:
        return (v) => compact(v);
    }
  }, [prefs.locale, unit, currency]);
}

export function useChangeText(): (change: number) => string {
  const { prefs } = useApp();
  return (change) => new Intl.NumberFormat(prefs.locale, { style: 'percent', maximumFractionDigits: 1, signDisplay: 'exceptZero' }).format(change);
}

export const rowLabel = (key: Record<string, string | null>, none: string) => Object.values(key).map((v) => v ?? none).join(' · ') || none;

const PERSON_KEYS = new Set(['userId', 'ownerId']);
const SOURCE_KEYS = new Set(['source', 'latestSource', 'firstSource', 'utmSource', 'utmCampaign']);

function useValueLabel(fields: readonly string[] = [], metric: string | null = null): (field: string, value: string | null) => string {
  const { t } = useApp();
  const { byId } = usePeople();
  const calendars = useToolQuery('calendars.list', fields.includes('calendarId') ? {} : null);
  const pipelines = usePipelines([], fields.includes('pipelineId'));
  const numbers = useToolQuery('phone-numbers.list', fields.includes('numberId') ? {} : null);
  const adCampaigns = useToolQuery('ad-campaigns.list', fields.includes('adCampaignId') ? { limit: 200 } : null);
  const adSets = useToolQuery('ad-sets.list', fields.includes('adSetId') ? { limit: 200 } : null);
  const ads = useToolQuery('ads.list', fields.includes('adId') ? { limit: 200 } : null);
  const noneNames = useNoneNames(metric);
  return (field, value) => {
    if (value === null) return noneNames[field] ?? t(PERSON_KEYS.has(field) ? 'money.report.unassigned' : SOURCE_KEYS.has(field) ? 'money.report.noSource' : 'money.report.none');
    if (PERSON_KEYS.has(field)) return byId(value)?.name ?? value;
    const said = t(`money.report.value.${field}.${value}` as MessageKey);
    if (said) return said;
    if (field === 'calendarId') return calendars.data?.calendars.find((c) => c.id === value)?.name ?? value;
    if (field === 'pipelineId') return pipelines.find(value)?.name ?? value;
    if (field === 'adCampaignId') return adCampaigns.data?.adCampaigns.find((c) => c.id === value)?.name ?? value;
    if (field === 'adSetId') return adSets.data?.adSets.find((c) => c.id === value)?.name ?? value;
    if (field === 'adId') return ads.data?.ads.find((c) => c.id === value)?.name ?? value;
    if (field === 'numberId') {
      const found = numbers.data?.numbers.find((n) => n.id === value);
      return found ? found.name || found.number : value;
    }
    return value;
  };
}

export function useNoneNames(metric: string | null): Readonly<Record<string, string>> {
  const metrics = useToolQuery('metrics.list', metric ? {} : null);
  return metrics.data?.metrics.find((m) => m.key === metric)?.noneNames ?? {};
}

const fieldsOf = (result: MetricResult | null) => Object.keys(result?.rows[0]?.key ?? {});

export function useRowLabel(result: MetricResult | null = null): (key: Record<string, string | null>) => string {
  const { t } = useApp();
  const valueLabel = useValueLabel(fieldsOf(result), result?.metric ?? null);
  return (key) => Object.entries(key).map(([k, v]) => valueLabel(k, v)).join(' · ') || t('money.report.none');
}

function useDateLabel(byMonth: boolean): { short: (date: string) => string; long: (date: string) => string } {
  const { prefs, format } = useApp();
  return useMemo(() => {
    const at = (date: string) => new Date(`${date}T12:00:00`);
    const short = new Intl.DateTimeFormat(prefs.dateLocale, byMonth ? { month: 'short', year: '2-digit' } : { day: 'numeric', month: 'short' });
    return { short: (d) => short.format(at(d)), long: (d) => format.date(at(d)) };
  }, [prefs.dateLocale, byMonth, format]);
}

function HiddenTable({ caption, rows }: { caption: string; rows: { label: string; value: string }[] }) {
  return (
    <div className="sr-only">
      <table>
        <caption>{caption}</caption>
        <tbody>
          {rows.map((r, i) => (
            <tr key={`${r.label}-${i}`}>
              <th scope="row">{r.label}</th>
              <td>{r.value}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export function thin<T>(points: readonly T[], target: number, y: (p: T) => number): T[] {
  if (points.length <= target || target < 3) return [...points];
  const out: T[] = [points[0] as T];
  const size = (points.length - 2) / (target - 2);
  let a = 0;
  for (let i = 0; i < target - 2; i++) {
    const start = Math.floor((i + 1) * size) + 1;
    const end = Math.min(Math.floor((i + 2) * size) + 1, points.length);
    let avgX = 0;
    let avgY = 0;
    for (let j = start; j < end; j++) {
      avgX += j;
      avgY += y(points[j] as T);
    }
    avgX /= Math.max(1, end - start);
    avgY /= Math.max(1, end - start);
    const from = Math.floor(i * size) + 1;
    const to = Math.floor((i + 1) * size) + 1;
    let best = from;
    let most = -1;
    const ay = y(points[a] as T);
    for (let j = from; j < to; j++) {
      const area = Math.abs((a - avgX) * (y(points[j] as T) - ay) - (a - j) * (avgY - ay));
      if (area > most) {
        most = area;
        best = j;
      }
    }
    out.push(points[best] as T);
    a = best;
  }
  out.push(points[points.length - 1] as T);
  return out;
}

export function ChangePill({ change, trend, riseIsGood, testId }: { change: number | null; trend: 'up' | 'down' | 'flat'; riseIsGood: boolean; testId?: string }) {
  const { t } = useApp();
  const changeText = useChangeText();
  if (trend === 'flat') return <span className="shrink-0 rounded-sm bg-chip px-1.5 text-caption-medium text-text-muted" data-testid={testId} data-trend={trend}>{t('money.report.chart.noChange')}</span>;
  const good = (trend === 'up') === riseIsGood;
  return (
    <span
      className={cn('inline-flex shrink-0 items-center gap-1 rounded-sm px-1.5 text-caption-medium tabular-nums', good ? 'bg-success-soft text-success' : 'bg-danger-soft text-danger')}
      data-testid={testId}
      data-trend={trend}
      data-good={good}
    >
      <svg viewBox="0 0 8 8" className={cn('size-2 fill-current', trend === 'down' && 'rotate-180')} aria-hidden="true">
        <path d="M4 1 7 6H1z" />
      </svg>
      <span className="sr-only">{t(good ? 'money.report.chart.good' : 'money.report.chart.bad')}</span>
      {change === null ? t('money.report.chart.fromNothing') : changeText(change)}
    </span>
  );
}

export function Sparkline({ result }: { result: MetricResult }) {
  const id = useId().replace(/:/g, '');
  const data = useMemo(() => {
    const before = result.previous?.series ?? [];
    return thin(
      result.series.map((p, i) => ({ v: drawn(p.value, result.unit), p: before[i]?.value ?? null })),
      120,
      (d) => d.v ?? 0,
    );
  }, [result]);
  if (data.length < 2) return null;
  return (
    <div className="h-full min-h-12 w-full" aria-hidden="true" data-testid="sparkline">
      <ResponsiveContainer width="100%" height="100%">
        <ComposedChart accessibilityLayer={false} data={data} margin={{ top: 4, right: 0, bottom: 0, left: 0 }}>
          <defs>
            <linearGradient id={`spark-${id}`} x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor="var(--chart-1)" stopOpacity={0.2} />
              <stop offset="100%" stopColor="var(--chart-1)" stopOpacity={0} />
            </linearGradient>
          </defs>
          <YAxis hide domain={[0, 'auto']} />
          {result.previous ? <Line type="monotone" dataKey="p" stroke="var(--border-strong)" strokeWidth={1.5} dot={false} isAnimationActive={false} connectNulls /> : null}
          <Area type="monotone" dataKey="v" stroke="var(--chart-1)" strokeWidth={2} fill={`url(#spark-${id})`} dot={false} connectNulls {...motion(data.length)} />
        </ComposedChart>
      </ResponsiveContainer>
    </div>
  );
}

export const vsKey = (previous: NonNullable<MetricResult['previous']>) => (previous.compare === 'previous-year' ? 'money.report.chart.vsLastYear' : 'money.report.chart.vsBefore');

export function KpiTile({ label, note, result, riseIsGood, testId, loading = false }: { label: string; note?: string; result: MetricResult | null; riseIsGood: boolean; testId?: string; loading?: boolean }) {
  const { t } = useApp();
  const figure = useFigureText();
  const previous = shownComparison(result);
  return (
    <div className="flex h-full min-w-0 flex-col gap-2 overflow-hidden rounded-lg border border-border bg-surface p-4" data-testid={testId} data-slot="kpi">
      {note ? (
        <span className="flex shrink-0 flex-col">
          <span className="truncate text-small text-text-secondary">{label}</span>
          <span className="truncate text-caption text-text-muted" data-testid="kpi-note">
            {note}
          </span>
        </span>
      ) : (
        <span className="shrink-0 truncate text-small text-text-secondary">{label}</span>
      )}
      {loading || !result ? (
        <span aria-busy className="h-8 w-28 shrink-0 animate-pulse rounded-sm bg-chip" />
      ) : (
        <span className="shrink-0 truncate text-figure text-text tabular-nums" data-testid="kpi-value">
          {figure(result.total, result.unit)}
        </span>
      )}
      {previous ? (
        <span className="flex min-w-0 shrink-0 items-center gap-2 text-small text-text-muted">
          <ChangePill change={previous.change} trend={previous.trend} riseIsGood={riseIsGood} testId="kpi-change" />
          <span className="min-w-0 truncate tabular-nums" title={t(vsKey(previous), { value: figure(previous.total, result?.unit ?? 'count') })}>
            {t(vsKey(previous), { value: figure(previous.total, result?.unit ?? 'count') })}
          </span>
        </span>
      ) : null}
      {result && result.series.length > 1 && !result.series.every(isNothing) ? (
        <div className="flex min-h-0 flex-1 flex-col justify-end overflow-hidden">
          <Sparkline result={result} />
        </div>
      ) : null}
    </div>
  );
}

function TrendTooltip({ active, payload, unit, currency, dates, riseIsGood, names }: TooltipArgs & { unit: Unit; currency: string | null; dates: ReturnType<typeof useDateLabel>; riseIsGood: boolean; names: Record<string, string> }) {
  const show = useMetricValue();
  const changeText = useChangeText();
  const row = payload?.[0]?.payload as TrendPoint | undefined;
  if (!active || !row) return null;
  const change = row.v !== null && row.p !== null && row.p !== 0 ? (row.v - row.p) / Math.abs(row.p) : null;
  return (
    <div className="flex min-w-44 flex-col gap-1.5 glass rounded-md px-3 py-2" data-testid="chart-tooltip">
      <div className="flex items-center gap-2">
        <span className="h-0.5 w-3 rounded-full bg-chart-1" aria-hidden="true" />
        <span className="text-small text-text-muted">{dates.long(row.date)}</span>
      </div>
      <span className="text-body-medium text-text tabular-nums">{show(row.v, unit, currency)}</span>
      {Object.entries(names).map(([key, name], i) => (
        <div key={key} className="flex items-center justify-between gap-3 text-small">
          <span className="flex items-center gap-1.5 text-text-secondary">
            <span className={cn('h-0.5 w-3 rounded-full', SERIES_BG[(i + 1) % SERIES_BG.length])} aria-hidden="true" />
            {name}
          </span>
          <span className="text-text tabular-nums">{show(typeof row[key] === 'number' ? row[key] : null, unit, currency)}</span>
        </div>
      ))}
      {row.p !== null && row.pDate ? (
        <div className="flex items-center justify-between gap-3 border-t border-border pt-1.5 text-small">
          <span className="flex items-center gap-1.5 text-text-muted">
            <span className="h-0.5 w-3 rounded-full bg-border-strong" aria-hidden="true" />
            {dates.long(row.pDate)}
          </span>
          <span className="text-text-secondary tabular-nums">{show(row.p, unit, currency)}</span>
        </div>
      ) : null}
      {change !== null ? <span className={cn('self-start text-caption-medium tabular-nums', (change >= 0) === riseIsGood ? 'text-success' : 'text-danger')}>{changeText(change)}</span> : null}
    </div>
  );
}

const SERIES_BG = ['bg-chart-1', 'bg-chart-2', 'bg-chart-3', 'bg-chart-4', 'bg-chart-5'] as const;

interface TooltipArgs {
  active?: boolean;
  payload?: readonly { payload?: unknown }[];
}

interface TrendPoint {
  date: string;
  v: number | null;
  p: number | null;
  pDate: string | null;
  [key: string]: unknown;
}

export function SeriesChart({
  result,
  caption,
  kind = 'line',
  extra = [],
  riseIsGood = true,
}: {
  result: MetricResult;
  caption: string;
  kind?: 'line' | 'bar';
  extra?: { name: string; result: MetricResult }[];
  riseIsGood?: boolean;
}) {
  const show = useMetricValue();
  const id = useId().replace(/:/g, '');
  const byMonth = result.series.length > 1 && Date.parse(result.series[1]?.date ?? '') - Date.parse(result.series[0]?.date ?? '') > 20 * 86_400_000;
  const dates = useDateLabel(byMonth);
  const currency = result.total.currency;
  const tick = useTick(result.unit, currency);
  const data = useMemo(() => {
    const before = result.previous?.series ?? [];
    const all: TrendPoint[] = result.series.map((p, i) => ({
      date: p.date,
      v: drawn(p.value, result.unit),
      p: before[i]?.value ?? null,
      pDate: before[i]?.date ?? null,
      ...Object.fromEntries(extra.map((e, k) => [`s${k}`, e.result.series[i]?.value ?? 0])),
    }));
    return thin(all, MAX_POINTS, (d) => d.v ?? 0);
  }, [result, extra]);
  const names = Object.fromEntries(extra.map((e, k) => [`s${k}`, e.name]));
  const top = data.reduce((most, d) => Math.max(most, d.v ?? 0, d.p ?? 0), 0);
  const ticks = roundTicks(top, result.unit);
  const axisWidth = Math.max(36, Math.ceil(ticks.reduce((most, v) => Math.max(most, tick(v).length), 0) * 7 + 12));
  const anim = motion(result.series.length);
  const axes = (
    <>
      <CartesianGrid stroke="var(--border)" vertical={false} />
      <XAxis dataKey="date" tickFormatter={dates.short} tick={TICK} tickLine={false} axisLine={false} minTickGap={32} interval="preserveStartEnd" tickMargin={8} />
      <YAxis tick={TICK} tickLine={false} axisLine={false} width={axisWidth} tickFormatter={tick} ticks={ticks} domain={[0, ticks.at(-1) ?? 1]} interval={0} />
    </>
  );
  const tooltip = (
    <Tooltip
      cursor={kind === 'bar' ? { fill: 'var(--hover)' } : { stroke: 'var(--border-strong)', strokeWidth: 1 }}
      content={(props) => <TrendTooltip active={props.active === true} payload={props.payload} unit={result.unit} currency={currency} dates={dates} riseIsGood={riseIsGood} names={names} />}
      isAnimationActive={false}
    />
  );
  return (
    <figure className="flex h-full min-h-52 flex-col" data-testid="series-chart" data-kind={kind} data-points={data.length}>
      <div className="min-h-0 flex-1" aria-hidden="true">
        <ResponsiveContainer width="100%" height="100%" minHeight={200}>
          {kind === 'bar' ? (
            <BarChart accessibilityLayer={false} data={data} margin={{ top: 8, right: 4, bottom: 0, left: 0 }} barCategoryGap="20%">
              {axes}
              {tooltip}
              <Bar dataKey="v" name={caption} fill={colour(0)} radius={[4, 4, 0, 0]} maxBarSize={24} {...anim} />
            </BarChart>
          ) : (
            <ComposedChart accessibilityLayer={false} data={data} margin={{ top: 8, right: 4, bottom: 0, left: 0 }}>
              <defs>
                <linearGradient id={`area-${id}`} x1="0" y1="0" x2="0" y2="1">
                  <stop offset="0%" stopColor="var(--chart-1)" stopOpacity={0.16} />
                  <stop offset="100%" stopColor="var(--chart-1)" stopOpacity={0} />
                </linearGradient>
              </defs>
              {axes}
              {tooltip}
              {result.previous ? <Line type="monotone" dataKey="p" name="previous" stroke="var(--border-strong)" strokeWidth={1.5} dot={false} activeDot={false} connectNulls {...anim} /> : null}
              {extra.map((e, k) => (
                <Line key={e.name} type="monotone" dataKey={`s${k}`} name={e.name} stroke={colour(k + 1)} strokeWidth={2} dot={false} activeDot={{ r: 4, stroke: 'var(--surface)', strokeWidth: 2 }} {...anim} />
              ))}
              <Area
                type="monotone"
                dataKey="v"
                name={caption}
                stroke="var(--chart-1)"
                strokeWidth={2}
                connectNulls
                fill={`url(#area-${id})`}
                dot={false}
                activeDot={{ r: 4, stroke: 'var(--surface)', strokeWidth: 2, fill: 'var(--chart-1)' }}
                {...anim}
              />
            </ComposedChart>
          )}
        </ResponsiveContainer>
      </div>
      {extra.length > 0 ? <Legend items={[caption, ...extra.map((e) => e.name)]} line /> : null}
      <HiddenTable caption={caption} rows={data.map((d) => ({ label: dates.long(d.date), value: show(d.v, result.unit, currency) }))} />
    </figure>
  );
}

function Legend({ items, line = false }: { items: readonly string[]; line?: boolean }) {
  return (
    <ul className="flex flex-wrap gap-x-4 gap-y-1 pt-2 text-small text-text-secondary" data-testid="chart-legend">
      {items.map((name, i) => (
        <li key={name} className="flex min-w-0 items-center gap-1.5">
          <span className={cn('shrink-0', line ? 'h-0.5 w-3 rounded-full' : 'size-2.5 rounded-xs', name === OTHER ? 'bg-border-strong' : SERIES_BG[i % SERIES_BG.length])} aria-hidden="true" />
          <span className="truncate">{name}</span>
        </li>
      ))}
    </ul>
  );
}

const OTHER = '\u0000other';

interface Slice {
  label: string;
  value: number;
  slot: number | null;
}

function useSlices(result: MetricResult): { slices: Slice[]; total: number } {
  const labelOf = useRowLabel(result);
  return useMemo(() => {
    const rows = result.rows.map((r) => ({ label: labelOf(r.key), value: r.value ?? 0 })).filter((r) => r.value > 0);
    rows.sort((a, b) => b.value - a.value);
    const total = rows.reduce((sum, r) => sum + r.value, 0);
    const shown = rows.length > MAX_SERIES ? rows.slice(0, MAX_SERIES - 1) : rows;
    const rest = rows.slice(shown.length).reduce((sum, r) => sum + r.value, 0);
    const byName = [...shown].map((r) => r.label).sort((a, b) => a.localeCompare(b));
    const slices: Slice[] = shown.map((r) => ({ ...r, slot: byName.indexOf(r.label) }));
    if (rest > 0) slices.push({ label: OTHER, value: rest, slot: null });
    return { slices, total };
  }, [result, labelOf]);
}

const slotFill = (slot: number | null) => (slot === null ? 'var(--border-strong)' : colour(slot));
const slotBg = (slot: number | null) => (slot === null ? 'bg-border-strong' : (SERIES_BG[slot % SERIES_BG.length] ?? SERIES_BG[0]));

export function DonutChart({ result, caption }: { result: MetricResult; caption: string }) {
  const { t } = useApp();
  const show = useMetricValue();
  const figure = useFigureText();
  const compact = useTick(result.unit, result.total.currency);
  const { slices, total } = useSlices(result);
  const centre = result.total.value === null ? figure(result.total, result.unit) : compact(result.total.value);
  const share = useShare();
  const name = (s: Slice) => (s.label === OTHER ? t('money.report.chart.other') : s.label);
  return (
    <figure className="flex h-full flex-col gap-4 sm:flex-row sm:items-center" data-testid="donut-chart">
      <div className="relative mx-auto size-40 shrink-0" aria-hidden="true">
        <ResponsiveContainer width="100%" height="100%">
          <PieChart accessibilityLayer={false}>
            <Pie data={slices} dataKey="value" nameKey="label" innerRadius="72%" outerRadius="100%" stroke="var(--surface)" strokeWidth={2} startAngle={90} endAngle={-270} {...motion(slices.length)}>
              {slices.map((s) => (
                <Cell key={s.label} fill={slotFill(s.slot)} />
              ))}
            </Pie>
          </PieChart>
        </ResponsiveContainer>
        <div className="pointer-events-none absolute inset-0 flex flex-col items-center justify-center text-center">
          <span className="text-caption text-text-muted">{t('money.report.chart.total')}</span>
          <span className="max-w-28 truncate text-heading text-text tabular-nums" title={figure(result.total, result.unit)}>
            {centre}
          </span>
        </div>
      </div>
      <ul className="flex min-w-0 flex-1 flex-col gap-1.5" data-testid="chart-legend">
        {slices.map((s) => (
          <li key={s.label} className="flex min-w-0 items-center gap-2 text-small">
            <span className={cn('size-2.5 shrink-0 rounded-xs', slotBg(s.slot))} aria-hidden="true" />
            <span className="min-w-0 flex-1 truncate text-text-secondary">{name(s)}</span>
            <span className="text-text tabular-nums">{show(s.value, result.unit, result.total.currency)}</span>
            <span className="w-12 text-end text-text-muted tabular-nums">{share(s.value, total)}</span>
          </li>
        ))}
      </ul>
      <HiddenTable caption={caption} rows={slices.map((s) => ({ label: name(s), value: `${show(s.value, result.unit, result.total.currency)} (${share(s.value, total)})` }))} />
    </figure>
  );
}

function useShare(): (value: number, total: number) => string {
  const { prefs } = useApp();
  return (value, total) => (total > 0 ? new Intl.NumberFormat(prefs.locale, { style: 'percent', maximumFractionDigits: value / total < 0.1 ? 1 : 0 }).format(value / total) : '—');
}

export function Leaderboard({ result, caption, ranked = true, testId = 'leaderboard' }: { result: MetricResult; caption: string; ranked?: boolean; testId?: string }) {
  const { t } = useApp();
  const show = useMetricValue();
  const share = useShare();
  const labelOf = useRowLabel(result);
  const rows = useMemo(
    () => result.rows.map((r) => ({ label: labelOf(r.key), value: r.value, currency: r.currency ?? result.total.currency })).sort((a, b) => (b.value ?? Number.NEGATIVE_INFINITY) - (a.value ?? Number.NEGATIVE_INFINITY)),
    [result, labelOf],
  );
  const top = rows[0]?.value ?? 0;
  const total = rows.reduce((sum, r) => sum + (r.value ?? 0), 0);
  const whole = result.total.value;
  const parts = whole !== null && rows.every((r) => r.value !== null && r.value >= 0) && Math.abs(total - whole) <= Math.max(1, Math.abs(whole)) * 1e-6;
  const shown = rows.slice(0, 10);
  return (
    <figure className="flex flex-col" data-testid={testId}>
      <table className="w-full border-separate border-spacing-y-1 text-small">
        <caption className="sr-only">{caption}</caption>
        <thead className="sr-only">
          <tr>
            {ranked ? <th scope="col">{t('money.report.chart.rank')}</th> : null}
            <th scope="col">{t('money.report.chart.name')}</th>
            <th scope="col">{t('money.report.value')}</th>
            <th scope="col">{t('money.report.chart.share')}</th>
          </tr>
        </thead>
        <tbody>
          {shown.map((r, i) => (
            <tr key={`${r.label}-${i}`} className="group">
              {ranked ? <td className="w-6 pe-2 align-middle text-caption text-text-muted tabular-nums">{i + 1}</td> : null}
              <td className="w-full max-w-0 pe-3 align-middle">
                <div className="flex flex-col gap-1">
                  <span className="truncate text-text">{r.label}</span>
                  <span className="block h-1.5 overflow-hidden rounded-full bg-chip" aria-hidden="true">
                    <span className="block h-full rounded-full bg-chart-1 transition-all duration-300 ease-out motion-reduce:transition-none w-[var(--bar)]" style={{ '--bar': `${top > 0 && r.value !== null && r.value > 0 ? Math.max(2, (r.value / top) * 100) : 0}%` } as CSSProperties} />
                  </span>
                </div>
              </td>
              <td className="whitespace-nowrap pe-3 text-end align-middle text-text tabular-nums">{show(r.value, result.unit, r.currency)}</td>
              <td className="w-12 whitespace-nowrap text-end align-middle text-text-muted tabular-nums">{parts && r.value !== null ? share(r.value, total) : '—'}</td>
            </tr>
          ))}
        </tbody>
      </table>
      {rows.length > shown.length ? <p className="pt-1 text-caption text-text-muted">{t('money.report.chart.moreRows', { count: rows.length - shown.length })}</p> : null}
    </figure>
  );
}

export function FunnelChart({ result, caption }: { result: MetricResult; caption: string }) {
  const { t } = useApp();
  const show = useMetricValue();
  const share = useShare();
  const labelOf = useRowLabel(result);
  const stages = useMemo(() => result.rows.map((r) => ({ label: labelOf(r.key), value: r.value ?? 0 })).sort((a, b) => b.value - a.value), [result, labelOf]);
  const first = stages[0]?.value ?? 0;
  return (
    <figure className="flex flex-col gap-0.5" data-testid="funnel-chart">
      <ol className="flex flex-col">
        {stages.map((s, i) => {
          const before = stages[i - 1];
          return (
            <li key={`${s.label}-${i}`} className="flex flex-col">
              {before ? (
                <span className="flex items-center justify-center gap-1 py-0.5 text-caption text-text-muted tabular-nums" data-testid="funnel-step">
                  <svg viewBox="0 0 8 8" className="size-2 rotate-180 fill-current" aria-hidden="true">
                    <path d="M4 1 7 6H1z" />
                  </svg>
                  {t('money.report.chart.wentOn', { percent: share(s.value, before.value) })}
                </span>
              ) : null}
              <div className="flex items-center gap-3">
                <span className="w-28 shrink-0 truncate text-small text-text-secondary max-sm:w-20">{s.label}</span>
                <span className="flex h-7 min-w-0 flex-1 justify-center" aria-hidden="true">
                  <span
                    className="h-full w-[var(--bar)] rounded-sm bg-chart-1 opacity-[var(--fade)] transition-all duration-300 ease-out motion-reduce:transition-none"
                    style={{ '--bar': `${first > 0 ? Math.max(2, (s.value / first) * 100) : 0}%`, '--fade': String(Math.max(0.45, 1 - i * 0.12)) } as CSSProperties}
                  />
                </span>
                <span className="flex w-20 shrink-0 flex-col items-end text-small tabular-nums">
                  <span className="text-text">{show(s.value, result.unit, result.total.currency)}</span>
                  <span className="text-caption text-text-muted">{share(s.value, first)}</span>
                </span>
              </div>
            </li>
          );
        })}
      </ol>
      <HiddenTable caption={caption} rows={stages.map((s) => ({ label: s.label, value: `${show(s.value, result.unit, result.total.currency)} (${share(s.value, first)})` }))} />
    </figure>
  );
}

export function StackedBars({ result, caption }: { result: MetricResult; caption: string }) {
  const { t } = useApp();
  const show = useMetricValue();
  const valueLabel = useValueLabel(fieldsOf(result), result.metric);
  const [outer, inner] = Object.keys(result.rows[0]?.key ?? {});
  const model = useMemo(() => {
    const parts = new Map<string, number>();
    const bars = new Map<string, Map<string, number>>();
    for (const r of result.rows) {
      const a = valueLabel(outer ?? '', r.key[outer ?? ''] ?? null);
      const b = valueLabel(inner ?? '', r.key[inner ?? ''] ?? null);
      const v = r.value ?? 0;
      parts.set(b, (parts.get(b) ?? 0) + v);
      const bar = bars.get(a) ?? new Map<string, number>();
      bar.set(b, (bar.get(b) ?? 0) + v);
      bars.set(a, bar);
    }
    const ranked = [...parts.entries()].sort((x, y) => y[1] - x[1]).map(([k]) => k);
    const kept = ranked.length > MAX_SERIES ? ranked.slice(0, MAX_SERIES - 1) : ranked;
    const byName = [...kept].sort((x, y) => x.localeCompare(y));
    const keys = [...kept, ...(ranked.length > kept.length ? [OTHER] : [])];
    const rows = [...bars.entries()]
      .map(([label, bar]) => {
        const values = keys.map((k) => (k === OTHER ? [...bar.entries()].filter(([b]) => !kept.includes(b)).reduce((s, [, v]) => s + v, 0) : (bar.get(k) ?? 0)));
        return { label, values, total: values.reduce((s, v) => s + v, 0) };
      })
      .sort((x, y) => y.total - x.total)
      .slice(0, 8);
    return { keys, slots: keys.map((k) => (k === OTHER ? null : byName.indexOf(k))), rows, top: rows.reduce((most, r) => Math.max(most, r.total), 0) };
  }, [result, outer, inner, valueLabel]);
  const name = (k: string) => (k === OTHER ? t('money.report.chart.other') : k);
  return (
    <figure className="flex flex-col gap-2" data-testid="stacked-bars">
      <ul className="flex flex-col gap-2.5">
        {model.rows.map((r) => (
          <li key={r.label} className="flex flex-col gap-1">
            <span className="flex items-baseline justify-between gap-3 text-small">
              <span className="truncate text-text-secondary">{r.label}</span>
              <span className="text-text tabular-nums">{show(r.total, result.unit, result.total.currency)}</span>
            </span>
            <span className="flex h-3 w-[var(--bar)] gap-0.5" style={{ '--bar': `${model.top > 0 ? Math.max(2, (r.total / model.top) * 100) : 0}%` } as CSSProperties} aria-hidden="true">
              {r.values.map((v, i) =>
                v > 0 ? (
                  <span
                    key={model.keys[i]}
                    className={cn('h-full min-w-0.5 first:rounded-s-sm last:rounded-e-sm grow-[var(--part)]', slotBg(model.slots[i] ?? null))}
                    style={{ '--part': String(v) } as CSSProperties}
                    title={`${name(model.keys[i] ?? '')}: ${show(v, result.unit, result.total.currency)}`}
                  />
                ) : null,
              )}
            </span>
          </li>
        ))}
      </ul>
      <ul className="flex flex-wrap gap-x-4 gap-y-1 pt-1 text-small text-text-secondary" data-testid="chart-legend">
        {model.keys.map((k, i) => (
          <li key={k} className="flex items-center gap-1.5">
            <span className={cn('size-2.5 rounded-xs', slotBg(model.slots[i] ?? null))} aria-hidden="true" />
            {name(k)}
          </li>
        ))}
      </ul>
      <HiddenTable caption={caption} rows={model.rows.flatMap((r) => r.values.map((v, i) => ({ label: `${r.label} · ${name(model.keys[i] ?? '')}`, value: show(v, result.unit, result.total.currency) })))} />
    </figure>
  );
}

export function Heatmap({ result, caption }: { result: MetricResult; caption: string }) {
  const { t } = useApp();
  const show = useMetricValue();
  const valueLabel = useValueLabel(fieldsOf(result), result.metric);
  const [rowKey, colKey] = Object.keys(result.rows[0]?.key ?? {});
  const model = useMemo(() => {
    const cells = new Map<string, number>();
    const rowTotals = new Map<string, number>();
    const colTotals = new Map<string, number>();
    for (const r of result.rows) {
      const a = valueLabel(rowKey ?? '', r.key[rowKey ?? ''] ?? null);
      const b = colKey === undefined ? t('money.report.chart.total') : valueLabel(colKey, r.key[colKey] ?? null);
      const v = r.value ?? 0;
      cells.set(`${a}\u0000${b}`, (cells.get(`${a}\u0000${b}`) ?? 0) + v);
      rowTotals.set(a, (rowTotals.get(a) ?? 0) + v);
      colTotals.set(b, (colTotals.get(b) ?? 0) + v);
    }
    const rows = [...rowTotals.entries()].sort((x, y) => y[1] - x[1]).slice(0, 12).map(([k]) => k);
    const cols = [...colTotals.entries()].sort((x, y) => y[1] - x[1]).slice(0, 12).map(([k]) => k);
    const max = [...cells.values()].reduce((most, v) => Math.max(most, v), 0);
    return { rows, cols, cells, max };
  }, [result, rowKey, colKey, valueLabel, t]);
  const cell = (r: string, c: string) => model.cells.get(`${r}\u0000${c}`) ?? 0;
  const strength = (v: number) => (model.max > 0 ? 0.06 + 0.94 * (v / model.max) : 0.06);
  return (
    <figure className="flex flex-col gap-2 overflow-x-auto" data-testid="heatmap">
      <table className="border-separate border-spacing-0.5 text-caption">
        <caption className="sr-only">{caption}</caption>
        <thead>
          <tr>
            <th scope="col" className="sr-only">
              {t('money.report.chart.name')}
            </th>
            {model.cols.map((c) => (
              <th key={c} scope="col" className="max-w-20 truncate px-1 pb-1 text-center font-normal text-text-muted">
                {c}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {model.rows.map((r) => (
            <tr key={r}>
              <th scope="row" className="max-w-32 truncate pe-2 text-start font-normal text-text-secondary">
                {r}
              </th>
              {model.cols.map((c) => {
                const v = cell(r, c);
                const s = strength(v);
                return (
                  <td key={c} className="p-0">
                    <span
                      className={cn('relative flex h-8 min-w-10 items-center justify-center overflow-hidden rounded-xs tabular-nums', s > 0.55 ? 'text-surface' : 'text-text')}
                      title={`${r} · ${c}: ${show(v, result.unit, result.total.currency)}`}
                      data-testid="heatmap-cell"
                    >
                      <span className="absolute inset-0 bg-chart-1 opacity-[var(--heat)]" style={{ '--heat': String(s) } as CSSProperties} aria-hidden="true" />
                      <span className="relative">{v > 0 ? show(v, result.unit, result.total.currency) : ''}</span>
                    </span>
                  </td>
                );
              })}
            </tr>
          ))}
        </tbody>
      </table>
    </figure>
  );
}

export function BreakdownChart({ result, caption, kind }: { result: MetricResult; caption: string; kind: 'bar' | 'pie' | 'funnel' }) {
  if (kind === 'pie') return <DonutChart result={result} caption={caption} />;
  if (kind === 'funnel') return <FunnelChart result={result} caption={caption} />;
  if (Object.keys(result.rows[0]?.key ?? {}).length > 1) return <StackedBars result={result} caption={caption} />;
  return <Leaderboard result={result} caption={caption} ranked={false} testId="breakdown-bars" />;
}

export function EmptyFigure() {
  const { t } = useApp();
  return (
    <div className="flex min-h-32 items-center justify-center px-4 text-center" data-testid="chart-empty">
      <span className="text-body-medium text-text">{t('money.report.noData')}</span>
    </div>
  );
}
