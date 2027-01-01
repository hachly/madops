// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Combobox, type ComboboxOption } from '@mados/ui';
import { useMemo } from 'react';
import { readableZone, timeZoneNames } from '@mados/shared/local-time';
import { useApp } from '../app-context.tsx';
import { ZONE_PLACES } from './zone-places.ts';

export function zoneCity(zone: string): string {
  return (zone.split('/').at(-1) ?? zone).replace(/_/g, ' ');
}

const said = new Map<string, string>();

function zoneName(zone: string, locale: string): string {
  const key = `${locale} ${zone}`;
  let name = said.get(key);
  if (name === undefined) {
    name = new Intl.DateTimeFormat(locale, { timeZone: readableZone(zone), timeZoneName: 'longGeneric' }).formatToParts(Date.now()).find((part) => part.type === 'timeZoneName')?.value ?? '';
    said.set(key, name);
  }
  return name;
}

export function zoneOptions(current: string | null, locale: string): ComboboxOption[] {
  const zones = new Set(timeZoneNames(current));
  const known = Object.keys(ZONE_PLACES).filter((zone) => zones.delete(zone));
  return [...known, ...zones].map((zone) => {
    const spaced = zone.replace(/_/g, ' ');
    const places = ZONE_PLACES[zone];
    const name = places === undefined ? '' : zoneName(zone, locale);
    const hint = name || (spaced === zoneCity(zone) ? '' : spaced);
    return { id: zone, label: zoneCity(zone), ...(hint ? { hint } : {}), keywords: [zone, spaced, ...(name ? [name] : []), ...(places?.split(', ') ?? [])] };
  });
}

export function ZonePicker({ id, value, onChange, label, placeholder, testId, disabled, className }: { id: string; value: string; onChange: (zone: string) => void; label: string; placeholder?: string; testId?: string; disabled?: boolean; className?: string }) {
  const { t, prefs } = useApp();
  const options = useMemo(() => zoneOptions(value, prefs.locale), [value, prefs.locale]);
  return (
    <div className={className}>
      <Combobox
        id={id}
        className="w-full"
        {...(testId ? { testId } : {})}
        options={options}
        value={value || null}
        valueLabel={value ? zoneCity(value) : ''}
        onValueChange={(zone) => (zone ? onChange(zone) : undefined)}
        disabled={disabled === true}
        text={{ label, placeholder: placeholder ?? t('shared.zone.placeholder'), search: t('shared.zone.search'), empty: t('shared.zone.empty') }}
      />
    </div>
  );
}
