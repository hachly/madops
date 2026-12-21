// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState, FramePages, Icon, cn, type ButtonProps } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { Frown, Meh, Smile, Star, type LucideIcon } from 'lucide-react';
import { useContext, type KeyboardEvent, type ReactNode } from 'react';
import { useApp } from '../app-context.tsx';
import type { ReputationSearch, ReputationTab } from './search.ts';
import { TAB_PATHS } from './search.ts';

export function TabPage({ children, testId, className }: { children: ReactNode; testId: string; className?: string }) {
  return (
    <div className={cn('flex flex-col gap-4 px-4 py-6 md:px-8', className)} data-testid={testId}>
      {children}
    </div>
  );
}

export function PageTitle({ title, actions }: { title: string; actions?: ReactNode }) {
  const named = useContext(FramePages).includes(title);
  return (
    <header className={cn('flex flex-wrap items-center gap-3', named ? 'justify-end' : 'justify-between')}>
      <h2 className={named ? 'sr-only' : 'text-title-xl text-text'}>{title}</h2>
      {actions ? <div className="flex flex-wrap items-center gap-2">{actions}</div> : null}
    </header>
  );
}

export function SubHeader<T extends string>({ title, tabs, current, onTab, action, label }: { title: string; tabs: readonly { id: T; label: string }[]; current: T; onTab: (tab: T) => void; action?: ReactNode; label: string }) {
  const named = useContext(FramePages).includes(title);
  return (
    <div className="flex min-h-10 flex-wrap items-end gap-x-6 gap-y-2 border-b border-border bg-surface px-4 md:px-6">
      <h2 className={named ? 'sr-only' : 'pb-2 text-heading text-text'}>{title}</h2>
      <div role="tablist" aria-label={label} className="flex items-end gap-2">
        {tabs.map((tab) => (
          <button
            key={tab.id}
            type="button"
            role="tab"
            aria-selected={tab.id === current}
            onClick={() => onTab(tab.id)}
            className={cn('-mb-px border-b-2 px-2 pb-2 text-body-medium', tab.id === current ? 'border-accent text-text-accent' : 'border-transparent text-text-secondary hover:text-text')}
            data-testid={`subtab-${tab.id}`}
          >
            {tab.label}
          </button>
        ))}
      </div>
      {action ? <div className="ms-auto self-center py-1.5">{action}</div> : null}
    </div>
  );
}

export function SoftButton({ className, ...props }: ButtonProps) {
  return <Button className={cn('border-transparent bg-accent-soft text-text-accent hover:bg-selected', className)} {...props} />;
}

export function Stars({ rating, size = 'sm' }: { rating: number; size?: 'sm' | 'md' }) {
  const { t } = useApp();
  return (
    <span className="inline-flex items-center gap-0.5 text-warning" role="img" aria-label={t('reputation.stars', { count: rating })}>
      {[1, 2, 3, 4, 5].map((n) => (
        <Icon key={n} icon={Star} size={size === 'md' ? 'md' : 'sm'} fill={n <= Math.round(rating) ? 'currentColor' : 'none'} className={cn(size === 'md' && 'size-5', n <= Math.round(rating) ? undefined : 'text-border-strong')} />
      ))}
    </span>
  );
}

export function StarPicker({ value, onChange, label }: { value: number; onChange: (rating: number) => void; label: string }) {
  const { t } = useApp();
  const key = (e: KeyboardEvent) => {
    if (e.key === 'ArrowRight' || e.key === 'ArrowUp') onChange(Math.min(5, value + 1));
    else if (e.key === 'ArrowLeft' || e.key === 'ArrowDown') onChange(Math.max(1, value - 1));
    else return;
    e.preventDefault();
  };
  return (
    <div role="radiogroup" aria-label={label} className="flex items-center gap-1" onKeyDown={key}>
      {[1, 2, 3, 4, 5].map((n) => (
        <button
          key={n}
          type="button"
          role="radio"
          aria-checked={n === value}
          aria-label={t('reputation.stars', { count: n })}
          tabIndex={n === (value || 1) ? 0 : -1}
          onClick={() => onChange(n)}
          className="rounded-sm text-warning"
          data-testid={`star-${String(n)}`}
        >
          <Icon icon={Star} size="md" className="size-6" fill={n <= value ? 'currentColor' : 'none'} />
        </button>
      ))}
    </div>
  );
}

export function Sentiment({ sentiment }: { sentiment: 'positive' | 'neutral' | 'negative' }) {
  const { t } = useApp();
  const mood = { positive: { icon: Smile, tone: 'text-success' }, neutral: { icon: Meh, tone: 'text-text-muted' }, negative: { icon: Frown, tone: 'text-danger' } }[sentiment];
  return <Icon icon={mood.icon} size="md" className={mood.tone} aria-label={t(`reputation.sentiment.${sentiment}`)} data-testid={`sentiment-${sentiment}`} />;
}

export function RadioCard({ checked, onSelect, icon, title, description, disabled, testId }: { checked: boolean; onSelect: () => void; icon: LucideIcon; title: string; description?: string; disabled?: boolean; testId?: string }) {
  return (
    <button
      type="button"
      role="radio"
      aria-checked={checked}
      disabled={disabled}
      onClick={onSelect}
      className={cn('flex min-w-0 flex-1 basis-56 items-start gap-3 rounded-xl border p-4 text-start transition-colors disabled:opacity-50', checked ? 'border-accent bg-surface' : 'border-border bg-surface hover:bg-hover')}
      {...(testId ? { 'data-testid': testId } : {})}
    >
      <span className="inline-flex size-10 shrink-0 items-center justify-center rounded-full bg-accent-soft text-text-accent ring-4 ring-selected">
        <Icon icon={icon} size="md" />
      </span>
      <span className="flex min-w-0 flex-1 flex-col gap-0.5">
        <span className="text-body-medium text-text">{title}</span>
        {description ? <span className="text-small text-text-muted">{description}</span> : null}
      </span>
      <span className={cn('mt-1 inline-flex size-4 shrink-0 items-center justify-center rounded-full border', checked ? 'border-accent' : 'border-border-control')} aria-hidden>
        {checked ? <span className="size-2 rounded-full bg-accent" /> : null}
      </span>
    </button>
  );
}

export function Segmented<T extends string>({ value, onChange, options, label }: { value: T; onChange: (value: T) => void; options: readonly { id: T; label: string; icon?: LucideIcon }[]; label: string }) {
  return (
    <div role="tablist" aria-label={label} className="flex rounded-md bg-surface-subtle p-1">
      {options.map((o) => (
        <button
          key={o.id}
          type="button"
          role="tab"
          aria-selected={o.id === value}
          onClick={() => onChange(o.id)}
          className={cn('inline-flex h-control min-w-0 flex-1 items-center justify-center gap-1.5 rounded-sm px-3 text-body-medium transition-colors', o.id === value ? 'bg-surface text-text shadow-card' : 'text-text-secondary hover:text-text')}
          data-testid={`segment-${o.id}`}
        >
          {o.icon ? <Icon icon={o.icon} size="sm" /> : null}
          <span className="truncate">{o.label}</span>
        </button>
      ))}
    </div>
  );
}

export function SectionCard({ title, description, actions, children, testId, className }: { title: string; description?: string; actions?: ReactNode; children: ReactNode; testId?: string; className?: string }) {
  return (
    <section className={cn('flex min-w-0 flex-col gap-4 border-b border-border py-6 last:border-b-0', className)} {...(testId ? { 'data-testid': testId } : {})}>
      <header className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex min-w-0 flex-col gap-0.5">
          <h2 className="text-heading text-text">{title}</h2>
          {description ? <p className="text-body text-text-muted">{description}</p> : null}
        </div>
        {actions ? <div className="flex flex-wrap items-center gap-2">{actions}</div> : null}
      </header>
      {children}
    </section>
  );
}

export function Teaching({ icon, title, action, testId }: { icon: LucideIcon; title: string; action?: ReactNode; testId?: string }) {
  return <EmptyState icon={icon} title={title} {...(action ? { action } : {})} className="py-10" {...(testId ? { 'data-testid': testId } : {})} />;
}

export function TabLink({ tab, search, testId, className, onClick, children, ...rest }: { tab: ReputationTab; search?: ReputationSearch; testId?: string; className?: string; onClick?: () => void; children: ReactNode; 'aria-current'?: 'page' | undefined }) {
  const { subAccountId } = useParams({ strict: false });
  if (!subAccountId) return null;
  const look = { ...(className ? { className } : {}), ...(onClick ? { onClick } : {}), ...(rest['aria-current'] ? { 'aria-current': rest['aria-current'] } : {}), ...(testId ? { 'data-testid': testId } : {}) };
  if (tab === 'overview')
    return (
      <Link to="/s/$subAccountId/reputation" params={{ subAccountId }} {...look}>
        {children}
      </Link>
    );
  return (
    <Link to="/s/$subAccountId/reputation/$tab" params={{ subAccountId, tab: TAB_PATHS[tab] }} search={search ?? {}} {...look}>
      {children}
    </Link>
  );
}

export function TabButton({ tab, search, children, testId, ...props }: Omit<ButtonProps, 'asChild'> & { tab: ReputationTab; search?: ReputationSearch; testId?: string }) {
  return (
    <Button asChild {...props}>
      <TabLink tab={tab} {...(search ? { search } : {})} {...(testId ? { testId } : {})}>
        {children}
      </TabLink>
    </Button>
  );
}
