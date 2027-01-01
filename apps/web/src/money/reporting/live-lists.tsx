// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Card, cn, EmptyState, Icon, Skeleton } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { ArrowUpRight, Boxes, CalendarDays, CircleCheck, MessagesSquare } from 'lucide-react';
import { useEffect, type ComponentProps, type ReactNode } from 'react';
import { InBusinessZone } from '../../shared/in-business-zone.tsx';
import { AppLink, Loaded } from '../../account/parts.tsx';
import { ReadCache, useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import { useAllowed } from '../../api/boot.ts';
import type { ToolInput, ToolName, ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { contactKind } from '../../records/kinds.ts';
import { RecordAvatar } from '../../shared/contact-avatar.tsx';
import { useContactPage, type ListedContact } from '../../shared/contact-page.ts';
import { useVisitTime } from '../../shared/visit-time.ts';
import type { WidgetInput } from './library.ts';
import type { LiveListType, Widget, WidgetType } from './types.ts';

export const LIVE_READS: Readonly<Record<LiveListType, ToolName>> = {
  'upcoming-bookings': 'calendars.bookings.list',
  'unread-conversations': 'conversations.list',
  'my-tasks': 'tasks.list',
  'low-stock': 'payments.inventory.low',
};

export const LIVE_READ_LIST: readonly ToolName[] = Object.values(LIVE_READS);

export const isLive = (type: WidgetType): type is LiveListType => type in LIVE_READS;

const listLimit = (height: number) => Math.min(25, Math.max(3, height - 1));
const bookingInput = (limit: number): ToolInput<'calendars.bookings.list'> => ({ filter: 'upcoming', limit });
const unreadInput = (limit: number): ToolInput<'conversations.list'> => ({ filter: { unread: true }, limit });
const taskInput = (userId: string, limit: number): ToolInput<'tasks.list'> => ({
  assigneeId: userId,
  filter: { field: 'done', op: 'is', value: false },
  sort: [{ field: 'dueAt', direction: 'asc' }],
  limit,
});

const TILE_READS = [...LIVE_READ_LIST, 'calendars.list', 'contacts.list'];

export function usePrepareLists(widgets: readonly WidgetInput[] | null) {
  const api = useApi();
  const { allowed } = useAllowed(TILE_READS);
  useEffect(() => {
    if (!widgets || !allowed || !api.subAccountId) return;
    let active = true;
    const read = <N extends ToolName>(name: N, input: ToolInput<N>, next?: (page: ToolOutput<N>) => void) => {
      if (!allowed.has(name)) return;
      api.cache.prepare(ReadCache.key(name, input), async () => {
        const data = await api.call(name, input);
        if (active) next?.(data);
        return data;
      });
    };
    const contacts = (ids: string[]) => {
      if (ids.length) read('contacts.list', { ids: [...new Set(ids)].sort(), count: false });
    };
    for (const widget of widgets) {
      if (!isLive(widget.type) || !allowed.has(LIVE_READS[widget.type])) continue;
      const limit = listLimit(widget.layout?.h ?? 4);
      if (widget.type === 'upcoming-bookings') {
        read('calendars.list', {});
        read('calendars.bookings.list', bookingInput(limit), (data) => contacts(data.bookings.map((b) => b.contactId)));
      } else if (widget.type === 'unread-conversations') {
        read('conversations.list', unreadInput(limit), (data) => contacts(data.conversations.filter((c) => c.unreadCount > 0).map((c) => c.contactId)));
      } else if (widget.type === 'low-stock') read('payments.inventory.low', { limit });
      else read('tasks.list', taskInput(api.session.userId, limit));
    }
    return () => { active = false; };
  }, [api, allowed, widgets]);
}

function Tile({ title, count, to, linkLabel, children, testId, className, menu }: { title: string; count?: ReactNode; to: string; linkLabel: string; children: ReactNode; testId: string; className?: string | undefined; menu: boolean }) {
  return (
    <Card
      data-testid={testId}
      className={cn('@container', className)}
      title={
        <span className="flex min-w-0 items-center gap-2">
          <span className="truncate">{title}</span>
          {count}
        </span>
      }
      actions={
        <AppLink href={to} aria-label={linkLabel} className={cn('flex items-center text-small text-text-accent hover:underline', menu && 'me-7')}>
          <span className="hidden @sm:inline">{linkLabel}</span>
          <Icon icon={ArrowUpRight} size="sm" className="@sm:hidden" />
        </AppLink>
      }
    >
      <div className="flex min-h-0 flex-1 flex-col overflow-y-auto px-4 py-1 scrollbar-quiet">{children}</div>
    </Card>
  );
}

function Row({ lead, primary, secondary, end, href }: { lead?: ReactNode; primary: ReactNode; secondary?: ReactNode; end?: ReactNode; href: string }) {
  return (
    <li>
      <AppLink href={href} className="-mx-2 flex min-h-14 items-center gap-3 rounded-sm px-2 py-2 hover:bg-hover">
        {lead}
        <span className="flex min-w-0 flex-1 flex-col">
          <span className="truncate text-body-medium text-text">{primary}</span>
          {secondary ? <span className="truncate text-small text-text-muted">{secondary}</span> : null}
        </span>
        {end ? <span className="flex shrink-0 items-center gap-2">{end}</span> : null}
      </AppLink>
    </li>
  );
}

function ContactRow({ contact, loading, ...row }: Omit<ComponentProps<typeof Row>, 'lead' | 'primary'> & { contact: ListedContact | Booking['contact'] | undefined; loading: boolean }) {
  const { t } = useApp();
  const name = (contact && contactKind.name(contact)) || t('shared.record.unnamed');
  return <Row {...row} lead={<RecordAvatar row={contact} name={name} size={32} />} primary={!contact && loading ? <Skeleton className="my-1 w-28" /> : name} />;
}

type Format = ReturnType<typeof useApp>['format'];

function dayOf(at: Date, format: Format): { day: 'today' | 'tomorrow' | 'other'; date: string } {
  const date = format.date(at);
  const now = new Date();
  if (date === format.date(now)) return { day: 'today', date };
  if (date === format.date(new Date(now.getTime() + 86_400_000))) return { day: 'tomorrow', date };
  return { day: 'other', date };
}

function shortWhen(at: Date, format: Format): string {
  return dayOf(at, format).day === 'today' ? format.time(at) : format.date(at);
}

type Booking = ToolOutput<'calendars.bookings.list'>['bookings'][number];

interface ListProps {
  subAccountId: string;
  title: string | null;
  limit: number;
  menu?: boolean;
  className?: string | undefined;
}

export function Bookings({ subAccountId, title, limit, className, menu = false }: ListProps) {
  const { t, format } = useApp();
  const list = useToolQuery('calendars.bookings.list', bookingInput(limit));
  const calendars = useToolQuery('calendars.list', {});
  const visitTime = useVisitTime();
  const contacts = useContactPage((list.data?.bookings ?? []).map(b => b.contactId));
  const calendarName = (b: Booking) => calendars.data?.calendars.find((c) => c.id === b.calendarId)?.name ?? '';
  return (
    <Tile testId="home-bookings" menu={menu} className={className} title={title ?? t('home.bookings')} to={`/s/${subAccountId}/calendars`} linkLabel={t('home.openCalendar')}>
      <Loaded query={list}>
        {(data) => {
          if (data.bookings.length === 0) return <EmptyState className="flex-1 py-8" icon={CalendarDays} title={t('home.noBookings')} />;
          const days: { label: string; today: boolean; bookings: Booking[] }[] = [];
          for (const b of data.bookings) {
            const { day, date } = dayOf(new Date(b.start), format);
            const label = day === 'today' ? t('home.today') : day === 'tomorrow' ? t('home.tomorrow') : date;
            const last = days.at(-1);
            if (last && last.label === label) last.bookings.push(b);
            else days.push({ label, today: day === 'today', bookings: [b] });
          }
          return (
            <div className="flex flex-col pb-1">
              {days.map((day) => (
                <section key={day.label} aria-label={day.label}>
                  <p className={cn('flex items-center gap-2 pt-3 pb-1 text-small-medium', day.today ? 'text-text' : 'text-text-muted')}>
                    {day.today ? <span aria-hidden className="h-4 w-0.75 rounded-full bg-accent" /> : null}
                    {day.label}
                  </p>
                  <ul className="flex flex-col divide-y divide-border">
                    {day.bookings.map((b) => (
                      <ContactRow
                        key={b.id}
                        href={contacts.loading || contacts.rows.has(b.contactId) ? `/s/${subAccountId}/contacts/${b.contactId}` : `/s/${subAccountId}/calendars/appointments/${b.id}`}
                        contact={contacts.rows.get(b.contactId) ?? b.contact ?? undefined}
                        loading={contacts.loading}
                        secondary={calendarName(b)}
                        end={
                          <>
                            {b.status !== 'booked' ? <Badge>{b.status}</Badge> : null}
                            <span className="flex flex-col items-end font-mono text-mono-small text-text-secondary">
                              <span>{visitTime(b.calendarId, b.start)?.shown ?? format.time(new Date(b.start))}</span>
                              <span>{visitTime(b.calendarId, b.start)?.there}</span>
                            </span>
                          </>
                        }
                      />
                    ))}
                  </ul>
                </section>
              ))}
            </div>
          );
        }}
      </Loaded>
    </Tile>
  );
}

export function Unread({ subAccountId, title, limit, className, menu = false }: ListProps) {
  const { t, format } = useApp();
  const list = useToolQuery('conversations.list', unreadInput(limit));
  const total = list.data?.unreadTotal ?? 0;
  const unread = (list.data?.conversations ?? []).filter(c => c.unreadCount > 0);
  const contacts = useContactPage(unread.map(c => c.contactId));
  return (
    <Tile
      testId="home-conversations"
      menu={menu}
      className={className}
      title={title ?? t('home.unreadTitle')}
      count={total > 0 ? <Badge tone="accent">{format.number(total)}</Badge> : null}
      to={`/s/${subAccountId}/conversations`}
      linkLabel={t('home.openInbox')}
    >
      <Loaded query={list}>
        {() => {
          return unread.length === 0 ? (
            <EmptyState className="flex-1 py-8" icon={MessagesSquare} title={t('home.noUnread')} />
          ) : (
            <ul className="flex flex-col divide-y divide-border py-1">
              {unread.map((c) => (
                <ContactRow
                  key={c.id}
                  href={`/s/${subAccountId}/conversations/${c.id}`}
                  contact={contacts.rows.get(c.contactId)}
                  loading={contacts.loading}
                  secondary={c.lastMessage?.body ?? ''}
                  end={
                    <>
                      {c.lastMessage ? <span className="text-small text-text-muted">{shortWhen(new Date(c.lastMessage.at), format)}</span> : null}
                      <Badge tone="accent">{format.number(c.unreadCount)}</Badge>
                    </>
                  }
                />
              ))}
            </ul>
          );
        }}
      </Loaded>
    </Tile>
  );
}

export const MyTasks = (props: ListProps & { userId: string }) => (
  <InBusinessZone>
    <TasksTile {...props} />
  </InBusinessZone>
);

function TasksTile({ subAccountId, userId, title, limit, className, menu = false }: ListProps & { userId: string }) {
  const { t, format } = useApp();
  const tasks = useToolQuery('tasks.list', taskInput(userId, limit));
  const dueText = (at: Date, overdue: boolean): string => {
    const { day, date } = dayOf(at, format);
    if (overdue) return t('home.overdueSince', { date: day === 'today' ? format.time(at) : date });
    return day === 'today' ? t('home.dueToday') : day === 'tomorrow' ? t('home.dueTomorrow') : t('home.due', { date });
  };
  return (
    <Tile testId="home-tasks" menu={menu} className={className} title={title ?? t('home.myTasks')} to={`/s/${subAccountId}/tasks`} linkLabel={t('home.seeAll')}>
      <Loaded query={tasks}>
        {(data) =>
          data.tasks.length === 0 ? (
            <EmptyState className="flex-1 py-8" icon={CircleCheck} title={t('home.noTasks')} />
          ) : (
            <ul className="flex flex-col divide-y divide-border py-1">
              {data.tasks.map((task) => (
                <Row
                  key={task.id}
                  href={`/s/${subAccountId}/tasks/${task.id}`}
                  primary={task.title}
                  {...(task.dueAt ? { secondary: <span className={task.overdue ? 'text-danger' : undefined}>{dueText(new Date(task.dueAt), task.overdue === true)}</span> } : {})}
                />
              ))}
            </ul>
          )
        }
      </Loaded>
    </Tile>
  );
}

function LowStock({ subAccountId, title, limit, className, menu = false }: ListProps) {
  const { t, format } = useApp();
  const list = useToolQuery('payments.inventory.low', { limit });
  const count = list.data?.count ?? 0;
  return (
    <Tile
      testId="low-stock"
      menu={menu}
      className={className}
      title={title ?? t('home.lowStock')}
      count={count > 0 ? <Badge tone="warning">{format.number(count)}</Badge> : null}
      to={`/s/${subAccountId}/payments?type=inventory`}
      linkLabel={t('home.openInventory')}
    >
      <Loaded query={list}>
        {(data) =>
          data.variants.length === 0 ? (
            <EmptyState className="flex-1 py-8" icon={Boxes} title={t('home.noLowStock')} />
          ) : (
            <ul className="flex flex-col divide-y divide-border py-1">
              {data.variants.map((v) => (
                <Row
                  key={v.id}
                  href={`/s/${subAccountId}/payments/products/${v.productId}`}
                  primary={v.productName}
                  secondary={Object.values(v.options).join(' / ')}
                  end={<span className={cn('text-small', v.stock === 0 ? 'text-danger' : 'text-text-secondary')}>{v.stock === 0 ? t('home.soldOut') : t('home.stockLeft', { count: format.number(v.stock) })}</span>}
                />
              ))}
            </ul>
          )
        }
      </Loaded>
    </Tile>
  );
}

export function LiveWidget({ widget, type, className }: { widget: Widget; type: LiveListType; className?: string }) {
  const { subAccountId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!subAccountId || !api) return null;
  const props = { subAccountId, title: widget.title, limit: listLimit(widget.layout.h), className, menu: true };
  if (type === 'upcoming-bookings') return <Bookings {...props} />;
  if (type === 'unread-conversations') return <Unread {...props} />;
  if (type === 'low-stock') return <LowStock {...props} />;
  return <MyTasks {...props} userId={api.session.userId} />;
}
