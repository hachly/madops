// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { SIP_CARRIERS, type SipCarrier } from '@mados/shared/sip-carriers';
const E164 = /^\+[1-9]\d{6,14}$/;
const ROOM = /^([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})\.sip_\+?\d{1,20}_[A-Za-z0-9]{1,40}$/;

export function e164(raw: string): string {
  const n = raw.trim().replace(/[\s().-]/g, '');
  if (E164.test(n)) return n;
  if (/^00[1-9]\d{6,14}$/.test(n)) return `+${n.slice(2)}`;
  return /^[1-9]\d{7,14}$/.test(n) ? `+${n}` : raw.trim();
}

export function subAccountOfSipRoom(room: string): string | null {
  return ROOM.exec(room)?.[1] ?? null;
}

export function sipKeys(keys: Readonly<Record<string, string>>): { ok: true; carrier: SipCarrier; numbers: string[]; username: string; password: string; addresses: string[] } | { ok: false; reason: string } {
  const carrier = SIP_CARRIERS.find((c) => c.id === keys['carrier']);
  if (carrier === undefined) return { ok: false, reason: `choose the carrier: ${SIP_CARRIERS.map((c) => `${c.name} (${c.id})`).join(', ')}. We add any other on request.` };
  const numbers = [...new Set((keys['numbers'] ?? '').split(/[\s,;]+/).filter((v) => v !== '').map(e164))];
  const wrong = numbers.find((n) => !E164.test(n));
  if (numbers.length === 0 || numbers.length > 200) return { ok: false, reason: 'list between 1 and 200 numbers, each in international format such as +995322000000.' };
  if (wrong !== undefined) return { ok: false, reason: `${wrong} is not a number in international format, such as +995322000000.` };
  const username = keys['username']?.trim() ?? '';
  const password = keys['password'] ?? '';
  if (carrier.auth === 'addresses' && (username !== '' || password !== '')) return { ok: false, reason: `${carrier.name} sends its calls with no SIP username or password: leave them out.` };
  if (carrier.auth === 'password' && (username === '' || password.length < 12)) return { ok: false, reason: `give the SIP username and password (at least 12 characters) you also set at ${carrier.name} for its calls to us.` };
  return { ok: true, carrier, numbers, username, password, addresses: [...carrier.signalling] };
}
