// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, EmptyState, Icon, Notice, PageHeader, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { CalendarCheck, Download } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useApi, useToolQuery, type Query } from '../../api/api-context.tsx';
import { useMetric } from '../../api/metric-reads.ts';
import type { ToolInput } from '../../api/tools.generated.ts';
import { errorOf } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useContacts, useStaffLine, type ListedBooking } from '../../automation/calendars/booking-names.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { AdPeriodPicker, useAdPeriod } from '../../marketing/ads/campaigns-parts.tsx';
import { useZonedFormat } from '../../marketing/common.tsx';
import { periodInput } from '../../marketing/figures.tsx';
import { useToast } from '../../shell/toasts.tsx';
import type { ReportingSearch, ReportingSearchChange } from '../search.ts';
import { BreakdownChart, EmptyFigure, useNoneNames } from './charts.tsx';
import { intervalOf, type MetricResult } from './types.ts';
import { MetricStat } from './widgets.tsx';

type Filter = NonNullable<ToolInput<'metrics.query'>['filter']>;

const TILES = [
  { id: 'booked', metric: 'calendars.bookings', status: null, riseIsGood: true },
  { id: 'confirmed', metric: 'calendars.bookings', status: 'confirmed', riseIsGood: true },
  { id: 'showed', metric: 'calendars.bookings', status: 'showed', riseIsGood: true },
  { id: 'no-show', metric: 'calendars.bookings', status: 'no-show', riseIsGood: false },
  { id: 'cancelled', metric: 'calendars.bookings', status: 'cancelled', riseIsGood: false },
  { id: 'rescheduled', metric: 'calendars.bookings', status: null, rescheduled: true, riseIsGood: false },
  { id: 'show-rate', metric: 'calendars.show-rate', status: null, riseIsGood: true },
  { id: 'no-show-rate', metric: 'calendars.no-show-rate', status: null, riseIsGood: false },
] as const;

const CHARTS = [
  { id: 'source', breakdown: 'source', kind: 'pie' },
  { id: 'calendar', breakdown: 'calendarId', kind: 'bar' },
  { id: 'staff', breakdown: 'userId', kind: 'bar' },
  { id: 'weekday', breakdown: 'weekday', kind: 'bar' },
] as const;

const ALL = 'all';
const PAGE = 50;

function filterOf(calendar: string | undefined, status: string | null, rescheduled = false): Filter | undefined {
  const parts: Filter[] = [];
  if (calendar) parts.push({ field: 'calendarId', op: 'is', value: calendar });
  if (status) parts.push({ field: 'status', op: 'is', value: status });
  if (rescheduled) parts.push({ field: 'rescheduled', op: 'is', value: true });
  if (parts.length === 0) return undefined;
  return parts.length === 1 ? parts[0] : { all: parts };
}

export function AppointmentReport({ search, go }: { search: ReportingSearch; go: (next: ReportingSearchChange) => void }) {
  const { t } = useApp();
  const period = useAdPeriod(search);
  const calendars = useToolQuery('calendars.list', {});
  const dateBy = search.dateBy === 'booked' ? 'booked' : 'appointment';
  const span = periodInput({ from: period.from, to: period.to }, period.zone);
  const base = span ? { period: span, timeZone: period.zone, dateBy } : null;
  const compare = search.compare ?? 'previous-period';
  const interval = span && 'from' in span ? intervalOf(span) : 'day';
  const tiles = TILES.map((tile) => {
    const filter = filterOf(search.calendar, tile.status, 'rescheduled' in tile);
    return useMetric(base ? { ...base, metric: tile.metric, compare, interval, ...(filter ? { filter } : {}) } : null, { immediate: tile === TILES[0] });
  });
  const charts = CHARTS.map((chart) => {
    const filter = filterOf(search.calendar, null);
    return useMetric(base ? { ...base, metric: 'calendars.bookings', breakdowns: [chart.breakdown], ...(filter ? { filter } : {}) } : null);
  });
  const failed = [...tiles, ...charts].find((q) => q.error && q.data === undefined);

  return (
    <div className="flex min-h-full flex-col" data-testid="appointment-report">
      <PageHeader
        title={t('money.command.appointmentReport')}
        actions={
          <>
            <AdPeriodPicker
              search={search}
              set={(change) => go({ period: change.period, from: change.from, to: change.to })}
              compare={{ value: compare, onChange: (c) => go({ compare: c === 'previous-year' ? c : undefined }) }}
              testId="appointment-report-period"
            />
            <Select value={search.calendar ?? ALL} onValueChange={(v) => go({ calendar: v === ALL ? undefined : v })}>
              <SelectTrigger className="w-48" aria-label={t('money.report.calendar')} data-testid="appointment-report-calendar">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={ALL}>{t('money.report.anyCalendar')}</SelectItem>
                {(calendars.data?.calendars ?? []).map((c) => (
                  <SelectItem key={c.id} value={c.id}>
                    {c.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Select value={dateBy} onValueChange={(v) => go({ dateBy: v === 'booked' ? 'booked' : undefined })}>
              <SelectTrigger className="w-44" aria-label={t('money.appointments.dateBy')} data-testid="appointment-report-date-by">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="appointment">{t('money.appointments.dateBy.appointment')}</SelectItem>
                <SelectItem value="booked">{t('money.appointments.dateBy.booked')}</SelectItem>
              </SelectContent>
            </Select>
          </>
        }
      />
      <div className="flex flex-col gap-4 px-4 pb-6 md:px-6">
        {failed?.error ? (
          <Notice
            tone="danger"
            title={t('money.appointments.readError')}
            description={failed.error.message}
            action={
              <Button size="sm" onClick={() => [...tiles, ...charts].forEach((q) => void q.refresh())}>
                {t('records.retry')}
              </Button>
            }
            data-testid="appointment-report-error"
          />
        ) : null}
        <section className="grid grid-cols-2 gap-3 lg:grid-cols-4" aria-label={t('money.appointments.figures')} data-testid="appointment-report-figures">
          {TILES.map((tile, i) => (
            <MetricStat key={tile.id} label={t(`money.appointments.tile.${tile.id}` as MessageKey)} result={(tiles[i]?.data as MetricResult | undefined) ?? null} riseIsGood={tile.riseIsGood} testId={`appointment-report-${tile.id}`} />
          ))}
        </section>
        <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
          {CHARTS.map((chart, i) => (
            <ChartCard key={chart.id} title={t(`money.appointments.chart.${chart.id}` as MessageKey)} query={charts[i]} kind={chart.kind} testId={`appointment-report-chart-${chart.id}`} />
          ))}
        </div>
        <AppointmentTable from={period.from} to={period.to} zone={period.zone} dateBy={dateBy} calendar={search.calendar} />
      </div>
    </div>
  );
}

function ChartCard({ title, query, kind, testId }: { title: string; query: Query<unknown> | undefined; kind: 'bar' | 'pie'; testId: string }) {
  const result = query?.data as MetricResult | undefined;
  let body: ReactNode;
  if (result === undefined) body = query?.error ? null : <Skeleton className="h-40 w-full" />;
  else if (result.rows.every((r) => !r.value)) body = <EmptyFigure />;
  else body = <BreakdownChart result={result} caption={title} kind={kind} />;
  return (
    <Card title={title} className="min-h-64" data-testid={testId}>
      <div className="flex-1 p-4 pt-3">{body}</div>
    </Card>
  );
}

function AppointmentTable({ from, to, zone, dateBy, calendar }: { from: string; to: string; zone: string; dateBy: 'appointment' | 'booked'; calendar: string | undefined }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const [cursors, setCursors] = useState<string[]>([]);
  const [exporting, setExporting] = useState(false);
  const filters = { filter: 'all' as const, from, to, dateBy, timeZone: zone, ...(calendar ? { calendarIds: [calendar] } : {}) };
  const key = JSON.stringify(filters);
  const [shownFor, setShownFor] = useState(key);
  if (shownFor !== key) {
    setShownFor(key);
    setCursors([]);
  }
  const first = useToolQuery('calendars.bookings.list', { ...filters, sort: '-start', limit: PAGE });
  const calendars = useToolQuery('calendars.list', {});
  const calendarName = (id: string) => calendars.data?.calendars.find((c) => c.id === id)?.name ?? '';

  const exportAll = async () => {
    setExporting(true);
    try {
      const { data } = await api.change('calendars.bookings.export', filters);
      if (!data.fileId || data.count === 0) {
        toast({ message: t('calendars.list.exportEmpty') });
        return;
      }
      const link = await api.call('records.files.link', { fileId: data.fileId });
      toast({ message: t('calendars.list.exported', { count: format.number(data.count) }) });
      window.location.assign(link.url);
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    } finally {
      setExporting(false);
    }
  };

  const lastCursor = cursors.length ? (cursors.at(-1) ?? null) : (first.data?.cursor ?? null);
  return (
    <Card
      title={t('money.appointments.table')}
      actions={
        <Button variant="ghost" size="sm" disabled={exporting} onClick={() => void exportAll()} data-testid="appointment-report-export">
          <Icon icon={Download} size="sm" />
          {exporting ? t('calendars.list.exporting') : t('calendars.list.export')}
        </Button>
      }
      data-testid="appointment-report-table"
    >
      {first.data && first.data.bookings.length === 0 ? (
        <EmptyState icon={CalendarCheck} title={t('money.appointments.noneTitle')} data-testid="appointment-report-empty" />
      ) : (
        <div className="overflow-x-auto">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t('money.appointments.col.time')}</TableHead>
                <TableHead>{t('money.appointments.col.calendar')}</TableHead>
                <TableHead>{t('money.appointments.col.contact')}</TableHead>
                <TableHead>{t('money.appointments.col.staff')}</TableHead>
                <TableHead>{t('money.appointments.col.source')}</TableHead>
                <TableHead>{t('money.appointments.col.status')}</TableHead>
                <TableHead>{t('money.appointments.col.rescheduled')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {first.data ? <Rows bookings={first.data.bookings} zone={zone} calendarName={calendarName} /> : null}
              {cursors.map((cursor) => (
                <MoreRows key={cursor} cursor={cursor} filters={filters} zone={zone} calendarName={calendarName} />
              ))}
            </TableBody>
          </Table>
          {first.data === undefined && !first.error ? <Skeleton className="m-4 h-24" /> : null}
          {lastCursor ? (
            <div className="flex justify-center p-3">
              <MoreButton cursor={lastCursor} cursors={cursors} filters={filters} onMore={(next) => setCursors((was) => [...was, next])} />
            </div>
          ) : null}
        </div>
      )}
    </Card>
  );
}

type ListFilters = Omit<ToolInput<'calendars.bookings.list'>, 'cursor' | 'limit' | 'sort'>;

function MoreRows({ cursor, filters, zone, calendarName }: { cursor: string; filters: ListFilters; zone: string; calendarName: (id: string) => string }) {
  const page = useToolQuery('calendars.bookings.list', { ...filters, sort: '-start', limit: PAGE, cursor });
  return page.data ? <Rows bookings={page.data.bookings} zone={zone} calendarName={calendarName} /> : null;
}

function MoreButton({ cursor, cursors, filters, onMore }: { cursor: string; cursors: readonly string[]; filters: ListFilters; onMore: (cursor: string) => void }) {
  const { t } = useApp();
  const last = useToolQuery('calendars.bookings.list', cursors.length ? { ...filters, sort: '-start', limit: PAGE, cursor } : null);
  const next = cursors.length ? (last.data?.cursor ?? null) : cursor;
  if (!next) return null;
  return (
    <Button variant="ghost" size="sm" onClick={() => onMore(next)} data-testid="appointment-report-more">
      {t('money.appointments.more')}
    </Button>
  );
}

function Rows({ bookings, zone, calendarName }: { bookings: readonly ListedBooking[]; zone: string; calendarName: (id: string) => string }) {
  const shown = bookings.filter((b) => b.status !== 'held');
  const contact = useContacts(shown);
  const noSource = useNoneNames('calendars.bookings')['source'] ?? '—';
  return (
    <>
      {shown.map((b) => (
        <Row key={b.id} booking={b} zone={zone} calendar={calendarName(b.calendarId)} contact={contact(b).name} noSource={noSource} />
      ))}
    </>
  );
}

function Row({ booking, zone, calendar, contact, noSource }: { booking: ListedBooking; zone: string; calendar: string; contact: string | null; noSource: string }) {
  const { t, format } = useApp();
  const zoned = useZonedFormat(zone);
  const staff = useStaffLine(booking.userIds);
  const status = t(`money.report.value.status.${booking.status}` as MessageKey) || booking.status;
  const source = booking.source ? t(`money.report.value.source.${booking.source}` as MessageKey) || booking.source : noSource;
  return (
    <TableRow data-testid="appointment-report-row">
      <TableCell className="whitespace-nowrap tabular-nums">{zoned.dateTime(new Date(booking.start))}</TableCell>
      <TableCell className="max-w-48 truncate">{calendar || '—'}</TableCell>
      <TableCell className="max-w-48 truncate">{contact ?? ''}</TableCell>
      <TableCell className="max-w-48 truncate">{staff || '—'}</TableCell>
      <TableCell className="whitespace-nowrap">{source}</TableCell>
      <TableCell className="whitespace-nowrap">{status}</TableCell>
      <TableCell className="whitespace-nowrap tabular-nums">{booking.reschedules > 0 ? format.number(booking.reschedules) : '—'}</TableCell>
    </TableRow>
  );
}
