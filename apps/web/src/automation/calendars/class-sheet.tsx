// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, FieldRow, Icon, Notice, Sheet, SheetContent, cn } from '@mados/ui';
import { Check, Plus, UserRoundCog, UserX, X } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../shared/act.tsx';
import { RecordAvatar } from '../../shared/contact-avatar.tsx';
import { IfMay } from '../../shared/may.tsx';
import { PersonPicker } from '../../shared/people.tsx';
import { useVisitWords } from '../../shared/visits.tsx';
import { useVisitTime } from '../../shared/visit-time.ts';
import { useContacts, useStaffLine } from './booking-names.ts';
import { useCalendarWords } from './calendar-words.ts';
import { appointmentKey, offeredStatuses } from './occurrence.ts';

export type ClassShown = ToolOutput<'calendars.classes.list'>['classes'][number];
type InClass = ClassShown['people'][number];

export const classKey = (c: Pick<ClassShown, 'calendarId' | 'start'>) => `class-${c.calendarId}-${c.start}`;
export const personKey = (p: InClass) => appointmentKey({ id: p.bookingId, occurrenceDate: p.occurrenceDate });

const REFRESH = ['calendars.classes.list', 'calendars.bookings.list', 'calendars.bookings.get', 'calendars.blocks.list', 'calendars.slots.list', 'calendars.waitlist.list', 'memberships.visits.list', 'activity-log.list'];
const OUTCOMES = [
  { status: 'showed', icon: Check },
  { status: 'no-show', icon: UserX },
] as const;
const CHECK_IN_MS = 60 * 60_000;

export function ClassSheet({ shown, onClose, onOpen, onAdd }: { shown: ClassShown | null; onClose: () => void; onOpen: (key: string) => void; onAdd: (c: ClassShown) => void }) {
  const { t } = useApp();
  return (
    <Sheet open={shown !== null} onOpenChange={(open) => (open ? null : onClose())}>
      <SheetContent title={shown?.name ?? ''} closeLabel={t('shell.close')} className="w-120 overflow-y-auto" data-testid="class-sheet">
        {shown ? <ClassDetails key={classKey(shown)} shown={shown} onClose={onClose} onOpen={onOpen} onAdd={onAdd} /> : null}
      </SheetContent>
    </Sheet>
  );
}

function ClassDetails({ shown, onClose, onOpen, onAdd }: { shown: ClassShown; onClose: () => void; onOpen: (key: string) => void; onAdd: (c: ClassShown) => void }) {
  const { t, format } = useApp();
  const act = useAct();
  const words = useCalendarWords();
  const visitTime = useVisitTime();
  const staff = useStaffLine(shown.userIds);
  const contact = useContacts(shown.people);
  const visitWords = useVisitWords();
  const visits = useToolQuery('memberships.visits.list', shown.people.length ? { contactIds: [...new Set(shown.people.map((p) => p.contactId))] } : null).data?.balances;
  const statuses = useToolQuery('calendars.statuses.list', {});
  const waits = useToolQuery('calendars.waitlist.list', Date.parse(shown.start) > Date.now() ? { calendarId: shown.calendarId, start: shown.start } : null);
  const [asking, setAsking] = useState<'hand-over' | 'cancel' | null>(null);
  const calendar = useToolQuery('calendars.list', asking === 'hand-over' ? {} : null).data?.calendars.find((c) => c.id === shown.calendarId);
  const [userId, setUserId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [notTold, setNotTold] = useState<ReadonlyMap<string, string>>(new Map());
  const [cancelled, setCancelled] = useState<readonly InClass[] | null>(null);
  const over = Date.parse(shown.end) <= Date.now();
  const names = (statuses.data?.statuses ?? []).map((s) => s.name);
  const people = cancelled ?? shown.people;
  const waiting = cancelled ? [] : (waits.data?.waiting ?? []);
  const waiter = useContacts(waiting);
  const full = shown.taken >= shown.seats;
  const preview = useToolQuery('calendars.classes.cancel-preview', asking === 'cancel' ? { calendarId: shown.calendarId, start: shown.start } : null);

  const change = async (tool: 'calendars.classes.hand-over' | 'calendars.classes.cancel') => {
    const at = { calendarId: shown.calendarId, start: shown.start };
    const saying = (did: 'handed' | 'cancelled', telling: number) => t(telling > 0 ? `calendars.class.${did}Telling` : (`calendars.class.${did}` as MessageKey), { count: format.number(telling) });
    setBusy(true);
    setError(null);
    const before = shown.people;
    const refused = { refresh: REFRESH, onError: (e: { message: string }) => (setError(e.message), true) };
    const done =
      tool === 'calendars.classes.cancel'
        ? await act({ tool, input: at, done: (r) => saying('cancelled', r.telling), ...refused })
        : userId
          ? await act({ tool, input: { ...at, userIds: [userId] }, done: (r) => saying('handed', r.telling), ...refused })
          : null;
    setBusy(false);
    if (!done) return;
    const left = new Map(done.notTold.map((n) => [n.contactId, n.why]));
    setNotTold(left);
    setAsking(null);
    setUserId(null);
    if (tool !== 'calendars.classes.cancel') return;
    if (left.size === 0) onClose();
    else setCancelled(before.filter((p) => left.has(p.contactId)));
  };

  const mark = (p: InClass, status: string) =>
    act({
      tool: 'calendars.bookings.update',
      input: { id: p.bookingId, status: p.status === status ? 'booked' : status, ...(p.occurrenceDate ? { occurrenceDate: p.occurrenceDate } : {}) },
      done: () => t('calendars.booking.statusChanged'),
      refresh: REFRESH,
    });

  const putIn = (contactId: string, name: string) =>
    act({
      tool: 'calendars.bookings.create',
      input: { calendarId: shown.calendarId, start: shown.start, contactId },
      done: () => t('calendars.waiting.putInDone', { name }),
      refresh: REFRESH,
      onError: (e: { message: string }) => (setError(e.message), true),
    });
  const takeOff = (contactId: string) =>
    act({ tool: 'calendars.waitlist.leave', input: { calendarId: shown.calendarId, start: shown.start, contactId }, done: () => t('calendars.waiting.removed'), refresh: REFRESH });

  const effect = (() => {
    if (!preview.data) return null;
    const { telling, refunds, refund } = preview.data;
    const count = format.number(telling);
    if (refund) {
      const amount = format.micros(refund.amountMicros, refund.currency);
      return telling > 0 ? t('calendars.class.cancelTellsRefund', { count, amount }) : t('calendars.class.cancelRefund', { amount });
    }
    return [telling > 0 ? t('calendars.class.cancelTells', { count }) : null, refunds > 0 ? t('calendars.class.cancelRefunds', { count: format.number(refunds) }) : null].filter(Boolean).join(' ');
  })();

  return (
    <div className="flex flex-col gap-5">
      <div className="flex flex-col gap-0.5">
        <p className="text-body text-text tabular-nums" data-testid="class-time">
          {visitTime(shown.calendarId, shown.start, shown.end)?.dated ?? `${format.date(new Date(shown.start))}, ${words.timeRange(shown.start, shown.end)}`}
        </p>
        <p className="text-body text-text-secondary" data-testid="class-facts">
          {[staff, t('calendars.class.taken', { taken: format.number(cancelled ? 0 : shown.taken), seats: format.number(shown.seats) })].filter(Boolean).join(' · ')}
        </p>
      </div>
      {cancelled ? <Notice tone="warning" title={t('calendars.class.cancelledNotTold')} /> : null}
      {error ? <Notice tone="danger" title={t('calendars.booking.refused')} description={error} /> : null}

      {people.length ? (
        <ul className="flex flex-col divide-y divide-border border-y border-border" aria-label={t('calendars.class.people')} data-testid="class-people">
          {people.map((p) => {
            const { row, name } = contact(p);
            const offered = offeredStatuses(names, { start: shown.start, occurrenceDate: p.occurrenceDate });
            const marks = cancelled || p.status === 'held' || Date.parse(shown.start) - Date.now() > CHECK_IN_MS ? [] : OUTCOMES.filter((o) => offered.includes(o.status));
            const why = notTold.get(p.contactId) ?? (p.told?.status === 'failed' ? p.told.why : null);
            const seats = p.seats > 1 ? t('calendars.drawer.seatsTaken', { count: format.number(p.seats) }) : null;
            const status = p.status === 'booked' || marks.length ? null : words.status(p.status);
            const balance = visits?.find((b) => b.contactId === p.contactId && b.packs.some((pack) => pack.status !== 'paused'));
            const line = [seats, status, balance ? visitWords.left(balance) : null].filter(Boolean).join(' · ');
            return (
              <li key={personKey(p)} className="flex items-center gap-3 py-2" data-testid="class-person" data-status={p.status}>
                <RecordAvatar row={row} name={name ?? ''} size={32} />
                <div className="flex min-w-0 flex-1 flex-col">
                  <button type="button" className="truncate text-start text-body-medium text-text hover:underline" onClick={() => onOpen(personKey(p))}>
                    {name ?? ' '}
                  </button>
                  {line ? <span className="text-small text-text-muted">{line}</span> : null}
                  {why ? <span className="text-small text-danger" data-testid="class-not-told">{t('calendars.class.notTold', { why })}</span> : null}
                </div>
                {marks.length ? (
                  <IfMay tool="calendars.bookings.update">
                    <div className="flex shrink-0 gap-1" role="group" aria-label={t('calendars.class.attendance')}>
                      {marks.map((o) => (
                        <Button key={o.status} size="sm" variant={p.status === o.status ? 'primary' : 'secondary'} aria-pressed={p.status === o.status} onClick={() => void mark(p, o.status)} data-testid={`class-mark-${o.status}`}>
                          <Icon icon={o.icon} size="xs" />
                          {words.status(o.status)}
                        </Button>
                      ))}
                    </div>
                  </IfMay>
                ) : null}
              </li>
            );
          })}
        </ul>
      ) : (
        <p className="text-body text-text-muted">{t('calendars.class.empty')}</p>
      )}

      {waiting.length ? (
        <section className="flex flex-col gap-2" aria-labelledby="class-waiting-title" data-testid="class-waiting">
          <h3 id="class-waiting-title" className="text-body-medium text-text">
            {t('calendars.waiting.title')}
          </h3>
          <ol className="flex flex-col divide-y divide-border border-y border-border">
            {waiting.map((w) => {
              const { row, name } = waiter(w);
              const told = w.placeOpen ? (w.toldAt ? t('calendars.waiting.told', { time: format.when(new Date(w.toldAt)) }) : t('calendars.waiting.notTold')) : null;
              return (
                <li key={w.contactId} className="flex items-center gap-3 py-2" data-testid="class-waiting-person">
                  <span className="w-5 shrink-0 text-center text-body text-text-muted tabular-nums">{format.number(w.number)}</span>
                  <RecordAvatar row={row} name={name ?? ''} size={32} />
                  <div className="flex min-w-0 flex-1 flex-col">
                    <span className="truncate text-body-medium text-text">{name ?? ' '}</span>
                    {told ? <span className={cn('text-small', w.toldAt ? 'text-text-muted' : 'text-danger')}>{told}</span> : null}
                  </div>
                  {full ? null : (
                    <IfMay tool="calendars.bookings.create">
                      <Button size="sm" onClick={() => void putIn(w.contactId, name ?? '')} data-testid="class-waiting-put-in">
                        {t('calendars.waiting.putIn')}
                      </Button>
                    </IfMay>
                  )}
                  <IfMay tool="calendars.waitlist.leave">
                    <Button size="icon-sm" variant="ghost" aria-label={t('calendars.waiting.remove', { name: name ?? '' })} onClick={() => void takeOff(w.contactId)} data-testid="class-waiting-remove">
                      <Icon icon={X} size="sm" />
                    </Button>
                  </IfMay>
                </li>
              );
            })}
          </ol>
        </section>
      ) : null}

      {asking === 'hand-over' ? (
        <div className="flex flex-col gap-3 border-t border-border pt-3" data-testid="class-hand-over-form">
          <FieldRow label={t('calendars.class.handTo')} htmlFor="class-user">
            <PersonPicker id="class-user" value={userId} onChange={setUserId} label={t('calendars.class.handTo')} exclude={shown.userIds} {...(calendar ? { onCalendar: calendar.assignment.userIds } : {})} />
          </FieldRow>
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={() => setAsking(null)}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={busy || !userId} onClick={() => void change('calendars.classes.hand-over')} data-testid="class-hand-over-confirm">
              {t('calendars.class.handOver')}
            </Button>
          </div>
        </div>
      ) : null}
      {asking === 'cancel' ? (
        <div className="flex flex-col gap-2 border-t border-border pt-3" data-testid="class-cancel-form">
          <p className="text-body text-text" aria-busy={preview.loading} data-testid="class-cancel-question">
            {[t('calendars.class.cancelSure'), effect].filter(Boolean).join(' ')}
          </p>
          {preview.error ? <Notice tone="danger" title={t('calendars.booking.refused')} description={preview.error.message} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={() => setAsking(null)}>
              {t('calendars.drawer.keep')}
            </Button>
            <Button variant="danger" disabled={busy || !preview.data} onClick={() => void change('calendars.classes.cancel')} data-testid="class-cancel-confirm">
              {t('calendars.class.cancel')}
            </Button>
          </div>
        </div>
      ) : null}
      {asking === null && !cancelled && !over ? (
        <div className="flex flex-wrap gap-2">
          <IfMay tool="calendars.bookings.create">
            <Button onClick={() => onAdd(shown)} data-testid="class-add">
              <Icon icon={Plus} size="sm" />
              {t(full ? 'calendars.waiting.add' : 'calendars.class.add')}
            </Button>
          </IfMay>
          <IfMay tool="calendars.classes.hand-over">
            <Button onClick={() => setAsking('hand-over')} data-testid="class-hand-over">
              <Icon icon={UserRoundCog} size="sm" />
              {t('calendars.class.handOver')}
            </Button>
          </IfMay>
          <IfMay tool="calendars.classes.cancel">
            <Button variant="danger" onClick={() => setAsking('cancel')} data-testid="class-cancel">
              <Icon icon={X} size="sm" />
              {t('calendars.class.cancel')}
            </Button>
          </IfMay>
        </div>
      ) : null}
    </div>
  );
}
