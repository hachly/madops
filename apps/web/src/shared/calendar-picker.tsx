// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Combobox, type ComboboxOption } from '@mados/ui';
import { useMemo, useState, type ReactNode } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';

export type CalendarItem = ToolOutput<'calendars.list'>['calendars'][number];

export function useCalendars(enabled = true): { calendars: readonly CalendarItem[]; loading: boolean; byId: (id: string) => CalendarItem | undefined } {
  const query = useToolQuery('calendars.list', enabled ? {} : null);
  return useMemo(() => {
    const calendars = query.data?.calendars ?? [];
    const map = new Map(calendars.map((c) => [c.id, c]));
    return { calendars, loading: query.loading, byId: (id: string) => map.get(id) };
  }, [query.data, query.loading]);
}

const NO_CALENDAR = 'no-calendar';

export interface CalendarPickerProps {
  value: string | null;
  onChange: (calendarId: string | null) => void;
  label: string;
  clearable?: boolean;
  emptyOption?: string;
  disabled?: boolean;
  id?: string;
  exclude?: readonly string[];
  activeOnly?: boolean;
  className?: string;
  placeholder?: string;
  footer?: ReactNode;
}

export function CalendarPicker({ value, onChange, label, clearable = false, emptyOption, disabled, id, exclude, activeOnly = false, className, placeholder, footer }: CalendarPickerProps) {
  const { t, format } = useApp();
  const [opened, setOpened] = useState(false);
  const { calendars, loading, byId } = useCalendars(value !== null || opened);
  const options = useMemo<ComboboxOption[]>(() => {
    const items = calendars
      .filter((c) => !exclude?.includes(c.id) && (!activeOnly || c.active))
      .map((c) => ({
        id: c.id,
        label: c.name,
        hint: c.active ? format.length(c.durationMinutes) : t('shared.calendar.off'),
      }));
    return emptyOption ? [{ id: NO_CALENDAR, label: emptyOption }, ...items] : items;
  }, [calendars, exclude, activeOnly, emptyOption, t, format]);
  const chosen = value ? byId(value) : undefined;
  return (
    <Combobox
      {...(id ? { id } : {})}
      options={options}
      onOpen={() => setOpened(true)}
      value={value ?? (emptyOption ? NO_CALENDAR : null)}
      onValueChange={(id) => onChange(id === NO_CALENDAR ? null : id)}
      loading={loading}
      {...(chosen ? { valueLabel: chosen.name } : value ? { valueLabel: t('shared.calendar.unknown') } : {})}
      {...(disabled !== undefined ? { disabled } : {})}
      {...(className !== undefined ? { className } : {})}
      {...(footer ? { footer } : {})}
      text={{
        label,
        placeholder: placeholder ?? t('shared.calendar.placeholder'),
        search: t('shared.calendar.search'),
        empty: t('shared.calendar.empty'),
        loading: t('shared.loading'),
        ...(clearable ? { clear: t('shared.calendar.clear') } : {}),
      }}
    />
  );
}
