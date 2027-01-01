// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use futures::{StreamExt, TryStreamExt, stream};
use madops_base::error::Error;
use madops_base::seams::declared::{
    Done,
    platform::{CarrierNumber, Goes, OwnProviderChecked, OwnProviderEvents, OwnProviderVerdict, own_provider_silent, says_nothing_of_keys},
};
use madops_base::shared::js::trim;
use madops_base::url::{Url, form_urlencoded};
use serde_json::{Map, Value, json};

use crate::{
    Twilio,
    client::{Call, TwilioError},
    paths::{TEXTS_PATH, VOICE_PATH, number_hooks},
    store::NumberRow,
};

fn set(number: &Value, key: &str) -> bool {
    number[key].as_str().is_some_and(|v| !v.is_empty())
}

fn goes(url: &Value, ours: &str) -> Goes {
    let url = url.as_str().unwrap_or_default();
    if url.split(['#', '?']).next() == Some(ours) {
        return Goes::Here;
    }
    let host = url.split_once("://").map_or(url, |(_, rest)| rest).split(['/', '?', '#']).next().unwrap_or_default();
    if matches!(host, "" | "demo.twilio.com") { Goes::Nowhere } else { Goes::To(host.to_owned()) }
}

struct Answering {
    service: String,
    url: Value,
    numbers: Vec<String>,
}

type Held = (String, String, Value);

impl Twilio {
    async fn messaging_list(&self, path: &str, key: &str, account: &str, token: &str) -> Result<Vec<Value>, TwilioError> {
        let mut all = Vec::new();
        let mut path = format!("{path}?PageSize=1000");
        loop {
            let page = self.request(Call::new("GET", path).host("messaging").auth(account, token)).await?;
            all.extend(page[key].as_array().into_iter().flatten().cloned());
            let Some(next) = page["meta"]["next_page_url"].as_str().and_then(|next| Url::parse(next).ok()) else { return Ok(all) };
            path = format!("{}?{}", next.path(), next.query().unwrap_or_default());
        }
    }

    async fn answered(&self, account: &str, token: &str) -> Result<HashMap<String, Arc<Answering>>, TwilioError> {
        let services = self.messaging_list("/v1/Services", "services", account, token).await?;
        let answering: Vec<(String, Value)> =
            services.iter().filter(|s| s["use_inbound_webhook_on_number"] != true).filter_map(|s| Some((s["sid"].as_str()?.to_owned(), s["inbound_request_url"].clone()))).collect();
        let found: Vec<Arc<Answering>> = stream::iter(answering)
            .map(|(service, url)| async move {
                let held = self.messaging_list(&format!("/v1/Services/{service}/PhoneNumbers"), "phone_numbers", account, token).await?;
                let numbers = held.iter().filter_map(|n| n["phone_number"].as_str().map(str::to_owned)).collect();
                Ok::<_, TwilioError>(Arc::new(Answering { service, url, numbers }))
            })
            .buffer_unordered(8)
            .try_collect()
            .await?;
        Ok(found.iter().flat_map(|a| a.numbers.iter().map(|n| (n.clone(), a.clone()))).collect())
    }

    fn carrier_number(&self, (_, number, n): &Held, held: &[Held], answered: &HashMap<String, Arc<Answering>>) -> CarrierNumber {
        let can = |ability: &str| n["capabilities"][ability] != false;
        let calls = if set(n, "trunk_sid") {
            Goes::To("a SIP trunk at Twilio".into())
        } else if set(n, "voice_application_sid") {
            Goes::To("a TwiML app at Twilio".into())
        } else {
            goes(&n["voice_url"], &format!("{}{VOICE_PATH}", self.hook_base))
        };
        let answering = answered.get(number);
        let texts = if answering.is_none() && set(n, "sms_application_sid") {
            Goes::To("a TwiML app at Twilio".into())
        } else {
            goes(answering.map_or(&n["sms_url"], |a| &a.url), &format!("{}{TEXTS_PATH}", self.hook_base))
        };
        let moves = answering.filter(|_| texts != Goes::Here).map_or_else(Vec::new, |a| {
            let stays = |other: &str| held.iter().any(|(_, m, n)| m == other && !set(n, "sms_application_sid") && n["sms_url"] == a.url);
            a.numbers.iter().filter(|other| *other != number && !stays(other)).cloned().collect()
        });
        CarrierNumber {
            number: number.to_owned(),
            calls: can("voice").then_some(calls),
            texts: can("sms").then_some(texts),
            moves,
        }
    }

    async fn held_by(&self, account: &str, token: &str) -> Result<Vec<Held>, TwilioError> {
        let mut path = format!("/2010-04-01/Accounts/{account}/IncomingPhoneNumbers.json?PageSize=1000");
        let mut held = Vec::new();
        for _ in 0..20 {
            let mut parts = path.split('?');
            let route = parts.next().unwrap_or_default();
            let query: Map<String, Value> = form_urlencoded::parse(parts.next().unwrap_or_default().as_bytes())
                .map(|(key, value)| (key.into_owned(), Value::String(value.into_owned())))
                .collect();
            let page = self.request(Call::new("GET", route).query(Value::Object(query)).auth(account, token)).await?;
            for n in page["incoming_phone_numbers"].as_array().into_iter().flatten() {
                if let (Some(sid), Some(number)) = (n["sid"].as_str(), n["phone_number"].as_str()) {
                    held.push((sid.to_owned(), number.to_owned(), n.clone()));
                }
            }
            let Some(next) = page["next_page_uri"].as_str().filter(|p| p.starts_with("/2010-04-01/")) else {
                break;
            };
            path = next.into();
        }
        Ok(held)
    }

    pub(crate) async fn point_own_numbers(&self, keys: &BTreeMap<String, String>, numbers: &[String]) -> Result<(), Error> {
        let read = |key: &str| keys.get(key).map(|s| trim(s)).unwrap_or_default();
        let (account, token) = (read("accountSid"), read("authToken"));
        self.keep_account(account, account).await?;
        self.remember(account);
        let mut answering = BTreeSet::new();
        if !numbers.is_empty() {
            let answered = self.answered(account, token).await?;
            let here = format!("{}{TEXTS_PATH}", self.hook_base);
            answering.extend(numbers.iter().filter_map(|number| answered.get(number)).filter(|a| goes(&a.url, &here) != Goes::Here).map(|a| a.service.clone()));
        }
        for (sid, number, n) in self.held_by(account, token).await?.into_iter().filter(|(_, number, _)| numbers.contains(number)) {
            let mut hooks = number_hooks(&self.hook_base);
            for (is, name) in [("sms_application_sid", "SmsApplicationSid"), ("voice_application_sid", "VoiceApplicationSid"), ("trunk_sid", "TrunkSid")] {
                if set(&n, is) {
                    hooks[name] = json!("");
                }
            }
            self.request(
                Call::new("POST", format!("/2010-04-01/Accounts/{account}/IncomingPhoneNumbers/{sid}.json"))
                    .form(hooks)
                    .auth(account, token),
            )
            .await?;
            self.keep_number(
                &NumberRow {
                    number,
                    reference: sid.clone(),
                    number_sid: Some(sid),
                    account_sid: account.into(),
                },
                false,
            )
            .await?;
        }
        for service in answering {
            self.request(Call::new("POST", format!("/v1/Services/{service}")).host("messaging").form(json!({"UseInboundWebhookOnNumber":true})).auth(account, token)).await?;
        }
        Ok(())
    }

    pub(crate) async fn own_account(&self, keys: &BTreeMap<String, String>) -> Result<OwnProviderVerdict, Error> {
        let read = |key: &str| keys.get(key).map(|s| trim(s)).unwrap_or_default();
        let account = read("accountSid");
        let token = read("authToken");
        if !account
            .strip_prefix("AC")
            .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        {
            return Ok(Done::refused("The account SID is not a Twilio account SID (AC followed by 32 hex digits)."));
        }
        let parent = self.stored_parent(account).await?;
        if self.parents().contains(&account) || parent.as_deref().is_some_and(|p| p != account) {
            return Ok(Done::refused("That account is not one of yours."));
        }
        let found = match self.request(Call::new("GET", format!("/2010-04-01/Accounts/{account}.json")).auth(account, token)).await {
            Ok(found) => found,
            Err(e) if e.status == 0 || says_nothing_of_keys(e.status) => return Err(own_provider_silent("Twilio")),
            Err(e) if (400..500).contains(&e.status) => {
                return Ok(Done::refused("Twilio did not accept the account SID and auth token."));
            }
            Err(e) => return Err(e.into()),
        };
        if found["status"] != "active" {
            return Ok(Done::refused(format!("The Twilio account is {}.", found["status"].as_str().unwrap_or("not active"))));
        }
        let (held, answered) = (self.held_by(account, token).await?, self.answered(account, token).await?);
        Ok(Done::Ok(OwnProviderChecked {
            held: held.iter().map(|n| self.carrier_number(n, &held, &answered)).collect(),
            events: Some(OwnProviderEvents {
                provider: "twilio".into(),
                account: account.into(),
                secret: token.into(),
            }),
            ..Default::default()
        }))
    }
}
