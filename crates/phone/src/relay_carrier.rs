// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::json::{js_number, stringify};
use madops_base::seams::declared::phone::{
    BrandAnswer, BrandAsk, BrandOptions, BundleRequirements, BuyOptions, CampaignJoined, Carrier, CarrierResult, CallControl, CallRequest, DropRequest, LineLookup, NotDone, NumberQuery, OfferedNumber, OnAccount,
    OpenAccountOptions, OpenedAccount, RequirementsQuery, RestoreOptions, ReviewAnswer, ReviewKind, SenderNameOptions, SoftphoneKey, SoftphoneToken, SoleProprietorConfirms, SubmitOptions, UseCase, VerificationCall,
    VerificationOptions,
};
use madops_base::seams::declared::{Done, Nothing, OrRefused};
use madops_base::seams::relay::{RelayConnector, SeamCalls, SeamOptions, relay_seam};
use madops_base::seams::relay::{RelayAnswer, RelayError, Seam, SeamRules, define_seam};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::carrier::{CARRIER_SEAM_METHODS, CARRIER_SEAM_NAME, REFUSING};

pub static CARRIER_SEAM: LazyLock<Seam> = LazyLock::new(|| {
    define_seam(
        CARRIER_SEAM_NAME,
        &CARRIER_SEAM_METHODS,
        SeamRules {
            open: Some(Arc::new(|_method: &str, answer: &RelayAnswer| match answer {
                RelayAnswer::Failed(_) => true,
                RelayAnswer::Ok { value, .. } => value.get("ok") == Some(&Value::Bool(false)) || value.get("status").and_then(Value::as_str) == Some("rejected"),
            })),
            ..SeamRules::default()
        },
    )
});

fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => js_number(n.as_f64().unwrap_or(f64::NAN)),
        Some(Value::Array(items)) => items.iter().map(|item| if item.is_null() { String::new() } else { js_string(Some(item)) }).collect::<Vec<_>>().join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

fn part(value: Option<&Value>) -> Option<String> {
    value.map(|v| if v.is_null() { String::new() } else { js_string(Some(v)) })
}

fn asked(value: Option<&Value>) -> Option<String> {
    value.and_then(|v| v.get("ask")).and_then(Value::as_str).map(str::to_owned)
}

fn keyed(method: &str, parts: Vec<Option<String>>) -> Option<String> {
    let parts: Option<Vec<String>> = parts.into_iter().collect();
    parts.map(|parts| format!("{CARRIER_SEAM_NAME}:{method}:{}", parts.join(":")))
}

fn key_of(method: &str, args: &[Value]) -> Option<String> {
    match method {
        "buy" | "verificationCall" => keyed(method, vec![asked(args.get(1)), Some(js_string(args.first()))]),
        "call" | "drop" => {
            let first = args.first();
            keyed(method, vec![asked(first), part(first.and_then(|a| a.get("from"))), part(first.and_then(|a| a.get("to")))])
        }
        "brand" => keyed(method, vec![asked(args.get(2)), Some(js_string(args.first())), part(args.get(1).and_then(|a| a.get("kind")))]),
        "submit" => {
            let pair = json!([args.get(1).cloned().unwrap_or(Value::Null), args.get(2).cloned().unwrap_or(Value::Null)]);
            let digest = Sha256::digest(stringify(&pair).as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>();
            keyed(method, vec![Some(js_string(args.first())), part(args.get(3).and_then(|a| a.get("id"))), Some(digest[..24].to_owned())])
        }
        _ => None,
    }
}

pub struct RelayCarrier {
    calls: SeamCalls,
}

impl RelayCarrier {
    pub fn new(connector: &Arc<dyn RelayConnector>) -> Self {
        let options = SeamOptions {
            key: Some(Arc::new(|method: &str, args: &[Value]| key_of(method, args))),
            sub_account: Some(Arc::new(|method: &str, args: &[Value]| if method == "openAccount" { Some(js_string(args.first())) } else { None })),
        };
        Self { calls: relay_seam(connector, &CARRIER_SEAM, options) }
    }

    async fn ask<R: DeserializeOwned>(&self, method: &str, args: Vec<Value>) -> Result<R, Error> {
        match self.calls.call_as(method, args).await {
            Ok(value) => Ok(value),
            Err(RelayError::Refusal { reason, .. }) if REFUSING.contains(&method) => serde_json::from_value(json!({ "ok": false, "reason": reason })).map_err(|e| Error::other(e.to_string())),
            Err(error) => Err(error.into()),
        }
    }
}

fn with<T: serde::Serialize>(mut args: Vec<Value>, last: Option<&T>) -> Vec<Value> {
    if let Some(last) = last {
        args.push(json!(last));
    }
    args
}

#[async_trait]
impl Carrier for RelayCarrier {
    fn provider(&self) -> &str {
        "twilio"
    }
    fn sole_proprietor_confirms(&self) -> Option<SoleProprietorConfirms> {
        Some(SoleProprietorConfirms::Reply)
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
        Some(self.ask("joinCampaign", vec![json!(number_ref), json!(campaign_ref)]).await)
    }
    async fn use_cases(&self, brand_ref: &str, options: &OnAccount) -> Option<Result<Option<Vec<UseCase>>, Error>> {
        Some(self.ask("useCases", vec![json!(brand_ref), json!(options)]).await)
    }
    async fn withdraw(&self, kind: ReviewKind, reference: &str, options: &OnAccount) -> Option<Result<Done<Nothing, NotDone>, Error>> {
        Some(self.ask("withdraw", vec![json!(kind), json!(reference), json!(options)]).await)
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
        Some(self.ask("softphoneToken", vec![json!(account), json!(user_id), json!(key)]).await)
    }
    async fn call_countries(&self, account: &str, countries: &[String]) -> Option<Result<Done<Nothing>, Error>> {
        Some(self.ask("callCountries", vec![json!(account), json!(countries)]).await)
    }
    async fn sender_name(&self, account: &str, name: Option<&str>, options: &SenderNameOptions) -> Option<Result<CarrierResult, Error>> {
        Some(self.ask("senderName", vec![json!(account), json!(name), json!(options)]).await)
    }
}
