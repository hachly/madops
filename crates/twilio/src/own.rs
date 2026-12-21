// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;

use madops_base::error::Error;
use madops_base::seams::declared::{
    Done,
    platform::{OwnProviderChecked, OwnProviderEvents, OwnProviderVerdict},
};
use madops_base::shared::js::trim;
use madops_base::url::form_urlencoded;
use serde_json::{Map, Value};

use crate::{Twilio, client::Call, paths::number_hooks, store::NumberRow};

impl Twilio {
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
            Err(e) if (400..500).contains(&e.status) => {
                return Ok(Done::refused("Twilio did not accept the account SID and auth token."));
            }
            Err(e) => return Err(e.into()),
        };
        if found["status"] != "active" {
            return Ok(Done::refused(format!("The Twilio account is {}.", found["status"].as_str().unwrap_or("not active"))));
        }
        let numbers_path = format!("/2010-04-01/Accounts/{account}/IncomingPhoneNumbers");
        let mut path = format!("{numbers_path}.json?PageSize=1000");
        let mut listed = Vec::new();
        for _ in 0..20 {
            let mut parts = path.split('?');
            let route = parts.next().unwrap_or_default();
            let query: Map<String, Value> = form_urlencoded::parse(parts.next().unwrap_or_default().as_bytes())
                .map(|(key, value)| (key.into_owned(), Value::String(value.into_owned())))
                .collect();
            let page = self.request(Call::new("GET", route).query(Value::Object(query)).auth(account, token)).await?;
            for n in page["incoming_phone_numbers"].as_array().into_iter().flatten() {
                if let (Some(sid), Some(number)) = (n["sid"].as_str(), n["phone_number"].as_str()) {
                    listed.push((sid.to_owned(), number.to_owned()));
                }
            }
            let Some(next) = page["next_page_uri"].as_str().filter(|p| p.starts_with("/2010-04-01/")) else {
                break;
            };
            path = next.into();
        }
        self.keep_account(account, account).await?;
        self.remember(account);
        let mut numbers = Vec::new();
        for (sid, number) in listed {
            self.request(
                Call::new("POST", format!("{numbers_path}/{sid}.json"))
                    .form(number_hooks(&self.hook_base))
                    .auth(account, token),
            )
            .await?;
            self.keep_number(
                &NumberRow {
                    number: number.clone(),
                    reference: sid.clone(),
                    number_sid: Some(sid),
                    account_sid: account.into(),
                },
                false,
            )
            .await?;
            numbers.push(number);
        }
        Ok(Done::Ok(OwnProviderChecked {
            numbers,
            events: Some(OwnProviderEvents {
                provider: "twilio".into(),
                account: account.into(),
                secret: token.into(),
            }),
            ..Default::default()
        }))
    }
}
