// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { addDays } from '@mados/shared/local-time';
import { Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, cn, Icon } from '@mados/ui';
import { Lock } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { today } from '../../../i18n/format.ts';
import { useToolQuery } from '../../../api/api-context.tsx';
import type { ToolCallError } from '../../../api/tools.ts';
import { useApp } from '../../../app-context.tsx';
import type { MessageKey } from '../../../i18n/translator.ts';
import { useFigureText, useFigureWords, type FigureKey } from '../campaigns-parts.tsx';
import type { AdFigures } from '../common.tsx';
import { humanize } from './editor-model.ts';

export function useWord(): (prefix: string, code: string) => string {
  const { t } = useApp();
  return (prefix, code) => {
    const key = `${prefix}.${code}` as MessageKey;
    const words = t(key);
    return words === '' || words === key ? humanize(code) : words;
  };
}

export function Field({ id, label, help, error, required = false, className, children, testId }: { id?: string; label: ReactNode; help?: ReactNode; error?: string | null; required?: boolean; className?: string; children: ReactNode; testId?: string }) {
  const { t } = useApp();
  return (
    <div className={cn('flex min-w-0 flex-col gap-1.5', className)} data-testid={testId}>
      <div className="flex flex-col gap-0.5">
        {id ? (
          <label htmlFor={id} className="text-heading text-text">
            {label}
            {required ? (
              <span className="ms-0.5 text-danger" aria-label={t('ads.editor.required')}>
                *
              </span>
            ) : null}
          </label>
        ) : (
          <span className="text-heading text-text">
            {label}
            {required ? <span className="ms-0.5 text-danger">*</span> : null}
          </span>
        )}
        {help ? <span className="text-body text-text-muted">{help}</span> : null}
      </div>
      {children}
      {error ? (
        <p role="alert" className="text-small text-danger">
          {error}
        </p>
      ) : null}
    </div>
  );
}

export function Section({ title, help, icon, children, testId }: { title?: ReactNode; help?: ReactNode; icon?: ReactNode; children: ReactNode; testId?: string }) {
  return (
    <section className="flex flex-col gap-5 border-b border-border pb-6 last:border-b-0 last:pb-0" data-testid={testId}>
      {title ? (
        <div className="flex flex-col gap-0.5">
          <h3 className="flex items-center gap-2 text-heading text-text">
            {icon}
            {title}
          </h3>
          {help ? <p className="text-body text-text-muted">{help}</p> : null}
        </div>
      ) : null}
      {children}
    </section>
  );
}

const DOT: Record<string, string> = {
  draft: 'bg-border-strong',
  'in-review': 'bg-accent',
  active: 'bg-success',
  held: 'bg-danger',
  paused: 'bg-warning',
  rejected: 'bg-danger',
  ended: 'bg-text-muted',
};

export function StateDot({ delivery }: { delivery: string }) {
  const { t } = useApp();
  const words = t(`marketing.ads.delivery.${delivery}` as MessageKey);
  return <span role="img" aria-label={words} title={words} data-delivery={delivery} className={cn('inline-block size-dot shrink-0 rounded-full', DOT[delivery] ?? 'bg-border-strong')} />;
}

export function FixedLine() {
  const { t } = useApp();
  return (
    <span className="flex items-center gap-1.5 text-small text-text-muted" data-testid="ads-editor-fixed">
      <Icon icon={Lock} size="xs" />
      {t('ads.editor.fixed')}
    </span>
  );
}

interface Conflict {
  field: string;
  network: unknown;
  here: unknown;
}

const shown = (value: unknown): string => (typeof value === 'string' ? value : JSON.stringify(value));

export function LevelNotices({ delivery, reason, conflict }: { delivery: string; reason: string | null; conflict: readonly Conflict[] }) {
  const { t } = useApp();
  return (
    <>
      {reason ? <Notice tone={delivery === 'rejected' || delivery === 'held' ? 'danger' : 'info'} title={t(`marketing.ads.delivery.${delivery}` as MessageKey)} description={reason} data-testid="ads-editor-reason" /> : null}
      {conflict.length > 0 ? (
        <Notice
          tone="warning"
          title={t('ads.editor.conflict')}
          description={conflict.map((c) => t('ads.editor.conflictLine', { field: c.field, network: shown(c.network), here: shown(c.here) })).join(' · ')}
          data-testid="ads-editor-conflict"
        />
      ) : null}
    </>
  );
}

export function RefusalNotice({ error, shown: fields }: { error: ToolCallError | null | undefined; shown: string[] }) {
  if (!error || error.code === 'approval_required') return null;
  const rest = error.beyond(...fields);
  return rest ? <Notice tone="danger" title={rest} data-testid="ads-editor-refusal" /> : null;
}

export function ChoiceCard({ selected, title, description, onSelect, disabled = false, testId }: { selected: boolean; title: string; description?: string; onSelect: () => void; disabled?: boolean; testId?: string }) {
  return (
    <button
      type="button"
      role="radio"
      aria-checked={selected}
      disabled={disabled}
      onClick={onSelect}
      data-testid={testId}
      className={cn(
        'flex min-w-0 flex-1 items-start gap-3 rounded-sm border p-4 text-start transition-colors disabled:cursor-not-allowed disabled:opacity-60',
        selected ? 'border-accent bg-accent-soft' : 'border-border bg-surface hover:bg-hover',
      )}
    >
      <span className="flex min-w-0 flex-1 flex-col gap-1">
        <span className="text-body-medium text-text">{title}</span>
        {description ? <span className="text-small text-text-secondary">{description}</span> : null}
      </span>
      <span className={cn('mt-0.5 inline-flex size-checkbox shrink-0 items-center justify-center rounded-full border', selected ? 'border-accent' : 'border-border-control')}>
        {selected ? <span className="size-2 rounded-full bg-accent" /> : null}
      </span>
    </button>
  );
}

export function Segmented<T extends string>({ value, options, onChange, label, disabled = false, testId }: { value: T; options: readonly { value: T; label: string }[]; onChange: (value: T) => void; label: string; disabled?: boolean; testId?: string }) {
  return (
    <div role="radiogroup" aria-label={label} className="inline-flex w-fit rounded-sm border border-border-strong bg-surface p-0.5 shadow-xs" data-testid={testId}>
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          role="radio"
          aria-checked={o.value === value}
          disabled={disabled}
          onClick={() => onChange(o.value)}
          data-testid={testId ? `${testId}-${o.value}` : undefined}
          className={cn('h-control-sm rounded-xs px-3 text-control transition-colors disabled:cursor-not-allowed disabled:opacity-60', o.value === value ? 'bg-accent-soft text-text-accent' : 'text-text-secondary hover:bg-hover')}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}

type Period = 'all' | '7' | '30';

const STRIP: readonly FigureKey[] = ['spend', 'impressions', 'clicks', 'ctr', 'cpc', 'results', 'leads', 'costPerLead', 'cpm'];

export function FigureStrip({ kind, id, currency, timeZone }: { kind: 'campaign' | 'set' | 'ad'; id: string; currency: string; timeZone: string }) {
  const { t } = useApp();
  const [period, setPeriod] = useState<Period>('all');
  const range = period === 'all' ? {} : { from: addDays(today(timeZone), period === '7' ? -6 : -29), to: today(timeZone) };
  const campaign = useToolQuery('ad-campaigns.get', kind === 'campaign' ? { id, ...range } : null);
  const set = useToolQuery('ad-sets.get', kind === 'set' ? { id, ...range } : null);
  const ad = useToolQuery('ads.get', kind === 'ad' ? { id, ...range } : null);
  const figures: AdFigures | undefined = (kind === 'campaign' ? campaign.data : kind === 'set' ? set.data : ad.data)?.figures;
  const words = useFigureWords();
  const text = useFigureText();
  const cells = figures ? STRIP.map((key) => [key, text(figures, currency, key)] as const) : [];
  return (
    <section className="flex flex-col gap-2 rounded-md border border-border bg-surface-subtle p-3" data-testid={`ads-editor-figures-${kind}`}>
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-body-medium text-text">{t('ads.editor.figures')}</h3>
        <Select value={period} onValueChange={(v) => setPeriod(v as Period)}>
          <SelectTrigger className="w-40" aria-label={t('ads.editor.figurePeriod')} data-testid="ads-editor-figures-period">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="all">{t('ads.editor.period.all')}</SelectItem>
            <SelectItem value="7">{t('ads.editor.period.7')}</SelectItem>
            <SelectItem value="30">{t('ads.editor.period.30')}</SelectItem>
          </SelectContent>
        </Select>
      </div>
      {figures ? (
        <dl className="grid grid-cols-3 gap-x-4 gap-y-3 sm:grid-cols-5">
          {cells.map(([key, value]) => (
            <div key={key} className="flex min-w-0 flex-col">
              <dt className="text-small text-text-muted">{words.label(key)}</dt>
              <dd className="truncate text-body-medium text-text tabular-nums">{value}</dd>
            </div>
          ))}
        </dl>
      ) : (
        <Skeleton className="h-8 w-full" />
      )}
    </section>
  );
}
