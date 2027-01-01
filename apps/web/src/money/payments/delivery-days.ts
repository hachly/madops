// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useApp } from '../../app-context.tsx';
import type { ShippingRate } from './types.ts';

export type DeliveryDay = ShippingRate['days'][number];
export const DELIVERY_DAYS: readonly DeliveryDay[] = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'];

export const deliveryDayOf = (date: string): DeliveryDay | undefined => DELIVERY_DAYS[(new Date(`${date}T12:00:00Z`).getUTCDay() + 6) % 7];

export function useDeliveryDayName(): (day: DeliveryDay) => string {
  const { format } = useApp();
  const name = new Intl.DateTimeFormat(format.dateLocale, { weekday: 'short', timeZone: 'UTC' });
  return (day) => name.format(new Date(Date.UTC(2024, 0, 1 + DELIVERY_DAYS.indexOf(day))));
}
