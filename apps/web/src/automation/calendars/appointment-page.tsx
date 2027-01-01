// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Icon, PageHeader } from '@mados/ui';
import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { ArrowLeft } from 'lucide-react';
import { useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import type { AppointmentSearch } from '../search.ts';
import { AppointmentDetails } from './appointment-drawer.tsx';

export function AppointmentScreen() {
  const { subAccountId, bookingId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !bookingId) return <ModulePage module="calendars" />;
  return <AppointmentPage key={bookingId} subAccountId={subAccountId} bookingId={bookingId} />;
}

function AppointmentPage({ subAccountId, bookingId }: { subAccountId: string; bookingId: string }) {
  const { t } = useApp();
  const search: AppointmentSearch = useSearch({ strict: false });
  const calendars = useToolQuery('calendars.list', {});
  const navigate = useNavigate();
  return (
    <div className="flex flex-col gap-4 px-4 pt-3 pb-8 md:px-6" data-testid="appointment-page">
      <PageHeader title={t('calendars.booking.details')} className="px-0 pt-0 pb-0 md:px-0" />
      <Link to="/s/$subAccountId/calendars" params={{ subAccountId }} className="inline-flex items-center gap-1.5 self-start text-small text-text-secondary hover:text-text">
        <Icon icon={ArrowLeft} size="xs" className="rtl:-scale-x-100" />
        {t('calendars.drawer.back')}
      </Link>
      <div className="w-full max-w-2xl">
        <AppointmentDetails id={bookingId} occurrenceDate={search.date ?? null} {...(search.at ? { at: search.at } : {})} calendars={calendars.data?.calendars} onGone={() => void navigate({ to: '/s/$subAccountId/calendars', params: { subAccountId } })} />
      </div>
    </div>
  );
}
