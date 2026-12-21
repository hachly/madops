// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState, Icon, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, cn } from '@mados/ui';
import { Calendar as CalendarIcon, Download, Search, X } from 'lucide-react';
import { memo, useCallback, useEffect, useMemo, useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { RecordAvatar } from '../../shared/contact-avatar.tsx';
import { ReadNotice } from '../../settings/access.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { useContacts, useStaffLines, type ListedBooking, type ShownContact } from './booking-names.ts';
import { LOOK_DOT, lookOf, useCalendarWords, type CalendarWords } from './calendar-words.ts';
import { appointmentKey, offeredStatuses } from './occurrence.ts';
import type { CalendarRow } from './types.ts';

type ListFilter = 'upcoming' | 'cancelled' | 'all';
const LIST_FILTERS: ListFilter[] = ['upcoming', 'cancelled', 'all'];
const FILTER_WORDS = { upcoming: 'calendars.list.upcoming', cancelled: 'calendars.list.cancelled', all: 'calendars.list.all' } as const satisfies Record<ListFilter, MessageKey>;
const PAGE = 50;

export interface AppointmentListProps {
  calendars: readonly CalendarRow[];
  calendarIds: readonly string[];
  userIds: readonly string[];
  onOpen: (key: string) => void;
}

interface Narrow {
  search: string;
  status: string;
  from: string;
  to: string;
  sort: 'start' | '-start';
}
const NO_NARROW: Narrow = { search: '', status: '', from: '', to: '', sort: 'start' };

function listFilters(filter: ListFilter, narrow: Narrow, calendarIds: readonly string[], userIds: readonly string[], timeZone: string) {
  return {
    filter,
    timeZone,
    ...(narrow.search.trim() ? { search: narrow.search.trim() } : {}),
    ...(narrow.status ? { status: narrow.status } : {}),
    ...(narrow.from ? { from: narrow.from } : {}),
    ...(narrow.to && (!narrow.from || narrow.to >= narrow.from) ? { to: narrow.to } : {}),
    ...(calendarIds.length ? { calendarIds: [...calendarIds] } : {}),
    ...(userIds.length ? { userIds: [...userIds] } : {}),
  };
}

export function AppointmentList({ calendars, calendarIds, userIds, onOpen }: AppointmentListProps) {
  const { t, format, prefs } = useApp();
  const api = useApi();
  const toast = useToast();
  const words = useCalendarWords();
  const [filter, setFilter] = useState<ListFilter>('upcoming');
  const [narrow, setNarrow] = useState<Narrow>(NO_NARROW);
  const [typed, setTyped] = useState('');
  useEffect(() => {
    const timer = window.setTimeout(() => {
      setNarrow((was) => (was.search === typed ? was : { ...was, search: typed }));
      setCursors([]);
    }, 300);
    return () => window.clearTimeout(timer);
  }, [typed]);
  const [exporting, setExporting] = useState(false);
  const statuses = useToolQuery('calendars.statuses.list', {});
  const [cursors, setCursors] = useState<string[]>([]);
  const choose = (f: ListFilter) => {
    setFilter(f);
    setCursors([]);
  };
  const narrowTo = (next: Partial<Narrow>) => {
    setNarrow((was) => ({ ...was, ...next }));
    setCursors([]);
  };
  const narrowed = narrow.search !== '' || narrow.status !== '' || narrow.from !== '' || narrow.to !== '';
  const statusNames = useMemo(() => (statuses.data?.statuses ?? []).map((s) => s.name).filter((n) => n !== 'held'), [statuses.data]);
  const choices = useMemo(() => statusNames.filter((name) => name !== 'cancelled'), [statusNames]);
  const onMore = useCallback((next: string) => setCursors((was) => [...was, next]), []);

  const exportAll = async () => {
    setExporting(true);
    try {
      const { data } = await api.change('calendars.bookings.export', listFilters(filter, narrow, calendarIds, userIds, prefs.timeZone));
      if (!data.fileId || data.count === 0) {
        toast({ message: t('calendars.list.exportEmpty') });
        return;
      }
      const link = await api.call('records.files.link', { fileId: data.fileId });
      toast({ message: t('calendars.list.exported', { count: format.number(data.count) }) });
      window.location.assign(link.url);
    } catch (caught) {
      toast({ message: caught instanceof ToolCallError ? caught.message : String(caught), tone: 'danger' });
    } finally {
      setExporting(false);
    }
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col" data-testid="appointment-list">
      <div className="flex min-h-10 shrink-0 items-end gap-4 border-b border-border px-4" role="group" aria-label={t('calendars.list.filter')}>
        {LIST_FILTERS.map((f) => (
          <button
            key={f}
            type="button"
            aria-pressed={filter === f}
            onClick={() => choose(f)}
            className={cn(
              '-mb-px inline-flex h-control items-center border-b-2 px-1 text-body-medium transition-colors',
              filter === f ? 'border-accent text-text-accent' : 'border-transparent text-text-muted hover:text-text',
            )}
            data-testid={`list-${f}`}
          >
            {t(FILTER_WORDS[f])}
          </button>
        ))}
        <Button variant="ghost" size="sm" className="ms-auto mb-1" disabled={exporting} onClick={() => void exportAll()} data-testid="list-export">
          <Icon icon={Download} size="sm" />
          {exporting ? t('calendars.list.exporting') : t('calendars.list.export')}
        </Button>
      </div>
      <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-border px-4 py-2" role="group" aria-label={t('calendars.list.narrow')} data-testid="list-filters">
        <div className="w-full sm:w-64">
          <div className="relative">
            <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
            <Input type="search" value={typed} onChange={(e) => setTyped(e.target.value)} placeholder={t('calendars.list.search')} aria-label={t('calendars.list.search')} className="ps-8" data-testid="list-search" />
          </div>
        </div>
        <div className="w-full sm:w-44">
          <Select value={narrow.status || 'any'} onValueChange={(v) => narrowTo({ status: v === 'any' ? '' : v })}>
            <SelectTrigger aria-label={t('calendars.booking.status')} data-testid="list-status">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="any">{t('calendars.list.anyStatus')}</SelectItem>
              {statusNames.map((s) => (
                <SelectItem key={s} value={s}>
                  {words.status(s)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        <div className="flex w-full items-center gap-1.5 sm:w-auto">
          <Input type="date" className="min-w-0 flex-1 sm:w-40 sm:flex-none" value={narrow.from} max={narrow.to || undefined} onChange={(e) => narrowTo({ from: e.target.value })} aria-label={t('calendars.list.from')} data-testid="list-from" />
          <span className="text-text-muted" aria-hidden>
            {'–'}
          </span>
          <Input type="date" className="min-w-0 flex-1 sm:w-40 sm:flex-none" value={narrow.to} min={narrow.from || undefined} onChange={(e) => narrowTo({ to: e.target.value })} aria-label={t('calendars.list.to')} data-testid="list-to" />
        </div>
        <div className="w-full sm:w-40">
          <Select value={narrow.sort} onValueChange={(v) => narrowTo({ sort: v === '-start' ? '-start' : 'start' })}>
            <SelectTrigger aria-label={t('calendars.list.sort')} data-testid="list-sort">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="start">{t('calendars.list.soonest')}</SelectItem>
              <SelectItem value="-start">{t('calendars.list.latest')}</SelectItem>
            </SelectContent>
          </Select>
        </div>
        {narrowed ? (
          <Button variant="ghost" size="sm" className="text-text-accent" onClick={() => { setTyped(''); narrowTo({ ...NO_NARROW, sort: narrow.sort }); }} data-testid="list-clear">
            <Icon icon={X} size="sm" />
            {t('calendars.manage.clear')}
          </Button>
        ) : null}
      </div>
      <div className="min-h-0 flex-1 overflow-auto">
        <Table aria-label={t('calendars.list.label')}>
          <TableHeader>
            <tr>
              <TableHead>{t('calendars.list.contact')}</TableHead>
              <TableHead>{t('calendars.booking.status')}</TableHead>
              <TableHead>{t('calendars.list.when')}</TableHead>
              <TableHead>{t('calendars.filter')}</TableHead>
              <TableHead>{t('calendars.list.staff')}</TableHead>
            </tr>
          </TableHeader>
          <TableBody>
            {[undefined, ...cursors].map((cursor, i) => (
              <ListPage
                key={`${filter}-${JSON.stringify(narrow)}-${cursor ?? 'first'}`}
                filter={filter}
                narrow={narrow}
                cursor={cursor}
                calendars={calendars}
                calendarIds={calendarIds}
                userIds={userIds}
                onOpen={onOpen}
                last={i === cursors.length}
                onMore={onMore}
                choices={choices}
                words={words}
              />
            ))}
          </TableBody>
        </Table>
      </div>
    </div>
  );
}

interface StatusProps {
  words: CalendarWords;
  choices: readonly string[];
}

interface ListPageProps extends StatusProps, Omit<AppointmentListProps, 'calendarIds' | 'userIds'> {
  filter: ListFilter;
  narrow: Narrow;
  cursor: string | undefined;
  calendarIds: readonly string[];
  userIds: readonly string[];
  last: boolean;
  onMore: (cursor: string) => void;
}

const ListPage = memo(function ListPage({ filter, narrow, cursor, calendars, calendarIds, userIds, onOpen, last, onMore, choices, words }: ListPageProps) {
  const { t, prefs } = useApp();
  const rows = useToolQuery('calendars.bookings.list', { ...listFilters(filter, narrow, calendarIds, userIds, prefs.timeZone), sort: narrow.sort, view: 'list', expand: 'occurrences', limit: PAGE, ...(cursor ? { cursor } : {}) });
  const bookings = rows.data?.bookings ?? [];
  const next = rows.data?.cursor ?? null;
  const staffLine = useStaffLines(bookings.some((b) => b.userIds.length > 0));
  const names = useMemo(() => new Map(calendars.map((c) => [c.id, c.name])), [calendars]);
  const contactOf = useContacts(bookings.map((b) => b.contactId));
  return (
    <>
      {rows.error ? (
        <tr>
          <td colSpan={5} className="p-4">
            <ReadNotice title={t('calendars.bookingsError')} error={rows.error} />
          </td>
        </tr>
      ) : null}
      {rows.data && bookings.length === 0 && cursor === undefined ? (
        <tr>
          <td colSpan={5}>
            <EmptyState icon={CalendarIcon} title={t(`calendars.list.empty.${filter}` as MessageKey)} />
          </td>
        </tr>
      ) : null}
      {bookings.map((b) => (
        <ListRow
          key={appointmentKey(b)}
          booking={b}
          contact={contactOf(b.contactId)}
          calendar={names.get(b.calendarId) ?? ''}
          staff={staffLine(b.userIds)}
          choices={choices}
          words={words}
          onOpen={() => onOpen(appointmentKey(b))}
        />
      ))}
      {last && next ? (
        <tr>
          <td colSpan={5} className="p-2 text-center">
            <Button variant="ghost" onClick={() => onMore(next)} data-testid="list-more">
              {t('calendars.list.more')}
            </Button>
          </td>
        </tr>
      ) : null}
    </>
  );
});

interface ListRowProps extends StatusProps {
  booking: ListedBooking;
  contact: ShownContact;
  calendar: string;
  staff: string;
  onOpen: () => void;
}

function ListRow({ booking: b, contact, calendar, staff, onOpen, words, choices }: ListRowProps) {
  const { t, format } = useApp();
  const name = contact.name ?? '';
  const start = new Date(b.start);
  return (
    <TableRow className="cursor-pointer" onClick={onOpen} data-testid="appointment-row" data-status={b.status}>
      <TableCell>
        <button
          type="button"
          className="flex min-w-0 items-center gap-2 text-start text-body-medium text-text hover:underline"
          onClick={(event) => {
            event.stopPropagation();
            onOpen();
          }}
        >
          <RecordAvatar row={contact.row} name={name || '?'} size={28} />
          <span className="flex min-w-0 flex-col">
            <span className="truncate">{name}</span>
            {b.title?.trim() ? <span className="truncate text-small text-text-secondary">{b.title}</span> : null}
          </span>
        </button>
      </TableCell>
      <TableCell className="w-44" onClick={(event) => event.stopPropagation()}>
        <StatusCell booking={b} words={words} choices={choices} />
      </TableCell>
      <TableCell className="tabular-nums">
        <span className="text-text">{format.date(start)}</span>
        <span className="text-text-muted">{' · '}</span>
        <span className="text-text-secondary">{Date.parse(b.end) - Date.parse(b.start) >= 86_400_000 ? t('calendars.grid.allDay') : words.timeRange(b.start, b.end)}</span>
      </TableCell>
      <TableCell className="text-text-secondary">{calendar}</TableCell>
      <TableCell className="text-text-secondary">{staff}</TableCell>
    </TableRow>
  );
}

const StatusCell = memo(function StatusCell({ booking: b, choices, words }: StatusProps & { booking: ListedBooking }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [open, setOpen] = useState(false);
  const [focused, setFocused] = useState(false);
  const look = lookOf(b.status);
  const dot = <span aria-hidden className={cn('size-2 shrink-0 rounded-full', LOOK_DOT[look])} />;
  if (b.status === 'cancelled') {
    return (
      <span className="inline-flex items-center gap-2 text-text-secondary">
        {dot}
        {words.status(b.status)}
      </span>
    );
  }
  const names = offeredStatuses(choices, b);
  const options = names.includes(b.status) ? names : [b.status, ...names];
  const change = async (status: string) => {
    try {
      const { entryId } = await api.change('calendars.bookings.update', { id: b.id, status, ...(b.occurrenceDate ? { occurrenceDate: b.occurrenceDate } : {}) });
      api.cache.invalidate('calendars.bookings.list', 'calendars.bookings.get');
      toast({
        message: t('calendars.booking.statusChanged'),
        ...(entryId ? { actionLabel: t('records.undo'), onAction: () => void api.call('activity-log.undo', { entryId }).then(() => api.cache.invalidate('calendars.bookings.list', 'calendars.bookings.get')) } : {}),
      });
    } catch (caught) {
      toast({ message: caught instanceof ToolCallError ? caught.message : String(caught), tone: 'danger' });
    }
  };
  return (
    <Select open={open} onOpenChange={setOpen} value={b.status} onValueChange={(status) => void change(status)}>
      <SelectTrigger
        className="h-control-sm border-transparent bg-transparent px-2 shadow-none hover:border-border-strong"
        aria-label={t('calendars.list.statusOf')}
        data-testid="appointment-status"
        onFocus={() => setFocused(true)}
        onBlur={() => setFocused(false)}
      >
        <span className="inline-flex min-w-0 items-center gap-2">
          {dot}
          <span className="truncate">{words.status(b.status)}</span>
        </span>
      </SelectTrigger>
      {open || focused ? (
        <SelectContent>
          {options.map((s) => (
            <SelectItem key={s} value={s}>
              {words.status(s)}
            </SelectItem>
          ))}
        </SelectContent>
      ) : null}
    </Select>
  );
});
