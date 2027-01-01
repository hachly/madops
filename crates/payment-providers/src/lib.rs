// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod accounts;
mod cards;
mod client;
mod events;
mod pages;
mod subscriptions;
mod tax;

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::clock::SharedClock;
use madops_base::error::Error;
use madops_base::identity::jwt::b64url;
use madops_base::js::encode_uri_component;
use madops_base::seams::declared::payments::put_stripe;
use madops_base::seams::declared::wallet::{PlatformEvents, put_own_platform_events};
use madops_base::seams::payment_providers::*;
use madops_base::{Module, Platform, money};
use serde_json::{Map, Value};

const STRIPE_API_VERSION: &str = "2026-10-28.endive";
const STRIPE_JS: &str = "https://js.stripe.com/endive/stripe.js";
const PLATFORM: &str = "platform";

struct Options {
    api: String,
    version: String,
    hooks: String,
    secret_key: String,
    publishable_key: String,
    event_secret: String,
    link_key: [u8; 32],
    tax: bool,
    live: bool,
    timeout_ms: u64,
    clock: SharedClock,
}

#[derive(Clone)]
struct Stripe {
    options: Arc<Options>,
    cache: Arc<accounts::Cache>,
}

impl Stripe {
    fn configured(platform: &Platform) -> Result<Option<Self>, Error> {
        #[cfg(feature = "harness")]
        if madops_base::harness::bridge(&platform.seams).is_some() && platform.env("MADOS_STRIPE_STAND_IN").is_none() {
            return Ok(None);
        }
        #[cfg(feature = "harness")]
        let api = platform.env("MADOS_STRIPE_STAND_IN");
        #[cfg(not(feature = "harness"))]
        let api: Option<&str> = None;

        let (Some(secret), Some(public)) = (platform.env("MADOS_STRIPE_SECRET_KEY"), platform.env("MADOS_STRIPE_PUBLISHABLE_KEY")) else {
            return Ok(None);
        };
        if !["sk_live_", "rk_live_", "sk_test_", "rk_test_"].iter().any(|prefix| secret.starts_with(prefix)) {
            return Err(Error::other("MADOS_STRIPE_SECRET_KEY is not a Stripe secret or restricted key"));
        }
        if !public.starts_with("pk_live_") && !public.starts_with("pk_test_") {
            return Err(Error::other("MADOS_STRIPE_PUBLISHABLE_KEY is not a Stripe publishable key"));
        }
        let live = secret.starts_with("sk_live_") || secret.starts_with("rk_live_");
        if live != public.starts_with("pk_live_") {
            return Err(Error::other("MADOS_STRIPE_SECRET_KEY and MADOS_STRIPE_PUBLISHABLE_KEY are of different modes (live and test)"));
        }
        let options = Options {
            api: api.unwrap_or("https://api.stripe.com").to_owned(),
            version: platform.env("MADOS_STRIPE_API_VERSION").unwrap_or(STRIPE_API_VERSION).to_owned(),
            hooks: format!("{}/hooks/stripe", platform.settings()?.hook_base.trim_end_matches('/')),
            secret_key: secret.to_owned(),
            publishable_key: public.to_owned(),
            event_secret: b64url(&platform.key("stripe-events")?),
            link_key: platform.key("stripe-onboarding")?,
            tax: platform.env("MADOS_STRIPE_TAX") == Some("on"),
            live,
            timeout_ms: 30_000,
            clock: platform.clock.clone(),
        };
        Ok(Some(Self { options: Arc::new(options), cache: Arc::default() }))
    }

    fn now(&self) -> i64 {
        self.options.clock.now()
    }
}

struct SettingsError(String);

pub fn module() -> Module {
    Module::new("payment-providers")
        .provide(|platform| {
            let seams = &platform.seams;
            match Stripe::configured(platform) {
                Ok(Some(stripe)) => {
                    let stripe = Arc::new(stripe);
                    register_payment_provider(seams, stripe.clone());
                    put_our_payments(seams, stripe.clone());
                    put_own_platform_events(seams, PlatformEvents { provider: stripe.id().to_owned(), secret: stripe.signing_secret(None) });
                    put_stripe(seams, stripe);
                }
                Ok(None) => {}
                Err(error) => seams.put(Arc::new(SettingsError(error.to_string()))),
            }
        })
        .at_start("Stripe settings", |platform| async move {
            if let Some(error) = platform.seams.find::<SettingsError>() {
                return Err(Error::other(error.0.clone()));
            }
            Ok(())
        })
}

#[async_trait]
impl PaymentProvider for Stripe {
    fn id(&self) -> &str {
        "stripe"
    }
    fn title(&self) -> &str {
        STRIPE_TRAITS.title
    }
    fn methods(&self) -> &[PaymentMethodKind] {
        STRIPE_TRAITS.methods
    }
    fn needs_country(&self) -> Option<bool> {
        STRIPE_TRAITS.needs_country
    }
    fn charge_keeps_card(&self) -> Option<bool> {
        STRIPE_TRAITS.charge_keeps_card
    }

    fn offers(&self, method: OptionalMethod) -> bool {
        match method {
            OptionalMethod::Offered | OptionalMethod::Payout => false,
            OptionalMethod::Tax | OptionalMethod::RecordTax | OptionalMethod::ReverseTax => self.options.tax,
            OptionalMethod::Countries
            | OptionalMethod::OnboardingLink
            | OptionalMethod::Wallets
            | OptionalMethod::Profile
            | OptionalMethod::FindCharge
            | OptionalMethod::CancelCharge
            | OptionalMethod::DetachCard
            | OptionalMethod::FindRefund
            | OptionalMethod::Subscriptions
            | OptionalMethod::ListProducts
            | OptionalMethod::Disputes => true,
        }
    }

    async fn countries(&self) -> Option<Result<Option<Vec<String>>, ProviderError>> {
        Some(Ok(self.countries().await))
    }

    async fn connect(&self, o: ConnectRequest) -> Result<Connected, ProviderError> {
        self.connect(o).await
    }

    async fn onboarding_link(&self, account: &str) -> Option<Result<OnboardingLink, ProviderError>> {
        Some(Ok(OnboardingLink { onboarding_url: self.onboarding_link(account) }))
    }

    async fn charge(&self, o: ChargeRequest) -> Result<ChargeAnswer, ProviderError> {
        money::check().await?;
        self.charge_once(&o).await
    }

    async fn refund(&self, o: RefundRequest) -> Result<RefundAnswer, ProviderError> {
        money::check().await?;
        self.refund_once(&o).await
    }

    async fn save_card(&self, o: CardRequest) -> Result<SaveCardAnswer, ProviderError> {
        self.save_card(o).await
    }

    async fn start_card_setup(&self, o: CardSetupRequest) -> Result<CardSetup, ProviderError> {
        self.start_card_setup(o).await
    }

    fn card_fields(&self, o: CardFieldsRequest) -> CardFields {
        CardFields { url: format!("{}/fields?account={}", self.options.hooks, encode_uri_component(&o.provider_account_id)) }
    }

    fn wallets(&self) -> Option<Option<Wallets>> {
        Some(Some(Wallets { script: STRIPE_JS.into(), key: self.options.publishable_key.clone() }))
    }

    async fn confirm_card_setup(&self, o: ConfirmCardSetupRequest) -> Result<CardSetupConfirmed, ProviderError> {
        self.confirm_card_setup(o).await
    }

    fn signing_secret(&self, _: Option<&str>) -> String {
        self.options.event_secret.clone()
    }

    async fn currencies(&self, account: &str) -> Result<Vec<String>, ProviderError> {
        Ok(self.currencies(account).await)
    }

    async fn profile(&self, account: &str) -> Option<Result<ProviderProfile, ProviderError>> {
        Some(Ok(self.profile(account).await))
    }

    async fn standing(&self, account: &str) -> Option<Result<Map<String, Value>, ProviderError>> {
        Some(self.standing(account).await)
    }

    async fn tax(&self, o: TaxRequest) -> Option<Result<TaxAnswer, ProviderError>> {
        if !self.options.tax {
            return None;
        }
        Some(self.tax(o).await)
    }

    async fn record_tax(&self, o: RecordTaxRequest) -> Option<Result<(), ProviderError>> {
        if !self.options.tax {
            return None;
        }
        Some(self.record_tax(o).await)
    }

    async fn reverse_tax(&self, o: ReverseTaxRequest) -> Option<Result<(), ProviderError>> {
        if !self.options.tax {
            return None;
        }
        Some(self.reverse_tax(o).await)
    }

    async fn find_charge(&self, o: FindChargeRequest) -> Option<Result<Option<FoundCharge>, ProviderError>> {
        Some(self.find_charge(o).await)
    }

    async fn find_refund(&self, o: FindRefundRequest) -> Option<Result<Option<FoundRefund>, ProviderError>> {
        Some(self.find_refund(o).await)
    }

    async fn cancel_charge(&self, o: CancelChargeRequest) -> Option<Result<FoundCharge, ProviderError>> {
        Some(self.cancel_charge(o).await)
    }

    async fn detach_card(&self, o: CardRequest) -> Option<Result<(), ProviderError>> {
        Some(self.detach_card(o).await)
    }

    fn subscriptions(&self) -> Option<Arc<dyn SubscriptionCheckouts>> {
        Some(Arc::new(self.clone()))
    }

    async fn list_products(&self, o: ListProductsRequest) -> Option<Result<ProductPage, ProviderError>> {
        Some(self.list_products(o).await)
    }

    async fn disputes(&self, account: &str) -> Option<Result<Vec<ProviderEvent>, ProviderError>> {
        Some(self.disputes(account).await)
    }
}
