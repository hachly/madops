// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, cn, Dialog, DialogContent, Icon, Input, Label, Popover, PopoverContent, PopoverTrigger, Stat } from '@mados/ui';
import { ArrowRight, ChevronLeft, ChevronRight, Download, ListFilter, Search } from 'lucide-react';
import { useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import { useApi } from '../../api/api-context.tsx';
import type { ToolInput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { addMicros } from '../../i18n/format.ts';
import { useToast } from '../../shell/toasts.tsx';
import { errorOf, ReadState, useMoney, type Money } from '../common.tsx';

export function openRowDetails(open: () => void) {
  return {
    tabIndex: 0,
    onClick: open,
    onKeyDown(event: KeyboardEvent<HTMLTableRowElement>) {
      if (event.key !== 'Enter' || event.target !== event.currentTarget) return;
      event.preventDefault();
      open();
    },
  };
}

export interface DayRange {
  from: string;
  to: string;
}

export function DateRange({ value, onChange, testId }: { value: DayRange; onChange: (next: DayRange) => void; testId?: string }) {
  const { t } = useApp();
  return (
    <div className="flex items-center gap-1.5" role="group" aria-label={t('money.list.dates')} data-testid={testId}>
      <Input type="date" className="w-40" aria-label={t('money.list.from')} value={value.from} max={value.to || undefined} onChange={(e) => onChange({ ...value, from: e.target.value })} data-testid={testId ? `${testId}-from` : undefined} />
      <Icon icon={ArrowRight} size="sm" className="shrink-0 text-text-muted rtl:-scale-x-100" />
      <Input type="date" className="w-40" aria-label={t('money.list.to')} value={value.to} min={value.from || undefined} onChange={(e) => onChange({ ...value, to: e.target.value })} data-testid={testId ? `${testId}-to` : undefined} />
    </div>
  );
}

export const rangeInput = (r: DayRange): { from?: string; to?: string } => ({ ...(r.from ? { from: r.from } : {}), ...(r.to ? { to: r.to } : {}) });

export interface ListFilter {
  id: string;
  label: string;
  options: readonly { value: string; label: string }[];
}

export function FilterPopover({ filters, value, onChange, testId }: { filters: readonly ListFilter[]; value: Readonly<Record<string, string>>; onChange: (next: Record<string, string>) => void; testId?: string }) {
  const { t, format } = useApp();
  const [open, setOpen] = useState(false);
  const [draft, setDraft] = useState<Record<string, string>>({});
  const on = Object.values(value).filter(Boolean).length;
  return (
    <Popover
      open={open}
      onOpenChange={(next) => {
        if (next) setDraft({ ...value });
        setOpen(next);
      }}
    >
      <PopoverTrigger asChild>
        <Button data-testid={testId}>
          <Icon icon={ListFilter} size="sm" />
          {t('money.list.filters')}
          {on > 0 ? <Badge tone="accent">{format.number(on)}</Badge> : null}
        </Button>
      </PopoverTrigger>
      <PopoverContent align="start" className="flex max-h-120 w-72 flex-col gap-3 overflow-y-auto">
        {filters.map((f) => (
          <fieldset key={f.id} className="flex flex-col gap-1">
            <legend className="pb-1 text-body-medium text-text">{f.label}</legend>
            {[{ value: '', label: t('money.list.any') }, ...f.options].map((o) => {
              const id = `${testId ?? 'filter'}-${f.id}-${o.value || 'any'}`;
              return (
                <div key={o.value} className="flex items-center gap-2">
                  <input type="radio" id={id} name={`${testId ?? 'filter'}-${f.id}`} className="accent-accent" checked={(draft[f.id] ?? '') === o.value} onChange={() => setDraft({ ...draft, [f.id]: o.value })} data-testid={id} />
                  <Label htmlFor={id}>{o.label}</Label>
                </div>
              );
            })}
          </fieldset>
        ))}
        <div className="flex justify-end gap-2 border-t border-border pt-3">
          <Button
            size="sm"
            variant="ghost"
            onClick={() => {
              onChange({});
              setOpen(false);
            }}
            data-testid={testId ? `${testId}-clear` : undefined}
          >
            {t('money.list.clear')}
          </Button>
          <Button
            size="sm"
            variant="primary"
            onClick={() => {
              onChange(Object.fromEntries(Object.entries(draft).filter(([, v]) => v !== '')));
              setOpen(false);
            }}
            data-testid={testId ? `${testId}-apply` : undefined}
          >
            {t('money.list.apply')}
          </Button>
        </div>
      </PopoverContent>
    </Popover>
  );
}

export function useCursorPages(reset: string): { cursor: string | undefined; page: number; next: (cursor: string) => void; previous: () => void } {
  const [state, setState] = useState<{ key: string; stack: string[] }>({ key: reset, stack: [] });
  const stack = state.key === reset ? state.stack : [];
  return {
    cursor: stack[stack.length - 1],
    page: stack.length + 1,
    next: (cursor) => setState({ key: reset, stack: [...stack, cursor] }),
    previous: () => setState({ key: reset, stack: stack.slice(0, -1) }),
  };
}

export function Pager({ page, nextCursor, onNext, onPrevious, testId }: { page: number; nextCursor: string | null | undefined; onNext: (cursor: string) => void; onPrevious: () => void; testId?: string }) {
  const { t, format } = useApp();
  if (page === 1 && !nextCursor) return null;
  return (
    <nav className="flex items-center justify-end gap-2 border-t border-border py-3" aria-label={t('money.list.pages')} data-testid={testId}>
      <span className="text-small text-text-muted">{t('money.list.page', { page: format.number(page) })}</span>
      <Button size="sm" disabled={page === 1} onClick={onPrevious} data-testid={testId ? `${testId}-previous` : undefined}>
        <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
        {t('money.list.previous')}
      </Button>
      <Button size="sm" disabled={!nextCursor} onClick={() => nextCursor && onNext(nextCursor)} data-testid={testId ? `${testId}-next` : undefined}>
        {t('money.list.next')}
        <Icon icon={ChevronRight} size="sm" className="rtl:-scale-x-100" />
      </Button>
    </nav>
  );
}

export const PAGE_SIZE = 50;

export function useListState(extra = '') {
  const [range, setRange] = useState<DayRange>({ from: '', to: '' });
  const [query, setQuery] = useState('');
  const [filters, setFilters] = useState<Record<string, string>>({});
  const [sort, setSort] = useState<{ field: string; direction: 'asc' | 'desc' } | null>(null);
  const pages = useCursorPages(JSON.stringify([range, query, filters, sort, extra]));
  const input = {
    limit: PAGE_SIZE,
    ...rangeInput(range),
    ...(query ? { query } : {}),
    ...(sort ? { sort: [sort] } : {}),
    ...(pages.cursor ? { cursor: pages.cursor } : {}),
  };
  const sortOf = (field: string) => ({
    sort: sort?.field === field ? sort.direction : ('none' as const),
    onSort: () => setSort(sort?.field !== field ? { field, direction: 'asc' } : sort.direction === 'asc' ? { field, direction: 'desc' } : null),
  });
  const narrowed = query !== '' || range.from !== '' || range.to !== '' || Object.keys(filters).length > 0;
  return { range, setRange, query, setQuery, filters, setFilters, pages, input, sortOf, narrowed };
}

type ExportTool ='payments.transactions.export' | 'payments.orders.export' | 'payments.checkouts.export';

export function ExportButton<N extends ExportTool>({ tool, input, testId }: { tool: N; input: ToolInput<N>; testId?: string }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const run = async () => {
    setBusy(true);
    try {
      const { data } = await api.change(tool, input);
      if (data.fileId) {
        const link = await api.call('records.files.link', { fileId: data.fileId });
        window.location.assign(link.url);
      }
      toast({ message: t('money.list.exported', { count: format.number(data.count) }) });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
    setBusy(false);
  };
  return (
    <Button size="icon" aria-label={t('money.list.export')} disabled={busy} onClick={() => void run()} data-testid={testId}>
      <Icon icon={Download} size="sm" />
    </Button>
  );
}

export function ConfirmDialog({ open, title, description, confirm, keep, onConfirm, onClose, busy, tone = 'danger', children, testId }: {
  open: boolean;
  title: string;
  description?: string;
  confirm: string;
  keep: string;
  onConfirm: () => void;
  onClose: () => void;
  busy?: boolean;
  tone?: 'danger' | 'primary';
  children?: ReactNode;
  testId?: string;
}) {
  const { t } = useApp();
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={title} {...(description ? { description } : {})} closeLabel={t('shell.close')} data-testid={testId}>
        <div className="flex flex-col gap-3">
          {children}
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {keep}
            </Button>
            <Button variant={tone} disabled={busy} onClick={onConfirm} data-testid={testId ? `${testId}-confirm` : undefined}>
              {confirm}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function DetailRow({ label, children, testId }: { label: string; children: ReactNode; testId?: string }) {
  return (
    <div className="flex min-h-row items-start justify-between gap-4 border-b border-border py-2 last:border-b-0" data-testid={testId}>
      <dt className="shrink-0 text-body text-text-muted">{label}</dt>
      <dd className="min-w-0 text-end text-body text-text">{children}</dd>
    </div>
  );
}

export function DetailList({ title, children }: { title?: string; children: ReactNode }) {
  return (
    <section className="flex flex-col gap-1">
      {title ? <h3 className="text-heading text-text">{title}</h3> : null}
      <dl className="flex flex-col">{children}</dl>
    </section>
  );
}

export function ListCard({ toolbar, label, children, testId }: { toolbar?: ReactNode; label?: string; children: ReactNode; testId?: string }) {
  return (
    <section className="flex min-w-0 flex-col" data-testid={testId}>
      {toolbar ? (
        <div className="flex flex-wrap items-center gap-2 py-3" role="toolbar" aria-label={label}>
          {toolbar}
        </div>
      ) : null}
      {children}
    </section>
  );
}

export function ListBody<T>(props: Parameters<typeof ReadState<T>>[0]) {
  const waiting = props.query.data === undefined;
  return (
    <div className={cn('border-t border-border', waiting && 'p-3')}>
      <ReadState {...props} />
    </div>
  );
}

export function SearchBox({ label, onSearch, className, testId }: { label: string; onSearch: (query: string) => void; className?: string; testId?: string }) {
  const [typed, setTyped] = useState('');
  const latest = useRef(onSearch);
  latest.current = onSearch;
  useEffect(() => {
    const timer = setTimeout(() => latest.current(typed.trim()), 300);
    return () => clearTimeout(timer);
  }, [typed]);
  return (
    <form
      role="search"
      className={cn('relative w-full sm:ms-auto sm:w-64', className)}
      onSubmit={(e) => {
        e.preventDefault();
        latest.current(typed.trim());
      }}
    >
      <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
      <Input className="ps-8" type="search" aria-label={label} placeholder={label} value={typed} onChange={(e) => setTyped(e.target.value)} data-testid={testId} />
    </form>
  );
}

export interface Segment<T extends string> {
  id: T;
  label: string;
  count?: number;
}

export function Segments<T extends string>({ label, segments, value, onChange, testId }: { label: string; segments: readonly Segment<T>[]; value: T; onChange: (next: T) => void; testId?: string }) {
  const { format } = useApp();
  return (
    <div role="group" aria-label={label} className="flex max-w-full overflow-x-auto rounded-md border border-border-strong shadow-xs" data-testid={testId}>
      {segments.map((s, i) => {
        const on = s.id === value;
        return (
          <button
            key={s.id}
            type="button"
            aria-pressed={on}
            onClick={() => onChange(s.id)}
            className={cn(
              'inline-flex h-control shrink-0 items-center gap-1.5 px-3 text-body-medium whitespace-nowrap transition-colors',
              i > 0 && 'border-s border-border-strong',
              on ? 'bg-accent-soft text-text-accent' : 'bg-surface text-text-secondary hover:bg-hover hover:text-text',
            )}
            data-testid={testId ? `${testId}-${s.id}` : undefined}
          >
            {s.label}
            {s.count !== undefined ? <span className={cn('font-mono text-mono-small', on ? 'text-text-accent' : 'text-text-muted')}>{format.number(s.count)}</span> : null}
          </button>
        );
      })}
    </div>
  );
}

export function sumByCurrency(amounts: readonly Money[]): Money[] {
  const sums = new Map<string, number>();
  for (const a of amounts) sums.set(a.currency, addMicros(sums.get(a.currency) ?? 0, a.amountMicros));
  return [...sums].map(([currency, amountMicros]) => ({ amountMicros, currency }));
}

export interface Figure {
  id: string;
  label: string;
  count: number;
  totals: readonly Money[];
}

export function Figures({ figures, currency, countLabel, testId, figureTestId }: { figures: readonly Figure[]; currency: string | null; countLabel: (count: number) => string; testId: string; figureTestId: string }) {
  const money = useMoney();
  return (
    <div className="grid grid-cols-2 gap-4 lg:grid-cols-4" data-testid={testId}>
      {figures.map((f) => (
        <div key={f.id} data-testid={`${figureTestId}-${f.id}`}>
          <Stat label={f.label} value={f.totals.length > 0 ? f.totals.map(money).join(' · ') : currency ? money({ amountMicros: 0, currency }) : '—'} hint={countLabel(f.count)} />
        </div>
      ))}
    </div>
  );
}
