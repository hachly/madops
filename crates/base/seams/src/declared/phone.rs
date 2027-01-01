// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{Done, Nothing, OrRefused, Refused};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NumberType {
    Local,
    Mobile,
    TollFree,
}

impl NumberType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Mobile => "mobile",
            Self::TollFree => "toll-free",
        }
    }
}

pub const PRICE_CALL_BLOCK_MINUTES: i64 = 5;

pub fn month_price(number_type: NumberType) -> i64 {
    match number_type {
        NumberType::Local | NumberType::Mobile => 1_150_000,
        NumberType::TollFree => 2_150_000,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ability {
    Sms,
    Mms,
    Voice,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfferedNumber {
    pub number: String,
    pub country: String,
    #[serde(rename = "type")]
    pub number_type: NumberType,
    pub abilities: Vec<Ability>,
    pub region: Option<String>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    pub locality: Option<Option<String>>,
    pub monthly_price_micros: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NumberQuery {
    pub country: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locality: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contains: Option<String>,
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub number_type: Option<NumberType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abilities: Option<Vec<Ability>>,
    pub limit: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReviewKind {
    RegulatoryBundle,
    A2pBrand,
    A2pCampaign,
    TollFree,
    Port,
    DisplayName,
    EmergencyAddress,
    CallerId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewStatus {
    Pending,
    Approved,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewAnswer {
    #[serde(rename = "ref")]
    pub reference: String,
    pub status: ReviewStatus,
    pub reason: Option<String>,
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mock: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_place: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotDone {
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credentials_refused: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved: Option<bool>,
}

impl NotDone {
    pub fn new(reason: impl Into<String>) -> Self {
        Self { reason: reason.into(), unknown: None, retryable: None, credentials_refused: None, moved: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CarrierRef {
    #[serde(rename = "ref")]
    pub reference: String,
}

pub type CarrierResult = Done<CarrierRef, NotDone>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoftphoneKey {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CallLegKind {
    Original,
    Transfer,
    Participant,
    Forward,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RingApart {
    pub until: i64,
    pub line: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallLegRequest {
    pub to: String,
    pub kind: CallLegKind,
    #[serde(default, rename = "callId", skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apart: Option<RingApart>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum CallControl {
    Leg {
        leg: CallLegRequest,
    },
    Connect {
        to: String,
    },
    Leave {
        to: String,
    },
    Mute {
        on: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
    },
    Hold {
        on: bool,
    },
    Digits {
        digits: String,
    },
    StopRecording {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transcript: Option<bool>,
    },
    Hangup,
    Redirect {
        instructions: String,
        #[serde(default, rename = "eventId", skip_serializing_if = "Option::is_none")]
        event_id: Option<String>,
        #[serde(default, rename = "callId", skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
    },
    Tone {
        tone: String,
    },
    Bridge {
        #[serde(rename = "ref")]
        reference: String,
        notice: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleField {
    pub key: String,
    pub label: String,
    pub description: String,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptedDocument {
    #[serde(rename = "type")]
    pub document_type: String,
    pub label: String,
    pub file: bool,
    pub fields: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleDocument {
    pub key: String,
    pub label: String,
    pub description: String,
    pub accepted: Vec<AcceptedDocument>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleRequirements {
    pub fields: Vec<BundleField>,
    pub documents: Vec<BundleDocument>,
    pub name_field: Option<String>,
    pub address_in: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered: Option<BTreeMap<String, String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CarrierGroup {
    Standard,
    Light,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrandFacts {
    pub status: String,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    pub identity: Option<Option<String>>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    pub score: Option<Option<f64>>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    pub registry_id: Option<Option<String>>,
    #[serde(default, rename = "russell3000", deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    pub russell_3000: Option<Option<bool>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback: Option<Vec<String>>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    pub reason: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub errors: Option<Vec<BrandError>>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    pub vetting: Option<Option<String>>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    pub authentication: Option<Option<String>>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    pub confirmation: Option<Option<String>>,
    #[serde(default, deserialize_with = "super::present", skip_serializing_if = "Option::is_none")]
    pub at: Option<Option<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrandError {
    pub error_code: Option<String>,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum BrandAsk {
    ResendCode,
    Vet,
    RetryAuthentication { email: String },
    Appeal { category: String, explanation: String },
    Delete,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrandAnswered {
    pub facts: Option<BrandFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_hand: Option<bool>,
}

pub type BrandAnswer = Done<BrandAnswered, NotDone>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenAccountOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<CarrierGroup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beside: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenedAccount {
    pub account: String,
    pub secret: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub softphone_key: Option<SoftphoneKey>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuyOptions {
    pub account: String,
    pub bundle_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreOptions {
    pub bundle_ref: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CampaignJoined {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registered: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UseCase {
    pub use_case: String,
    pub post_approval: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnAccount {
    pub account: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequirementsQuery {
    pub country: String,
    pub number_type: NumberType,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrandOptions {
    pub account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LineType {
    Mobile,
    Landline,
    Voip,
    Unknown,
    Invalid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineLookup {
    pub line_type: LineType,
    pub carrier: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnNumberRef {
    pub account_id: String,
    pub sub_account_id: String,
    pub number_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomRing {
    pub address: String,
    pub ring_seconds: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CallChannel {
    Call,
    Whatsapp,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallRequest {
    pub from: String,
    pub to: String,
    pub caller_name: Option<String>,
    pub emergency: bool,
    pub emergency_address: Value,
    pub ring_user: Option<String>,
    pub record: bool,
    pub notice: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcribe: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<CallChannel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detect_machine: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detect_machine_later: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_number: Option<OwnNumberRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<RoomRing>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropRequest {
    pub from: String,
    pub to: String,
    pub script: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub play: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VerificationFlow {
    Spoken,
    Keypad,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationCall {
    #[serde(rename = "ref")]
    pub reference: String,
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<VerificationFlow>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoftphoneToken {
    pub token: String,
    pub identity: String,
    pub expires_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SenderNameOptions {
    #[serde(rename = "ref")]
    pub reference: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SoleProprietorConfirms {
    Code,
    Reply,
}

#[async_trait]
pub trait Carrier: Send + Sync {
    fn provider(&self) -> &str;
    fn sole_proprietor_confirms(&self) -> Option<SoleProprietorConfirms> {
        None
    }
    async fn open_account(&self, sub_account_id: &str, options: Option<&OpenAccountOptions>) -> Result<OpenedAccount, Error>;
    async fn search(&self, query: &NumberQuery) -> Result<OrRefused<Vec<OfferedNumber>>, Error>;
    async fn offered(&self, number: &str) -> Result<Option<OfferedNumber>, Error>;
    async fn buy(&self, number: &str, options: &BuyOptions) -> Result<CarrierResult, Error>;
    async fn release(&self, reference: &str) -> Result<(), Error>;
    async fn restore(&self, reference: &str, options: Option<&RestoreOptions>) -> Result<bool, Error>;
    async fn move_to(&self, reference: &str, account: &str) -> Result<CarrierResult, Error>;
    async fn emergency_address(&self, reference: &str, address: &Value) -> Result<Done<Nothing>, Error>;
    async fn submit(&self, kind: ReviewKind, subject: &str, details: &Map<String, Value>, options: Option<&SubmitOptions>) -> Result<ReviewAnswer, Error>;
    async fn join_campaign(&self, _number_ref: &str, _campaign_ref: &str) -> Option<Result<Done<CampaignJoined>, Error>> {
        None
    }
    async fn use_cases(&self, _brand_ref: &str, _options: &OnAccount) -> Option<Result<Option<Vec<UseCase>>, Error>> {
        None
    }
    async fn withdraw(&self, _kind: ReviewKind, _reference: &str, _options: &OnAccount) -> Option<Result<Done<Nothing, NotDone>, Error>> {
        None
    }
    async fn requirements(&self, query: &RequirementsQuery) -> Result<Option<BundleRequirements>, Error>;
    async fn confirm(&self, kind: ReviewKind, reference: &str, code: &str) -> Result<bool, Error>;
    async fn brand(&self, reference: &str, ask: &BrandAsk, options: &BrandOptions) -> Result<BrandAnswer, Error>;
    async fn lookup(&self, phone: &str) -> Result<LineLookup, Error>;
    async fn call(&self, call: &CallRequest) -> Result<CarrierResult, Error>;
    async fn whats_app_number(&self, number: &str, account: &str) -> Result<CarrierResult, Error>;
    async fn whats_app_call_permission(&self, user: &str, business: &str) -> Result<bool, Error>;
    async fn request_whats_app_call_permission(&self, user: &str, business: &str) -> Result<Done<Nothing>, Error>;
    async fn control(&self, reference: &str, change: &CallControl) -> Result<Done<Nothing, NotDone>, Error>;
    async fn drop_message(&self, drop: &DropRequest) -> Result<CarrierResult, Error>;
    async fn verification_call(&self, phone: &str, options: Option<&VerificationOptions>) -> Result<VerificationCall, Error>;
    async fn port_out_pin(&self, reference: &str) -> Result<OrRefused<String>, Error>;
    async fn softphone_token(&self, _account: &str, _user_id: &str, _key: &SoftphoneKey) -> Option<Result<SoftphoneToken, Error>> {
        None
    }
    async fn call_countries(&self, _account: &str, _countries: &[String]) -> Option<Result<Done<Nothing>, Error>> {
        None
    }
    async fn sender_name(&self, _account: &str, _name: Option<&str>, _options: &SenderNameOptions) -> Option<Result<CarrierResult, Error>> {
        None
    }
}

pub const PHONE_OFF: &str = "Phone numbers are not set up on this server yet.";

struct CarrierNotSetUp {
    provider: String,
}

fn refused<T>() -> Result<Done<T, NotDone>, Error> {
    Ok(Done::Not(NotDone::new(PHONE_OFF)))
}

#[async_trait]
impl Carrier for CarrierNotSetUp {
    fn provider(&self) -> &str {
        &self.provider
    }
    async fn open_account(&self, _sub_account_id: &str, _options: Option<&OpenAccountOptions>) -> Result<OpenedAccount, Error> {
        Err(Error::other(PHONE_OFF))
    }
    async fn search(&self, _query: &NumberQuery) -> Result<OrRefused<Vec<OfferedNumber>>, Error> {
        Ok(OrRefused::Given(Vec::new()))
    }
    async fn offered(&self, _number: &str) -> Result<Option<OfferedNumber>, Error> {
        Ok(None)
    }
    async fn buy(&self, _number: &str, _options: &BuyOptions) -> Result<CarrierResult, Error> {
        refused()
    }
    async fn release(&self, _reference: &str) -> Result<(), Error> {
        Err(Error::other(PHONE_OFF))
    }
    async fn restore(&self, _reference: &str, _options: Option<&RestoreOptions>) -> Result<bool, Error> {
        Ok(false)
    }
    async fn move_to(&self, _reference: &str, _account: &str) -> Result<CarrierResult, Error> {
        refused()
    }
    async fn emergency_address(&self, _reference: &str, _address: &Value) -> Result<Done<Nothing>, Error> {
        Ok(Done::refused(PHONE_OFF))
    }
    async fn submit(&self, _kind: ReviewKind, _subject: &str, _details: &Map<String, Value>, _options: Option<&SubmitOptions>) -> Result<ReviewAnswer, Error> {
        Err(Error::other(PHONE_OFF))
    }
    async fn requirements(&self, _query: &RequirementsQuery) -> Result<Option<BundleRequirements>, Error> {
        Ok(None)
    }
    async fn confirm(&self, _kind: ReviewKind, _reference: &str, _code: &str) -> Result<bool, Error> {
        Ok(false)
    }
    async fn brand(&self, _reference: &str, _ask: &BrandAsk, _options: &BrandOptions) -> Result<BrandAnswer, Error> {
        refused()
    }
    async fn lookup(&self, _phone: &str) -> Result<LineLookup, Error> {
        Ok(LineLookup { line_type: LineType::Unknown, carrier: None })
    }
    async fn call(&self, _call: &CallRequest) -> Result<CarrierResult, Error> {
        refused()
    }
    async fn whats_app_number(&self, _number: &str, _account: &str) -> Result<CarrierResult, Error> {
        refused()
    }
    async fn whats_app_call_permission(&self, _user: &str, _business: &str) -> Result<bool, Error> {
        Ok(false)
    }
    async fn request_whats_app_call_permission(&self, _user: &str, _business: &str) -> Result<Done<Nothing>, Error> {
        Ok(Done::refused(PHONE_OFF))
    }
    async fn control(&self, _reference: &str, _change: &CallControl) -> Result<Done<Nothing, NotDone>, Error> {
        refused()
    }
    async fn drop_message(&self, _drop: &DropRequest) -> Result<CarrierResult, Error> {
        refused()
    }
    async fn verification_call(&self, _phone: &str, _options: Option<&VerificationOptions>) -> Result<VerificationCall, Error> {
        Err(Error::other(PHONE_OFF))
    }
    async fn port_out_pin(&self, _reference: &str) -> Result<OrRefused<String>, Error> {
        Err(Error::other(PHONE_OFF))
    }
}

pub fn carrier_not_set_up(provider: &str) -> Arc<dyn Carrier> {
    Arc::new(CarrierNotSetUp { provider: provider.to_owned() })
}

pub struct OwnCarrier(pub Arc<dyn Carrier>);

pub fn put_own_carrier(seams: &Seams, carrier: Arc<dyn Carrier>) {
    seams.put::<OwnCarrier>(Arc::new(OwnCarrier(carrier)));
}

pub fn own_carrier(seams: &Seams) -> Option<Arc<dyn Carrier>> {
    seams.find::<OwnCarrier>().map(|own| own.0.clone())
}

pub fn carrier(seams: &Seams) -> Option<Arc<dyn Carrier>> {
    seams.find::<dyn Carrier>()
}

#[async_trait]
pub trait WhatsAppCalls: Send + Sync {
    async fn permission(&self, user: &str, business: &str) -> Result<bool, Error>;
    async fn request(&self, user: &str, business: &str) -> Result<Done<Nothing, Refused>, Error>;
}

pub fn put_whats_app_calls(seams: &Seams, calls: Arc<dyn WhatsAppCalls>) {
    seams.put::<dyn WhatsAppCalls>(calls);
}

pub fn whats_app_calls(seams: &Seams) -> Option<Arc<dyn WhatsAppCalls>> {
    seams.find::<dyn WhatsAppCalls>()
}

#[cfg(feature = "harness")]
pub mod bridged {
    use std::sync::Arc;

    use async_trait::async_trait;
    use madops_base_core::error::Error;
    use madops_base_core::harness::HarnessBridge;
    use serde::de::DeserializeOwned;
    use serde_json::{Map, Value, json};

    use super::*;
    use crate::networks::bridge::call;

    pub struct BridgedCarrier {
        bridge: Arc<dyn HarnessBridge>,
        provider: String,
        optional: Vec<String>,
        sole_proprietor_confirms: Option<SoleProprietorConfirms>,
    }

    impl BridgedCarrier {
        pub fn new(bridge: Arc<dyn HarnessBridge>, provider: &str, optional: &[&str], sole_proprietor_confirms: Option<SoleProprietorConfirms>) -> Self {
            Self { bridge, provider: provider.to_owned(), optional: optional.iter().map(|m| (*m).to_owned()).collect(), sole_proprietor_confirms }
        }

        async fn ask<R: DeserializeOwned>(&self, method: &str, args: Vec<Value>) -> Result<R, Error> {
            let answer = call(self.bridge.as_ref(), &format!("fakes/carrier/{method}"), args).await.map_err(|thrown| Error::other(thrown.message))?;
            serde_json::from_value(answer).map_err(|e| Error::other(format!("{method}: the harness answered in another shape: {e}")))
        }

        async fn maybe<R: DeserializeOwned>(&self, method: &str, args: Vec<Value>) -> Option<Result<R, Error>> {
            if !self.optional.iter().any(|m| m == method) {
                return None;
            }
            Some(self.ask(method, args).await)
        }
    }

    fn with<T: serde::Serialize>(mut args: Vec<Value>, last: Option<&T>) -> Vec<Value> {
        if let Some(last) = last {
            args.push(json!(last));
        }
        args
    }

    #[async_trait]
    impl Carrier for BridgedCarrier {
        fn provider(&self) -> &str {
            &self.provider
        }
        fn sole_proprietor_confirms(&self) -> Option<SoleProprietorConfirms> {
            self.sole_proprietor_confirms
        }
        async fn open_account(&self, sub_account_id: &str, options: Option<&OpenAccountOptions>) -> Result<OpenedAccount, Error> {
            self.ask("openAccount", with(vec![json!(sub_account_id)], options)).await
        }
        async fn search(&self, query: &NumberQuery) -> Result<OrRefused<Vec<OfferedNumber>>, Error> {
            self.ask("search", vec![json!(query)]).await
        }
        async fn offered(&self, number: &str) -> Result<Option<OfferedNumber>, Error> {
            self.ask("offered", vec![json!(number)]).await
        }
        async fn buy(&self, number: &str, options: &BuyOptions) -> Result<CarrierResult, Error> {
            self.ask("buy", vec![json!(number), json!(options)]).await
        }
        async fn release(&self, reference: &str) -> Result<(), Error> {
            self.ask::<Value>("release", vec![json!(reference)]).await.map(|_| ())
        }
        async fn restore(&self, reference: &str, options: Option<&RestoreOptions>) -> Result<bool, Error> {
            self.ask("restore", with(vec![json!(reference)], options)).await
        }
        async fn move_to(&self, reference: &str, account: &str) -> Result<CarrierResult, Error> {
            self.ask("move", vec![json!(reference), json!(account)]).await
        }
        async fn emergency_address(&self, reference: &str, address: &Value) -> Result<Done<Nothing>, Error> {
            self.ask("emergencyAddress", vec![json!(reference), address.clone()]).await
        }
        async fn submit(&self, kind: ReviewKind, subject: &str, details: &Map<String, Value>, options: Option<&SubmitOptions>) -> Result<ReviewAnswer, Error> {
            self.ask("submit", with(vec![json!(kind), json!(subject), json!(details)], options)).await
        }
        async fn join_campaign(&self, number_ref: &str, campaign_ref: &str) -> Option<Result<Done<CampaignJoined>, Error>> {
            self.maybe("joinCampaign", vec![json!(number_ref), json!(campaign_ref)]).await
        }
        async fn use_cases(&self, brand_ref: &str, options: &OnAccount) -> Option<Result<Option<Vec<UseCase>>, Error>> {
            self.maybe("useCases", vec![json!(brand_ref), json!(options)]).await
        }
        async fn withdraw(&self, kind: ReviewKind, reference: &str, options: &OnAccount) -> Option<Result<Done<Nothing, NotDone>, Error>> {
            self.maybe("withdraw", vec![json!(kind), json!(reference), json!(options)]).await
        }
        async fn requirements(&self, query: &RequirementsQuery) -> Result<Option<BundleRequirements>, Error> {
            self.ask("requirements", vec![json!(query)]).await
        }
        async fn confirm(&self, kind: ReviewKind, reference: &str, code: &str) -> Result<bool, Error> {
            self.ask("confirm", vec![json!(kind), json!(reference), json!(code)]).await
        }
        async fn brand(&self, reference: &str, ask: &BrandAsk, options: &BrandOptions) -> Result<BrandAnswer, Error> {
            self.ask("brand", vec![json!(reference), json!(ask), json!(options)]).await
        }
        async fn lookup(&self, phone: &str) -> Result<LineLookup, Error> {
            self.ask("lookup", vec![json!(phone)]).await
        }
        async fn call(&self, call: &CallRequest) -> Result<CarrierResult, Error> {
            self.ask("call", vec![json!(call)]).await
        }
        async fn whats_app_number(&self, number: &str, account: &str) -> Result<CarrierResult, Error> {
            self.ask("whatsAppNumber", vec![json!(number), json!(account)]).await
        }
        async fn whats_app_call_permission(&self, user: &str, business: &str) -> Result<bool, Error> {
            self.ask("whatsAppCallPermission", vec![json!(user), json!(business)]).await
        }
        async fn request_whats_app_call_permission(&self, user: &str, business: &str) -> Result<Done<Nothing>, Error> {
            self.ask("requestWhatsAppCallPermission", vec![json!(user), json!(business)]).await
        }
        async fn control(&self, reference: &str, change: &CallControl) -> Result<Done<Nothing, NotDone>, Error> {
            self.ask("control", vec![json!(reference), json!(change)]).await
        }
        async fn drop_message(&self, drop: &DropRequest) -> Result<CarrierResult, Error> {
            self.ask("drop", vec![json!(drop)]).await
        }
        async fn verification_call(&self, phone: &str, options: Option<&VerificationOptions>) -> Result<VerificationCall, Error> {
            self.ask("verificationCall", with(vec![json!(phone)], options)).await
        }
        async fn port_out_pin(&self, reference: &str) -> Result<OrRefused<String>, Error> {
            self.ask("portOutPin", vec![json!(reference)]).await
        }
        async fn softphone_token(&self, account: &str, user_id: &str, key: &SoftphoneKey) -> Option<Result<SoftphoneToken, Error>> {
            self.maybe("softphoneToken", vec![json!(account), json!(user_id), json!(key)]).await
        }
        async fn call_countries(&self, account: &str, countries: &[String]) -> Option<Result<Done<Nothing>, Error>> {
            self.maybe("callCountries", vec![json!(account), json!(countries)]).await
        }
        async fn sender_name(&self, account: &str, name: Option<&str>, options: &SenderNameOptions) -> Option<Result<CarrierResult, Error>> {
            self.maybe("senderName", vec![json!(account), json!(name), json!(options)]).await
        }
    }
}
