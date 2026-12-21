// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useCallback } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { contactKind } from '../../records/kinds.ts';
import { useContactPage } from '../../shared/contact-page.ts';
import { usePeople } from '../../shared/people.tsx';

export type ListedBooking = ToolOutput<'calendars.bookings.list'>['bookings'][number];

export function useContact(id: string, read = true): { row: ToolOutput<'contacts.get'> | null; name: string | null } {
  const { t } = useApp();
  const contact = useToolQuery('contacts.get', read ? { id } : null);
  if (!read) return { row: null, name: null };
  if (!contact.data) return { row: null, name: contact.loading ? null : t('automation.history.someone') };
  return { row: contact.data, name: contactKind.name(contact.data) || t('shared.record.unnamed') };
}

export type ShownContact = { row: Readonly<Record<string, unknown>> | null; name: string | null };

export function useContacts(ids: readonly string[]): (id: string) => ShownContact {
  const { t } = useApp();
  const { rows, loading } = useContactPage(ids);
  return (id) => {
    const row = rows.get(id);
    if (row) return { row, name: contactKind.name(row) || t('shared.record.unnamed') };
    return { row: null, name: loading ? null : t('automation.history.someone') };
  };
}

export function useBookingNames(bookings: readonly ListedBooking[]) {
  const contact = useContacts(bookings.filter(b => !b.title?.trim()).map(b => b.contactId));
  return (booking: ListedBooking) => booking.title?.trim() ? booking.title : contact(booking.contactId).name;
}

export function useStaffLines(enabled: boolean) {
  const { format } = useApp();
  const { byId } = usePeople(enabled ? 'all' : 'none');
  return useCallback((userIds: readonly string[]) => format.list(userIds.map((id) => byId(id)?.name).filter((n): n is string => Boolean(n))), [byId, format]);
}

export function useStaffLine(userIds: readonly string[]): string {
  return useStaffLines(userIds.length > 0)(userIds);
}
