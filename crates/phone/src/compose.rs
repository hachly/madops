// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::error::Error;
use madops_base::seams::declared::ai::{SIP_HANGUP_ONLY, SipCalls, sip_calls};
use madops_base::seams::declared::phone::{
    BrandAnswer, BrandAsk, BrandOptions, BundleRequirements, BuyOptions, CallControl, CallRequest, CampaignJoined, Carrier, CarrierResult, DropRequest, LineLookup, NotDone, NumberQuery, OfferedNumber, OnAccount,
    OpenAccountOptions, OpenedAccount, RequirementsQuery, RestoreOptions, ReviewAnswer, ReviewKind, SenderNameOptions, SoftphoneKey, SoftphoneToken, SoleProprietorConfirms, SubmitOptions, UseCase, VerificationCall,
    VerificationOptions, WhatsAppCalls, carrier as put_carrier_of, carrier_not_set_up, own_carrier, whats_app_calls,
};
use madops_base::seams::declared::platform::{RelayProvider, relay_link};
use madops_base::seams::declared::{Done, Nothing, OrRefused};
use madops_base::seams::relay::relay_connector_of;
use serde_json::{Map, Value};

use crate::carrier::{OPTIONAL, PhoneCarrier};
use crate::relay_carrier::RelayCarrier;
use crate::telnyx_voice::{TelnyxWrap, Voice};

pub fn carrier(platform: &Platform) -> Result<PhoneCarrier, Error> {
    let seams = &platform.seams;
    if let Some(put) = put_carrier_of(seams) {
        return Ok(PhoneCarrier::new(put, &OPTIONAL));
    }
    let relayed = relay_link(seams).is_some_and(|link| link.uses(RelayProvider::Phone));
    let (inner, optional): (Arc<dyn Carrier>, &[&str]) = if relayed {
        (Arc::new(RelayCarrier::new(&relay_connector_of(seams)?)), &OPTIONAL)
    } else {
        match own_carrier(seams) {
            Some(own) => (own, &OPTIONAL),
            None => (carrier_not_set_up("twilio"), &[]),
        }
    };
    let inner: Arc<dyn Carrier> = Arc::new(TelnyxWrap { inner, voice: Voice::new(platform) });
    let composed = Composed { inner, whats_app: whats_app_calls(seams), sip: sip_calls(seams) };
    Ok(PhoneCarrier::new(Arc::new(composed), optional))
}

struct Composed {
    inner: Arc<dyn Carrier>,
    whats_app: Option<Arc<dyn WhatsAppCalls>>,
    sip: Option<Arc<dyn SipCalls>>,
}

#[async_trait]
impl Carrier for Composed {
    fn provider(&self) -> &str {
        self.inner.provider()
    }
    fn sole_proprietor_confirms(&self) -> Option<SoleProprietorConfirms> {
        self.inner.sole_proprietor_confirms()
    }
    async fn open_account(&self, sub_account_id: &str, options: Option<&OpenAccountOptions>) -> Result<OpenedAccount, Error> {
        self.inner.open_account(sub_account_id, options).await
    }
    async fn search(&self, query: &NumberQuery) -> Result<OrRefused<Vec<OfferedNumber>>, Error> {
        self.inner.search(query).await
    }
    async fn offered(&self, number: &str) -> Result<Option<OfferedNumber>, Error> {
        self.inner.offered(number).await
    }
    async fn buy(&self, number: &str, options: &BuyOptions) -> Result<CarrierResult, Error> {
        self.inner.buy(number, options).await
    }
    async fn release(&self, reference: &str) -> Result<(), Error> {
        self.inner.release(reference).await
    }
    async fn restore(&self, reference: &str, options: Option<&RestoreOptions>) -> Result<bool, Error> {
        self.inner.restore(reference, options).await
    }
    async fn move_to(&self, reference: &str, account: &str) -> Result<CarrierResult, Error> {
        self.inner.move_to(reference, account).await
    }
    async fn emergency_address(&self, reference: &str, address: &Value) -> Result<Done<Nothing>, Error> {
        self.inner.emergency_address(reference, address).await
    }
    async fn submit(&self, kind: ReviewKind, subject: &str, details: &Map<String, Value>, options: Option<&SubmitOptions>) -> Result<ReviewAnswer, Error> {
        self.inner.submit(kind, subject, details, options).await
    }
    async fn join_campaign(&self, number_ref: &str, campaign_ref: &str) -> Option<Result<Done<CampaignJoined>, Error>> {
        self.inner.join_campaign(number_ref, campaign_ref).await
    }
    async fn use_cases(&self, brand_ref: &str, options: &OnAccount) -> Option<Result<Option<Vec<UseCase>>, Error>> {
        self.inner.use_cases(brand_ref, options).await
    }
    async fn withdraw(&self, kind: ReviewKind, reference: &str, options: &OnAccount) -> Option<Result<Done<Nothing, NotDone>, Error>> {
        self.inner.withdraw(kind, reference, options).await
    }
    async fn requirements(&self, query: &RequirementsQuery) -> Result<Option<BundleRequirements>, Error> {
        self.inner.requirements(query).await
    }
    async fn confirm(&self, kind: ReviewKind, reference: &str, code: &str) -> Result<bool, Error> {
        self.inner.confirm(kind, reference, code).await
    }
    async fn brand(&self, reference: &str, ask: &BrandAsk, options: &BrandOptions) -> Result<BrandAnswer, Error> {
        self.inner.brand(reference, ask, options).await
    }
    async fn lookup(&self, phone: &str) -> Result<LineLookup, Error> {
        self.inner.lookup(phone).await
    }
    async fn call(&self, call: &CallRequest) -> Result<CarrierResult, Error> {
        self.inner.call(call).await
    }
    async fn whats_app_number(&self, number: &str, account: &str) -> Result<CarrierResult, Error> {
        self.inner.whats_app_number(number, account).await
    }
    async fn whats_app_call_permission(&self, user: &str, business: &str) -> Result<bool, Error> {
        match &self.whats_app {
            Some(calls) => calls.permission(user, business).await,
            None => self.inner.whats_app_call_permission(user, business).await,
        }
    }
    async fn request_whats_app_call_permission(&self, user: &str, business: &str) -> Result<Done<Nothing>, Error> {
        match &self.whats_app {
            Some(calls) => calls.request(user, business).await,
            None => self.inner.request_whats_app_call_permission(user, business).await,
        }
    }
    async fn control(&self, reference: &str, change: &CallControl) -> Result<Done<Nothing, NotDone>, Error> {
        if !reference.starts_with("sip:") {
            return self.inner.control(reference, change).await;
        }
        if matches!(change, CallControl::Hangup)
            && let Some(sip) = &self.sip
            && sip.hangup(reference).await?
        {
            return Ok(Done::Ok(Nothing {}));
        }
        Ok(Done::Not(NotDone::new(SIP_HANGUP_ONLY)))
    }
    async fn drop_message(&self, drop: &DropRequest) -> Result<CarrierResult, Error> {
        self.inner.drop_message(drop).await
    }
    async fn verification_call(&self, phone: &str, options: Option<&VerificationOptions>) -> Result<VerificationCall, Error> {
        self.inner.verification_call(phone, options).await
    }
    async fn port_out_pin(&self, reference: &str) -> Result<OrRefused<String>, Error> {
        self.inner.port_out_pin(reference).await
    }
    async fn softphone_token(&self, account: &str, user_id: &str, key: &SoftphoneKey) -> Option<Result<SoftphoneToken, Error>> {
        self.inner.softphone_token(account, user_id, key).await
    }
    async fn call_countries(&self, account: &str, countries: &[String]) -> Option<Result<Done<Nothing>, Error>> {
        self.inner.call_countries(account, countries).await
    }
    async fn sender_name(&self, account: &str, name: Option<&str>, options: &SenderNameOptions) -> Option<Result<CarrierResult, Error>> {
        self.inner.sender_name(account, name, options).await
    }
}
