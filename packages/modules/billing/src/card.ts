// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { ProviderRefusal, type FoundCharge, type FoundRefund, type PaymentMatch, type PaymentProvider } from '@mados/payment-providers';
import type { Pool } from 'pg';
import { CHECK_NEEDED, CHECK_NEEDED_WORDS, PLATFORM_ACCOUNT } from './core.ts';

export const NO_CARD = 'no_card';

export interface CardOnFile {
  readonly provider: string;
  charge(o: { amountMicros: number; currency: string; customer: string; description: string; subAccountId?: string; idempotencyKey: string; savedToken?: string }): Promise<{ id: string; status: 'succeeded' | 'processing' }>;
  savedCard(customer: string): Promise<string | null>;
  find?(o: PaymentMatch & { idempotencyKey: string; paymentId?: string }): Promise<FoundCharge | null>;
  refund(paymentId: string, amountMicros: number, idempotencyKey: string): Promise<{ id: string; status?: 'succeeded' | 'pending' }>;
  findRefund?(paymentId: string, idempotencyKey: string, expected: PaymentMatch): Promise<FoundRefund | null>;
  card(customer: string): Promise<{ onFile: boolean; changedAt: number | null }>;
}

export function cardOnFile(options: { pools: { migrator: Pool }; provider: PaymentProvider }): CardOnFile {
  const { provider } = options;
  const savedCard = async (customer: string): Promise<string | null> => {
    const { rows } = await options.pools.migrator.query<{ card_ref: string | null }>('SELECT card_ref FROM billing.accounts WHERE account_id = $1', [customer]);
    return rows[0]?.card_ref ?? null;
  };
  const findCharge = provider.findCharge?.bind(provider);
  const findRefund = provider.findRefund?.bind(provider);
  return {
    provider: provider.id,
    savedCard,
    ...(findRefund ? { findRefund: (paymentId: string, idempotencyKey: string, expected: PaymentMatch) => findRefund({ providerAccountId: PLATFORM_ACCOUNT, paymentId, idempotencyKey, ...expected }) } : {}),
    ...(findCharge
      ? {
          find: async (o: PaymentMatch & { idempotencyKey: string; paymentId?: string }): Promise<FoundCharge | null> => {
            const found = await findCharge({ providerAccountId: PLATFORM_ACCOUNT, ...o });
            return found?.status === 'action_required' ? { id: found.id, status: 'failed', reason: CHECK_NEEDED_WORDS } : found;
          },
        }
      : {}),
    async charge(o) {
      const savedToken = o.savedToken ?? (await savedCard(o.customer));
      if (savedToken === null) throw new ProviderRefusal(NO_CARD, 'There is no card on file: add one in billing, then try again.');
      const charged = await provider.charge({
        providerAccountId: PLATFORM_ACCOUNT,
        amountMicros: o.amountMicros,
        currency: o.currency,
        method: 'card',
        savedToken,
        customer: o.customer,
        description: o.description,
        subAccountId: o.subAccountId ?? null,
        idempotencyKey: o.idempotencyKey,
      });
      if (charged.status === 'action_required') throw new ProviderRefusal(CHECK_NEEDED, CHECK_NEEDED_WORDS);
      return charged;
    },
    async card(customer) {
      const { rows } = await options.pools.migrator.query<{ on_file: boolean; changed_at: Date | null }>(
        'SELECT card_ref IS NOT NULL AS on_file, card_changed_at AS changed_at FROM billing.accounts WHERE account_id = $1',
        [customer],
      );
      const row = rows[0];
      return { onFile: row?.on_file === true, changedAt: row?.changed_at?.getTime() ?? null };
    },
    refund(paymentId, amountMicros, idempotencyKey) {
      return provider.refund({ providerAccountId: PLATFORM_ACCOUNT, paymentId, amountMicros, idempotencyKey });
    },
  };
}
