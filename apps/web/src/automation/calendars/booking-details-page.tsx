// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { readableZone } from '@mados/shared/local-time';
import { Button, FieldRow, Icon, Input, Notice, Skeleton } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { CalendarCheck } from 'lucide-react';
import { useEffect, useState } from 'react';
import { type ToolCallError, errorOf } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { clockOptions } from '../../i18n/format.ts';
import { visitorForLink, type VisitorClient } from '../../api/visitor.ts';

interface DetailsView {
  business: string;
  country?: string | null;
  calendar: string;
  start: string;
  end: string;
  timeZone: string;
  cancelled: boolean;
  typed?: { firstName: string | null; lastName: string | null; email: string | null } | null;
}

export function BookingDetailsScreen() {
  const { id, token } = useParams({ strict: false });
  return <BookingDetails key={`${id ?? ''}/${token ?? ''}`} id={id ?? ''} token={token ?? ''} />;
}

function BookingDetails({ id, token }: { id: string; token: string }) {
  const { t, prefs, format } = useApp();
  const [client, setClient] = useState<VisitorClient | null>(null);
  const [view, setView] = useState<DetailsView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [person, setPerson] = useState({ firstName: '', lastName: '', email: '' });
  const [refusal, setRefusal] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [saved, setSaved] = useState(false);

  useEffect(() => {
    let live = true;
    void (async () => {
      const found = await visitorForLink((c) => c.call('calendars.bookings.details-get', { id, token }));
      if (!live) return;
      if (found.error) setError(found.error.message);
      else {
        setClient(found.client);
        setView(found.data);
        const typed = found.data.typed;
        if (typed) setPerson({ firstName: typed.firstName ?? '', lastName: typed.lastName ?? '', email: typed.email ?? '' });
      }
    })();
    return () => {
      live = false;
    };
  }, [id, token]);

  const business = view?.business ?? '';
  useEffect(() => {
    if (business) document.title = business;
  }, [business]);

  const when = view ? new Intl.DateTimeFormat(format.dateLocale, { timeZone: readableZone(view.timeZone), weekday: 'long', day: 'numeric', month: 'long', ...clockOptions(prefs.hourCycle), timeZoneName: 'short' }).format(new Date(view.start)) : '';

  const save = async () => {
    if (!client) return;
    setBusy(true);
    setRefusal(null);
    try {
      await client.call('calendars.bookings.details-save', { id, token, firstName: person.firstName.trim(), lastName: person.lastName.trim(), email: person.email.trim() });
      setSaved(true);
    } catch (caught) {
      setRefusal(errorOf(caught));
    } finally {
      setBusy(false);
    }
  };
  const fieldError = (path: string) => refusal?.fieldMessage(path) ?? null;

  return (
    <div className="min-h-dvh bg-bg px-4 py-10" data-testid="booking-details-page">
      <main className="mx-auto flex max-w-md flex-col gap-6 rounded-lg border border-border bg-surface p-6">
        {error ? <Notice tone="danger" title={t('booking.detailsUnavailable')} description={error} /> : null}
        {!view && !error ? <Skeleton className="h-40 w-full" /> : null}
        {view ? (
          <>
            <header className="flex flex-col gap-1">
              <h1 className="text-title-md text-text">{view.calendar}</h1>
              <p className="text-body text-text-secondary" data-testid="booking-details-when">{when}</p>
              {view.cancelled ? <Notice tone="warning" title={t('booking.detailsCancelled')} /> : null}
            </header>
            {saved ? (
              <div className="flex flex-col items-center gap-2 py-6 text-center" role="status" data-testid="booking-details-saved">
                <Icon icon={CalendarCheck} size="md" className="text-success" />
                <h2 className="text-title-sm text-text">{t('booking.detailsSaved')}</h2>
              </div>
            ) : (
              <form
                className="flex flex-col gap-2"
                aria-label={t('booking.details')}
                onSubmit={(e) => {
                  e.preventDefault();
                  void save();
                }}
              >
                <h2 className="text-heading text-text">{t('booking.details')}</h2>
                {refusal && !refusal.body.fields?.length ? <Notice tone="danger" title={t('booking.detailsRefused')} description={refusal.message} /> : null}
                <FieldRow label={t('booking.firstName')} htmlFor="d-first" error={fieldError('firstName')}>
                  <Input id="d-first" required autoComplete="given-name" value={person.firstName} onChange={(e) => setPerson({ ...person, firstName: e.target.value })} />
                </FieldRow>
                <FieldRow label={t('booking.lastName')} htmlFor="d-last" error={fieldError('lastName')}>
                  <Input id="d-last" required autoComplete="family-name" value={person.lastName} onChange={(e) => setPerson({ ...person, lastName: e.target.value })} />
                </FieldRow>
                <FieldRow label={t('booking.email')} htmlFor="d-email" error={fieldError('email')} className="[&>*]:col-span-full">
                  <Input id="d-email" required type="email" autoComplete="email" value={person.email} onChange={(e) => setPerson({ ...person, email: e.target.value })} />
                </FieldRow>
                <Button type="submit" variant="primary" disabled={busy || !person.firstName.trim() || !person.lastName.trim() || !person.email.trim()} className="self-start" data-testid="booking-details-submit">
                  {t('booking.detailsSave')}
                </Button>
              </form>
            )}
          </>
        ) : null}
      </main>
    </div>
  );
}
