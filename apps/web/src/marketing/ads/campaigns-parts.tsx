// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Icon, cn } from '@mados/ui';
import { addDays, addMonths, dateOf, firstDateOf, type LocalDate } from '@mados/shared/local-time';
import { Globe } from 'lucide-react';
import type { ToolInput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { microsToDecimal } from '../../i18n/format.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { PeriodSelect, type CompareChoice } from '../../money/reporting/dashboard-part.tsx';
import { PRESETS, type Preset } from '../../money/reporting/types.ts';
import { useZone } from '../common.tsx';
import { periodInput } from '../figures.tsx';
import type { AdsSearchChange } from './ad-manager.tsx';
import { useAdMoney, useNetworkLabel, type AdFigures } from './common.tsx';
import type { AdsSearch } from './search.ts';

type PeriodAddress = Pick<AdsSearch, 'period' | 'from' | 'to'>;

type PeriodChange = AdsSearchChange;

const DEFAULT_PRESET: Preset = 'last-30-days';

const presetOf = (value: unknown): Preset | undefined => (typeof value === 'string' && (PRESETS as readonly string[]).includes(value) ? (value as Preset) : undefined);

export const NO_PERIOD: PeriodChange = { period: undefined, from: undefined, to: undefined };

export interface AdPeriod {
  from: string;
  to: string;
  preset: Preset | null;
  chosen: boolean;
  zone: string;
}

function daysOf(preset: Preset, today: LocalDate): { from: LocalDate; to: LocalDate } {
  const week = firstDateOf(today, 'week');
  const month = firstDateOf(today, 'month');
  switch (preset) {
    case 'today':
      return { from: today, to: today };
    case 'yesterday':
      return { from: addDays(today, -1), to: addDays(today, -1) };
    case 'this-week':
      return { from: week, to: addDays(week, 6) };
    case 'last-week':
      return { from: addDays(week, -7), to: addDays(week, -1) };
    case 'this-month':
      return { from: month, to: addDays(addMonths(month, 1), -1) };
    case 'last-month':
      return { from: addMonths(month, -1), to: addDays(month, -1) };
    case 'last-7-days':
      return { from: addDays(today, -6), to: today };
    case 'last-30-days':
      return { from: addDays(today, -29), to: today };
    case 'last-90-days':
      return { from: addDays(today, -89), to: today };
    case 'this-year': {
      const year = `${today.slice(0, 4)}-01-01` as LocalDate;
      return { from: year, to: addDays(addMonths(year, 12), -1) };
    }
    case 'last-12-months':
      return { from: addDays(addMonths(today, -12), 1), to: today };
  }
}

export function useAdPeriod(search: PeriodAddress): AdPeriod {
  const zone = useZone();
  if (search.from && search.to) return { from: search.from, to: search.to, preset: null, chosen: true, zone };
  const named = presetOf(search.period);
  const preset = named ?? DEFAULT_PRESET;
  return { ...daysOf(preset, dateOf(Date.now(), zone)), preset, chosen: named !== undefined && named !== DEFAULT_PRESET, zone };
}

export interface AdFilter {
  field: 'network' | 'adCampaignId';
  op: 'is';
  value: string;
}

export function metricsInput(period: AdPeriod, filter: AdFilter | undefined): Omit<ToolInput<'metrics.query'>, 'metric'> | null {
  const span = periodInput({ from: period.from, to: period.to }, period.zone);
  return span ? { period: span, timeZone: period.zone, interval: 'day', compare: 'previous-period', ...(filter ? { filter } : {}) } : null;
}

export function AdPeriodPicker({ search, set, testId, compare }: { search: PeriodAddress; set: (change: AdsSearchChange) => void; testId: string; compare?: CompareChoice }) {
  const choose = (preset: Preset) => {
    const change: PeriodChange = { period: preset === DEFAULT_PRESET ? undefined : preset, from: undefined, to: undefined };
    set(change);
  };
  return (
    <div data-testid={testId}>
      <PeriodSelect value={presetOf(search.period) ?? DEFAULT_PRESET} onChange={choose} custom={{ from: search.from, to: search.to, onChange: (from, to) => set({ from: from || undefined, to: to || undefined }) }} {...(compare ? { compare } : {})} />
    </div>
  );
}

export function NetworkMark({ network, className }: { network: string; className?: string }) {
  const label = useNetworkLabel();
  return (
    <span className={cn('inline-flex min-w-0 items-center gap-1 text-small text-text-muted', className)} data-network={network}>
      <Icon icon={Globe} size="xs" className="shrink-0" />
      <span className="truncate">{label(network)}</span>
    </span>
  );
}

export const FIGURE_KEYS = ['spend', 'leads', 'clicks', 'costPerLead', 'ctr', 'cpc', 'results', 'impressions', 'cpm', 'conversions', 'costPerConversion'] as const;
export type FigureKey = (typeof FIGURE_KEYS)[number];

type MoneyField = 'spendMicros' | 'costPerLeadMicros' | 'cpcMicros' | 'cpmMicros' | 'costPerConversionMicros';
type CountField = 'leads' | 'clicks' | 'results' | 'impressions' | 'conversions';

const MONEY: Readonly<Partial<Record<FigureKey, MoneyField>>> = { spend: 'spendMicros', costPerLead: 'costPerLeadMicros', cpc: 'cpcMicros', cpm: 'cpmMicros', costPerConversion: 'costPerConversionMicros' };
const COUNT: Readonly<Partial<Record<FigureKey, CountField>>> = { leads: 'leads', clicks: 'clicks', results: 'results', impressions: 'impressions', conversions: 'conversions' };

const FIGURE_LABEL = { spend: 'ads.campaigns.figure.spend', leads: 'ads.campaigns.figure.leads', clicks: 'ads.campaigns.figure.clicks', costPerLead: 'ads.campaigns.figure.costPerLead', ctr: 'ads.campaigns.figure.ctr', cpc: 'ads.campaigns.figure.cpc', results: 'ads.campaigns.figure.results', impressions: 'ads.campaigns.figure.impressions', cpm: 'ads.campaigns.figure.cpm', conversions: 'ads.campaigns.figure.conversions', costPerConversion: 'ads.campaigns.figure.costPerConversion' } as const satisfies Record<FigureKey, MessageKey>;

export function useFigureWords(): { label: (key: FigureKey) => string } {
  const { t } = useApp();
  return { label: (key) => t(FIGURE_LABEL[key]) };
}

export function useFigureText(): (figures: AdFigures, currency: string, key: FigureKey) => string {
  const { t, format } = useApp();
  const money = useAdMoney();
  return (figures, currency, key) => {
    const micros = MONEY[key];
    if (micros) return money(figures[micros], currency);
    if (key === 'ctr') return figures.ctr === null ? '—' : t('ads.campaigns.percent', { value: format.number(figures.ctr) });
    const count = COUNT[key];
    return count ? format.number(figures[count]) : '—';
  };
}

export function figureCell(figures: AdFigures, key: FigureKey): string {
  const micros = MONEY[key];
  if (micros) {
    const value = figures[micros];
    return value === null ? '' : microsToDecimal(value);
  }
  if (key === 'ctr') return figures.ctr === null ? '' : String(figures.ctr);
  const count = COUNT[key];
  return count ? String(figures[count]) : '';
}

const BOM = String.fromCharCode(0xfeff);

const csvCell = (value: string) => (/[",\n\r]/.test(value) ? `"${value.replace(/"/g, '""')}"` : value);

export function downloadCsv(fileName: string, header: readonly string[], rows: readonly (readonly string[])[]): void {
  const text = [header, ...rows].map((row) => row.map(csvCell).join(',')).join('\r\n');
  const url = URL.createObjectURL(new Blob([BOM, text], { type: 'text/csv;charset=utf-8' }));
  const link = document.createElement('a');
  link.href = url;
  link.download = fileName;
  document.body.append(link);
  link.click();
  link.remove();
  URL.revokeObjectURL(url);
}
