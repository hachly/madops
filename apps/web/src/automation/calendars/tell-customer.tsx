// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, Skeleton, Switch } from '@mados/ui';
import { useState, type ReactNode } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { useVisitTime } from '../../shared/visit-time.ts';
import { useBookingNames, type ListedBooking } from './booking-names.ts';
import { useCalendarWords } from './calendar-words.ts';
import { useChannelName } from './extras.tsx';

export interface TellAsk {
  calendarId: string;
  change: 'booked' | 'moved' | 'cancelled';
  start?: string;
  who: { contactId: string; bookingId?: string } | { email: string; phone: string };
}

export function useTell(ask: TellAsk | null): { question: ReactNode; answer: { tellContact?: false }; links: boolean } {
  const { t, format } = useApp();
  const channelName = useChannelName();
  const [on, setOn] = useState(true);
  const about = ask?.change ?? null;
  const [was, setWas] = useState(about);
  if (was !== about) {
    setWas(about);
    setOn(true);
  }
  const saved = ask && 'contactId' in ask.who ? ask.who : null;
  const read = useToolQuery('calendars.bookings.tell-preview', ask ? { calendarId: ask.calendarId, change: ask.change, ...(ask.start ? { start: ask.start } : {}), ...saved } : null);
  if (!ask) return { question: null, answer: {}, links: false };
  if (!read.data) return { question: read.loading ? <Skeleton className="h-11 w-full" /> : null, answer: {}, links: read.loading };

  const typed = 'contactId' in ask.who ? null : ask.who;
  const telling = read.data.telling.filter((way) => !typed || (way.channel === 'email' ? typed.email.trim() !== '' : typed.phone.trim() !== ''));
  const { workflows } = read.data;
  const why = read.data.why ?? (telling.length === 0 ? t('calendars.tell.noAddress') : null);
  const by = (channel: string) => (channel === 'sms' ? t('calendars.tell.byText') : channel === 'email' ? t('calendars.tell.byEmail') : t('calendars.tell.on', { channel: channelName(channel) }));
  const ways = format.list(telling.map((way) => (way.to ? t('calendars.tell.to', { how: by(way.channel), to: way.to }) : by(way.channel))));
  if (telling.length === 0 && !workflows) {
    return {
      question: (
        <p className="border-t border-border pt-3 text-body text-text-secondary" data-testid="tell-none">
          {t('calendars.tell.none', { why: why ?? '' })}
        </p>
      ),
      answer: {},
      links: false,
    };
  }
  const how = telling.length === 0 ? t('calendars.tell.byWorkflow') : workflows ? t('calendars.tell.hearsBoth', { how: ways }) : t('calendars.tell.hears', { how: ways });
  return {
    question: (
      <label className="flex items-center gap-3 border-t border-border pt-3" data-testid="tell">
        <span className="flex min-w-0 flex-1 flex-col">
          <span className="text-body-medium text-text">{t('calendars.tell.title')}</span>
          <span className="text-small text-text-secondary" data-testid="tell-how">
            {on ? how : t('calendars.tell.off')}
          </span>
        </span>
        <Switch checked={on} onCheckedChange={setOn} data-testid="tell-switch" />
      </label>
    ),
    answer: on ? {} : { tellContact: false },
    links: on && telling.some((way) => way.link),
  };
}

export interface Move {
  booking: ListedBooking;
  start: string;
}

export function MoveDialog({ move, onMove, onClose }: { move: Move | null; onMove: (answer: { tellContact?: false }) => void; onClose: () => void }) {
  const { t, format } = useApp();
  const words = useCalendarWords();
  const name = useBookingNames(move ? [move.booking] : []);
  const tell = useTell(move && move.booking.status !== 'held' ? { calendarId: move.booking.calendarId, change: 'moved', start: move.start, who: { contactId: move.booking.contactId, bookingId: move.booking.id } } : null);
  const length = move ? Date.parse(move.booking.end) - Date.parse(move.booking.start) : 0;
  const visitTime = useVisitTime();
  const at = (start: string) => {
    const end = new Date(Date.parse(start) + length).toISOString();
    return visitTime(move?.booking.calendarId, start, end)?.day ?? `${format.day(new Date(start))}, ${words.timeRange(start, end)}`;
  };
  return (
    <Dialog open={move !== null} onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={t('calendars.move.title')} closeLabel={t('shell.close')} className="max-w-110" data-testid="move-dialog">
        {move ? (
          <p className="flex flex-col text-body text-text">
            <span className="text-body-medium">{name(move.booking)}</span>
            <span className="text-text-secondary line-through">{at(move.booking.start)}</span>
            <span data-testid="move-to">{at(move.start)}</span>
          </p>
        ) : null}
        {tell.question}
        <div className="flex justify-end gap-2">
          <Button variant="ghost" onClick={onClose}>
            {t('records.cancel')}
          </Button>
          <Button variant="primary" onClick={() => onMove(tell.answer)} data-testid="move-confirm">
            {t('calendars.move.confirm')}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
