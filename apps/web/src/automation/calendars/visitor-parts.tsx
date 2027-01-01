// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { readableZone } from '@mados/shared/local-time';
import { Button, Icon, Input, Label } from '@mados/ui';
import { CalendarCheck, CalendarPlus, Download, Globe, MapPin, Tag, UserRound, Video } from 'lucide-react';
import { useId, type RefObject } from 'react';
import type { VisitorClient } from '../../api/visitor.ts';
import { useApp } from '../../app-context.tsx';
import { clockOptions } from '../../i18n/format.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { useDepositWords, type RestToPay } from '../../shared/deposit-words.ts';
import { zoneCity } from '../../shared/zone-picker.tsx';
import { bookingIcs, googleCalendarLink, type BookedEvent } from './booking-ics.ts';

interface Money {
  amountMicros: number;
  currency: string;
}

export interface BookingPrice {
  price: Money | null;
  deposit: Money | null;
  perHour?: Money | null;
  restHoursBefore?: number | null | undefined;
}

export function usePriceWords(): (payment: BookingPrice) => string | null {
  const { t, format } = useApp();
  const money = (m: Money) => format.micros(m.amountMicros, m.currency);
  return ({ price, deposit, perHour, restHoursBefore }) => {
    if (perHour) return t('booking.rental.rate', { hour: money(perHour) });
    if (deposit && price && deposit.amountMicros < price.amountMicros) {
      const amounts = { deposit: money(deposit), rest: money({ ...price, amountMicros: price.amountMicros - deposit.amountMicros }) };
      return restHoursBefore ? t('booking.depositThenCard', { ...amounts, count: restHoursBefore }) : t('booking.depositThenRest', amounts);
    }
    if (price) return money(price);
    return deposit ? t('booking.depositOnly', { deposit: money(deposit) }) : null;
  };
}

export interface MeetingPlace {
  kind: string;
  address: string | null;
}

export interface PlaceAnswer {
  at: number;
  phone: string;
  address: string;
}

export const NO_PLACE: PlaceAnswer = { at: 0, phone: '', address: '' };

type Location = { kind: 'video' | 'phone' | 'address' | 'customer'; phone?: string; address?: string };

export function placeToSend(places: readonly MeetingPlace[], answer: PlaceAnswer, phone = answer.phone): { location?: Location } {
  const place = places[answer.at] ?? places[0];
  if (!place || (places.length < 2 && place.kind !== 'customer')) return {};
  const address = place.kind === 'customer' ? answer.address.trim() : (place.address ?? '');
  return { location: { kind: place.kind as Location['kind'], ...(place.kind === 'phone' && phone.trim() ? { phone: phone.trim() } : {}), ...(address ? { address } : {}) } };
}

export function placeName(t: ReturnType<typeof useApp>['t'], place: MeetingPlace): string {
  return place.kind === 'address' ? (place.address ?? '') : t(`booking.place.${place.kind}` as MessageKey);
}

export function PlaceChoice({ places, value, onChange, askPhone, askAddress }: { places: readonly MeetingPlace[]; value: PlaceAnswer; onChange: (next: PlaceAnswer) => void; askPhone: boolean; askAddress: boolean }) {
  const { t } = useApp();
  const id = useId();
  const place = places[value.at] ?? places[0];
  if (!place) return null;
  return (
    <>
      {places.length > 1 ? (
        <div className="flex flex-col gap-2">
          <p id={`${id}-where`} className="text-body-medium text-text">
            {t('booking.place.pick')}
          </p>
          <div className="flex flex-col gap-1.5" role="radiogroup" aria-labelledby={`${id}-where`} data-testid="booking-places">
            {places.map((p, i) => (
              <Button
                key={i}
                type="button"
                role="radio"
                aria-checked={i === value.at}
                variant={i === value.at ? 'primary' : 'secondary'}
                className="h-auto min-h-control w-full min-w-0 justify-start whitespace-normal py-2 text-start leading-normal"
                onClick={() => onChange({ ...value, at: i })}
                data-testid="booking-place"
              >
                {placeName(t, p)}
              </Button>
            ))}
          </div>
        </div>
      ) : null}
      {(place.kind === 'phone' && places.length > 1 && askPhone) || (place.kind === 'customer' && askAddress) ? (
        <div className="flex flex-col gap-1.5">
          <Label htmlFor={`${id}-detail`} className="text-body-medium text-text">
            {t(place.kind === 'phone' ? 'booking.place.number' : 'booking.place.address')}
          </Label>
          <Input
            id={`${id}-detail`}
            required
            type={place.kind === 'phone' ? 'tel' : 'text'}
            autoComplete={place.kind === 'phone' ? 'tel' : 'street-address'}
            value={place.kind === 'phone' ? value.phone : value.address}
            onChange={(e) => onChange({ ...value, [place.kind === 'phone' ? 'phone' : 'address']: e.target.value })}
            data-testid="booking-place-detail"
          />
        </div>
      ) : null}
    </>
  );
}

export interface BookedView {
  business: string;
  calendar: string;
  start: string;
  end: string;
  timeZone: string;
  where: string | null;
  who: string | null;
  resource: string | null;
  rest: RestToPay | null;
  bookedFor?: string | null;
  places?: number;
}

export function bookedView(view: BookedView & { visit: { calendar: string; start: string; end: string }[] }): BookedView {
  const [first, last] = [view.visit[0], view.visit.at(-1)];
  return first && last ? { ...view, calendar: [...new Set(view.visit.map((v) => v.calendar))].join(', '), start: first.start, end: last.end } : view;
}

const icsHref = (event: BookedEvent) => `data:text/calendar;charset=utf-8,${encodeURIComponent(bookingIcs(event))}`;

export function Booked({ client, id, token, view, total, manage, heading }: { client: VisitorClient | null; id: string; token: string | null; view: BookedView; total?: string | null; manage: string | null; heading?: RefObject<HTMLHeadingElement | null> }) {
  const { t, prefs, format } = useApp();
  const deposit = useDepositWords();
  const say = (iso: string, options: Intl.DateTimeFormatOptions) => new Intl.DateTimeFormat(prefs.dateLocale, { timeZone: readableZone(view.timeZone), ...options }).format(new Date(iso));
  const online = /^https?:\/\//.test(view.where ?? '');
  const event: BookedEvent = { uid: id, start: view.start, end: view.end, title: view.calendar, business: view.business, place: view.where, now: new Date().toISOString() };
  const save = async (visitor: VisitorClient, key: string) => {
    const place = await visitor.call('calendars.bookings.manage-get', { id, token: key }).then(
      (now) => now.where,
      () => view.where,
    );
    const file = document.createElement('a');
    file.href = icsHref({ ...event, place });
    file.download = 'appointment.ics';
    document.body.append(file);
    file.click();
    file.remove();
  };
  return (
    <div className="mx-auto flex max-w-md flex-col items-center gap-5 px-6 py-12 text-center" role="status" data-testid="booking-confirmed">
      <Icon icon={CalendarCheck} size="md" className="text-success" />
      <div className="flex flex-col gap-1">
        <h2 ref={heading} tabIndex={-1} className="text-title-md text-text outline-none">
          {t('booking.confirmed')}
        </h2>
        <p className="text-body text-text-secondary">{[view.calendar, view.business].filter(Boolean).join(' · ')}</p>
        {view.bookedFor || (view.places ?? 1) > 1 ? (
          <p className="text-body text-text-secondary" data-testid="booking-booked-places">
            {[view.bookedFor, (view.places ?? 1) > 1 ? t('booking.places', { count: view.places ?? 1 }) : null].filter(Boolean).join(' · ')}
          </p>
        ) : null}
      </div>
      <p className="flex flex-col text-body-medium text-text" data-testid="booking-booked-when">
        <span>{say(view.start, { weekday: 'long', day: 'numeric', month: 'long' })}</span>
        <span>{`${say(view.start, clockOptions(prefs.hourCycle))} – ${say(view.end, clockOptions(prefs.hourCycle))}`}</span>
      </p>
      <ul className="flex max-w-full flex-col items-start gap-2 text-start text-body text-text-secondary">
        {view.who ? (
          <li className="flex items-start gap-2" data-testid="booking-booked-who">
            <Icon icon={UserRound} size="sm" className="mt-0.5 shrink-0 text-text-muted" />
            <span className="min-w-0 break-words">{view.who}</span>
          </li>
        ) : null}
        {view.resource ? (
          <li className="flex items-start gap-2" data-testid="booking-booked-resource">
            <Icon icon={Tag} size="sm" className="mt-0.5 shrink-0 text-text-muted" />
            <span className="min-w-0 break-words">{view.resource}</span>
          </li>
        ) : null}
        {view.where ? (
          <li className="flex items-start gap-2" data-testid="booking-booked-where">
            <Icon icon={online ? Video : MapPin} size="sm" className="mt-0.5 shrink-0 text-text-muted" />
            {online ? (
              <a href={view.where} target="_blank" rel="noreferrer" className="min-w-0 break-words text-text-accent hover:underline">
                {view.where}
              </a>
            ) : (
              <span className="min-w-0 break-words">{view.where}</span>
            )}
          </li>
        ) : null}
        <li className="flex items-start gap-2">
          <Icon icon={Globe} size="sm" className="mt-0.5 shrink-0 text-text-muted" />
          <span className="min-w-0 break-words">{zoneCity(view.timeZone)}</span>
        </li>
      </ul>
      {total ? (
        <p className="text-body text-text" data-testid="booking-total">
          {total}
        </p>
      ) : null}
      {view.rest ? (
        <p className="text-body text-text" data-testid="booking-rest">
          {deposit.rest(view.rest, (on) => new Intl.DateTimeFormat(format.dateLocale, { timeZone: 'UTC', day: 'numeric', month: 'long' }).format(new Date(on)))}
        </p>
      ) : null}
      {view.rest?.refund ? (
        <p className="text-body text-text" data-testid="booking-refund">
          {deposit.refund(view.rest)}
        </p>
      ) : null}
      <div className="flex flex-wrap justify-center gap-2">
        <Button asChild variant="secondary">
          <a href={googleCalendarLink(event)} target="_blank" rel="noreferrer" data-testid="booking-add-google">
            <Icon icon={CalendarPlus} size="sm" />
            {t('booking.addGoogle')}
          </a>
        </Button>
        <Button asChild variant="secondary">
          <a
            href={icsHref(event)}
            download="appointment.ics"
            onClick={(e) => {
              if (!token || !client) return;
              e.preventDefault();
              void save(client, token);
            }}
            data-testid="booking-add-ics"
          >
            <Icon icon={Download} size="sm" />
            {t('booking.addOther')}
          </a>
        </Button>
      </div>
      {manage ? (
        <a href={manage} className="text-body text-text-accent hover:underline" data-testid="booking-manage-link">
          {t('booking.changeOrCancel')}
        </a>
      ) : null}
    </div>
  );
}
