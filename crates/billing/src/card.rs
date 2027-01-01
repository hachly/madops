// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use madops_base::db::Param;
use madops_base::seams::declared::wallet::{
    CardState, ChargeLookup, ChargeMade, PlatformCharge, PlatformPayments, RefundFound, RefundMade,
    RefundState, platform_payments_not_set_up,
};
use madops_base::seams::payment_providers::{
    ChargeAnswer, ChargeRequest, FindChargeRequest, FindRefundRequest, FoundCharge, OptionalMethod,
    PaymentMatch, PaymentMethodKind, ProviderError, ProviderRefusal, RefundAnswerStatus, RefundRequest,
    RefundStatus,
};

use crate::core::{CHECK_NEEDED, CHECK_NEEDED_WORDS, PLATFORM_ACCOUNT};
use crate::deps::{Billing, Deps, deps_of};

pub const NO_CARD: &str = "no_card";

pub struct CardOnFile {
    billing: Arc<Billing>,
    provider: OnceLock<Option<String>>,
}

impl CardOnFile {
    pub fn new(billing: Arc<Billing>) -> Self {
        Self {
            billing,
            provider: OnceLock::new(),
        }
    }

    fn on(&self) -> Result<Option<Deps>, ProviderError> {
        let deps = deps_of(&self.billing).map_err(ProviderError::Failed)?;
        Ok(deps.plans.is_some().then_some(deps))
    }

    async fn saved_card_of(deps: &Deps, customer: &str) -> Result<Option<String>, ProviderError> {
        let found = deps
            .sql(
                "SELECT card_ref FROM billing.accounts WHERE account_id = $1",
                &[Param::from(customer)],
            )
            .await
            .map_err(ProviderError::Failed)?;
        Ok(found.first().and_then(|r| r.str("card_ref")))
    }
}

fn refund_state(status: RefundStatus) -> RefundState {
    match status {
        RefundStatus::Succeeded => RefundState::Succeeded,
        RefundStatus::Pending => RefundState::Pending,
        RefundStatus::Failed => RefundState::Failed,
    }
}

#[async_trait]
impl PlatformPayments for CardOnFile {
    fn has_method(&self, method: &str) -> bool {
        let Ok(Some(deps)) = self.on() else {
            return platform_payments_not_set_up().has_method(method);
        };
        match method {
            "charge" | "savedCard" | "refund" | "card" => true,
            "find" => deps.provider.offers(OptionalMethod::FindCharge),
            "findRefund" => deps.provider.offers(OptionalMethod::FindRefund),
            _ => false,
        }
    }

    fn provider(&self) -> Option<&str> {
        self.provider
            .get_or_init(|| match self.on() {
                Ok(Some(deps)) => Some(deps.provider.id().to_owned()),
                _ => None,
            })
            .as_deref()
    }

    async fn charge(&self, o: &PlatformCharge) -> Result<ChargeMade, ProviderError> {
        let Some(deps) = self.on()? else {
            return platform_payments_not_set_up().charge(o).await;
        };
        let saved_token = match &o.saved_token {
            Some(token) => Some(token.clone()),
            None => Self::saved_card_of(&deps, &o.customer).await?,
        };
        let Some(saved_token) = saved_token else {
            return Err(ProviderError::Refusal(ProviderRefusal::new(
                NO_CARD,
                "There is no card on file: add one in billing, then try again.",
            )));
        };
        let charged = deps
            .provider
            .charge(ChargeRequest {
                provider_account_id: PLATFORM_ACCOUNT.to_owned(),
                amount_micros: o.amount_micros,
                currency: o.currency.clone(),
                method: PaymentMethodKind::Card,
                card: None,
                saved_token: Some(saved_token),
                customer: o.customer.clone(),
                description: o.description.clone(),
                sub_account_id: o.sub_account_id.clone(),
                idempotency_key: o.idempotency_key.clone(),
                keep_card: None,
                wallet_top_up: false,
                invoice_id: None,
            })
            .await?;
        match charged {
            ChargeAnswer::ActionRequired { .. } => Err(ProviderError::Refusal(
                ProviderRefusal::new(CHECK_NEEDED, CHECK_NEEDED_WORDS),
            )),
            ChargeAnswer::Succeeded { id } => Ok(ChargeMade {
                id,
                status: Some("succeeded".to_owned()),
            }),
            ChargeAnswer::Processing { id } => Ok(ChargeMade {
                id,
                status: Some("processing".to_owned()),
            }),
        }
    }

    async fn saved_card(&self, customer: &str) -> Option<Result<Option<String>, ProviderError>> {
        let deps = match self.on() {
            Ok(Some(deps)) => deps,
            Ok(None) => return platform_payments_not_set_up().saved_card(customer).await,
            Err(error) => return Some(Err(error)),
        };
        Some(Self::saved_card_of(&deps, customer).await)
    }

    async fn find(
        &self,
        lookup: &ChargeLookup,
    ) -> Option<Result<Option<FoundCharge>, ProviderError>> {
        let deps = match self.on() {
            Ok(Some(deps)) => deps,
            Ok(None) => return platform_payments_not_set_up().find(lookup).await,
            Err(error) => return Some(Err(error)),
        };
        let asked = FindChargeRequest {
            expected: lookup.expected.clone(),
            provider_account_id: PLATFORM_ACCOUNT.to_owned(),
            idempotency_key: lookup.idempotency_key.clone(),
            payment_id: lookup.payment_id.clone(),
            any_amount: false,
        };
        let found = deps.provider.find_charge(asked).await?;
        Some(found.map(|found| match found {
            Some(FoundCharge::ActionRequired { id, .. }) => Some(FoundCharge::Failed {
                id,
                reason: CHECK_NEEDED_WORDS.to_owned(),
            }),
            other => other,
        }))
    }

    async fn refund(
        &self,
        charge_id: &str,
        amount_micros: i64,
        idempotency_key: &str,
    ) -> Option<Result<RefundMade, ProviderError>> {
        let deps = match self.on() {
            Ok(Some(deps)) => deps,
            Ok(None) => {
                return platform_payments_not_set_up()
                    .refund(charge_id, amount_micros, idempotency_key)
                    .await;
            }
            Err(error) => return Some(Err(error)),
        };
        let asked = RefundRequest {
            provider_account_id: PLATFORM_ACCOUNT.to_owned(),
            payment_id: charge_id.to_owned(),
            amount_micros,
            idempotency_key: idempotency_key.to_owned(),
        };
        Some(deps.provider.refund(asked).await.map(|made| RefundMade {
            id: made.id,
            status: made.status.map(|s| match s {
                RefundAnswerStatus::Succeeded => RefundState::Succeeded,
                RefundAnswerStatus::Pending => RefundState::Pending,
            }),
        }))
    }

    async fn find_refund(
        &self,
        charge_id: &str,
        idempotency_key: &str,
        expected: &PaymentMatch,
    ) -> Option<Result<Option<RefundFound>, ProviderError>> {
        let deps = match self.on() {
            Ok(Some(deps)) => deps,
            Ok(None) => {
                return platform_payments_not_set_up()
                    .find_refund(charge_id, idempotency_key, expected)
                    .await;
            }
            Err(error) => return Some(Err(error)),
        };
        let asked = FindRefundRequest {
            expected: expected.clone(),
            provider_account_id: PLATFORM_ACCOUNT.to_owned(),
            payment_id: charge_id.to_owned(),
            idempotency_key: idempotency_key.to_owned(),
        };
        let found = deps.provider.find_refund(asked).await?;
        Some(found.map(|found| {
            found.map(|f| RefundFound {
                id: f.id,
                status: refund_state(f.status),
            })
        }))
    }

    async fn card(&self, customer: &str) -> Option<Result<CardState, ProviderError>> {
        let deps = match self.on() {
            Ok(Some(deps)) => deps,
            Ok(None) => return platform_payments_not_set_up().card(customer).await,
            Err(error) => return Some(Err(error)),
        };
        let found = deps
            .sql("SELECT card_ref IS NOT NULL AS on_file, card_changed_at AS changed_at FROM billing.accounts WHERE account_id = $1", &[Param::from(customer)])
            .await
            .map_err(ProviderError::Failed);
        Some(found.map(|found| {
            let row = found.first();
            CardState {
                on_file: row.and_then(|r| r.bool("on_file")) == Some(true),
                changed_at: row.and_then(|r| r.ms("changed_at")).map(|t| t as f64),
            }
        }))
    }
}
