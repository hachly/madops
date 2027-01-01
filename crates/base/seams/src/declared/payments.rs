// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;

use madops_base_core::context::Ctx;
use madops_base_core::error::Error;

use crate::payment_providers::*;

#[async_trait]
pub trait SentPaymentLinks: Send + Sync {
    async fn marked(&self, account_id: &str, sub_account_id: &str, text: &str, contact_id: &str) -> Result<String, Error>;
}

#[async_trait]
pub trait OrdersDue: Send + Sync {
    async fn on(&self, ctx: &Ctx, days: &[String]) -> Result<Vec<(String, i64)>, Error>;
}

pub const PAYMENTS_OFF: &str = "Payments are not set up on this server yet.";

fn off() -> ProviderError {
    ProviderError::Refusal(ProviderRefusal::new(PROVIDER_UNAVAILABLE, PAYMENTS_OFF))
}

struct PaymentProviderNotSetUp;

#[async_trait]
impl PaymentProvider for PaymentProviderNotSetUp {
    fn id(&self) -> &str {
        "none"
    }
    fn title(&self) -> &str {
        "Not set up"
    }
    fn methods(&self) -> &[PaymentMethodKind] {
        &[]
    }
    fn offers(&self, method: OptionalMethod) -> bool {
        !matches!(method, OptionalMethod::Offered | OptionalMethod::Wallets | OptionalMethod::Subscriptions)
    }
    async fn connect(&self, _o: ConnectRequest) -> Result<Connected, ProviderError> {
        Err(off())
    }
    async fn countries(&self) -> Option<Result<Option<Vec<String>>, ProviderError>> {
        Some(Err(off()))
    }
    async fn onboarding_link(&self, _provider_account_id: &str) -> Option<Result<OnboardingLink, ProviderError>> {
        Some(Err(off()))
    }
    async fn charge(&self, _request: ChargeRequest) -> Result<ChargeAnswer, ProviderError> {
        Err(off())
    }
    async fn refund(&self, _o: RefundRequest) -> Result<RefundAnswer, ProviderError> {
        Err(off())
    }
    async fn save_card(&self, _o: CardRequest) -> Result<SaveCardAnswer, ProviderError> {
        Err(off())
    }
    async fn start_card_setup(&self, _o: CardSetupRequest) -> Result<CardSetup, ProviderError> {
        Err(off())
    }
    fn card_fields(&self, _o: CardFieldsRequest) -> CardFields {
        CardFields { url: String::new() }
    }
    async fn confirm_card_setup(&self, _o: ConfirmCardSetupRequest) -> Result<CardSetupConfirmed, ProviderError> {
        Err(off())
    }
    fn signing_secret(&self, _provider_account_id: Option<&str>) -> String {
        String::new()
    }
    async fn currencies(&self, _provider_account_id: &str) -> Result<Vec<String>, ProviderError> {
        Err(off())
    }
    async fn profile(&self, _provider_account_id: &str) -> Option<Result<ProviderProfile, ProviderError>> {
        Some(Err(off()))
    }
    async fn tax(&self, _o: TaxRequest) -> Option<Result<TaxAnswer, ProviderError>> {
        Some(Err(off()))
    }
    async fn record_tax(&self, _o: RecordTaxRequest) -> Option<Result<(), ProviderError>> {
        Some(Err(off()))
    }
    async fn reverse_tax(&self, _o: ReverseTaxRequest) -> Option<Result<(), ProviderError>> {
        Some(Err(off()))
    }
    async fn payout(&self, _o: PayoutRequest) -> Option<Result<PayoutAnswer, ProviderError>> {
        Some(Err(off()))
    }
    async fn find_charge(&self, _o: FindChargeRequest) -> Option<Result<Option<FoundCharge>, ProviderError>> {
        Some(Err(off()))
    }
    async fn cancel_charge(&self, _o: CancelChargeRequest) -> Option<Result<FoundCharge, ProviderError>> {
        Some(Err(off()))
    }
    async fn detach_card(&self, _o: CardRequest) -> Option<Result<(), ProviderError>> {
        Some(Err(off()))
    }
    async fn find_refund(&self, _o: FindRefundRequest) -> Option<Result<Option<FoundRefund>, ProviderError>> {
        Some(Err(off()))
    }
    async fn list_products(&self, _o: ListProductsRequest) -> Option<Result<ProductPage, ProviderError>> {
        Some(Err(off()))
    }
}

pub fn payment_provider_not_set_up() -> Arc<dyn PaymentProvider> {
    Arc::new(PaymentProviderNotSetUp)
}

#[derive(Clone, Debug, PartialEq)]
pub struct StripeInbound {
    pub provider_account_id: String,
    pub event: ProviderEvent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StripeScope {
    Account,
    Connect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StripePage {
    pub html: String,
    pub headers: std::collections::BTreeMap<String, String>,
}

#[async_trait]
pub trait StripeExtras: Send + Sync {
    fn provider(&self) -> Arc<dyn PaymentProvider>;
    async fn read_event(&self, event: &serde_json::Value, scope: StripeScope) -> Result<Option<StripeInbound>, ProviderError>;
    async fn onboarding(&self, token: &str, back: Option<&str>) -> Result<Option<String>, ProviderError>;
    fn onboarding_account(&self, token: &str) -> Option<String>;
    fn fields_page(&self, account: &str, currency: &str, country: Option<&str>) -> StripePage;
    async fn check_page(&self, token: &str) -> Result<Option<StripePage>, ProviderError>;
}

pub fn put_stripe(seams: &madops_base_core::seams::Seams, stripe: Arc<dyn StripeExtras>) {
    seams.put::<dyn StripeExtras>(stripe);
}

pub fn stripe(seams: &madops_base_core::seams::Seams) -> Option<Arc<dyn StripeExtras>> {
    seams.find::<dyn StripeExtras>()
}
