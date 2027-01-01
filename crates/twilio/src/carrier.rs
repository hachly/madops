// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::{
    error::Error,
    seams::declared::{Done, Nothing, OrRefused, Refused, phone::*},
    shared::js::slice,
};
use serde_json::{Map, Value};

use crate::Twilio;

const NO_WHATS_APP: &str = "WhatsApp calls are not set up with the carrier yet.";

#[async_trait]
impl Carrier for Twilio {
    fn provider(&self) -> &str {
        "twilio"
    }
    fn sole_proprietor_confirms(&self) -> Option<SoleProprietorConfirms> {
        Some(SoleProprietorConfirms::Reply)
    }
    async fn open_account(&self, sub_account_id: &str, options: Option<&OpenAccountOptions>) -> Result<OpenedAccount, Error> {
        Twilio::open_account(self, sub_account_id, options).await
    }
    async fn search(&self, query: &NumberQuery) -> Result<OrRefused<Vec<OfferedNumber>>, Error> {
        Twilio::search(self, query).await
    }
    async fn offered(&self, number: &str) -> Result<Option<OfferedNumber>, Error> {
        Twilio::offered(self, number).await
    }
    async fn buy(&self, number: &str, options: &BuyOptions) -> Result<CarrierResult, Error> {
        Twilio::buy(self, number, options).await
    }
    async fn release(&self, reference: &str) -> Result<(), Error> {
        Twilio::release(self, reference).await
    }
    async fn restore(&self, reference: &str, options: Option<&RestoreOptions>) -> Result<bool, Error> {
        Twilio::restore(self, reference, options).await
    }
    async fn move_to(&self, reference: &str, account: &str) -> Result<CarrierResult, Error> {
        Twilio::move_to(self, reference, account).await
    }
    async fn emergency_address(&self, reference: &str, address: &Value) -> Result<Done<Nothing>, Error> {
        Twilio::emergency_address(self, reference, address).await
    }
    async fn submit(&self, kind: ReviewKind, subject: &str, details: &Map<String, Value>, options: Option<&SubmitOptions>) -> Result<ReviewAnswer, Error> {
        Twilio::submit(self, kind, subject, details, options).await
    }
    async fn join_campaign(&self, number_ref: &str, campaign_ref: &str) -> Option<Result<Done<CampaignJoined>, Error>> {
        Some(Twilio::join_campaign(self, number_ref, campaign_ref).await)
    }
    async fn use_cases(&self, brand_ref: &str, options: &OnAccount) -> Option<Result<Option<Vec<UseCase>>, Error>> {
        Some(Twilio::use_cases(self, brand_ref, options).await)
    }
    async fn withdraw(&self, kind: ReviewKind, reference: &str, options: &OnAccount) -> Option<Result<Done<Nothing, NotDone>, Error>> {
        Some(Twilio::withdraw(self, kind, reference, options).await)
    }
    async fn requirements(&self, query: &RequirementsQuery) -> Result<Option<BundleRequirements>, Error> {
        Twilio::requirements(self, query).await
    }
    async fn confirm(&self, kind: ReviewKind, reference: &str, code: &str) -> Result<bool, Error> {
        Twilio::confirm(self, kind, reference, code).await
    }
    async fn brand(&self, reference: &str, ask: &BrandAsk, options: &BrandOptions) -> Result<BrandAnswer, Error> {
        Twilio::brand(self, reference, ask, options).await
    }
    async fn lookup(&self, phone: &str) -> Result<LineLookup, Error> {
        Twilio::lookup(self, phone).await
    }
    async fn call(&self, call: &CallRequest) -> Result<CarrierResult, Error> {
        Twilio::call(self, call).await
    }
    async fn whats_app_number(&self, _number: &str, _account: &str) -> Result<CarrierResult, Error> {
        Ok(Done::Not(NotDone::new(NO_WHATS_APP)))
    }
    async fn whats_app_call_permission(&self, _user: &str, _business: &str) -> Result<bool, Error> {
        Ok(false)
    }
    async fn request_whats_app_call_permission(&self, _user: &str, _business: &str) -> Result<Done<Nothing>, Error> {
        Ok(Done::refused(NO_WHATS_APP))
    }
    async fn control(&self, reference: &str, change: &CallControl) -> Result<Done<Nothing, NotDone>, Error> {
        Twilio::control(self, reference, change, true).await
    }
    async fn drop_message(&self, drop: &DropRequest) -> Result<CarrierResult, Error> {
        Twilio::drop_message(self, drop).await
    }
    async fn verification_call(&self, phone: &str, options: Option<&VerificationOptions>) -> Result<VerificationCall, Error> {
        Twilio::verification_call(self, phone, options).await
    }
    async fn port_out_pin(&self, reference: &str) -> Result<OrRefused<String>, Error> {
        let held = self.number_by_ref(reference).await?;
        let account = held
            .map(|row| format!(" with the account number {}", slice(&row.account_sid, -8, None)))
            .unwrap_or_default();
        Ok(OrRefused::Refused(Refused {
            reason: format!(
                "Our carrier gives no port-out PIN for a number here. To move it, ask your new carrier to start the port{account}, the business name and address on the number; if they need a PIN (US local numbers), contact support and we get it from the carrier for you."
            ),
        }))
    }
    async fn softphone_token(&self, account: &str, user_id: &str, key: &SoftphoneKey) -> Option<Result<SoftphoneToken, Error>> {
        Some(Twilio::softphone_token(self, account, user_id, key).await)
    }
    async fn call_countries(&self, account: &str, countries: &[String]) -> Option<Result<Done<Nothing>, Error>> {
        Some(Twilio::call_countries(self, account, countries).await)
    }
    async fn sender_name(&self, account: &str, name: Option<&str>, options: &SenderNameOptions) -> Option<Result<CarrierResult, Error>> {
        Some(Twilio::sender_name(self, account, name, options).await)
    }
}
