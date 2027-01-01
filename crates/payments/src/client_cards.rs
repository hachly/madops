// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::params;
use madops_base::seams::declared::wallet::{
    BillingCardRef, CardCheckUrl, ClientCardCharge, ClientCardSave, ClientCardSaved, ClientCardTarget, ClientCardTargetAsk, ClientCards, ClientChargeLookup, ClientChargeState, ClientCharged,
    SavedClientCard,
};
use madops_base::seams::payment_providers::{CardRequest, ChargeAnswer, ChargeRequest, FindChargeRequest, FoundCharge, PaymentMethodKind, PaymentProvider, ProviderError, ProviderRefusal, SaveCardAnswer};

use crate::deps::Deps;

pub const PAYMENT_ACCOUNT_GONE: &str = "payment_account_gone";

const CHECK_NEEDED_WORDS: &str = "The card's bank asks for its own check on this payment, which a top-up cannot show. Add the card again to confirm it with the bank, then top up.";

struct Selling {
    id: String,
    provider: Arc<dyn PaymentProvider>,
    provider_account_id: String,
}

pub struct PaymentClientCards {
    deps: Arc<Deps>,
}

impl PaymentClientCards {
    pub fn new(deps: Arc<Deps>) -> Self {
        Self { deps }
    }

    async fn selling(&self, account_id: &str, sub_account_id: &str) -> Result<Selling, ProviderError> {
        let none = || ProviderError::Refusal(ProviderRefusal::new("no_payment_account", "This Sub-account's Brand has no Payment account to take the top-up through yet."));
        let Some(id) = self.deps.selling_account(account_id, sub_account_id).await? else { return Err(none()) };
        let (account, found_id) = (account_id.to_owned(), id.clone());
        let row = self
            .deps
            .platform
            .database
            .system(|db| async move {
                let rows = db
                    .query(
                        "SELECT provider, provider_account_id FROM payments.accounts WHERE account_id = $1 AND id = $2 AND sub_account_id IS NULL AND deleted_at IS NULL AND status = 'ready'",
                        params![account, found_id],
                    )
                    .await?;
                Ok(rows.first().map(|r| (r.string("provider"), r.string("provider_account_id"))))
            })
            .await?;
        let Some((provider, provider_account_id)) = row else { return Err(none()) };
        let Some(provider) = self.deps.client_card_provider(&provider).await? else { return Err(none()) };
        Ok(Selling { id, provider, provider_account_id })
    }

    async fn fixed(&self, account_id: &str, target: &ClientCardTarget) -> Result<Option<(Selling, bool)>, ProviderError> {
        let (account, id, provider) = (account_id.to_owned(), target.payment_account_id.clone(), target.provider.clone());
        let row = self
            .deps
            .platform
            .database
            .system(|db| async move {
                let rows = db
                    .query(
                        "SELECT provider_account_id, (deleted_at IS NULL AND status = 'ready') AS ready FROM payments.accounts WHERE account_id = $1 AND id = $2 AND sub_account_id IS NULL AND provider = $3",
                        params![account, id, provider],
                    )
                    .await?;
                Ok(rows.first().map(|r| (r.string("provider_account_id"), r.bool("ready") == Some(true))))
            })
            .await?;
        let provider = self.deps.client_card_provider(&target.provider).await?;
        let (Some((provider_account_id, ready)), Some(provider)) = (row, provider) else { return Ok(None) };
        Ok(Some((Selling { id: target.payment_account_id.clone(), provider, provider_account_id }, ready)))
    }
}

fn card_fits(card: &BillingCardRef, account: &Selling) -> Result<(), ProviderError> {
    if card.provider != account.provider.id() || card.payment_account_id.as_ref().is_some_and(|id| *id != account.id) {
        return Err(ProviderError::Refusal(ProviderRefusal::new(
            "no_card",
            "The card on file was saved with another Payment account than the one this Sub-account's Brand sells through now: add the card again.",
        )));
    }
    Ok(())
}

#[async_trait]
impl ClientCards for PaymentClientCards {
    async fn save(&self, ask: &ClientCardSave) -> Result<ClientCardSaved, ProviderError> {
        let account = self.selling(&ask.account_id, &ask.sub_account_id).await?;
        match account.provider.save_card(CardRequest { provider_account_id: account.provider_account_id.clone(), card: ask.token.clone() }).await? {
            SaveCardAnswer::ActionRequired { check } => Ok(ClientCardSaved::Check { check: CardCheckUrl { url: check.url } }),
            SaveCardAnswer::Saved { card } => Ok(ClientCardSaved::Saved(SavedClientCard {
                card: BillingCardRef { provider: account.provider.id().to_owned(), payment_account_id: Some(account.id.clone()), token: card.token },
                brand: card.brand,
                last4: card.last4,
                exp_month: card.exp_month,
                exp_year: card.exp_year,
            })),
        }
    }

    async fn target(&self, ask: &ClientCardTargetAsk) -> Result<ClientCardTarget, ProviderError> {
        let account = self.selling(&ask.account_id, &ask.sub_account_id).await?;
        card_fits(&ask.card, &account)?;
        Ok(ClientCardTarget { provider: account.provider.id().to_owned(), payment_account_id: account.id, card: ask.card.clone() })
    }

    async fn charge(&self, o: &ClientCardCharge) -> Result<ClientCharged, ProviderError> {
        let (account, card) = match &o.target {
            None => {
                let account = self.selling(&o.account_id, &o.sub_account_id).await?;
                card_fits(&o.card, &account)?;
                (account, o.card.clone())
            }
            Some(target) => match self.fixed(&o.account_id, target).await? {
                Some((account, true)) => (account, target.card.clone()),
                _ => {
                    return Err(ProviderError::Refusal(ProviderRefusal::new(
                        PAYMENT_ACCOUNT_GONE,
                        "The Payment account this top-up was first charged through is no longer ready here, so it is not charged again, and never through another one.",
                    )));
                }
            },
        };
        let charged = account
            .provider
            .charge(ChargeRequest {
                provider_account_id: account.provider_account_id.clone(),
                amount_micros: o.amount.amount_micros,
                currency: o.amount.currency.clone(),
                method: PaymentMethodKind::Card,
                card: None,
                saved_token: Some(card.token.clone()),
                customer: o.sub_account_id.clone(),
                description: o.description.clone(),
                sub_account_id: Some(o.sub_account_id.clone()),
                idempotency_key: o.op_key.clone(),
                keep_card: None,
                wallet_top_up: true,
                invoice_id: None,
            })
            .await?;
        let status = match &charged {
            ChargeAnswer::ActionRequired { .. } => return Err(ProviderError::Refusal(ProviderRefusal::new("authentication_required", CHECK_NEEDED_WORDS))),
            ChargeAnswer::Succeeded { .. } => ClientChargeState::Succeeded,
            ChargeAnswer::Processing { .. } => ClientChargeState::Processing,
        };
        Ok(ClientCharged { payment_account_id: account.id, provider_payment_id: charged.id().to_owned(), status: Some(status) })
    }

    async fn find(&self, o: &ClientChargeLookup) -> Result<Option<FoundCharge>, ProviderError> {
        let unavailable = || ProviderError::Refusal(ProviderRefusal::new("lookup_unavailable", "The payment provider cannot look up this charge."));
        let (account, _) = self.fixed(&o.account_id, &o.target).await?.ok_or_else(unavailable)?;
        let request = FindChargeRequest { expected: o.expected.clone(), provider_account_id: account.provider_account_id.clone(), idempotency_key: o.op_key.clone(), payment_id: o.payment_id.clone(), any_amount: false };
        let found = account.provider.find_charge(request).await.ok_or_else(unavailable)??;
        Ok(match found {
            Some(FoundCharge::ActionRequired { id, .. }) => Some(FoundCharge::Failed { id, reason: CHECK_NEEDED_WORDS.to_owned() }),
            other => other,
        })
    }
}
