// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::db::Database;
use madops_base::error::Error;
use madops_base::front::{Answer, Reply};
use madops_base::js::encode_uri_component;
use madops_base::seams::Seams;
use madops_base::seams::declared::platform::{OwnPaymentsAsk, OwnPaymentsOpen, OwnPaymentsOpened, put_own_payments_open, read_own_payments, relay_link};
use madops_base::seams::declared::relay::{RelayEventReceiver, add_relay_event_receiver};
use madops_base::seams::payment_providers::{
    CancelChargeRequest, CardFields, CardFieldsRequest, CardRequest, CardSetup, CardSetupConfirmed, CardSetupRequest, ChargeAnswer, ChargeRequest, CheckoutStarted, ConfirmCardSetupRequest, ConnectRequest,
    Connected, FindChargeRequest, FindRefundRequest, FoundCharge, FoundRefund, ListProductsRequest, OnboardingLink, OptionalCheckoutMethod, OptionalMethod, PaymentMethodKind, PaymentProvider, PayoutAnswer,
    PayoutRequest, ProductPage, ProviderError, ProviderProfile, ProviderRefusal, RecordTaxRequest, RefundAnswer, RefundRequest, ReverseTaxRequest, SaveCardAnswer, SubscriptionChangeRequest,
    SubscriptionChanged, SubscriptionCheckoutRequest, SubscriptionCheckouts, SubscriptionEndRequest, SubscriptionResumeRequest, SubscriptionResumed, TaxAnswer, TaxIdRequest, TaxRequest, Wallets,
    OurPayments, RELAY_STRIPE, RELAY_STRIPE_TRAITS, put_own_at_relay_payments, register_payment_provider,
};
use madops_base::seams::relay::{RelayAnswer, RelayError, Seam, SeamOptions, SeamRules, define_seam, relay_connector_of, relay_seam};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::common::provider_error;
use crate::stripe::{deliver, hmac_hex};
use crate::tools::events::event_payment_account;

pub const PAYMENT_EVENT: &str = "payments.events.receive";
pub const PLATFORM_PAYMENT_ACCOUNT: &str = "platform";

const METHODS: [&str; 18] = [
    "connect",
    "charge",
    "refund",
    "saveCard",
    "startCardSetup",
    "confirmCardSetup",
    "currencies",
    "countries",
    "tax",
    "checkTaxId",
    "payout",
    "findCharge",
    "cancelCharge",
    "findRefund",
    "subscriptionStart",
    "subscriptionEnd",
    "subscriptionChange",
    "subscriptionResume",
];

pub const PAYMENTS_ALWAYS: [&str; 7] = ["refund", "cancelCharge", "subscriptionEnd", "findCharge", "findRefund", "currencies", "countries"];

pub const PAYMENTS_FOR_A_BROWSER_ANSWERS: [&str; 3] = ["onboardingUrl", "check.url", "url"];
pub const PAYMENTS_FOR_A_BROWSER_ARGUMENTS: [&str; 1] = ["card"];

const NOT_FINAL: [&str; 3] = ["action_required", "processing", "pending"];

pub fn payment_account_of(method: &str, args: &[Value]) -> Option<String> {
    if method == "connect" || method == "checkTaxId" || method == "countries" {
        return None;
    }
    args.first().and_then(|a| a.get("providerAccountId")).and_then(Value::as_str).map(str::to_owned)
}

pub fn payments_seam(provider: &str) -> Seam {
    define_seam(
        &format!("payments.provider.{provider}"),
        &METHODS,
        SeamRules {
            open: Some(Arc::new(|_method: &str, answer: &RelayAnswer| match answer {
                RelayAnswer::Failed(_) => true,
                RelayAnswer::Ok { value, .. } => {
                    value.get("status").and_then(Value::as_str).is_some_and(|s| NOT_FINAL.contains(&s)) || value.get("check").is_some_and(|c| !c.is_null())
                }
            })),
            ..SeamRules::default()
        },
    )
}

#[derive(Clone)]
pub struct RelayShape {
    pub id: String,
    pub title: String,
    pub methods: Vec<PaymentMethodKind>,
    pub charge_keeps_card: Option<bool>,
    pub subscriptions: bool,
    pub needs_country: Option<bool>,
}

pub type SigningSecret = Arc<dyn Fn(Option<&str>) -> String + Send + Sync>;
pub type CardFieldsOf = Arc<dyn Fn(&CardFieldsRequest) -> Option<CardFields> + Send + Sync>;
pub type Serves = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Clone)]
pub struct RelayPaymentsOptions {
    pub shape: RelayShape,
    pub provider: String,
    pub signing_secret: SigningSecret,
    pub card_fields: CardFieldsOf,
    pub serves: Serves,
}

fn key_of(seam: &str, method: &str, args: &[Value]) -> Option<String> {
    let key = args.first().and_then(|a| a.get("idempotencyKey")).and_then(Value::as_str)?;
    (!key.is_empty()).then(|| format!("{seam}:{method}:{key}"))
}

fn relay_error(error: RelayError) -> ProviderError {
    match error {
        RelayError::Refusal { status, reason, code } => ProviderError::Refusal(ProviderRefusal::new(format!("relay_{}", code.unwrap_or_else(|| status.to_string())), reason)),
        RelayError::Failed(failure) if failure.name == "ProviderRefusal" => ProviderError::Refusal(ProviderRefusal::new(failure.code.unwrap_or_else(|| "refused".to_owned()), failure.message)),
        RelayError::Failed(failure) => ProviderError::Failed(Error::other(failure.message)),
        RelayError::Uncertain { message } => ProviderError::Failed(Error::other(message)),
        RelayError::Other(message) => ProviderError::Failed(Error::other(message)),
    }
}

fn arg<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

#[derive(Clone)]
struct Asked {
    seams: Seams,
    seam: Seam,
}

impl Asked {
    fn options(&self) -> SeamOptions {
        let name = self.seam.name.clone();
        SeamOptions {
            key: Some(Arc::new(move |method: &str, args: &[Value]| key_of(&name, method, args))),
            sub_account: Some(Arc::new(|method: &str, args: &[Value]| {
                if method == "connect" { args.first().and_then(|a| a.get("subAccountId")).and_then(Value::as_str).map(str::to_owned) } else { None }
            })),
        }
    }

    async fn ask<R: DeserializeOwned>(&self, method: &str, args: Vec<Value>) -> Result<R, ProviderError> {
        let connector = relay_connector_of(&self.seams).map_err(ProviderError::Failed)?;
        relay_seam(&connector, &self.seam, self.options()).call_as(method, args).await.map_err(relay_error)
    }
}

pub struct RelayPayments {
    asked: Asked,
    options: RelayPaymentsOptions,
}

pub fn relay_payment_provider(seams: &Seams, options: RelayPaymentsOptions) -> Arc<dyn PaymentProvider> {
    Arc::new(RelayPayments { asked: Asked { seams: seams.clone(), seam: payments_seam(&options.provider) }, options })
}

#[async_trait]
impl PaymentProvider for RelayPayments {
    fn id(&self) -> &str {
        &self.options.shape.id
    }
    fn title(&self) -> &str {
        &self.options.shape.title
    }
    fn methods(&self) -> &[PaymentMethodKind] {
        &self.options.shape.methods
    }
    fn offers(&self, method: OptionalMethod) -> bool {
        match method {
            OptionalMethod::Offered
            | OptionalMethod::Countries
            | OptionalMethod::Tax
            | OptionalMethod::CheckTaxId
            | OptionalMethod::Payout
            | OptionalMethod::FindCharge
            | OptionalMethod::CancelCharge
            | OptionalMethod::FindRefund => true,
            OptionalMethod::Subscriptions => self.options.shape.subscriptions,
            _ => false,
        }
    }
    fn offered(&self) -> Option<bool> {
        Some((self.options.serves)())
    }
    fn needs_country(&self) -> Option<bool> {
        self.options.shape.needs_country
    }
    fn charge_keeps_card(&self) -> Option<bool> {
        self.options.shape.charge_keeps_card
    }
    async fn connect(&self, o: ConnectRequest) -> Result<Connected, ProviderError> {
        self.asked.ask("connect", vec![arg(&o)]).await
    }
    async fn countries(&self) -> Option<Result<Option<Vec<String>>, ProviderError>> {
        Some(Ok(self.asked.ask::<Option<Vec<String>>>("countries", vec![json!({})]).await.unwrap_or(None)))
    }
    async fn charge(&self, request: ChargeRequest) -> Result<ChargeAnswer, ProviderError> {
        self.asked.ask("charge", vec![arg(&request)]).await
    }
    async fn refund(&self, o: RefundRequest) -> Result<RefundAnswer, ProviderError> {
        self.asked.ask("refund", vec![arg(&o)]).await
    }
    async fn save_card(&self, o: CardRequest) -> Result<SaveCardAnswer, ProviderError> {
        self.asked.ask("saveCard", vec![arg(&o)]).await
    }
    async fn start_card_setup(&self, o: CardSetupRequest) -> Result<CardSetup, ProviderError> {
        self.asked.ask("startCardSetup", vec![arg(&o)]).await
    }
    fn card_fields(&self, o: CardFieldsRequest) -> CardFields {
        self.card_fields_or_refusal(o).unwrap_or_else(|_| CardFields { url: String::new() })
    }
    fn card_fields_or_refusal(&self, o: CardFieldsRequest) -> Result<CardFields, ProviderError> {
        (self.options.card_fields)(&o).ok_or_else(|| {
            ProviderError::Refusal(ProviderRefusal::new("relay_card_fields", "The relay has not said where its card fields are yet; try again in a moment."))
        })
    }
    async fn confirm_card_setup(&self, o: ConfirmCardSetupRequest) -> Result<CardSetupConfirmed, ProviderError> {
        self.asked.ask("confirmCardSetup", vec![arg(&o)]).await
    }
    fn signing_secret(&self, provider_account_id: Option<&str>) -> String {
        (self.options.signing_secret)(provider_account_id)
    }
    async fn currencies(&self, provider_account_id: &str) -> Result<Vec<String>, ProviderError> {
        self.asked.ask("currencies", vec![json!({ "providerAccountId": provider_account_id })]).await
    }
    async fn tax(&self, o: TaxRequest) -> Option<Result<TaxAnswer, ProviderError>> {
        Some(match &o.provider_account_id {
            Some(Some(_)) => self.asked.ask("tax", vec![arg(&o)]).await,
            _ => Ok(TaxAnswer { amount_micros: 0, rate_bps: 0 }),
        })
    }
    async fn check_tax_id(&self, o: TaxIdRequest) -> Option<Result<Option<String>, ProviderError>> {
        Some(self.asked.ask("checkTaxId", vec![arg(&o)]).await)
    }
    async fn payout(&self, o: PayoutRequest) -> Option<Result<PayoutAnswer, ProviderError>> {
        Some(self.asked.ask("payout", vec![arg(&o)]).await)
    }
    async fn find_charge(&self, o: FindChargeRequest) -> Option<Result<Option<FoundCharge>, ProviderError>> {
        Some(self.asked.ask("findCharge", vec![arg(&o)]).await)
    }
    async fn cancel_charge(&self, o: CancelChargeRequest) -> Option<Result<FoundCharge, ProviderError>> {
        Some(self.asked.ask("cancelCharge", vec![arg(&o)]).await)
    }
    async fn find_refund(&self, o: FindRefundRequest) -> Option<Result<Option<FoundRefund>, ProviderError>> {
        Some(self.asked.ask("findRefund", vec![arg(&o)]).await)
    }
    fn subscriptions(&self) -> Option<Arc<dyn SubscriptionCheckouts>> {
        self.options.shape.subscriptions.then(|| Arc::new(RelayCheckouts { asked: self.asked.clone() }) as Arc<dyn SubscriptionCheckouts>)
    }
}

struct RelayCheckouts {
    asked: Asked,
}

#[async_trait]
impl SubscriptionCheckouts for RelayCheckouts {
    fn offers(&self, method: OptionalCheckoutMethod) -> bool {
        matches!(method, OptionalCheckoutMethod::Change | OptionalCheckoutMethod::Resume)
    }
    async fn start(&self, o: SubscriptionCheckoutRequest) -> Result<CheckoutStarted, ProviderError> {
        self.asked.ask("subscriptionStart", vec![arg(&o)]).await
    }
    async fn end(&self, o: SubscriptionEndRequest) -> Result<(), ProviderError> {
        self.asked.ask::<Value>("subscriptionEnd", vec![arg(&o)]).await.map(|_| ())
    }
    async fn change(&self, o: SubscriptionChangeRequest) -> Option<Result<SubscriptionChanged, ProviderError>> {
        Some(self.asked.ask("subscriptionChange", vec![arg(&o)]).await)
    }
    async fn resume(&self, o: SubscriptionResumeRequest) -> Option<Result<SubscriptionResumed, ProviderError>> {
        Some(self.asked.ask("subscriptionResume", vec![arg(&o)]).await)
    }
}

pub fn relay_payment_secret(platform: &Platform) -> SigningSecret {
    #[cfg(feature = "harness")]
    if madops_base::harness::bridge(&platform.seams).is_some() {
        return crate::harness::relay_secret();
    }
    let platform = platform.clone();
    Arc::new(move |provider_account_id: Option<&str>| match platform.key("relay-payment-events") {
        Ok(key) => {
            let mut mac = <hmac::Hmac<sha2::Sha256> as hmac::KeyInit>::new_from_slice(&key).expect("HMAC takes a key of any length");
            hmac::Mac::update(&mut mac, provider_account_id.unwrap_or(PLATFORM_PAYMENT_ACCOUNT).as_bytes());
            hmac::Mac::finalize(mac).into_bytes().iter().map(|b| format!("{b:02x}")).collect()
        }
        Err(_) => String::new(),
    })
}

pub fn stripe_relay(platform: &Platform) -> Arc<dyn PaymentProvider> {
    let seam_name = payments_seam("stripe").name;
    let (fields_seams, serves_seams) = (platform.seams.clone(), platform.seams.clone());
    relay_payment_provider(
        &platform.seams,
        RelayPaymentsOptions {
            shape: RelayShape {
                id: RELAY_STRIPE.to_owned(),
                title: RELAY_STRIPE_TRAITS.title.to_owned(),
                methods: RELAY_STRIPE_TRAITS.methods.to_vec(),
                charge_keeps_card: RELAY_STRIPE_TRAITS.charge_keeps_card,
                subscriptions: RELAY_STRIPE_TRAITS.subscriptions,
                needs_country: RELAY_STRIPE_TRAITS.needs_country,
            },
            provider: "stripe".to_owned(),
            signing_secret: relay_payment_secret(platform),
            card_fields: Arc::new(move |o: &CardFieldsRequest| {
                let base = relay_link(&fields_seams)?.standing_now()?.payments.flatten()?.card_fields;
                let joiner = if base.contains('?') { '&' } else { '?' };
                Some(CardFields { url: format!("{base}{joiner}account={}", encode_uri_component(&o.provider_account_id)) })
            }),
            serves: Arc::new(move || relay_link(&serves_seams).and_then(|link| link.standing_now()).is_some_and(|standing| standing.seams.iter().any(|s| *s == seam_name))),
        },
    )
}

async fn own_account(database: &Database) -> Result<Option<String>, Error> {
    database.system(|db| async move { read_own_payments(&db).await }).await
}

pub async fn start_own_payments(platform: Platform) -> Result<(), Error> {
    let seams = &platform.seams;
    if seams.find::<OurPayments>().is_some() {
        return Ok(());
    }
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(seams) {
        let own = madops_base::harness::bridged(bridge.as_ref(), "fakes/payment-providers/own", &json!({})).await?;
        if let Some(shape) = own {
            let provider = crate::harness::provider(bridge, shape);
            put_own_at_relay_payments(seams, own_business_payments(provider, OwnAccount::Harness(platform.database)));
        }
        return Ok(());
    }
    if let Ok(Some(id)) = own_account(&platform.database).await {
        put_own_at_relay_payments(seams, own_business_payments(stripe_relay(&platform), OwnAccount::Opened(id)));
    }
    Ok(())
}

pub enum OwnAccount {
    Opened(String),
    #[cfg(feature = "harness")]
    Harness(Database),
}

impl OwnAccount {
    async fn current(&self) -> Result<Option<String>, Error> {
        match self {
            Self::Opened(id) => Ok(Some(id.clone())),
            #[cfg(feature = "harness")]
            Self::Harness(database) => own_account(database).await,
        }
    }
}

pub struct OwnBusinessPayments {
    relayed: Arc<dyn PaymentProvider>,
    account: OwnAccount,
}

pub fn own_business_payments(relayed: Arc<dyn PaymentProvider>, account: OwnAccount) -> Arc<dyn PaymentProvider> {
    Arc::new(OwnBusinessPayments { relayed, account })
}

impl OwnBusinessPayments {
    fn own(opened: Option<String>, named: Option<&str>) -> Result<String, ProviderError> {
        if let Some(named) = named
            && named != PLATFORM_PAYMENT_ACCOUNT
        {
            return Ok(named.to_owned());
        }
        opened.ok_or_else(|| {
            ProviderError::Refusal(ProviderRefusal::new("provider_unavailable", "This install's own payment account at its relay is not opened yet: open it in the Relay settings."))
        })
    }

    async fn owned<T: Serialize + DeserializeOwned>(&self, o: T) -> Result<T, ProviderError> {
        let opened = self.account.current().await?;
        let mut value = arg(&o);
        let Some(fields) = value.as_object_mut() else { return Ok(o) };
        let Some(named) = fields.get("providerAccountId") else { return Ok(o) };
        let own = Self::own(opened, named.as_str())?;
        fields.insert("providerAccountId".into(), Value::String(own));
        serde_json::from_value(value).map_err(|e| ProviderError::Failed(Error::other(e.to_string())))
    }
}

#[async_trait]
impl PaymentProvider for OwnBusinessPayments {
    fn id(&self) -> &str {
        self.relayed.id()
    }
    fn title(&self) -> &str {
        self.relayed.title()
    }
    fn methods(&self) -> &[PaymentMethodKind] {
        self.relayed.methods()
    }
    fn offers(&self, method: OptionalMethod) -> bool {
        self.relayed.offers(method)
    }
    fn offered(&self) -> Option<bool> {
        self.relayed.offered()
    }
    fn needs_country(&self) -> Option<bool> {
        self.relayed.needs_country()
    }
    fn charge_keeps_card(&self) -> Option<bool> {
        self.relayed.charge_keeps_card()
    }
    async fn connect(&self, o: ConnectRequest) -> Result<Connected, ProviderError> {
        self.relayed.connect(self.owned(o).await?).await
    }
    async fn countries(&self) -> Option<Result<Option<Vec<String>>, ProviderError>> {
        if let Err(error) = self.account.current().await {
            return Some(Err(error.into()));
        }
        self.relayed.countries().await
    }
    async fn onboarding_link(&self, provider_account_id: &str) -> Option<Result<OnboardingLink, ProviderError>> {
        self.relayed.onboarding_link(provider_account_id).await
    }
    async fn charge(&self, request: ChargeRequest) -> Result<ChargeAnswer, ProviderError> {
        self.relayed.charge(self.owned(request).await?).await
    }
    async fn refund(&self, o: RefundRequest) -> Result<RefundAnswer, ProviderError> {
        self.relayed.refund(self.owned(o).await?).await
    }
    async fn save_card(&self, o: CardRequest) -> Result<SaveCardAnswer, ProviderError> {
        self.relayed.save_card(self.owned(o).await?).await
    }
    async fn start_card_setup(&self, o: CardSetupRequest) -> Result<CardSetup, ProviderError> {
        self.relayed.start_card_setup(self.owned(o).await?).await
    }
    fn card_fields(&self, o: CardFieldsRequest) -> CardFields {
        self.card_fields_or_refusal(o).unwrap_or_else(|_| CardFields { url: String::new() })
    }
    fn card_fields_or_refusal(&self, mut o: CardFieldsRequest) -> Result<CardFields, ProviderError> {
        let opened = match &self.account {
            OwnAccount::Opened(id) => Some(id.clone()),
            #[cfg(feature = "harness")]
            OwnAccount::Harness(database) => tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(own_account(database)))?,
        };
        o.provider_account_id = Self::own(opened, Some(&o.provider_account_id))?;
        self.relayed.card_fields_or_refusal(o)
    }
    fn wallets(&self) -> Option<Option<Wallets>> {
        self.relayed.wallets()
    }
    async fn confirm_card_setup(&self, o: ConfirmCardSetupRequest) -> Result<CardSetupConfirmed, ProviderError> {
        self.relayed.confirm_card_setup(self.owned(o).await?).await
    }
    fn signing_secret(&self, provider_account_id: Option<&str>) -> String {
        self.relayed.signing_secret(provider_account_id)
    }
    async fn currencies(&self, provider_account_id: &str) -> Result<Vec<String>, ProviderError> {
        let own = Self::own(self.account.current().await?, Some(provider_account_id))?;
        self.relayed.currencies(&own).await
    }
    async fn profile(&self, provider_account_id: &str) -> Option<Result<ProviderProfile, ProviderError>> {
        self.relayed.profile(provider_account_id).await
    }
    async fn tax(&self, o: TaxRequest) -> Option<Result<TaxAnswer, ProviderError>> {
        match self.owned(o).await {
            Ok(o) => self.relayed.tax(o).await,
            Err(error) => self.relayed.offers(OptionalMethod::Tax).then_some(Err(error)),
        }
    }
    async fn record_tax(&self, o: RecordTaxRequest) -> Option<Result<(), ProviderError>> {
        match self.owned(o).await {
            Ok(o) => self.relayed.record_tax(o).await,
            Err(error) => self.relayed.offers(OptionalMethod::RecordTax).then_some(Err(error)),
        }
    }
    async fn reverse_tax(&self, o: ReverseTaxRequest) -> Option<Result<(), ProviderError>> {
        match self.owned(o).await {
            Ok(o) => self.relayed.reverse_tax(o).await,
            Err(error) => self.relayed.offers(OptionalMethod::ReverseTax).then_some(Err(error)),
        }
    }
    async fn check_tax_id(&self, o: TaxIdRequest) -> Option<Result<Option<String>, ProviderError>> {
        match self.owned(o).await {
            Ok(o) => self.relayed.check_tax_id(o).await,
            Err(error) => self.relayed.offers(OptionalMethod::CheckTaxId).then_some(Err(error)),
        }
    }
    async fn payout(&self, o: PayoutRequest) -> Option<Result<PayoutAnswer, ProviderError>> {
        match self.owned(o).await {
            Ok(o) => self.relayed.payout(o).await,
            Err(error) => self.relayed.offers(OptionalMethod::Payout).then_some(Err(error)),
        }
    }
    async fn find_charge(&self, o: FindChargeRequest) -> Option<Result<Option<FoundCharge>, ProviderError>> {
        match self.owned(o).await {
            Ok(o) => self.relayed.find_charge(o).await,
            Err(error) => self.relayed.offers(OptionalMethod::FindCharge).then_some(Err(error)),
        }
    }
    async fn cancel_charge(&self, o: CancelChargeRequest) -> Option<Result<FoundCharge, ProviderError>> {
        match self.owned(o).await {
            Ok(o) => self.relayed.cancel_charge(o).await,
            Err(error) => self.relayed.offers(OptionalMethod::CancelCharge).then_some(Err(error)),
        }
    }
    async fn detach_card(&self, o: CardRequest) -> Option<Result<(), ProviderError>> {
        match self.owned(o).await {
            Ok(o) => self.relayed.detach_card(o).await,
            Err(error) => self.relayed.offers(OptionalMethod::DetachCard).then_some(Err(error)),
        }
    }
    async fn find_refund(&self, o: FindRefundRequest) -> Option<Result<Option<FoundRefund>, ProviderError>> {
        match self.owned(o).await {
            Ok(o) => self.relayed.find_refund(o).await,
            Err(error) => self.relayed.offers(OptionalMethod::FindRefund).then_some(Err(error)),
        }
    }
    fn subscriptions(&self) -> Option<Arc<dyn SubscriptionCheckouts>> {
        self.relayed.subscriptions()
    }
    async fn list_products(&self, o: ListProductsRequest) -> Option<Result<ProductPage, ProviderError>> {
        match self.owned(o).await {
            Ok(o) => self.relayed.list_products(o).await,
            Err(error) => self.relayed.offers(OptionalMethod::ListProducts).then_some(Err(error)),
        }
    }
}

pub async fn open_own_business(provider: &dyn PaymentProvider, ask: &OwnPaymentsAsk) -> Result<OwnPaymentsOpened, Error> {
    let connected = provider
        .connect(ConnectRequest {
            account_id: ask.account_id.clone(),
            sub_account_id: None,
            label: ask.label.clone(),
            country: ask.country.clone(),
            idempotency_key: Some(format!("own-business:{}", ask.account_id)),
        })
        .await
        .map_err(provider_error)?;
    Ok(OwnPaymentsOpened { provider_account_id: connected.provider_account_id, onboarding_url: connected.onboarding_url })
}

struct OpenOwnBusiness {
    platform: Platform,
}

impl OpenOwnBusiness {
    async fn provider(&self) -> Result<Arc<dyn PaymentProvider>, Error> {
        #[cfg(feature = "harness")]
        if madops_base::harness::bridge(&self.platform.seams).is_some() {
            let deps = self.platform.seams.find::<crate::deps::Deps>().ok_or_else(|| Error::other("payments is not provided yet"))?;
            if let Some(relayed) = deps.provider(RELAY_STRIPE).await? {
                return Ok(relayed);
            }
            return deps.provider("fake").await?.ok_or_else(|| Error::other("the harness has no fake payment provider"));
        }
        Ok(stripe_relay(&self.platform))
    }
}

#[async_trait]
impl OwnPaymentsOpen for OpenOwnBusiness {
    async fn open(&self, ask: &OwnPaymentsAsk) -> Result<OwnPaymentsOpened, Error> {
        let provider = self.provider().await?;
        open_own_business(provider.as_ref(), ask).await
    }
}

struct RelayPaymentEvents {
    platform: Platform,
    provider: String,
    provider_id: String,
    secret: SigningSecret,
}

fn refused(error: &str) -> Answer {
    Reply::default().json(400, &json!({ "error": error }))
}

impl RelayPaymentEvents {
    async fn take(&self, body: &str) -> Result<Answer, Error> {
        let Ok(event) = serde_json::from_str::<Value>(body) else { return Ok(refused("The event is not JSON.")) };
        if event.is_null() {
            return Err(Error::other("Cannot read properties of null (reading 'provider')"));
        }
        let provider_account_id = event.get("providerAccountId").and_then(Value::as_str).filter(|id| !id.is_empty());
        let payload = event.get("payload").and_then(Value::as_str);
        let (Some(provider_account_id), Some(payload)) = (provider_account_id, payload) else { return Ok(refused("The event names no connected account.")) };
        if event.get("provider").and_then(Value::as_str) != Some(self.provider.as_str()) {
            return Ok(refused("The event names no connected account."));
        }
        let own = own_account(&self.platform.database).await?;
        if own.as_deref() == Some(provider_account_id) {
            let signature = hmac_hex(&(self.secret)(None), payload);
            let envelope = json!({ "provider": self.provider_id, "paymentAccountId": PLATFORM_PAYMENT_ACCOUNT, "payload": payload, "signature": signature });
            return Ok(deliver(&self.platform, madops_base::json::stringify(&envelope)).await);
        }
        let (provider_id, account) = (self.provider_id.clone(), provider_account_id.to_owned());
        let found = self.platform.database.system(|db| async move { event_payment_account(&db, &provider_id, &account).await }).await?;
        let Some(payment_account_id) = found else { return Ok(Reply::default().json(200, &json!({ "data": { "applied": false } }))) };
        let signature = hmac_hex(&(self.secret)(Some(provider_account_id)), payload);
        let envelope = json!({ "provider": self.provider_id, "paymentAccountId": payment_account_id, "payload": payload, "signature": signature });
        Ok(deliver(&self.platform, madops_base::json::stringify(&envelope)).await)
    }
}

#[async_trait]
impl RelayEventReceiver for RelayPaymentEvents {
    fn to(&self) -> &str {
        PAYMENT_EVENT
    }

    async fn receive(&self, body: &str) -> Answer {
        match self.take(body).await {
            Ok(answer) => answer,
            Err(error) => {
                eprintln!("{error}");
                Reply::default().body(500, Some("text/plain; charset=UTF-8"), b"Internal Server Error".to_vec())
            }
        }
    }
}

pub fn install(platform: &Platform) {
    #[cfg(feature = "harness")]
    let bridged = madops_base::harness::bridge(&platform.seams).is_some();
    #[cfg(not(feature = "harness"))]
    let bridged = false;
    if !bridged {
        register_payment_provider(&platform.seams, stripe_relay(platform));
    }
    put_own_payments_open(&platform.seams, Arc::new(OpenOwnBusiness { platform: platform.clone() }));
    add_relay_event_receiver(
        &platform.seams,
        Arc::new(RelayPaymentEvents { platform: platform.clone(), provider: "stripe".to_owned(), provider_id: RELAY_STRIPE.to_owned(), secret: relay_payment_secret(platform) }),
    );
}
