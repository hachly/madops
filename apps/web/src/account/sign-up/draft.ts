// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export type Social = 'google' | 'microsoft' | 'apple';
export type Via = Social | 'email';
export type Cycle = 'monthly' | 'yearly';
export type Step = 'identity' | 'code' | 'in-use' | 'plan' | 'card' | 'name';

export interface SignupPlan {
  id: string;
  name: string;
  price: { amountMicros: number; currency: string };
  launchPrice: { amountMicros: number; currency: string } | null;
  extraMinimum: { amountMicros: number; currency: string } | null;
  subAccountLimit: number | null;
  trialDays: number;
  branding: 'none' | 'domains' | 'full';
  annualMonths: number | null;
  founding: { left: number; of: number } | null;
  localPrice?: { amountMicros: number; currency: string };
}

export interface SavedCard {
  brand: string;
  last4: string;
  expMonth: number;
  expYear: number;
  ticket: string;
}

export interface Draft {
  email: string | null;
  via: Via | null;
  name: string;
  planId: string | null;
  fromSite: boolean;
  cycle: Cycle;
  card: SavedCard | null;
  business: string;
  address: string | null;
  currency: string | null;
  at: number;
}

export interface Proven {
  email: string;
  via: Via;
  proof: string;
  name: string | null;
}

export interface PendingCode {
  email: string;
  challenge: string;
  sentAt: number;
}

export const VISITOR_KEPT = 'sign-up.visitor';
const DRAFT_KEY = 'sign-up.draft.v2';
const PROVEN_KEY = 'sign-up.proven';
const CODE_KEY = 'sign-up.code';
const DRAFT_KEPT_MS = 7 * 86_400_000;

export const isFree = (plan: SignupPlan) => plan.price.amountMicros === 0 && plan.extraMinimum === null;

export function periodPrice(plan: SignupPlan, cycle: Cycle): number {
  const monthly = plan.launchPrice?.amountMicros ?? plan.price.amountMicros;
  return cycle === 'yearly' && plan.annualMonths !== null ? monthly * plan.annualMonths : monthly;
}

export function emptyDraft(): Draft {
  return { email: null, via: null, name: '', planId: null, fromSite: false, cycle: 'monthly', card: null, business: '', address: null, currency: null, at: Date.now() };
}

function read<T>(storage: () => Storage, key: string): T | null {
  try {
    const raw = storage().getItem(key);
    return raw === null ? null : (JSON.parse(raw) as T);
  } catch {
    return null;
  }
}

function write(storage: () => Storage, key: string, value: unknown): void {
  try {
    if (value === null) storage().removeItem(key);
    else storage().setItem(key, JSON.stringify(value));
  } catch {
  }
}

const local = () => window.localStorage;
const session = () => window.sessionStorage;

export function readDraft(): Draft | null {
  const draft = read<Draft & { cameFrom?: unknown }>(local, DRAFT_KEY);
  if (draft?.cameFrom !== undefined) {
    delete draft.cameFrom;
    write(local, DRAFT_KEY, draft);
  }
  return draft !== null && typeof draft.at === 'number' && Date.now() - draft.at < DRAFT_KEPT_MS ? draft : null;
}

export function keepDraft(draft: Draft | null): void {
  write(local, DRAFT_KEY, draft === null ? null : { ...draft, at: Date.now() });
}

export const readProven = () => read<Proven>(session, PROVEN_KEY);
export const keepProven = (proven: Proven | null) => write(session, PROVEN_KEY, proven);
export const readPendingCode = () => read<PendingCode>(session, CODE_KEY);
export const keepPendingCode = (pending: PendingCode | null) => write(session, CODE_KEY, pending);

export function forgetAll(): void {
  keepDraft(null);
  keepProven(null);
  keepPendingCode(null);
}

const MAIL_APPS: readonly { app: string; url: (email: string) => string; domains: readonly string[] }[] = [
  { app: 'Gmail', url: (email) => `https://mail.google.com/mail/u/${encodeURIComponent(email)}/#inbox`, domains: ['gmail.com', 'googlemail.com'] },
  { app: 'Outlook', url: () => 'https://outlook.live.com/mail/0/inbox', domains: ['outlook.com', 'hotmail.com', 'live.com', 'msn.com'] },
  { app: 'Yahoo Mail', url: () => 'https://mail.yahoo.com', domains: ['yahoo.com', 'ymail.com'] },
  { app: 'iCloud Mail', url: () => 'https://www.icloud.com/mail', domains: ['icloud.com', 'me.com', 'mac.com'] },
];

export function mailAppFor(email: string): { app: string; url: string } | null {
  const domain = email.split('@')[1]?.toLowerCase() ?? '';
  const found = MAIL_APPS.find((m) => m.domains.includes(domain));
  return found ? { app: found.app, url: found.url(email) } : null;
}
