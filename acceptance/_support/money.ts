// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac, randomUUID } from 'node:crypto';
import type { Harness } from '../../tests/src/boot.ts';
import type { Driver, Outcome } from '../../tests/src/drivers.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import { ROLE_ACTIONS } from '../../packages/platform/tools/src/define-tool.ts';
import { FAKE_PROVIDER, FAKE_PROVIDER_SECRET } from '../contracts/payments.ts';
import * as PL from '../contracts/platform.ts';
import { call, withRole, type RoleSpec } from './steps.ts';

export const OWNER = 'Owner of Harbor';
export const HARBOR_ADMIN = 'Admin of Harbor';
export const JUNIPER_OWNER = 'Owner of Juniper';
export const KESTREL_OWNER = 'Owner of Kestrel';
export const ACME_ADMIN = 'Acme Admin';
export const ACME_USER = 'Acme User';
export const BIRCH_ADMIN = 'Birch Admin';
export const BIRCH_USER = 'Birch User';
export const CEDAR_ADMIN = 'Cedar Admin';
export const CEDAR_USER = 'Cedar User';
export const HARBOR_DIGITAL = 'Harbor Digital';

export function accountScope(h: Harness, who: string = OWNER): Driver {
  return h.as(who, { subAccount: null }).driver('rest');
}

export const MICROS = 1_000_000;
export const money = (amountMicros: number, currency = 'USD') => ({ amountMicros, currency });
export const usd = (units: number) => money(Math.round(units * MICROS), 'USD');
export const eur = (units: number) => money(Math.round(units * MICROS), 'EUR');

export const MONEY_MODULES = ['billing', 'payments', 'brands', 'clients', 'client-plans', 'rebilling', 'reselling', 'reports', 'contacts', 'conversations'] as const;

export function lacking(module: string, action: string): RoleSpec {
  const rights: Record<string, readonly string[]> = {};
  for (const m of new Set<string>([...MONEY_MODULES, module])) rights[m] = ROLE_ACTIONS.filter((a) => !(m === module && a === action));
  return { rights };
}

export function withoutRight<T>(h: Harness, module: string, action: string, fn: () => Promise<T>, who = 'Sam'): Promise<T> {
  return withRole(h, who, lacking(module, action), fn);
}

export interface FakeEvent {
  id?: string;
  type: string;
  data: Record<string, unknown>;
}

export function signed(event: FakeEvent, secret: string = FAKE_PROVIDER_SECRET): { payload: string; signature: string; id: string } {
  const id = event.id ?? `evt_${randomUUID()}`;
  const payload = JSON.stringify({ id, type: event.type, data: event.data });
  return { payload, signature: createHmac('sha256', secret).update(payload).digest('hex'), id };
}

export async function deliver(h: Harness, paymentAccountId: string, event: FakeEvent, options: { secret?: string; brand?: string } = {}): Promise<Outcome & { eventId: string }> {
  const sent = paymentAccountId === 'platform' && event.data['accountId'] === undefined ? { ...event, data: { ...event.data, accountId: h.world.account('Harbor').id } } : event;
  const { payload, signature, id } = signed(sent, options.secret);
  const d = h.anonymous(options.brand ?? HARBOR_DIGITAL).driver('rest');
  const outcome = await d.call('payments.events.receive', { provider: FAKE_PROVIDER, paymentAccountId, payload, signature });
  return { ...outcome, eventId: id };
}

export function lastCharge(h: Harness): { id: string; amountMicros: number; currency: string; customer: string; description: string } {
  const charge = h.fakes.payments.sent.at(-1);
  if (!charge) throw new Error('the fake payment provider captured no charge');
  return charge;
}

export function declineNext(h: Harness, message = 'Your card was declined.'): void {
  h.fakes.payments.failNext({ code: 'card_declined', message });
}

export async function attention(h: Harness, who: string, subAccount: string | null = null): Promise<string> {
  const outcome = await call(h.as(who, { subAccount }).driver('rest'), PL.NeedsAttentionList, {});
  if (!outcome.ok) throw new Error(`reading ${who}'s Needs attention: ${JSON.stringify(outcome.error)}`);
  return JSON.stringify(outcome.data).toLowerCase();
}

export async function attentionMentions(expect: Expect, h: Harness, who: string, words: readonly string[], what: string, subAccount: string | null = null): Promise<void> {
  const text = await attention(h, who, subAccount);
  for (const word of words) expect.ok(text.includes(word.toLowerCase()), `${what}: ${who}'s Needs attention should mention "${word}", got ${text.slice(0, 400)}`);
}

export async function attentionLacks(expect: Expect, h: Harness, who: string, words: readonly string[], what: string, subAccount: string | null = null): Promise<void> {
  const text = await attention(h, who, subAccount);
  for (const word of words) expect.ok(!text.includes(word.toLowerCase()), `${what}: ${who}'s Needs attention must not mention "${word}", got ${text.slice(0, 400)}`);
}

export const NO_EMAIL_LINK = 'needs the link inside a sent email or text to be followed as a browser would, and the harness drives no browser yet';
export const WEB_ONLY = 'checks what a web page shows (a screen, a menu or a page on its next load), and the harness drives no browser yet';
export const NO_DNS = 'needs a domain\'s DNS records and certificate to be checked, and the harness has no fake DNS or certificate issuer yet';
