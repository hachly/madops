// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::log::{Severity, log};
use madops_base_core::seams::Seams;
use madops_base_core::money;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const IDEMPOTENCY_WINDOW_MS: i64 = 23 * 3_600_000;

pub const NOTHING_IS_FINAL_MS: i64 = IDEMPOTENCY_WINDOW_MS + 3_600_000;

pub const PROVIDER_BUSY: &str = "rate_limited";
pub const PROVIDER_UNAVAILABLE: &str = "provider_unavailable";
pub const CARD_TOO_OLD: &str = "card_too_old";
pub const KEYS_REFUSED: &str = "Payments are not set up correctly on this server; nothing was charged.";
pub const DISPUTES_SHUT: &str = "Disputes can't be read with this key: at Stripe it needs the right Disputes: Read.";
pub const ACCESS_REVOKED: &str = "access_revoked";
pub const CARD_DECLINED: &str = "card_declined";
pub const PAYER_MUST_APPROVE: &str = "payer_must_approve";

pub const TAX_RATE_SAMPLE_MICROS: i64 = 10_000 * 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PaymentMethodKind {
    Card,
    ApplePay,
    GooglePay,
    BankDebit,
    BankTransfer,
    PayLater,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderRefusal {
    pub code: String,
    pub message: String,
}

impl ProviderRefusal {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { code: code.into(), message: message.into() }
    }

    pub fn of_this_try(&self) -> bool {
        matches!(self.code.as_str(), PROVIDER_BUSY | PROVIDER_UNAVAILABLE | ACCESS_REVOKED | CARD_TOO_OLD) || self.code.starts_with("relay_")
    }

    pub fn passes(&self) -> bool {
        self.of_this_try() && !matches!(self.code.as_str(), ACCESS_REVOKED | CARD_TOO_OLD)
    }
}

impl std::fmt::Display for ProviderRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

#[derive(Debug)]
pub enum ProviderError {
    Refusal(ProviderRefusal),
    Failed(Error),
}

impl ProviderError {
    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed(Error::other(message))
    }

    pub fn refusal(&self) -> Option<&ProviderRefusal> {
        match self {
            Self::Refusal(refusal) => Some(refusal),
            Self::Failed(_) => None,
        }
    }
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refusal(refusal) => f.write_str(&refusal.message),
            Self::Failed(error) => write!(f, "{error}"),
        }
    }
}

impl From<ProviderRefusal> for ProviderError {
    fn from(refusal: ProviderRefusal) -> Self {
        Self::Refusal(refusal)
    }
}

impl From<Error> for ProviderError {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}

#[derive(Debug)]
pub enum ProviderOutcome<T> {
    Done(T),
    Declined(ProviderRefusal),
    Unknown,
}

pub use madops_base_core::money::{ChargeGate, MoneyGate, charge_hold_gate, hold_money_calls_by, hold_money_calls_by_result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    Never,
    First,
    Before,
}

#[derive(Clone, Copy, Debug)]
pub struct Case<'a> {
    pub what: &'static str,
    pub provider: &'a str,
    pub reference: &'a str,
}

const PASSING: [&str; 7] = ["Stripe answered", "another invoice charge is already pending", "The relay ", "The operation was aborted", "This operation was aborted", "fetch failed", "terminated"];
static LOGGED: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);
const MOST_LOGGED: usize = 10_000;

impl Case<'_> {
    fn key(self) -> String {
        format!("{} {}", self.what, self.reference)
    }

    fn answered(self) {
        LOGGED.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.key());
    }

    pub fn unanswered(self, error: &ProviderError) {
        let (severity, code, reason) = match error {
            ProviderError::Refusal(refusal) if refusal.message == KEYS_REFUSED => (Severity::Error, refusal.code.as_str(), "the provider refused our keys".to_owned()),
            ProviderError::Refusal(refusal) if refusal.of_this_try() && !refusal.code.starts_with("relay_") => (Severity::Warning, refusal.code.as_str(), refusal.message.clone()),
            ProviderError::Refusal(refusal) => (Severity::Warning, refusal.code.as_str(), "refused".to_owned()),
            ProviderError::Failed(Error::Db(error)) => (Severity::Error, error.code().unwrap_or("database"), "our own database failed".to_owned()),
            ProviderError::Failed(error) => {
                let text = error.to_string();
                if PASSING.iter().any(|start| text.starts_with(start)) { (Severity::Warning, "no_answer", text) } else { (Severity::Error, "no_answer", "an error of another kind".to_owned()) }
            }
        };
        {
            let mut logged = LOGGED.lock().unwrap_or_else(PoisonError::into_inner);
            if logged.len() >= MOST_LOGGED {
                logged.clear();
            }
            let now = format!("{code} {reason}");
            if logged.insert(self.key(), now.clone()) == Some(now) {
                return;
            }
        }
        log(severity, "a payment provider gave no clear answer", json!({ "asked": self.what, "provider": self.provider, "reference": self.reference, "code": code, "error": reason }));
    }
}

pub async fn ask_provider<T, F, Fut>(asked: Asked, case: Case<'_>, ask: F) -> ProviderOutcome<T>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<T, ProviderError>>,
{
    match ask_provider_checked(asked, case, ask).await {
        Ok(outcome) => outcome,
        Err(error) => {
            money::refuse(error).await;
            ProviderOutcome::Unknown
        }
    }
}

pub async fn ask_provider_checked<T, F, Fut>(asked: Asked, case: Case<'_>, ask: F) -> Result<ProviderOutcome<T>, Error>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<T, ProviderError>>,
{
    money::check().await?;
    let mut lost = None;
    for _ in 0..2 {
        match ask().await {
            Ok(value) => {
                case.answered();
                return Ok(ProviderOutcome::Done(value));
            }
            Err(ProviderError::Refusal(refusal)) => {
                let unknown = refusal.of_this_try() && (lost.is_some() || asked == Asked::Before || (asked == Asked::First && refusal.passes()));
                if !unknown && refusal.message != KEYS_REFUSED {
                    case.answered();
                    return Ok(ProviderOutcome::Declined(refusal));
                }
                case.unanswered(&refusal.clone().into());
                return Ok(if unknown { ProviderOutcome::Unknown } else { ProviderOutcome::Declined(refusal) });
            }
            Err(error) => lost = Some(error),
        }
    }
    if let Some(error) = lost {
        case.unanswered(&error);
    }
    Ok(ProviderOutcome::Unknown)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeepCard {
    pub setup_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChargeRequest {
    pub provider_account_id: String,
    pub amount_micros: i64,
    pub currency: String,
    pub method: PaymentMethodKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_token: Option<String>,
    pub customer: String,
    pub description: String,
    pub sub_account_id: Option<String>,
    pub idempotency_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_card: Option<KeepCard>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wallet_top_up: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedCardDetails {
    pub token: String,
    pub brand: String,
    pub last4: String,
    pub exp_month: i64,
    pub exp_year: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayerCheck {
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ChargeAnswer {
    Succeeded { id: String },
    Processing { id: String },
    ActionRequired { id: String, check: PayerCheck },
}

impl ChargeAnswer {
    pub fn id(&self) -> &str {
        match self {
            Self::Succeeded { id } | Self::Processing { id } | Self::ActionRequired { id, .. } => id,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefundStatus {
    Succeeded,
    Pending,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundRefund {
    pub id: String,
    pub status: RefundStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum FoundCharge {
    Succeeded {
        id: String,
        #[serde(default, rename = "tookMicros", skip_serializing_if = "Option::is_none")]
        took_micros: Option<i64>,
    },
    Processing { id: String },
    Failed { id: String, reason: String },
    ActionRequired { id: String, check: PayerCheck },
}

impl FoundCharge {
    pub fn id(&self) -> &str {
        match self {
            Self::Succeeded { id, .. } | Self::Processing { id } | Self::Failed { id, .. } | Self::ActionRequired { id, .. } => id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SaveCardAnswer {
    Saved {
        #[serde(flatten)]
        card: SavedCardDetails,
    },
    ActionRequired {
        check: PayerCheck,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaxAddress {
    pub country: String,
    pub region: Option<String>,
    pub postal_code: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectRequest {
    pub account_id: String,
    pub sub_account_id: Option<String>,
    pub label: Option<String>,
    pub country: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connected {
    pub provider_account_id: String,
    pub onboarding_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnboardingLink {
    pub onboarding_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefundRequest {
    pub provider_account_id: String,
    pub payment_id: String,
    pub amount_micros: i64,
    pub idempotency_key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefundAnswerStatus {
    Succeeded,
    Pending,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefundAnswer {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<RefundAnswerStatus>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardRequest {
    pub provider_account_id: String,
    pub card: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardSetupRequest {
    pub provider_account_id: String,
    pub customer: String,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardSetup {
    pub setup_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardFieldsRequest {
    pub provider_account_id: String,
    pub setup_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardFields {
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wallets {
    pub script: String,
    pub key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmCardSetupRequest {
    pub provider_account_id: String,
    pub setup_id: String,
    pub card: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardSetupConfirmed {
    pub check: Option<PayerCheck>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderProfile {
    pub name: Option<String>,
    pub country: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaxRequest {
    pub amount_micros: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delivery: bool,
    pub currency: String,
    pub address: Option<TaxAddress>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "crate::calendar_providers::optional_null")]
    pub provider_account_id: Option<Option<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaxAnswer {
    pub amount_micros: i64,
    pub rate_bps: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_ppm: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delivery: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordTaxRequest {
    pub amount_micros: i64,
    pub currency: String,
    pub address: TaxAddress,
    pub reference: String,
    pub payment_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReverseTaxRequest {
    pub payment_id: String,
    pub refund_id: String,
    pub amount_micros: i64,
    pub currency: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayoutRecipient {
    pub name: String,
    pub email: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PayoutRequest {
    pub provider_account_id: String,
    pub recipient: PayoutRecipient,
    pub amount_micros: i64,
    pub currency: String,
    pub description: String,
    pub idempotency_key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PayoutStatus {
    Paid,
    Pending,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayoutAnswer {
    pub id: String,
    pub status: PayoutStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentMatch {
    pub customer: Option<String>,
    pub amount_micros: i64,
    pub currency: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindChargeRequest {
    #[serde(flatten)]
    pub expected: PaymentMatch,
    pub provider_account_id: String,
    pub idempotency_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub any_amount: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelChargeRequest {
    pub provider_account_id: String,
    pub payment_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindRefundRequest {
    #[serde(flatten)]
    pub expected: PaymentMatch,
    pub provider_account_id: String,
    pub payment_id: String,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListProductsRequest {
    pub provider_account_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductPage {
    pub products: Vec<ProviderProduct>,
    pub cursor: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecurringInterval {
    Day,
    Week,
    Month,
    Year,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recurring {
    pub interval: RecurringInterval,
    pub every: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPrice {
    pub id: String,
    pub amount_micros: i64,
    pub currency: String,
    pub recurring: Option<Recurring>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderProduct {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub prices: Vec<ProviderPrice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionReferenceKind {
    Checkout,
    Subscription,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionReference {
    pub kind: SubscriptionReferenceKind,
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Amount {
    pub amount_micros: i64,
    pub currency: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionInterval {
    Month,
    Year,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionDiscount {
    pub percent_off: Option<f64>,
    pub amount_off_micros: Option<i64>,
    pub months: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionCheckoutRequest {
    pub provider_account_id: String,
    pub reference: SubscriptionReference,
    pub name: String,
    pub price: Amount,
    pub quantity: i64,
    pub interval: SubscriptionInterval,
    pub trial_days: i64,
    pub setup_fee: Option<Amount>,
    pub first_charge_at: Option<String>,
    pub discount: Option<SubscriptionDiscount>,
    pub email: Option<String>,
    pub return_url: String,
    pub idempotency_key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SubscriptionChangeFrom {
    Now,
    NextCharge,
    Renewal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionChangeRequest {
    pub provider_account_id: String,
    pub reference: SubscriptionReference,
    pub provider_subscription_id: Option<String>,
    pub name: String,
    pub price: Amount,
    pub quantity: i64,
    pub interval: SubscriptionInterval,
    pub from: SubscriptionChangeFrom,
    #[serde(default)]
    pub ends_coupon: bool,
    #[serde(default)]
    pub proration_date: Option<String>,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageExpiredRequest {
    pub provider_account_id: String,
    pub reference: SubscriptionReference,
    pub page_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutStarted {
    pub id: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionEndRequest {
    pub provider_account_id: String,
    pub reference: SubscriptionReference,
    pub at_period_end: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "crate::calendar_providers::optional_null")]
    pub provider_subscription_id: Option<Option<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionResumeRequest {
    pub provider_account_id: String,
    pub reference: SubscriptionReference,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "crate::calendar_providers::optional_null")]
    pub provider_subscription_id: Option<Option<String>>,
    #[serde(default)]
    pub late_payment: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionChanged {
    pub changed: bool,
    #[serde(default)]
    pub period_end: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionChangePreview {
    pub due_micros: i64,
    pub proration_micros: i64,
    pub period_end: Option<String>,
    #[serde(default)]
    pub applied: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionResumed {
    pub resumed: bool,
    #[serde(default)]
    pub pay_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderEvent {
    pub id: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub data: Map<String, Value>,
}

pub fn parse_event(raw_body: &str) -> Option<ProviderEvent> {
    let parsed: Value = serde_json::from_str(raw_body).ok()?;
    let Value::Object(parsed) = parsed else { return None };
    let id = parsed.get("id").and_then(Value::as_str).filter(|id| !id.is_empty())?;
    let type_ = parsed.get("type").and_then(Value::as_str).filter(|t| !t.is_empty())?;
    let Some(Value::Object(data)) = parsed.get("data") else { return None };
    Some(ProviderEvent { id: id.to_owned(), type_: type_.to_owned(), data: data.clone() })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OptionalMethod {
    Offered,
    Countries,
    OnboardingLink,
    Wallets,
    Profile,
    Tax,
    RecordTax,
    ReverseTax,
    Payout,
    FindCharge,
    CancelCharge,
    DetachCard,
    FindRefund,
    Subscriptions,
    ListProducts,
    Disputes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OptionalCheckoutMethod {
    PageExpired,
    Change,
    Preview,
    Resume,
}

#[async_trait]
pub trait SubscriptionCheckouts: Send + Sync {
    fn offers(&self, _method: OptionalCheckoutMethod) -> bool {
        false
    }
    async fn page_expired(&self, _o: PageExpiredRequest) -> Option<Result<bool, ProviderError>> {
        None
    }
    async fn start(&self, o: SubscriptionCheckoutRequest) -> Result<CheckoutStarted, ProviderError>;
    async fn end(&self, o: SubscriptionEndRequest) -> Result<Option<String>, ProviderError>;
    async fn change(&self, _o: SubscriptionChangeRequest) -> Option<Result<SubscriptionChanged, ProviderError>> {
        None
    }
    async fn preview(&self, _o: SubscriptionChangeRequest) -> Option<Result<Option<SubscriptionChangePreview>, ProviderError>> {
        None
    }
    async fn resume(&self, _o: SubscriptionResumeRequest) -> Option<Result<SubscriptionResumed, ProviderError>> {
        None
    }
}

#[async_trait]
pub trait PaymentProvider: Send + Sync {
    fn id(&self) -> &str;
    fn title(&self) -> &str;
    fn methods(&self) -> &[PaymentMethodKind];
    fn offers(&self, _method: OptionalMethod) -> bool {
        false
    }
    fn offered(&self) -> Option<bool> {
        None
    }
    fn needs_country(&self) -> Option<bool> {
        None
    }
    fn charge_keeps_card(&self) -> Option<bool> {
        None
    }
    async fn connect(&self, o: ConnectRequest) -> Result<Connected, ProviderError>;
    async fn countries(&self) -> Option<Result<Option<Vec<String>>, ProviderError>> {
        None
    }
    async fn onboarding_link(&self, _provider_account_id: &str) -> Option<Result<OnboardingLink, ProviderError>> {
        None
    }
    async fn charge(&self, request: ChargeRequest) -> Result<ChargeAnswer, ProviderError>;
    async fn refund(&self, o: RefundRequest) -> Result<RefundAnswer, ProviderError>;
    async fn save_card(&self, o: CardRequest) -> Result<SaveCardAnswer, ProviderError>;
    async fn start_card_setup(&self, o: CardSetupRequest) -> Result<CardSetup, ProviderError>;
    fn card_fields(&self, o: CardFieldsRequest) -> CardFields;
    fn card_fields_or_refusal(&self, o: CardFieldsRequest) -> Result<CardFields, ProviderError> {
        Ok(self.card_fields(o))
    }
    fn wallets(&self) -> Option<Option<Wallets>> {
        None
    }
    async fn confirm_card_setup(&self, o: ConfirmCardSetupRequest) -> Result<CardSetupConfirmed, ProviderError>;
    fn signing_secret(&self, provider_account_id: Option<&str>) -> String;
    async fn currencies(&self, provider_account_id: &str) -> Result<Vec<String>, ProviderError>;
    async fn profile(&self, _provider_account_id: &str) -> Option<Result<ProviderProfile, ProviderError>> {
        None
    }
    async fn standing(&self, _provider_account_id: &str) -> Option<Result<Map<String, Value>, ProviderError>> {
        None
    }
    async fn tax(&self, _o: TaxRequest) -> Option<Result<TaxAnswer, ProviderError>> {
        None
    }
    async fn record_tax(&self, _o: RecordTaxRequest) -> Option<Result<(), ProviderError>> {
        None
    }
    async fn reverse_tax(&self, _o: ReverseTaxRequest) -> Option<Result<(), ProviderError>> {
        None
    }
    async fn payout(&self, _o: PayoutRequest) -> Option<Result<PayoutAnswer, ProviderError>> {
        None
    }
    async fn find_charge(&self, _o: FindChargeRequest) -> Option<Result<Option<FoundCharge>, ProviderError>> {
        None
    }
    async fn cancel_charge(&self, _o: CancelChargeRequest) -> Option<Result<FoundCharge, ProviderError>> {
        None
    }
    async fn detach_card(&self, _o: CardRequest) -> Option<Result<(), ProviderError>> {
        None
    }
    async fn find_refund(&self, _o: FindRefundRequest) -> Option<Result<Option<FoundRefund>, ProviderError>> {
        None
    }
    fn subscriptions(&self) -> Option<Arc<dyn SubscriptionCheckouts>> {
        None
    }
    async fn list_products(&self, _o: ListProductsRequest) -> Option<Result<ProductPage, ProviderError>> {
        None
    }
    async fn disputes(&self, _provider_account_id: &str) -> Option<Result<Vec<ProviderEvent>, ProviderError>> {
        None
    }
}

pub async fn opens_in(provider: &dyn PaymentProvider, country: &str) -> Option<bool> {
    match provider.countries().await {
        None => Some(true),
        Some(Err(_)) | Some(Ok(None)) => None,
        Some(Ok(Some(list))) => Some(list.iter().any(|c| *c == country.to_uppercase())),
    }
}

pub async fn tax_rate_at(provider: &dyn PaymentProvider, currency: &str, address: Option<TaxAddress>, provider_account_id: Option<Option<String>>) -> Result<i64, ProviderError> {
    Ok(tax_answer_at(provider, false, currency, address, provider_account_id).await?.map_or(0, |answer| answer.rate_bps))
}

pub async fn tax_ppm_at(provider: &dyn PaymentProvider, delivery: bool, currency: &str, address: Option<TaxAddress>, provider_account_id: Option<Option<String>>) -> Result<i64, ProviderError> {
    Ok(tax_answer_at(provider, delivery, currency, address, provider_account_id).await?.filter(|answer| answer.delivery == delivery).map_or(0, |answer| answer.rate_ppm.unwrap_or(answer.rate_bps * 100)))
}

async fn tax_answer_at(provider: &dyn PaymentProvider, delivery: bool, currency: &str, address: Option<TaxAddress>, provider_account_id: Option<Option<String>>) -> Result<Option<TaxAnswer>, ProviderError> {
    provider.tax(TaxRequest { amount_micros: TAX_RATE_SAMPLE_MICROS, delivery, currency: currency.to_owned(), address, provider_account_id }).await.transpose()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Business,
    Company,
    Representative,
    Owners,
    Bank,
    Descriptor,
    Terms,
}

const GROUP_ORDER: [Group; 7] = [Group::Business, Group::Company, Group::Representative, Group::Owners, Group::Bank, Group::Descriptor, Group::Terms];

const PERSON_PARTS: [(&str, &str); 13] = [
    ("first_name", "name"),
    ("last_name", "name"),
    ("first_name_kana", "name"),
    ("last_name_kana", "name"),
    ("email", "email"),
    ("phone", "phone"),
    ("dob", "date of birth"),
    ("address", "address"),
    ("id_number", "ID number"),
    ("ssn_last_4", "ID number"),
    ("verification", "identity document"),
    ("relationship", "job title"),
    ("political_exposure", "public office"),
];

const BUSINESS_PARTS: [(&str, &str); 7] = [
    ("mcc", "industry"),
    ("product_description", "description"),
    ("support_phone", "support phone"),
    ("support_email", "support email"),
    ("support_address", "support address"),
    ("url", "website"),
    ("name", "name"),
];

const COMPANY_PARTS: [(&str, &str); 10] = [
    ("name", "name"),
    ("tax_id", "tax ID"),
    ("address", "address"),
    ("phone", "phone"),
    ("structure", "legal structure"),
    ("registration_number", "registration number"),
    ("verification", "registration document"),
    ("directors_provided", "directors"),
    ("owners_provided", "owners"),
    ("executives_provided", "executives"),
];

fn looked_up(table: &[(&str, &'static str)], key: &str) -> Option<&'static str> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

fn part_of(code: &str) -> Option<(Group, Option<&'static str>)> {
    let mut pieces = code.split('.');
    let head = pieces.next().unwrap_or("");
    let second = pieces.next().unwrap_or("");
    if head == "business_profile" {
        return Some((Group::Business, looked_up(&BUSINESS_PARTS, second)));
    }
    if head == "company" {
        return Some(if second.ends_with("_provided") { (Group::Owners, None) } else { (Group::Company, looked_up(&COMPANY_PARTS, second)) });
    }
    if head == "representative" || head == "individual" || head.starts_with("person_") {
        return Some((Group::Representative, looked_up(&PERSON_PARTS, second)));
    }
    if head == "owners" || head == "directors" || head == "executives" {
        return Some((Group::Owners, None));
    }
    if head == "external_account" || head == "bank_account" {
        return Some((Group::Bank, None));
    }
    if head == "tos_acceptance" {
        return Some((Group::Terms, None));
    }
    if code.contains("statement_descriptor") {
        return Some((Group::Descriptor, None));
    }
    None
}

fn and(items: &[String]) -> String {
    if items.len() <= 1 {
        return items.first().cloned().unwrap_or_default();
    }
    format!("{} and {}", items[..items.len() - 1].join(", "), items[items.len() - 1])
}

fn group_words(group: Group, parts: &[String]) -> String {
    match group {
        Group::Business => {
            if parts.is_empty() {
                "business details".to_owned()
            } else {
                format!("business details ({})", and(parts))
            }
        }
        Group::Company => {
            if parts.is_empty() {
                "the company's details".to_owned()
            } else {
                format!("the company's {}", and(parts))
            }
        }
        Group::Representative => {
            if parts.is_empty() {
                "the representative's details".to_owned()
            } else {
                format!("the representative's {}", and(parts))
            }
        }
        Group::Owners => "who owns and runs the company".to_owned(),
        Group::Bank => "a bank account for payouts".to_owned(),
        Group::Descriptor => "the statement descriptor".to_owned(),
        Group::Terms => "accepting the provider's terms".to_owned(),
    }
}

pub fn requirement_phrases(requirements: &[String]) -> Vec<String> {
    let mut parts: BTreeMap<Group, Vec<String>> = BTreeMap::new();
    let mut other: Vec<String> = Vec::new();
    for code in requirements {
        let Some((group, part)) = part_of(code) else {
            let words = code.split('.').filter(|p| !matches!(*p, "day" | "month" | "year")).collect::<Vec<_>>().join(" ").replace('_', " ");
            let words = madops_base_schema::js_trim(&words).to_owned();
            if !words.is_empty() && !other.contains(&words) {
                other.push(words);
            }
            continue;
        };
        let list = parts.entry(group).or_default();
        if let Some(part) = part
            && !list.iter().any(|p| p == part)
        {
            list.push(part.to_owned());
        }
    }
    let mut order: Vec<&str> = Vec::new();
    for (_, value) in BUSINESS_PARTS.iter().chain(COMPANY_PARTS.iter()).chain(PERSON_PARTS.iter()) {
        if !order.contains(value) {
            order.push(value);
        }
    }
    let rank = |part: &str| order.iter().position(|o| *o == part).map_or(-1, |i| i as i64);
    let mut out: Vec<String> = GROUP_ORDER
        .iter()
        .filter_map(|group| {
            let list = parts.get(group)?;
            let mut sorted = list.clone();
            sorted.sort_by_key(|part| rank(part));
            Some(group_words(*group, &sorted))
        })
        .collect();
    out.extend(other);
    out
}

pub fn requirement_words(requirements: &[String]) -> String {
    let phrases = requirement_phrases(requirements);
    let text = if phrases.len() <= 2 { phrases.join(" and ") } else { format!("{}, and {}", phrases[..phrases.len() - 1].join(", "), phrases[phrases.len() - 1]) };
    let mut chars = text.chars();
    match chars.next() {
        Some(first) if first.len_utf16() == 1 => first.to_uppercase().chain(chars).collect(),
        Some(_) => text,
        None => String::new(),
    }
}

pub fn register_payment_provider(seams: &Seams, provider: Arc<dyn PaymentProvider>) {
    seams.add::<dyn PaymentProvider>(provider);
}

pub fn payment_providers(seams: &Seams) -> Vec<Arc<dyn PaymentProvider>> {
    seams.all::<dyn PaymentProvider>()
}

pub struct OurPayments(pub Arc<dyn PaymentProvider>);

pub fn put_our_payments(seams: &Seams, provider: Arc<dyn PaymentProvider>) {
    seams.put(Arc::new(OurPayments(provider)));
}

pub struct OwnAtRelayPayments(pub Arc<dyn PaymentProvider>);

pub fn put_own_at_relay_payments(seams: &Seams, provider: Arc<dyn PaymentProvider>) {
    seams.put(Arc::new(OwnAtRelayPayments(provider)));
}

pub fn our_payments_or_own(seams: &Seams) -> Arc<dyn PaymentProvider> {
    if let Some(ours) = seams.find::<OurPayments>() {
        return ours.0.clone();
    }
    match seams.find::<OwnAtRelayPayments>() {
        Some(own) => own.0.clone(),
        None => crate::declared::payments::payment_provider_not_set_up(),
    }
}

pub fn pays_own(seams: &Seams) -> bool {
    seams.find::<OurPayments>().is_some() || seams.find::<OwnAtRelayPayments>().is_some()
}

pub const RELAY_STRIPE: &str = "stripe-relay";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProviderTraits {
    pub title: &'static str,
    pub methods: &'static [PaymentMethodKind],
    pub charge_keeps_card: Option<bool>,
    pub subscriptions: bool,
    pub needs_country: Option<bool>,
}

pub const STRIPE_TRAITS: ProviderTraits = ProviderTraits {
    title: "Stripe",
    methods: &[PaymentMethodKind::Card, PaymentMethodKind::ApplePay, PaymentMethodKind::GooglePay],
    charge_keeps_card: Some(true),
    subscriptions: true,
    needs_country: Some(true),
};

pub const RELAY_STRIPE_TRAITS: ProviderTraits = ProviderTraits { title: "Stripe (through the relay)", ..STRIPE_TRAITS };

fn relay_stripe_first(seams: &Seams) -> (Vec<Arc<dyn PaymentProvider>>, Vec<Arc<dyn PaymentProvider>>) {
    payment_providers(seams).into_iter().partition(|provider| provider.id() == RELAY_STRIPE)
}

pub fn payment_providers_for_payments(seams: &Seams) -> Vec<Arc<dyn PaymentProvider>> {
    let (mut relayed, rest) = relay_stripe_first(seams);
    relayed.extend(rest);
    relayed
}

pub fn payment_providers_for_client_cards(seams: &Seams) -> Vec<Arc<dyn PaymentProvider>> {
    let (relayed, mut rest) = relay_stripe_first(seams);
    rest.extend(relayed);
    rest
}

#[cfg(feature = "harness")]
pub mod bridged {
    use std::sync::Arc;

    use async_trait::async_trait;
    use madops_base_core::error::Error;
    use madops_base_core::harness::HarnessBridge;
    use serde::de::DeserializeOwned;
    use serde::{Deserialize, Serialize};
    use serde_json::{Value, json};

    use super::*;
    use crate::networks::bridge::{Thrown, call};

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ProviderShape {
        pub id: String,
        pub title: String,
        pub methods: Vec<PaymentMethodKind>,
        #[serde(default)]
        pub offered: Option<bool>,
        #[serde(default)]
        pub needs_country: Option<bool>,
        #[serde(default)]
        pub charge_keeps_card: Option<bool>,
        #[serde(default)]
        pub offers: Vec<OptionalMethod>,
        #[serde(default)]
        pub checkout_offers: Vec<OptionalCheckoutMethod>,
        #[serde(default)]
        pub card_fields_url: Option<String>,
        #[serde(default)]
        pub signing_secret: Option<String>,
        #[serde(default)]
        pub wallets: Option<Wallets>,
    }

    pub type SigningSecretOf = Arc<dyn Fn(Option<&str>) -> String + Send + Sync>;

    pub struct BridgedPaymentProvider {
        bridge: Arc<dyn HarnessBridge>,
        shape: ProviderShape,
        secret: Option<SigningSecretOf>,
        prefix: String,
    }

    impl BridgedPaymentProvider {
        pub fn new(bridge: Arc<dyn HarnessBridge>, shape: ProviderShape) -> Self {
            let prefix = format!("fakes/payment-providers/{}", shape.id);
            Self { bridge, shape, secret: None, prefix }
        }

        pub fn with_signing_secret(bridge: Arc<dyn HarnessBridge>, shape: ProviderShape, secret: SigningSecretOf) -> Self {
            Self { secret: Some(secret), ..Self::new(bridge, shape) }
        }

        pub fn with_prefix(mut self, prefix: &str) -> Self {
            self.prefix = prefix.trim_end_matches('/').to_owned();
            self
        }

        fn path(&self, method: &str) -> String {
            format!("{}/{method}", self.prefix)
        }

        async fn ask<R: DeserializeOwned>(&self, method: &str, args: Vec<Value>) -> Result<R, ProviderError> {
            let answer = call(self.bridge.as_ref(), &self.path(method), args).await.map_err(thrown)?;
            serde_json::from_value(answer).map_err(|e| ProviderError::Failed(Error::other(format!("{method}: the harness answered in another shape: {e}"))))
        }

        async fn maybe<R: DeserializeOwned>(&self, method: OptionalMethod, name: &str, args: Vec<Value>) -> Option<Result<R, ProviderError>> {
            if !self.shape.offers.contains(&method) {
                return None;
            }
            Some(self.ask(name, args).await)
        }
    }

    pub fn thrown(thrown: Thrown) -> ProviderError {
        if thrown.name == "ProviderRefusal" {
            return ProviderError::Refusal(ProviderRefusal::new(thrown.fields.get("code").and_then(Value::as_str).unwrap_or_default(), thrown.message));
        }
        ProviderError::Failed(Error::other(thrown.message))
    }

    fn arg<T: Serialize>(value: &T) -> Value {
        serde_json::to_value(value).unwrap_or(Value::Null)
    }

    #[async_trait]
    impl PaymentProvider for BridgedPaymentProvider {
        fn id(&self) -> &str {
            &self.shape.id
        }
        fn title(&self) -> &str {
            &self.shape.title
        }
        fn methods(&self) -> &[PaymentMethodKind] {
            &self.shape.methods
        }
        fn offers(&self, method: OptionalMethod) -> bool {
            self.shape.offers.contains(&method)
        }
        fn offered(&self) -> Option<bool> {
            self.shape.offered
        }
        fn needs_country(&self) -> Option<bool> {
            self.shape.needs_country
        }
        fn charge_keeps_card(&self) -> Option<bool> {
            self.shape.charge_keeps_card
        }
        async fn connect(&self, o: ConnectRequest) -> Result<Connected, ProviderError> {
            self.ask("connect", vec![arg(&o)]).await
        }
        async fn countries(&self) -> Option<Result<Option<Vec<String>>, ProviderError>> {
            self.maybe(OptionalMethod::Countries, "countries", vec![]).await
        }
        async fn onboarding_link(&self, provider_account_id: &str) -> Option<Result<OnboardingLink, ProviderError>> {
            self.maybe(OptionalMethod::OnboardingLink, "onboardingLink", vec![json!({ "providerAccountId": provider_account_id })]).await
        }
        async fn charge(&self, request: ChargeRequest) -> Result<ChargeAnswer, ProviderError> {
            self.ask("charge", vec![arg(&request)]).await
        }
        async fn refund(&self, o: RefundRequest) -> Result<RefundAnswer, ProviderError> {
            self.ask("refund", vec![arg(&o)]).await
        }
        async fn save_card(&self, o: CardRequest) -> Result<SaveCardAnswer, ProviderError> {
            self.ask("saveCard", vec![arg(&o)]).await
        }
        async fn start_card_setup(&self, o: CardSetupRequest) -> Result<CardSetup, ProviderError> {
            self.ask("startCardSetup", vec![arg(&o)]).await
        }
        fn card_fields(&self, o: CardFieldsRequest) -> CardFields {
            let base = self.shape.card_fields_url.clone().unwrap_or_default();
            CardFields { url: base.replace("{providerAccountId}", &o.provider_account_id).replace("{setupId}", &o.setup_id) }
        }
        fn wallets(&self) -> Option<Option<Wallets>> {
            self.shape.offers.contains(&OptionalMethod::Wallets).then(|| self.shape.wallets.clone())
        }
        async fn confirm_card_setup(&self, o: ConfirmCardSetupRequest) -> Result<CardSetupConfirmed, ProviderError> {
            self.ask("confirmCardSetup", vec![arg(&o)]).await
        }
        fn signing_secret(&self, provider_account_id: Option<&str>) -> String {
            match &self.secret {
                Some(secret) => secret(provider_account_id),
                None => self.shape.signing_secret.clone().unwrap_or_default(),
            }
        }
        async fn currencies(&self, provider_account_id: &str) -> Result<Vec<String>, ProviderError> {
            self.ask("currencies", vec![json!(provider_account_id)]).await
        }
        async fn profile(&self, provider_account_id: &str) -> Option<Result<ProviderProfile, ProviderError>> {
            self.maybe(OptionalMethod::Profile, "profile", vec![json!(provider_account_id)]).await
        }
        async fn tax(&self, o: TaxRequest) -> Option<Result<TaxAnswer, ProviderError>> {
            self.maybe(OptionalMethod::Tax, "tax", vec![arg(&o)]).await
        }
        async fn record_tax(&self, o: RecordTaxRequest) -> Option<Result<(), ProviderError>> {
            self.maybe::<Value>(OptionalMethod::RecordTax, "recordTax", vec![arg(&o)]).await.map(|r| r.map(|_| ()))
        }
        async fn reverse_tax(&self, o: ReverseTaxRequest) -> Option<Result<(), ProviderError>> {
            self.maybe::<Value>(OptionalMethod::ReverseTax, "reverseTax", vec![arg(&o)]).await.map(|r| r.map(|_| ()))
        }
        async fn payout(&self, o: PayoutRequest) -> Option<Result<PayoutAnswer, ProviderError>> {
            self.maybe(OptionalMethod::Payout, "payout", vec![arg(&o)]).await
        }
        async fn find_charge(&self, o: FindChargeRequest) -> Option<Result<Option<FoundCharge>, ProviderError>> {
            self.maybe(OptionalMethod::FindCharge, "findCharge", vec![arg(&o)]).await
        }
        async fn cancel_charge(&self, o: CancelChargeRequest) -> Option<Result<FoundCharge, ProviderError>> {
            self.maybe(OptionalMethod::CancelCharge, "cancelCharge", vec![arg(&o)]).await
        }
        async fn detach_card(&self, o: CardRequest) -> Option<Result<(), ProviderError>> {
            self.maybe::<Value>(OptionalMethod::DetachCard, "detachCard", vec![arg(&o)]).await.map(|r| r.map(|_| ()))
        }
        async fn find_refund(&self, o: FindRefundRequest) -> Option<Result<Option<FoundRefund>, ProviderError>> {
            self.maybe(OptionalMethod::FindRefund, "findRefund", vec![arg(&o)]).await
        }
        fn subscriptions(&self) -> Option<Arc<dyn SubscriptionCheckouts>> {
            self.shape.offers.contains(&OptionalMethod::Subscriptions).then(|| Arc::new(BridgedCheckouts { bridge: self.bridge.clone(), prefix: self.prefix.clone(), offers: self.shape.checkout_offers.clone() }) as Arc<dyn SubscriptionCheckouts>)
        }
        async fn list_products(&self, o: ListProductsRequest) -> Option<Result<ProductPage, ProviderError>> {
            self.maybe(OptionalMethod::ListProducts, "listProducts", vec![arg(&o)]).await
        }
        async fn disputes(&self, provider_account_id: &str) -> Option<Result<Vec<ProviderEvent>, ProviderError>> {
            self.maybe::<Option<Vec<ProviderEvent>>>(OptionalMethod::Disputes, "disputes", vec![json!(provider_account_id)]).await?.transpose()
        }
    }

    struct BridgedCheckouts {
        bridge: Arc<dyn HarnessBridge>,
        prefix: String,
        offers: Vec<OptionalCheckoutMethod>,
    }

    impl BridgedCheckouts {
        async fn ask<R: DeserializeOwned>(&self, method: &str, args: Vec<Value>) -> Result<R, ProviderError> {
            let path = format!("{}/subscriptions.{method}", self.prefix);
            let answer = call(self.bridge.as_ref(), &path, args).await.map_err(thrown)?;
            serde_json::from_value(answer).map_err(|e| ProviderError::Failed(Error::other(format!("subscriptions.{method}: the harness answered in another shape: {e}"))))
        }
    }

    #[async_trait]
    impl SubscriptionCheckouts for BridgedCheckouts {
        fn offers(&self, method: OptionalCheckoutMethod) -> bool {
            self.offers.contains(&method)
        }
        async fn page_expired(&self, o: PageExpiredRequest) -> Option<Result<bool, ProviderError>> {
            if !self.offers.contains(&OptionalCheckoutMethod::PageExpired) {
                return None;
            }
            Some(self.ask("pageExpired", vec![arg(&o)]).await)
        }
        async fn start(&self, o: SubscriptionCheckoutRequest) -> Result<CheckoutStarted, ProviderError> {
            self.ask("start", vec![arg(&o)]).await
        }
        async fn end(&self, o: SubscriptionEndRequest) -> Result<Option<String>, ProviderError> {
            self.ask("end", vec![arg(&o)]).await
        }
        async fn change(&self, o: SubscriptionChangeRequest) -> Option<Result<SubscriptionChanged, ProviderError>> {
            if !self.offers.contains(&OptionalCheckoutMethod::Change) {
                return None;
            }
            Some(self.ask("change", vec![arg(&o)]).await)
        }
        async fn preview(&self, o: SubscriptionChangeRequest) -> Option<Result<Option<SubscriptionChangePreview>, ProviderError>> {
            if !self.offers.contains(&OptionalCheckoutMethod::Preview) {
                return None;
            }
            Some(self.ask("preview", vec![arg(&o)]).await)
        }
        async fn resume(&self, o: SubscriptionResumeRequest) -> Option<Result<SubscriptionResumed, ProviderError>> {
            if !self.offers.contains(&OptionalCheckoutMethod::Resume) {
                return None;
            }
            Some(self.ask("resume", vec![arg(&o)]).await)
        }
    }
}
