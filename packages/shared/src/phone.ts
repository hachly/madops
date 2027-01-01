// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { getExampleNumber, isSupportedCountry, parsePhoneNumberFromString, type CountryCode } from 'libphonenumber-js';
import examples from 'libphonenumber-js/mobile/examples';

export const DEFAULT_PHONE_COUNTRY = 'US';

const TYPED = /^[+\d\s().\-/]+$/;

export function normalisePhone(raw: string, country: string | null = DEFAULT_PHONE_COUNTRY): string | null {
  const text = raw.trim();
  if (text === '' || !TYPED.test(text)) return null;
  const written = text.startsWith('00') ? `+${text.slice(2)}` : text;
  const region: CountryCode = country !== null && isSupportedCountry(country) ? country : DEFAULT_PHONE_COUNTRY;
  const parsed = parsePhoneNumberFromString(written, region);
  return parsed?.isPossible() ? parsed.number : null;
}

export function dialablePhone(raw: string, country: string | null = DEFAULT_PHONE_COUNTRY): string | null {
  const phone = normalisePhone(raw, country);
  return phone !== null && parsePhoneNumberFromString(phone)?.isValid() === true ? phone : null;
}

export function displayPhone(phone: string, country: string | null = null): string {
  const parsed = parsePhoneNumberFromString(phone.trim());
  if (!parsed) return phone;
  const national = country !== null && (parsed.country === country ||
    (parsed.countryCallingCode === '44' && ['GB', 'GG', 'IM', 'JE'].includes(country)));
  return national ? parsed.formatNational() : parsed.formatInternational();
}

export function examplePhone(country: string | null = DEFAULT_PHONE_COUNTRY): string {
  const region: CountryCode = country !== null && isSupportedCountry(country) ? country : DEFAULT_PHONE_COUNTRY;
  return (getExampleNumber(region, examples) ?? getExampleNumber(DEFAULT_PHONE_COUNTRY, examples))?.formatInternational() ?? '';
}

export function isE164(value: string): boolean {
  return value.startsWith('+') && normalisePhone(value) === value;
}

export function phoneCountry(phone: string): string | null {
  return parsePhoneNumberFromString(phone.trim())?.country ?? null;
}

export function phoneCallingCode(phone: string): string | null {
  return parsePhoneNumberFromString(phone.trim())?.countryCallingCode ?? null;
}
