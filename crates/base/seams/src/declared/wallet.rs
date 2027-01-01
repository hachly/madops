// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use super::platform::{RelayLink, RelayProvider, relay_link};
use crate::payment_providers::{FoundCharge, PROVIDER_UNAVAILABLE, PaymentMatch, ProviderError, ProviderRefusal};

pub use num_bigint::BigInt;

mod bigint {
    use super::{BigInt, Deserialize, Deserializer, Serializer, Value};
    use serde::de::Error as _;

    pub fn serialize<S: Serializer>(value: &BigInt, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(value)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<BigInt, D::Error> {
        match Value::deserialize(deserializer)? {
            Value::String(s) => s.parse().map_err(D::Error::custom),
            Value::Number(n) if n.is_i64() || n.is_u64() => n.to_string().parse().map_err(D::Error::custom),
            _ => Err(D::Error::custom("expected whole millionths")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderRecord {
    #[serde(rename = "ref")]
    pub reference: String,
    #[serde(with = "bigint")]
    pub cost: BigInt,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    pub parent: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default)]
    pub app_leg: bool,
    #[serde(default)]
    pub unpriced: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderFee {
    pub sub_account_id: String,
    pub kind: String,
    #[serde(with = "bigint")]
    pub cost: BigInt,
}

pub type Millionths = i64;

pub mod millionths {
    use serde::de::Error as _;

    use super::{Deserialize, Deserializer, Millionths, Serializer, Value};

    pub fn serialize<S: Serializer>(value: &Millionths, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&value.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Millionths, D::Error> {
        match Value::deserialize(deserializer)? {
            Value::String(text) => text.parse().map_err(D::Error::custom),
            Value::Number(number) => number.as_i64().ok_or_else(|| D::Error::custom(format!("{number} is not a whole number of millionths"))),
            other => Err(D::Error::custom(format!("{other} is not a number of millionths"))),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BilledRecord {
    #[serde(rename = "ref")]
    pub reference: String,
    #[serde(with = "millionths")]
    pub cost: Millionths,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    pub parent: Option<Option<String>>,
    #[serde(default)]
    pub app_leg: bool,
    #[serde(default)]
    pub unpriced: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BilledFee {
    pub sub_account_id: String,
    pub kind: String,
    #[serde(with = "millionths")]
    pub cost: Millionths,
}

#[async_trait]
pub trait FeeBilling: Send + Sync {
    fn provider(&self) -> &str;
    async fn billed(&self, day: &str) -> Result<Option<Vec<BilledFee>>, Error>;
    async fn billed_exact(&self, day: &str) -> Result<Option<Vec<ProviderFee>>, Error> {
        Ok(self.billed(day).await?.map(|fees| fees.into_iter().map(|f| ProviderFee {
            sub_account_id: f.sub_account_id, kind: f.kind, cost: f.cost.into(),
        }).collect()))
    }
    fn kind_of(&self, item: &str) -> Option<String>;
}

#[async_trait]
pub trait ProviderBilling: Send + Sync {
    async fn records(&self, provider: &str, day: &str) -> Result<Option<Vec<BilledRecord>>, Error>;
    async fn records_exact(&self, provider: &str, day: &str) -> Result<Option<Vec<ProviderRecord>>, Error> {
        Ok(self.records(provider, day).await?.map(|records| records.into_iter().map(|r| ProviderRecord {
            reference: r.reference, cost: r.cost.into(), parent: r.parent, account: None, app_leg: r.app_leg, unpriced: r.unpriced,
        }).collect()))
    }
    fn fees(&self) -> Option<Arc<dyn FeeBilling>> {
        None
    }
}

pub fn put_provider_billing(seams: &Seams, billing: Arc<dyn ProviderBilling>) {
    seams.put::<dyn ProviderBilling>(billing);
}

pub fn provider_billing(seams: &Seams) -> Option<Arc<dyn ProviderBilling>> {
    seams.find::<dyn ProviderBilling>()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateRoute {
    pub service: String,
    pub destination_prefixes: Vec<String>,
    pub origination_prefixes: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RateMargin {
    Usage,
    Fees,
    Ai,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RatePart {
    #[serde(with = "millionths")]
    pub amount: Millionths,
    pub what: String,
    pub source: String,
    pub at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SupplierRate {
    pub item: String,
    #[serde(with = "millionths")]
    pub cost: Millionths,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per: Option<f64>,
    pub margin: RateMargin,
    pub unit: String,
    pub currency: String,
    pub label: String,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<RateRoute>,
    pub parts: Vec<RatePart>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unpriced {
    pub item: String,
    pub why: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadFailed {
    pub scope: String,
    pub why: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupplierRead {
    pub provider: String,
    pub read_at: chrono::DateTime<chrono::Utc>,
    pub rates: Vec<SupplierRate>,
    pub complete: Vec<String>,
    pub unpriced: Vec<Unpriced>,
    pub failed: Vec<ReadFailed>,
}

#[async_trait]
pub trait SupplierRates: Send + Sync {
    fn provider(&self) -> &str;
    fn expects(&self) -> Vec<String> {
        Vec::new()
    }
    async fn read(&self) -> Result<SupplierRead, Error>;
}

pub struct OwnSupplierRates(Vec<Arc<dyn SupplierRates>>);

pub fn put_own_supplier_rates(seams: &Seams, rates: Arc<dyn SupplierRates>) {
    let mut all = seams.find::<OwnSupplierRates>().map(|own| own.0.clone()).unwrap_or_default();
    all.retain(|own| own.provider() != rates.provider());
    all.push(rates);
    seams.put::<OwnSupplierRates>(Arc::new(OwnSupplierRates(all)));
}

pub trait RelayRatesOf: Send + Sync {
    fn rates(&self, provider: &str) -> Arc<dyn SupplierRates>;
}

pub fn put_relay_rates(seams: &Seams, rates: Arc<dyn RelayRatesOf>) {
    seams.put::<dyn RelayRatesOf>(rates);
}

pub const RELAYED: [(&str, RelayProvider); 5] = [("twilio", RelayProvider::Phone), ("ses", RelayProvider::Email), ("vertex", RelayProvider::Ai), ("search", RelayProvider::Ai), ("browser", RelayProvider::Ai)];

pub const OWN_MACHINE: [&str; 2] = ["code-runtime", "livekit"];

pub const RELAY_SOLD: [&str; 7] = ["twilio", "ses", "vertex", "search", "browser", "listings", "prospects"];

pub fn relayed_through(provider: &str) -> Option<RelayProvider> {
    RELAYED.iter().find(|(name, _)| *name == provider).map(|(_, through)| *through)
}

pub fn bought_from_us(link: &dyn RelayLink, provider: &str) -> bool {
    if OWN_MACHINE.contains(&provider) {
        return false;
    }
    relayed_through(provider).is_none_or(|through| link.uses(through))
}

pub fn supplier_rates(seams: &Seams, self_hosted: bool) -> Result<Vec<Arc<dyn SupplierRates>>, Error> {
    let own = seams.find::<OwnSupplierRates>().map(|own| own.0.clone()).unwrap_or_default();
    let Some(link) = relay_link(seams) else { return Ok(own) };
    if !self_hosted || link.current().is_none() {
        return Ok(own);
    }
    let relay = seams.find::<dyn RelayRatesOf>().ok_or_else(|| Error::other("No relay rates are registered: the relay crate provides them"))?;
    let mut out = Vec::new();
    for provider in RELAY_SOLD {
        match relayed_through(provider) {
            Some(through) if !link.uses(through) => {
                out.extend(own.iter().filter(|rates| rates.provider() == provider).cloned());
            }
            _ => out.push(relay.rates(provider)),
        }
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformCharge {
    pub amount_micros: i64,
    pub currency: String,
    pub customer: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_account_id: Option<String>,
    pub idempotency_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_token: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChargeMade {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChargeLookup {
    #[serde(flatten)]
    pub expected: PaymentMatch,
    pub idempotency_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RefundState {
    Succeeded,
    Failed,
    Pending,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefundMade {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<RefundState>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefundFound {
    pub id: String,
    pub status: RefundState,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardState {
    pub on_file: bool,
    pub changed_at: Option<f64>,
}

#[async_trait]
pub trait PlatformPayments: Send + Sync {
    fn has_method(&self, method: &str) -> bool {
        method == "charge"
    }
    fn provider(&self) -> Option<&str> {
        None
    }
    async fn charge(&self, charge: &PlatformCharge) -> Result<ChargeMade, ProviderError>;
    async fn saved_card(&self, _customer: &str) -> Option<Result<Option<String>, ProviderError>> {
        None
    }
    async fn find(&self, _lookup: &ChargeLookup) -> Option<Result<Option<FoundCharge>, ProviderError>> {
        None
    }
    async fn refund(&self, _charge_id: &str, _amount_micros: i64, _idempotency_key: &str) -> Option<Result<RefundMade, ProviderError>> {
        None
    }
    async fn find_refund(&self, _charge_id: &str, _idempotency_key: &str, _expected: &PaymentMatch) -> Option<Result<Option<RefundFound>, ProviderError>> {
        None
    }
    async fn card(&self, _customer: &str) -> Option<Result<CardState, ProviderError>> {
        None
    }
}

const PAYMENTS_OFF: &str = "Payments are not set up on this server yet.";

struct PlatformPaymentsNotSetUp;

#[async_trait]
impl PlatformPayments for PlatformPaymentsNotSetUp {
    fn has_method(&self, method: &str) -> bool {
        matches!(method, "charge" | "card")
    }
    async fn charge(&self, _charge: &PlatformCharge) -> Result<ChargeMade, ProviderError> {
        Err(ProviderError::Refusal(ProviderRefusal::new(PROVIDER_UNAVAILABLE, PAYMENTS_OFF)))
    }
    async fn card(&self, _customer: &str) -> Option<Result<CardState, ProviderError>> {
        Some(Ok(CardState { on_file: false, changed_at: None }))
    }
}

pub fn platform_payments_not_set_up() -> Arc<dyn PlatformPayments> {
    Arc::new(PlatformPaymentsNotSetUp)
}

pub fn put_platform_payments(seams: &Seams, payments: Arc<dyn PlatformPayments>) {
    seams.put::<dyn PlatformPayments>(payments);
}

pub fn platform_payments(seams: &Seams) -> Arc<dyn PlatformPayments> {
    seams.find::<dyn PlatformPayments>().unwrap_or_else(platform_payments_not_set_up)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillingCardRef {
    pub provider: String,
    pub payment_account_id: Option<String>,
    pub token: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCardTarget {
    pub provider: String,
    pub payment_account_id: String,
    pub card: BillingCardRef,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedClientCard {
    #[serde(flatten)]
    pub card: BillingCardRef,
    pub brand: String,
    pub last4: String,
    pub exp_month: i64,
    pub exp_year: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardCheckUrl {
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ClientCardSaved {
    Check { check: CardCheckUrl },
    Saved(SavedClientCard),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCardSave {
    pub account_id: String,
    pub sub_account_id: String,
    pub token: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCardTargetAsk {
    pub account_id: String,
    pub sub_account_id: String,
    pub card: BillingCardRef,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Amount {
    pub amount_micros: i64,
    pub currency: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCardCharge {
    pub account_id: String,
    pub sub_account_id: String,
    pub card: BillingCardRef,
    pub amount: Amount,
    pub description: String,
    pub op_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<ClientCardTarget>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClientChargeState {
    Succeeded,
    Processing,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCharged {
    pub payment_account_id: String,
    pub provider_payment_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ClientChargeState>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientChargeLookup {
    #[serde(flatten)]
    pub expected: PaymentMatch,
    pub account_id: String,
    pub target: ClientCardTarget,
    pub op_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_id: Option<String>,
}

#[async_trait]
pub trait ClientCards: Send + Sync {
    async fn save(&self, ask: &ClientCardSave) -> Result<ClientCardSaved, ProviderError>;
    async fn target(&self, ask: &ClientCardTargetAsk) -> Result<ClientCardTarget, ProviderError>;
    async fn charge(&self, charge: &ClientCardCharge) -> Result<ClientCharged, ProviderError>;
    async fn find(&self, lookup: &ClientChargeLookup) -> Result<Option<FoundCharge>, ProviderError>;
}

pub fn put_client_cards(seams: &Seams, cards: Arc<dyn ClientCards>) {
    seams.put::<dyn ClientCards>(cards);
}

pub fn client_cards(seams: &Seams) -> Option<Arc<dyn ClientCards>> {
    seams.find::<dyn ClientCards>()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformEvents {
    pub provider: String,
    pub secret: String,
}

pub struct OwnPlatformEvents(pub PlatformEvents);
pub struct RelayPlatformEvents(pub PlatformEvents);

pub fn put_own_platform_events(seams: &Seams, events: PlatformEvents) {
    seams.put::<OwnPlatformEvents>(Arc::new(OwnPlatformEvents(events)));
}

pub fn put_relay_platform_events(seams: &Seams, events: PlatformEvents) {
    seams.put::<RelayPlatformEvents>(Arc::new(RelayPlatformEvents(events)));
}

pub fn platform_events(seams: &Seams) -> Option<PlatformEvents> {
    seams.find::<OwnPlatformEvents>().map(|own| own.0.clone()).or_else(|| seams.find::<RelayPlatformEvents>().map(|relay| relay.0.clone()))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageAsk {
    pub account_id: String,
    pub sub_account_id: Option<String>,
    pub item: String,
    pub quantity: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity_out: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageCost {
    pub ours: Amount,
    pub theirs: Option<Amount>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RebillAsk {
    pub item: String,
    pub units: f64,
    pub markup_bps: f64,
    pub currency: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UnitsAsk {
    pub item: String,
    pub units: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientUnitsAsk {
    pub item: String,
    pub units: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units_out: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClientWallet {
    pub sub_account_id: String,
    pub available: Amount,
    pub refills: bool,
}

#[derive(Clone, Debug)]
pub struct KindPrice {
    pub item: String,
    pub per: i64,
    pub ours: f64,
    pub theirs: Option<f64>,
}

#[async_trait]
pub trait UsagePricing: Send + Sync {
    async fn cost(&self, ask: &UsageAsk) -> Result<UsageCost, Error>;
    async fn convert_micros(&self, micros: i64, from: &str, to: &str) -> Result<Option<i64>, Error>;
    async fn covers(&self, account_id: &str, sub_account_id: &str, item: &str, units: f64) -> Result<bool, Error>;
    async fn short(&self, account_id: &str, asks: &[(String, UnitsAsk)]) -> Result<Vec<(Option<bool>, Option<bool>)>, Error>;
    async fn rebilled(&self, account_id: &str, asks: &[RebillAsk]) -> Result<Vec<Option<f64>>, Error>;
    async fn ours(&self, account_id: &str, asks: &[UnitsAsk]) -> Result<Vec<Option<f64>>, Error>;
    async fn kind_prices(&self, account_id: &str, kind: &str, markup: Option<(i64, String)>) -> Result<Vec<KindPrice>, Error>;
    async fn client(&self, account_id: &str, sub_account_id: &str, asks: &[ClientUnitsAsk]) -> Result<Option<Vec<Option<Amount>>>, Error>;
    async fn client_wallets(&self, account_id: &str, sub_account_ids: &[String]) -> Result<Vec<ClientWallet>, Error>;
    async fn imported(&self, prefix: &str) -> Result<Vec<String>, Error>;
}

pub fn put_usage_pricing(seams: &Seams, pricing: Arc<dyn UsagePricing>) {
    seams.put::<dyn UsagePricing>(pricing);
}

#[cfg(feature = "harness")]
pub mod bridged {
    use std::sync::Arc;

    use async_trait::async_trait;
    use madops_base_core::error::Error;
    use madops_base_core::harness::HarnessBridge;
    use serde_json::{Value, json};

    use super::{
        BilledFee, BilledRecord, CardState, ChargeLookup, ChargeMade, ClientCardCharge, ClientCardSave, ClientCardSaved, ClientCardTarget,
        ClientCardTargetAsk, ClientCards, ClientChargeLookup, ClientCharged, FeeBilling, PlatformCharge, PlatformPayments, ProviderBilling,
        ProviderFee, ProviderRecord, RefundFound, RefundMade,
    };
    use crate::payment_providers::{FoundCharge, PaymentMatch, ProviderError, bridged::thrown};
    use crate::networks::bridge::call;
    use crate::twilio::fee_kind_of;

    async fn ask(bridge: &dyn HarnessBridge, method: &str, args: Vec<Value>) -> Result<Value, Error> {
        call(bridge, &format!("fakes/providerBilling/{method}"), args).await.map_err(|thrown| Error::other(thrown.message))
    }

    fn shaped<T: serde::de::DeserializeOwned>(method: &str, answer: Value) -> Result<T, Error> {
        serde_json::from_value(answer).map_err(|e| Error::other(format!("{method}: the harness answered in another shape: {e}")))
    }

    async fn payment<T: serde::de::DeserializeOwned>(bridge: &dyn HarnessBridge, target: &str, method: &str, args: Vec<Value>) -> Result<T, ProviderError> {
        let path = format!("fakes/wallet/{target}/{method}");
        let answer = call(bridge, &path, args).await.map_err(thrown)?;
        Ok(shaped(&path, answer)?)
    }

    pub struct BridgedPlatformPayments {
        bridge: Arc<dyn HarnessBridge>,
        provider: Option<String>,
        methods: Vec<String>,
    }

    impl BridgedPlatformPayments {
        pub fn new(bridge: Arc<dyn HarnessBridge>, provider: Option<String>, methods: Vec<String>) -> Self {
            Self { bridge, provider, methods }
        }

        async fn maybe<R: serde::de::DeserializeOwned>(&self, method: &str, args: Vec<Value>) -> Option<Result<R, ProviderError>> {
            if !self.has_method(method) {
                return None;
            }
            Some(payment(self.bridge.as_ref(), "platformPayments", method, args).await)
        }
    }

    #[async_trait]
    impl PlatformPayments for BridgedPlatformPayments {
        fn has_method(&self, method: &str) -> bool {
            self.methods.iter().any(|name| name == method)
        }

        fn provider(&self) -> Option<&str> {
            self.provider.as_deref()
        }

        async fn charge(&self, charge: &PlatformCharge) -> Result<ChargeMade, ProviderError> {
            payment(self.bridge.as_ref(), "platformPayments", "charge", vec![json!(charge)]).await
        }

        async fn saved_card(&self, customer: &str) -> Option<Result<Option<String>, ProviderError>> {
            self.maybe("savedCard", vec![json!(customer)]).await
        }

        async fn find(&self, lookup: &ChargeLookup) -> Option<Result<Option<FoundCharge>, ProviderError>> {
            self.maybe("find", vec![json!(lookup)]).await
        }

        async fn refund(&self, charge_id: &str, amount_micros: i64, idempotency_key: &str) -> Option<Result<RefundMade, ProviderError>> {
            self.maybe("refund", vec![json!(charge_id), json!(amount_micros), json!(idempotency_key)]).await
        }

        async fn find_refund(&self, charge_id: &str, idempotency_key: &str, expected: &PaymentMatch) -> Option<Result<Option<RefundFound>, ProviderError>> {
            self.maybe("findRefund", vec![json!(charge_id), json!(idempotency_key), json!(expected)]).await
        }

        async fn card(&self, customer: &str) -> Option<Result<CardState, ProviderError>> {
            self.maybe("card", vec![json!(customer)]).await
        }
    }

    pub struct BridgedClientCards {
        bridge: Arc<dyn HarnessBridge>,
    }

    impl BridgedClientCards {
        pub fn new(bridge: Arc<dyn HarnessBridge>) -> Self {
            Self { bridge }
        }
    }

    #[async_trait]
    impl ClientCards for BridgedClientCards {
        async fn save(&self, o: &ClientCardSave) -> Result<ClientCardSaved, ProviderError> {
            payment(self.bridge.as_ref(), "clientCards", "save", vec![json!(o)]).await
        }

        async fn target(&self, o: &ClientCardTargetAsk) -> Result<ClientCardTarget, ProviderError> {
            payment(self.bridge.as_ref(), "clientCards", "target", vec![json!(o)]).await
        }

        async fn charge(&self, o: &ClientCardCharge) -> Result<ClientCharged, ProviderError> {
            payment(self.bridge.as_ref(), "clientCards", "charge", vec![json!(o)]).await
        }

        async fn find(&self, o: &ClientChargeLookup) -> Result<Option<FoundCharge>, ProviderError> {
            payment(self.bridge.as_ref(), "clientCards", "find", vec![json!(o)]).await
        }
    }

    pub struct BridgedProviderBilling {
        bridge: Arc<dyn HarnessBridge>,
    }

    impl BridgedProviderBilling {
        pub fn new(bridge: Arc<dyn HarnessBridge>) -> Self {
            Self { bridge }
        }
    }

    struct BridgedFees {
        bridge: Arc<dyn HarnessBridge>,
    }

    #[async_trait]
    impl ProviderBilling for BridgedProviderBilling {
        async fn records(&self, provider: &str, day: &str) -> Result<Option<Vec<BilledRecord>>, Error> {
            shaped("records", ask(self.bridge.as_ref(), "records", vec![json!(provider), json!(day)]).await?)
        }
        async fn records_exact(&self, provider: &str, day: &str) -> Result<Option<Vec<ProviderRecord>>, Error> {
            shaped("records", ask(self.bridge.as_ref(), "records", vec![json!(provider), json!(day)]).await?)
        }
        fn fees(&self) -> Option<Arc<dyn FeeBilling>> {
            Some(Arc::new(BridgedFees { bridge: self.bridge.clone() }))
        }
    }

    #[async_trait]
    impl FeeBilling for BridgedFees {
        fn provider(&self) -> &str {
            "carrier"
        }
        async fn billed(&self, day: &str) -> Result<Option<Vec<BilledFee>>, Error> {
            shaped("fees", ask(self.bridge.as_ref(), "fees", vec![json!("carrier"), json!(day)]).await?)
        }
        async fn billed_exact(&self, day: &str) -> Result<Option<Vec<ProviderFee>>, Error> {
            shaped("fees", ask(self.bridge.as_ref(), "fees", vec![json!("carrier"), json!(day)]).await?)
        }
        fn kind_of(&self, item: &str) -> Option<String> {
            fee_kind_of(item).map(|kind| kind.as_str().to_owned())
        }
    }
}
