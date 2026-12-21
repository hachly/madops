// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Pool } from 'pg';
import { ProviderRefusal, type FoundCharge, type PaymentMatch, type PaymentProvider } from './providers.ts';

interface CardRef {
  provider: string;
  paymentAccountId: string | null;
  token: string;
}

export interface ClientCardTarget {
  provider: string;
  paymentAccountId: string;
  card: CardRef;
}

export const PAYMENT_ACCOUNT_GONE = 'payment_account_gone';

const CHECK_NEEDED_WORDS = "The card's bank asks for its own check on this payment, which a top-up cannot show. Add the card again to confirm it with the bank, then top up.";

export interface ClientCardsOptions {
  migrator: Pool;
  providers: readonly PaymentProvider[];
  sellingAccount: (accountId: string, subAccountId: string) => Promise<string | null>;
}

export function clientCards(options: ClientCardsOptions) {
  const providers = new Map(options.providers.map((p) => [p.id, p]));

  async function selling(accountId: string, subAccountId: string): Promise<{ id: string; provider: PaymentProvider; providerAccountId: string }> {
    const none = new ProviderRefusal('no_payment_account', "This Sub-account's Brand has no Payment account to take the top-up through yet.");
    const id = await options.sellingAccount(accountId, subAccountId);
    if (id === null) throw none;
    const { rows } = await options.migrator.query<{ provider: string; provider_account_id: string }>(
      "SELECT provider, provider_account_id FROM payments.accounts WHERE account_id = $1 AND id = $2 AND sub_account_id IS NULL AND deleted_at IS NULL AND status = 'ready'",
      [accountId, id],
    );
    const row = rows[0];
    const provider = row ? providers.get(row.provider) : undefined;
    if (!row || !provider) throw none;
    return { id, provider, providerAccountId: row.provider_account_id };
  }

  async function fixed(accountId: string, target: ClientCardTarget): Promise<{ id: string; provider: PaymentProvider; providerAccountId: string; ready: boolean } | null> {
    const { rows } = await options.migrator.query<{ provider_account_id: string; ready: boolean }>(
      "SELECT provider_account_id, (deleted_at IS NULL AND status = 'ready') AS ready FROM payments.accounts WHERE account_id = $1 AND id = $2 AND sub_account_id IS NULL AND provider = $3",
      [accountId, target.paymentAccountId, target.provider],
    );
    const row = rows[0];
    const provider = providers.get(target.provider);
    if (!row || !provider) return null;
    return { id: target.paymentAccountId, provider, providerAccountId: row.provider_account_id, ready: row.ready };
  }

  function cardFits(card: CardRef, account: { id: string; provider: PaymentProvider }): void {
    if (card.provider !== account.provider.id || (card.paymentAccountId !== null && card.paymentAccountId !== account.id)) {
      throw new ProviderRefusal('no_card', "The card on file was saved with another Payment account than the one this Sub-account's Brand sells through now: add the card again.");
    }
  }

  return {
    async save(o: { accountId: string; subAccountId: string; token: string }) {
      const account = await selling(o.accountId, o.subAccountId);
      const saved = await account.provider.saveCard({ providerAccountId: account.providerAccountId, card: o.token });
      if (saved.status !== 'saved') return { check: { url: saved.check.url } };
      return { provider: account.provider.id, paymentAccountId: account.id, token: saved.token, brand: saved.brand, last4: saved.last4, expMonth: saved.expMonth, expYear: saved.expYear };
    },
    async target(o: { accountId: string; subAccountId: string; card: CardRef }): Promise<ClientCardTarget> {
      const account = await selling(o.accountId, o.subAccountId);
      cardFits(o.card, account);
      return { provider: account.provider.id, paymentAccountId: account.id, card: o.card };
    },
    async charge(o: { accountId: string; subAccountId: string; card: CardRef; amount: { amountMicros: number; currency: string }; description: string; opKey: string; target?: ClientCardTarget }) {
      let account: { id: string; provider: PaymentProvider; providerAccountId: string };
      let card = o.card;
      if (o.target === undefined) {
        account = await selling(o.accountId, o.subAccountId);
        cardFits(card, account);
      } else {
        const at = await fixed(o.accountId, o.target);
        if (at === null || !at.ready) {
          throw new ProviderRefusal(PAYMENT_ACCOUNT_GONE, 'The Payment account this top-up was first charged through is no longer ready here, so it is not charged again, and never through another one.');
        }
        account = at;
        card = o.target.card;
      }
      const charged = await account.provider.charge({
        providerAccountId: account.providerAccountId,
        amountMicros: o.amount.amountMicros,
        currency: o.amount.currency,
        method: 'card',
        savedToken: card.token,
        customer: o.subAccountId,
        description: o.description,
        subAccountId: o.subAccountId,
        idempotencyKey: o.opKey,
        walletTopUp: true,
      });
      if (charged.status === 'action_required') throw new ProviderRefusal('authentication_required', CHECK_NEEDED_WORDS);
      return { paymentAccountId: account.id, providerPaymentId: charged.id, status: charged.status };
    },
    async find(o: PaymentMatch & { accountId: string; target: ClientCardTarget; opKey: string; paymentId?: string }): Promise<FoundCharge | null | undefined> {
      const account = await fixed(o.accountId, o.target);
      if (account === null || !account.provider.findCharge) return undefined;
      const found = await account.provider.findCharge({ providerAccountId: account.providerAccountId, customer: o.customer, amountMicros: o.amountMicros, currency: o.currency, idempotencyKey: o.opKey, ...(o.paymentId === undefined ? {} : { paymentId: o.paymentId }) });
      return found?.status === 'action_required' ? { id: found.id, status: 'failed', reason: CHECK_NEEDED_WORDS } : found;
    },
  };
}
