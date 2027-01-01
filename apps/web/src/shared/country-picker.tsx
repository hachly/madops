// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Combobox, Tag, type ComboboxOption } from '@mados/ui';
import { useMemo } from 'react';
import { useApp } from '../app-context.tsx';

export const COUNTRY_CODES: readonly string[] = (
  'AD AE AF AG AI AL AM AO AQ AR AS AT AU AW AX AZ BA BB BD BE BF BG BH BI BJ BL BM BN BO BQ BR BS BT BV BW BY BZ ' +
  'CA CC CD CF CG CH CI CK CL CM CN CO CR CU CV CW CX CY CZ DE DJ DK DM DO DZ EC EE EG EH ER ES ET FI FJ FK FM FO FR ' +
  'GA GB GD GE GF GG GH GI GL GM GN GP GQ GR GS GT GU GW GY HK HM HN HR HT HU ID IE IL IM IN IO IQ IR IS IT JE JM JO JP ' +
  'KE KG KH KI KM KN KP KR KW KY KZ LA LB LC LI LK LR LS LT LU LV LY MA MC MD ME MF MG MH MK ML MM MN MO MP MQ MR MS MT ' +
  'MU MV MW MX MY MZ NA NC NE NF NG NI NL NO NP NR NU NZ OM PA PE PF PG PH PK PL PM PN PR PS PT PW PY QA RE RO RS RU RW ' +
  'SA SB SC SD SE SG SH SI SJ SK SL SM SN SO SR SS ST SV SX SY SZ TC TD TF TG TH TJ TK TL TM TN TO TR TT TV TW TZ ' +
  'UA UG UM US UY UZ VA VC VE VG VI VN VU WF WS YE YT ZA ZM ZW'
).split(' ');

export function useCountryName(): (code: string) => string {
  const { locale } = useApp().prefs;
  return useMemo(() => {
    const names = new Intl.DisplayNames([locale], { type: 'region' });
    return (code: string) => {
      if (!code) return '';
      try {
        return names.of(code) ?? code;
      } catch {
        return code;
      }
    };
  }, [locale]);
}

export function useCountries(current = ''): string[] {
  return useMemo(() => (current && !COUNTRY_CODES.includes(current) ? [current, ...COUNTRY_CODES] : [...COUNTRY_CODES]), [current]);
}

function useOptions(codes: readonly string[]): ComboboxOption[] {
  const { locale } = useApp().prefs;
  const name = useCountryName();
  return useMemo(() => {
    const order = new Intl.Collator([locale]);
    return codes.map((code) => ({ id: code, label: name(code), keywords: [code] })).sort((a, b) => order.compare(a.label, b.label));
  }, [codes, name, locale]);
}

export interface CountryPickerProps {
  id: string;
  value: string;
  onChange: (code: string) => void;
  countries?: readonly string[];
  empty?: string;
  label?: string;
  testId?: string;
  disabled?: boolean;
  className?: string;
}

export function CountryPicker({ id, value, onChange, countries, empty, label, testId, disabled, className }: CountryPickerProps) {
  const { t } = useApp();
  const name = useCountryName();
  const every = useCountries(value);
  const named = useOptions(countries ?? every);
  const options = useMemo(() => (empty === undefined ? named : [{ id: '', label: empty }, ...named]), [named, empty]);
  return (
    <Combobox
      id={id}
      {...(testId ? { testId } : {})}
      className={className ?? 'w-full'}
      options={options}
      value={value === '' && empty === undefined ? null : value}
      valueLabel={name(value)}
      onValueChange={(code) => (code === null ? undefined : onChange(code))}
      {...(disabled === undefined ? {} : { disabled })}
      text={{ label: label ?? t('shared.country.label'), placeholder: t('shared.country.pick'), search: t('shared.country.search'), empty: t('shared.country.none') }}
    />
  );
}

export interface CountriesPickerProps {
  id: string;
  value: readonly string[];
  onChange: (codes: string[]) => void;
  empty: string;
  testId?: string;
}

export function CountriesPicker({ id, value, onChange, empty, testId }: CountriesPickerProps) {
  const { t } = useApp();
  const name = useCountryName();
  const every = useCountries();
  const options = useOptions(useMemo(() => every.filter((code) => !value.includes(code)), [every, value]));
  return (
    <div className="flex flex-col gap-2">
      <Combobox
        id={id}
        {...(testId ? { testId } : {})}
        className="w-full"
        options={options}
        value={null}
        onValueChange={(code) => (code ? onChange([...value, code]) : undefined)}
        text={{ label: t('shared.country.label'), placeholder: t('shared.country.add'), search: t('shared.country.search'), empty: t('shared.country.none') }}
      />
      <div className="flex flex-wrap gap-1.5" data-testid={testId ? `${testId}-chosen` : undefined}>
        {value.length === 0 ? <span className="text-small text-text-muted">{empty}</span> : null}
        {value.map((code) => (
          <Tag key={code} removeLabel={t('shared.country.remove', { name: name(code) })} onRemove={() => onChange(value.filter((c) => c !== code))}>
            {name(code)}
          </Tag>
        ))}
      </div>
    </div>
  );
}
