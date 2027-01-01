// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { Found, Sought } from './messages.ts';

const digitsOf = (phone: string): string => phone.replace(/\D/g, '');

export function samePhone(stored: string, written: string): boolean {
  const digits = digitsOf(written);
  if (digits.length < 7) return false;
  return written.trim().startsWith('+') ? digitsOf(stored) === digits : digitsOf(stored).endsWith(digits.replace(/^0+/, ''));
}

export const holdsPhone = (contact: Found, phone: string): boolean => contact.phones.some((held) => samePhone(held, phone));

export const holdsHandle = (contact: Found, handle: Sought['handle']): boolean => handle !== undefined && contact.handles.some(({ channel, value }) => channel === handle.channel && value === handle.value);

export const holdsEmail = (contact: Found, email: string): boolean => email.trim() !== '' && contact.emails.some((held) => held.toLowerCase() === email.trim().toLowerCase());
