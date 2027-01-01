// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { own } from './own.ts';

export const SHOWN_TWICE: Readonly<Record<string, string>> = { email: 'emails', emails: 'email', phone: 'phones', phones: 'phone' };

export const TOLD_OF: Readonly<Record<string, readonly string[]>> = {
  email: ['emailStatus', 'emailCheckedAt', 'unconfirmed'],
  emails: ['emailStatus', 'emailCheckedAt', 'unconfirmed'],
  phone: ['unconfirmed'],
  phones: ['unconfirmed'],
  value: ['weightedValue'],
  expectedCloseDate: ['closeDateSlips', 'closeDateSlipDays', 'closeDateLast'],
  closedOn: ['statusChangedAt', 'daysToWin', 'daysSinceStatusChange'],
  statusChangedAt: ['daysSinceStatusChange'],
};

export const NEVER_HIDDEN: Readonly<Record<string, string>> = {
  start: "an appointment's start time, and appointment times can't be hidden",
  end: "an appointment's end time, and appointment times can't be hidden",
};

export function withOtherForms(keys: Iterable<string>): Set<string> {
  const out = new Set<string>();
  for (const key of keys) {
    out.add(key);
    const other = own(SHOWN_TWICE, key);
    if (other !== undefined) out.add(other);
  }
  for (const key of [...out]) for (const told of own(TOLD_OF, key) ?? []) out.add(told);
  return out;
}
