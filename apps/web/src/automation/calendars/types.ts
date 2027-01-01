// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export type Weekday = 'mon' | 'tue' | 'wed' | 'thu' | 'fri' | 'sat' | 'sun';
export const WEEKDAYS: readonly Weekday[] = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'];

export interface OpenWindow {
  opens: string;
  closes: string;
}

export interface BusinessHours {
  timeZone: string;
  weekly: { day: Weekday; windows: OpenWindow[] }[];
  exceptions: { date: string; until?: string; yearly?: boolean; name?: string; windows: OpenWindow[] }[];
}

export interface Money {
  amountMicros: number;
  currency: string;
}

export const wentBack = ({ paid, refunded }: { paid?: Money | null; refunded?: Money | null }): boolean => Boolean(paid && refunded && refunded.amountMicros >= paid.amountMicros);

export interface CalendarRow {
  id: string;
  name: string;
  link: string;
  customSlug?: string | null;
  timeZone: string;
  goneUserIds?: string[];
  durationMinutes: number;
  durations: number[];
  slotIntervalMinutes: number;
  seats: number;
  assignment: { mode: 'one' | 'round-robin' | 'collective'; userIds: string[]; bookerPicks: boolean };
  hours: BusinessHours | null;
  bufferBeforeMinutes: number;
  bufferAfterMinutes: number;
  noticeMinutes: number;
  windowDays: number;
  payment: { price: Money | null; deposit?: Money | null } | null;
  locations: { kind: 'video' | 'phone' | 'address' | 'customer'; address?: string }[];
  form: { fields: FormField[]; consent: { wording: string; purpose: string } | null };
  active: boolean;
  resources: { pick: 'all' | 'one-of'; resourceIds: string[] } | null;
  reminders: Reminder[];
  reminderWindow: OpenWindow | null;
  cancellationMessages?: CalendarMessage[] | null;
  rescheduleMessages?: CalendarMessage[] | null;
  followUp?: { minutesAfter: number; messages: CalendarMessage[] } | null;
  outsideTitle?: 'calendar' | 'busy';
  visibleTo: string[] | null;
  maxPerDay?: number | null;
  description?: string | null;
  color?: string | null;
  published?: boolean;
  notifyEmails?: string[];
  product?: { id: string; name: string; price: Money } | null;
  rental?: Rental | null;
  allowGuests?: boolean;
  redirectUrl?: string | null;
  url?: string;
  embed?: string;
  deletedAt: string | null;
}

export interface AddOn {
  id: string;
  name: string;
  price: Money;
  extraMinutes: number;
}

export interface Rental {
  perHour: Money;
  perDay: Money | null;
  addOns: AddOn[];
}

export interface CalendarMessage {
  channel: string;
  channelAccountId: string | null;
  from: string | null;
  subject: string | null;
  body: string;
}

export interface Reminder {
  minutesBefore: number;
  channel: string;
  channelAccountId?: string | null;
  body: string;
}

export interface CalendarGroup {
  id: string;
  name: string;
  link: string;
  calendarIds: string[];
  active: boolean;
}

export interface Resource {
  id: string;
  name: string;
  timeZone: string;
  hours: BusinessHours;
  deletedAt: string | null;
}

export interface OneTimeLink {
  id: string;
  url: string;
  contactId: string | null;
  expiresAt: string | null;
  usedAt: string | null;
}

export interface Connection {
  id: string;
  userId: string;
  provider: string;
  kind: 'calendar' | 'video';
  status: 'connected' | 'broken' | 'disconnected';
  calendars: { id: string; name: string; blocks: boolean; receivesBookings: boolean }[];
  lastSyncedAt: string | null;
  withoutLink: { bookingId: string; calendar: string; start: string }[];
}

export interface Clash {
  id: string;
  bookingId: string;
  outsideEventId: string;
  message: string;
  fixes: ('reschedule' | 'cancel' | 'keep-both')[];
  status: 'open' | 'resolved';
}

export interface FormField {
  key: string;
  label: string;
  type?: 'text' | 'email' | 'phone' | 'date' | 'number' | 'choice' | 'checkbox' | 'address' | 'consent' | 'content' | 'hidden';
  required?: boolean;
  options?: string[];
  showWhen?: { field: string; equals: unknown };
  requiredWhen?: { field: string; equals: unknown };
  text?: string;
}

export interface LocalStart {
  date: string;
  time: string;
  offset: string;
}

export interface Slot {
  start: string;
  end: string;
  local: LocalStart;
  label: string;
  seatsLeft: number | null;
  userIds: string[];
  resourceIds: string[];
}

export interface PageView {
  available: boolean;
  logo: string | null;
  message: string | null;
  kind: 'calendar' | 'group' | 'link' | 'menu';
  timeZone: string;
  fixedTimeZone: boolean;
  waiting?: { start: string; end: string; number: number | null; open: boolean; told: boolean; held: { until: string | null; payUrl: string | null } | null } | null;
  visits?: { left: number | null; from: string; until: string }[];
  calendars: {
    id: string;
    name: string;
    durations: number[];
    timeZone: string;
    fixedTimeZone: boolean;
    seatsLeft?: number | null;
    form?: { fields: FormField[]; consent: { wording: string } | null };
    payment?: { price: Money | null; deposit: Money | null } | null;
    redirectUrl?: string | null;
    guests?: boolean;
    rental?: Rental | null;
    description?: string | null;
    locations?: { kind: string; address: string | null }[];
    people?: { id: string; name: string }[];
  }[];
  menu?: { categories: { name: string; services: { calendarId: string; price: Money; addOns: AddOn[] }[] }[] } | null;
  form: { fields: FormField[]; consent: { wording: string } | null };
  brand: string;
  business: string;
  country?: string | null;
  contact?: { firstName: string } | null;
}
