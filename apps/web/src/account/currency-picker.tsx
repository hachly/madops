// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Combobox } from '@mados/ui';
import { useMemo } from 'react';
import { useApp } from '../app-context.tsx';

export const CURRENCY_CODES: readonly string[] = (
  'AED AFN ALL AMD AOA ARS AUD AWG AZN BAM BBD BDT BHD BIF BMD BND BOB BRL BSD BTN BWP BYN BZD CAD CDF CHF CLP CNY COP CRC CUP CVE CZK DJF DKK DOP DZD EGP ' +
  'ERN ETB EUR FJD FKP GBP GEL GHS GIP GMD GNF GTQ GYD HKD HNL HTG HUF IDR ILS INR IQD IRR ISK JMD JOD JPY KES KGS KHR KMF KPW KRW KWD KYD KZT LAK LBP LKR ' +
  'LRD LSL LYD MAD MDL MGA MKD MMK MNT MOP MRU MUR MVR MWK MXN MYR MZN NAD NGN NIO NOK NPR NZD OMR PAB PEN PGK PHP PKR PLN PYG QAR RON RSD RUB RWF SAR SBD ' +
  'SCR SDG SEK SGD SHP SLE SOS SRD SSP STN SVC SYP SZL THB TJS TMT TND TOP TRY TTD TWD TZS UAH UGX USD UYU UZS VES VND VUV WST XAF XCD XCG XOF XPF YER ZAR ' +
  'ZMW ZWG'
).split(' ');

export function currencyCodes(current: string, offered: readonly string[] = CURRENCY_CODES): readonly string[] {
  return current && !offered.includes(current) ? [current, ...offered] : offered;
}

export function CurrencyPicker({ id, value, onChange, codes, disabled, placeholder, testId }: { id: string; value: string; onChange: (code: string) => void; codes?: readonly string[] | undefined; disabled?: boolean; placeholder?: string; testId?: string }) {
  const { t, prefs } = useApp();
  const options = useMemo(() => {
    const names = new Intl.DisplayNames([prefs.locale], { type: 'currency', fallback: 'code' });
    return currencyCodes(value, codes?.length ? codes : CURRENCY_CODES)
      .map((code) => ({ id: code, label: names.of(code) ?? code, hint: code, keywords: [code] }))
      .sort((a, b) => a.label.localeCompare(b.label, prefs.locale));
  }, [prefs.locale, value, codes]);
  return (
    <Combobox
      id={id}
      className="w-full"
      options={options}
      value={value || null}
      valueLabel={value}
      onValueChange={(code) => (code ? onChange(code) : undefined)}
      disabled={disabled === true}
      {...(testId ? { testId } : {})}
      text={{ label: t('profile.currency'), placeholder: placeholder ?? t('profile.currencyPick'), search: t('profile.currencySearch'), empty: t('profile.currencyNone') }}
    />
  );
}
