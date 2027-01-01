// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Icon, Input, Label, cn, fold } from '@mados/ui';
import { ChevronDown, Search, X } from 'lucide-react';
import { useId, useState } from 'react';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { LOOK_BLOCK, lookOf, useCalendarWords } from './calendar-words.ts';
import type { CalendarRow } from './types.ts';

const LEGEND = ['booked', 'confirmed', 'showed', 'no-show', 'cancelled'] as const;

export type Shown = 'all' | 'appointments' | 'blocks';
const SHOWN: readonly Shown[] = ['all', 'appointments', 'blocks'];

export interface ViewFilters {
  userIds: readonly string[];
  calendarIds: readonly string[];
  showCancelled: boolean;
  show: Shown;
}

export const NO_FILTERS: ViewFilters = { userIds: [], calendarIds: [], showCancelled: false, show: 'all' };

export function filterCount(f: ViewFilters): number {
  return f.userIds.length + f.calendarIds.length + (f.showCancelled ? 1 : 0) + (f.show === 'all' ? 0 : 1);
}

export interface ManageViewProps {
  filters: ViewFilters;
  onChange: (next: ViewFilters) => void;
  tasks: boolean;
  onTasks: ((on: boolean) => void) | null;
  people: readonly { id: string; name: string }[];
  calendars: readonly CalendarRow[];
  onClose: () => void;
}

export function ManageView({ filters, onChange, tasks, onTasks, people, calendars, onClose }: ManageViewProps) {
  const { t } = useApp();
  const words = useCalendarWords();
  const [query, setQuery] = useState('');
  const match = (name: string) => fold(name).includes(fold(query.trim()));
  const toggle = (list: readonly string[], id: string, on: boolean) => (on ? [...list, id] : list.filter((x) => x !== id));
  return (
    <aside className="flex w-full shrink-0 flex-col overflow-hidden rounded-lg border border-border bg-surface md:w-72" aria-label={t('calendars.manage.title')} data-testid="manage-view">
      <div className="flex h-12 shrink-0 items-center justify-between gap-2 border-b border-border ps-4 pe-2">
        <h2 className="text-heading text-text">{t('calendars.manage.title')}</h2>
        <Button variant="ghost" size="icon-sm" onClick={onClose} aria-label={t('shell.close')}>
          <Icon icon={X} size="sm" />
        </Button>
      </div>
      <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto p-4">
        <div className="flex flex-col gap-2 rounded-md bg-surface-subtle p-3">
          <p className="text-small-medium text-text-secondary">{t('calendars.manage.show')}</p>
          <div className="inline-flex h-control items-center gap-0.5 rounded-md border border-border-strong bg-surface p-0.5" role="group" aria-label={t('calendars.manage.show')} data-testid="manage-show">
            {SHOWN.map((v) => (
              <button
                key={v}
                type="button"
                aria-pressed={filters.show === v}
                onClick={() => onChange({ ...filters, show: v })}
                className={cn('inline-flex h-full flex-1 items-center justify-center rounded-sm px-2 text-control-sm transition-colors', filters.show === v ? 'bg-accent-soft text-text-accent' : 'text-text-secondary hover:bg-hover hover:text-text')}
                data-testid={`manage-show-${v}`}
              >
                {t(`calendars.manage.shown.${v}` as MessageKey)}
              </button>
            ))}
          </div>
          <div className="flex items-center gap-2">
            <Checkbox id="show-cancelled" checked={filters.showCancelled} onCheckedChange={(on) => onChange({ ...filters, showCancelled: on === true })} />
            <Label htmlFor="show-cancelled" className="text-body text-text">
              {t('calendars.manage.cancelled')}
            </Label>
          </div>
          {onTasks ? (
            <div className="flex items-center gap-2">
              <Checkbox id="show-tasks" checked={tasks} onCheckedChange={(on) => onTasks(on === true)} />
              <Label htmlFor="show-tasks" className="text-body text-text">
                {t('calendars.manage.tasks')}
              </Label>
            </div>
          ) : null}
        </div>
        <div className="flex flex-col gap-2" role="group" aria-label={t('calendars.manage.legend')} data-testid="status-legend">
          <p className="text-body-medium text-text">{t('calendars.manage.legend')}</p>
          <ul className="grid grid-cols-2 gap-x-3 gap-y-1.5">
            {LEGEND.map((s) => (
              <li key={s} className="flex items-center gap-2 text-body text-text-secondary">
                <span aria-hidden className={cn('relative h-4 w-6 shrink-0 overflow-hidden rounded-xs before:absolute before:inset-y-0 before:start-0 before:w-0.75', LOOK_BLOCK[lookOf(s)])} />
                {words.status(s)}
              </li>
            ))}
          </ul>
        </div>
        <div className="flex items-center justify-between gap-2">
          <p className="text-body-medium text-text">{t('calendars.manage.filters')}</p>
          {filters.userIds.length + filters.calendarIds.length ? (
            <Button variant="ghost" size="sm" className="text-text-accent" onClick={() => onChange({ ...filters, userIds: [], calendarIds: [] })}>
              <Icon icon={X} size="sm" />
              {t('calendars.manage.clear')}
            </Button>
          ) : null}
        </div>
        <div className="relative">
          <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
          <Input value={query} onChange={(e) => setQuery(e.target.value)} placeholder={t('calendars.manage.search')} aria-label={t('calendars.manage.search')} className="ps-8" />
        </div>
        <FilterGroup
          title={t('calendars.list.staff')}
          items={people.filter((p) => match(p.name))}
          selected={filters.userIds}
          onToggle={(id, on) => onChange({ ...filters, userIds: toggle(filters.userIds, id, on) })}
          testId="staff-filter"
        />
        <FilterGroup
          title={t('calendars.manage.calendars')}
          items={calendars.filter((c) => match(c.name))}
          selected={filters.calendarIds}
          onToggle={(id, on) => onChange({ ...filters, calendarIds: toggle(filters.calendarIds, id, on) })}
          testId="calendar-filter"
        />
      </div>
    </aside>
  );
}

function FilterGroup({ title, items, selected, onToggle, testId }: { title: string; items: readonly { id: string; name: string }[]; selected: readonly string[]; onToggle: (id: string, on: boolean) => void; testId: string }) {
  const { format } = useApp();
  const [open, setOpen] = useState(true);
  const id = useId();
  return (
    <div className="flex flex-col gap-1 border-t border-border pt-3" role="group" aria-label={title} data-testid={testId}>
      <button type="button" className="flex h-control items-center gap-1.5 text-start text-body-medium text-text" aria-expanded={open} aria-controls={id} onClick={() => setOpen(!open)}>
        <Icon icon={ChevronDown} size="sm" className={cn('text-text-muted transition-transform', !open && '-rotate-90 rtl:rotate-90')} />
        <span className="flex-1">{title}</span>
        {selected.length ? <span className="rounded-full bg-accent-soft px-2 text-caption-medium text-text-accent tabular-nums">{format.number(selected.length)}</span> : null}
      </button>
      <div id={id} className={cn('flex flex-col', !open && 'hidden')}>
        {items.map((item) => (
          <div key={item.id} className="flex min-h-8 items-center gap-2 ps-6">
            <Checkbox id={`${id}-${item.id}`} checked={selected.includes(item.id)} onCheckedChange={(on) => onToggle(item.id, on === true)} />
            <Label htmlFor={`${id}-${item.id}`} className="min-w-0 truncate text-body text-text">
              {item.name}
            </Label>
          </div>
        ))}
      </div>
    </div>
  );
}
