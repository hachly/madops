// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::time::Duration;

use madops_base::error::Error;
use madops_base::front::log::report_error;
use madops_base::js::encode_uri_component;
use madops_base::json::stringify;
use madops_base::seams::declared::{
    Done, Nothing, OrRefused, Refused,
    phone::{
        Ability, BuyOptions, CarrierGroup, CarrierRef, CarrierResult, LineLookup, LineType, NotDone, NumberQuery, NumberType, OfferedNumber, OpenAccountOptions, OpenedAccount,
        RestoreOptions, month_price,
    },
};
use madops_base::shared::{display_phone, js::trim, normalise_phone, phone_calling_code, phone_country};
use madops_base::url::Url;
use serde_json::{Value, json};
use tokio::time::sleep;

use crate::{
    Twilio,
    client::{Call, TwilioError, carrier_words},
    messages::E164,
    paths::number_hooks,
    store::NumberRow,
};

const SUBACCOUNT_NAME: &str = "mados ";
const NOT_HELD: &str = "The carrier does not hold this number for us.";
const HOOK_FIELDS: [(&str, &str, &str); 3] = [
    ("sms_url", "SmsUrl", "SmsMethod"),
    ("voice_url", "VoiceUrl", "VoiceMethod"),
    ("status_callback", "StatusCallback", "StatusCallbackMethod"),
];

fn offer(found: &Value, kind: NumberType) -> Option<OfferedNumber> {
    let number = found["phone_number"].as_str()?;
    let caps = &found["capabilities"];
    let mut abilities = Vec::new();
    if caps["SMS"] == true || caps["sms"] == true {
        abilities.push(Ability::Sms)
    }
    if caps["MMS"] == true || caps["mms"] == true {
        abilities.push(Ability::Mms)
    }
    if caps["voice"] == true {
        abilities.push(Ability::Voice)
    }
    let country = found["iso_country"].as_str().map(str::to_owned).or_else(|| phone_country(number)).unwrap_or_default();
    let text = |v: &Value| v.as_str().map(trim).filter(|s| !s.is_empty()).map(str::to_owned);
    Some(OfferedNumber {
        number: number.into(),
        country,
        number_type: kind,
        abilities,
        region: text(&found["region"]),
        locality: Some(text(&found["locality"])),
        monthly_price_micros: month_price(kind) as f64,
    })
}

fn carrier_ref(reference: &str) -> CarrierResult {
    Done::Ok(CarrierRef { reference: reference.into() })
}

fn refused(error: &TwilioError) -> CarrierResult {
    Done::Not(NotDone::new(carrier_words(error, None)))
}

impl Twilio {
    async fn priced(&self, mut offered: OfferedNumber) -> Result<OfferedNumber, Error> {
        if let Some(price) = self.price_now(offered.number_type.as_str(), &offered.country).await? {
            offered.monthly_price_micros = price as f64;
        }
        Ok(offered)
    }

    async fn available(&self, country: &str, kind: NumberType, query: Value) -> Result<Vec<OfferedNumber>, TwilioError> {
        let resource = match kind {
            NumberType::Local => "Local",
            NumberType::Mobile => "Mobile",
            NumberType::TollFree => "TollFree",
        };
        let path = format!("/2010-04-01/Accounts/{}/AvailablePhoneNumbers/{country}/{resource}.json", self.settings.account_sid);
        let page = match self.request(Call::new("GET", path).query(query)).await {
            Err(e) if e.status == 404 => return Ok(vec![]),
            other => other?,
        };
        let mut out = Vec::new();
        for found in page["available_phone_numbers"].as_array().into_iter().flatten() {
            if let Some(item) = offer(found, kind) {
                out.push(self.priced(item).await?)
            }
        }
        Ok(out)
    }

    pub(crate) async fn search(&self, query: &NumberQuery) -> Result<OrRefused<Vec<OfferedNumber>>, Error> {
        let kind = query.number_type.unwrap_or(NumberType::Local);
        let wants = query.abilities.as_deref().unwrap_or_default();
        let fields = json!({
            "AreaCode":query.area_code,"InLocality":query.locality,"Contains":query.contains,
            "SmsEnabled":wants.contains(&Ability::Sms).then_some(true),
            "MmsEnabled":wants.contains(&Ability::Mms).then_some(true),
            "VoiceEnabled":wants.contains(&Ability::Voice).then_some(true),
            "PageSize":query.limit.clamp(1.,1000.),
        });
        match self.available(&query.country, kind, fields).await {
            Ok(offers) => Ok(OrRefused::Given(offers)),
            Err(e) if e.status == 400 => Ok(OrRefused::Refused(Refused { reason: e.message })),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) async fn offered(&self, number: &str) -> Result<Option<OfferedNumber>, Error> {
        let Some(country) = phone_country(number) else {
            return Ok(None);
        };
        let Some(code) = phone_calling_code(number) else {
            return Ok(None);
        };
        let Some(national) = number.strip_prefix('+').and_then(|n| n.strip_prefix(&code)) else {
            return Ok(None);
        };
        let parsed = normalise_phone(number, None).unwrap_or_else(|| display_phone(number, None).chars().filter(|c| *c == '+' || c.is_ascii_digit()).collect());
        if parsed != number {
            return Ok(None);
        }
        let toll_free = number
            .strip_prefix("+18")
            .and_then(|s| s.get(..2))
            .is_some_and(|s| matches!(s, "00" | "33" | "44" | "55" | "66" | "77" | "88"));
        let types: &[NumberType] = if toll_free {
            &[NumberType::TollFree]
        } else if matches!(country.as_str(), "US" | "CA") {
            &[NumberType::Local]
        } else {
            &[NumberType::Local, NumberType::Mobile]
        };
        for &kind in types {
            let found = self.available(&country, kind, json!({"Contains":national,"PageSize":20})).await?;
            if let Some(n) = found.into_iter().find(|n| n.number == number) {
                return Ok(Some(n));
            }
        }
        let Some(NumberRow {
            number_sid: Some(sid),
            account_sid,
            ..
        }) = self.number(number).await?
        else {
            return Ok(None);
        };
        let path = format!("/2010-04-01/Accounts/{account_sid}/IncomingPhoneNumbers/{sid}.json");
        let mut mine = match self.request(Call::new("GET", path)).await {
            Ok(Value::Null) => return Ok(None),
            Ok(value @ Value::Object(_)) => value,
            Ok(_) => json!({}),
            Err(e) if e.status == 404 => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        mine["phone_number"] = json!(number);
        mine["iso_country"] = json!(country);
        match offer(&mine, types[0]) {
            Some(offered) => Ok(Some(self.priced(offered).await?)),
            None => Ok(None),
        }
    }

    async fn purchase(&self, number: &str, account: &str, bundle_ref: Option<&str>) -> Result<(String, bool), TwilioError> {
        let path = format!("/2010-04-01/Accounts/{account}/IncomingPhoneNumbers");
        let held = self.request(Call::new("GET", format!("{path}.json")).query(json!({"PhoneNumber":number}))).await?;
        let mine = held["incoming_phone_numbers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|n| n["phone_number"] == number)
            .find_map(|n| n["sid"].as_str());
        let hooks = number_hooks(&self.hook_base);
        if let Some(sid) = mine {
            self.request(Call::new("POST", format!("{path}/{sid}.json")).form(hooks)).await?;
            return Ok((sid.into(), false));
        }
        let mut form = json!({"PhoneNumber":number});
        if let Value::Object(hooks) = hooks {
            form.as_object_mut().unwrap().extend(hooks);
        }
        if let Some(reference) = bundle_ref {
            form["BundleSid"] = json!(reference);
            form["AddressSid"] = json!(self.bundle_address(reference).await?);
        }
        let made = self.request(Call::new("POST", format!("{path}.json")).form(form)).await?;
        let sid = made["sid"]
            .as_str()
            .ok_or_else(|| TwilioError::new(502, "The carrier did not say which number it sold.", None))?;
        Ok((sid.into(), true))
    }

    pub(crate) async fn buy(&self, number: &str, options: &BuyOptions) -> Result<CarrierResult, Error> {
        let (sid, bought) = match self.purchase(number, &options.account, options.bundle_ref.as_deref()).await {
            Ok(found) => found,
            Err(e) => return Ok(refused(&e)),
        };
        let reference = match self.number(number).await? {
            Some(row) if row.account_sid == options.account && row.number_sid.as_deref() == Some(&sid) => row.reference,
            _ => sid.clone(),
        };
        self.keep_number(
            &NumberRow {
                number: number.into(),
                reference: reference.clone(),
                number_sid: Some(sid),
                account_sid: options.account.clone(),
            },
            bought,
        )
        .await?;
        Ok(carrier_ref(&reference))
    }

    async fn release_number(&self, path: &str) -> Result<(), TwilioError> {
        let mine = self.request(Call::new("GET", path)).await?;
        if mine["emergency_address_sid"].as_str().is_some_and(|s| !s.is_empty()) {
            self.request(Call::new("POST", path).form(json!({"EmergencyAddressSid":""}))).await?;
        }
        self.request(Call::new("DELETE", path)).await?;
        Ok(())
    }

    pub(crate) async fn release(&self, reference: &str) -> Result<(), Error> {
        let Some(mut held) = self.number_by_ref(reference).await? else {
            return Ok(());
        };
        let Some(sid) = held.number_sid.take() else {
            return Ok(());
        };
        let path = format!("/2010-04-01/Accounts/{}/IncomingPhoneNumbers/{sid}.json", held.account_sid);
        if let Err(e) = self.release_number(&path).await
            && e.status != 404
        {
            return Err(e.into());
        }
        self.keep_number(&held, false).await
    }

    pub(crate) async fn restore(&self, reference: &str, options: Option<&RestoreOptions>) -> Result<bool, Error> {
        let Some(mut held) = self.number_by_ref(reference).await? else {
            return Ok(false);
        };
        if held.number_sid.is_some() {
            return Ok(true);
        }
        let bundle = options.and_then(|o| o.bundle_ref.as_deref());
        match self.purchase(&held.number, &held.account_sid, bundle).await {
            Ok((sid, _)) => held.number_sid = Some(sid),
            Err(e) if (1..500).contains(&e.status) => return Ok(false),
            Err(e) => return Err(e.into()),
        }
        self.keep_number(&held, false).await?;
        Ok(true)
    }

    pub(crate) async fn move_to(&self, reference: &str, account: &str) -> Result<CarrierResult, Error> {
        let Some(mut held) = self.number_by_ref(reference).await?.filter(|h| h.number_sid.is_some()) else {
            return Ok(Done::Not(NotDone::new(NOT_HELD)));
        };
        if held.account_sid == account {
            return Ok(carrier_ref(reference));
        }
        if self.parent_of(&held.account_sid).await? != self.parent_of(account).await? {
            return Ok(Done::Not(NotDone::new(
                "The number is under another of our carrier parent accounts than that Sub-account's, and the carrier moves numbers only within one.",
            )));
        }
        let path = format!(
            "/2010-04-01/Accounts/{}/IncomingPhoneNumbers/{}.json",
            held.account_sid,
            held.number_sid.as_deref().unwrap_or_default()
        );
        if let Err(e) = self.request(Call::new("POST", path).form(json!({"AccountSid":account}))).await {
            return Ok(refused(&e));
        }
        held.account_sid = account.into();
        self.keep_number(&held, false).await?;
        Ok(carrier_ref(reference))
    }

    pub(crate) async fn emergency_address(&self, reference: &str, address: &Value) -> Result<Done<Nothing>, Error> {
        let Some(NumberRow {
            account_sid,
            number_sid: Some(sid),
            ..
        }) = self.number_by_ref(reference).await?
        else {
            return Ok(Done::refused(NOT_HELD));
        };
        let (Some(lines), Some(city), Some(country)) = (address["lines"].as_array(), address["city"].as_str(), address["country"].as_str()) else {
            return Ok(Done::refused("The address needs its street, city and country."));
        };
        let secondary = lines
            .iter()
            .skip(1)
            .map(|line| if line.is_null() { String::new() } else { madops_base::z::value_string(line) })
            .collect::<Vec<_>>()
            .join(", ");
        let field = |v: &Value| if v.is_null() { json!("") } else { v.clone() };
        let form = json!({
            "CustomerName":address["name"].as_str().filter(|s|!s.is_empty()).unwrap_or("Business location"),
            "Street":field(&address["lines"][0]),
            "StreetSecondary":(!secondary.is_empty()).then_some(secondary),
            "City":city,"Region":field(&address["region"]),
            "PostalCode":field(&address["postalCode"]),
            "IsoCountry":country,"EmergencyEnabled":true,"AutoCorrectAddress":false,
        });
        let prefix = format!("/2010-04-01/Accounts/{account_sid}");
        let saved = match self.request(Call::new("POST", format!("{prefix}/Addresses.json")).form(form)).await {
            Ok(saved) => saved,
            Err(e) => return Ok(Done::refused(carrier_words(&e, None))),
        };
        let Some(address_sid) = saved["sid"].as_str() else {
            return Ok(Done::refused("The carrier did not keep the address."));
        };
        let path = format!("{prefix}/IncomingPhoneNumbers/{sid}.json");
        Ok(match self.request(Call::new("POST", path).form(json!({"EmergencyAddressSid":address_sid}))).await {
            Ok(_) => Done::Ok(Nothing {}),
            Err(e) => Done::refused(carrier_words(&e, None)),
        })
    }

    pub(crate) async fn lookup(&self, phone: &str) -> Result<LineLookup, Error> {
        let invalid = LineLookup {
            line_type: LineType::Invalid,
            carrier: None,
        };
        if !E164.is_match(phone) {
            return Ok(invalid);
        }
        let found = self
            .request(
                Call::new("GET", format!("/v2/PhoneNumbers/{}", encode_uri_component(phone)))
                    .host("lookups")
                    .query(json!({"Fields":"line_type_intelligence"})),
            )
            .await?;
        if found["valid"] == false {
            return Ok(invalid);
        }
        let intel = &found["line_type_intelligence"];
        let line_type = match intel["type"].as_str() {
            Some("mobile") => LineType::Mobile,
            Some("landline") => LineType::Landline,
            Some("fixedVoip" | "nonFixedVoip") => LineType::Voip,
            _ => LineType::Unknown,
        };
        Ok(LineLookup {
            line_type,
            carrier: intel["carrier_name"].as_str().map(str::to_owned),
        })
    }

    async fn unwritten_again(&self, ask: impl Fn() -> Call) -> Result<Value, TwilioError> {
        for wait in [2, 5] {
            match self.request(ask()).await {
                Err(e) if e.not_written => sleep(Duration::from_secs(wait)).await,
                result => return result,
            }
        }
        self.request(ask()).await
    }

    async fn inherit_dialing(&self, account: &str, token: &str) -> Result<(), TwilioError> {
        self.unwritten_again(|| {
            Call::new("POST", "/v1/Settings")
                .host("voice")
                .form(json!({"DialingPermissionsInheritance":true}))
                .auth(account, token)
        })
        .await?;
        Ok(())
    }

    async fn rehook(&self, account: &str, under: &str) -> Result<(), TwilioError> {
        let ours = format!("{}/", self.hook_base);
        let hooks = number_hooks(&self.hook_base);
        let base = format!("/2010-04-01/Accounts/{account}/IncomingPhoneNumbers");
        let mut path = format!("{base}.json?PageSize=1000");
        loop {
            let page = self.unwritten_again(|| Call::new("GET", &path).parent(under)).await?;
            for n in page["incoming_phone_numbers"].as_array().into_iter().flatten() {
                let Some(sid) = n["sid"].as_str() else {
                    continue;
                };
                let mut form = json!({});
                for (field, url, method) in HOOK_FIELDS {
                    if let Some(now) = n[field].as_str()
                        && now.starts_with(&ours)
                        && hooks[url] != now
                    {
                        form[url] = hooks[url].clone();
                        form[method] = hooks[method].clone();
                    }
                }
                if form.as_object().is_some_and(|o| !o.is_empty()) {
                    self.request(Call::new("POST", format!("{base}/{sid}.json")).form(form).parent(under)).await?;
                }
            }
            let Some(next) = page["next_page_uri"].as_str() else {
                break;
            };
            path = next.into();
        }
        Ok(())
    }

    pub(crate) async fn inherit_dialing_all(&self) -> Result<(), Error> {
        let own = self.own_countries().await?;
        for parent in self.parents() {
            let mut path = "/2010-04-01/Accounts.json?Status=active&PageSize=1000".to_owned();
            loop {
                let page = self.unwritten_again(|| Call::new("GET", &path).parent(parent)).await?;
                for a in page["accounts"].as_array().into_iter().flatten() {
                    let (Some(sid), Some(name), Some(token)) = (a["sid"].as_str(), a["friendly_name"].as_str(), a["auth_token"].as_str()) else {
                        continue;
                    };
                    if sid == parent || !name.starts_with(SUBACCOUNT_NAME) || token.is_empty() || self.stored_parent(sid).await?.as_deref() != Some(parent) {
                        continue;
                    }
                    if !own.contains(sid)
                        && let Err(e) = self.inherit_dialing(sid, token).await
                    {
                        report_error("twilio", &e.message)
                    }
                    if let Err(e) = self.rehook(sid, parent).await {
                        report_error("twilio", &e.message)
                    }
                }
                let Some(next) = page["next_page_uri"].as_str() else {
                    break;
                };
                path = next.into();
            }
        }
        Ok(())
    }

    async fn set_countries(&self, account: &str, token: &str, under: &str, countries: &[String]) -> Result<Done<Nothing>, TwilioError> {
        if countries.is_empty() {
            self.inherit_dialing(account, token).await?;
            self.keep_own_countries(account, under, false).await?;
            return Ok(Done::Ok(Nothing {}));
        }
        let mut listed = Vec::new();
        let mut on: HashSet<String> = countries.iter().cloned().collect();
        let mut path = "/v1/DialingPermissions/Countries?PageSize=1000".to_owned();
        loop {
            let page = self.request(Call::new("GET", path).host("voice").parent(under)).await?;
            for c in page["content"].as_array().into_iter().flatten() {
                let Some(iso) = c["iso_code"].as_str() else {
                    continue;
                };
                listed.push(iso.to_owned());
                if c["low_risk_numbers_enabled"] == true {
                    on.insert(iso.to_owned());
                }
            }
            let Some(next) = page["meta"]["next_page_url"].as_str().filter(|v| !v.is_empty()) else {
                break;
            };
            let url = Url::parse(next).map_err(|_| Error::other("Invalid URL"))?;
            path = url.path().to_owned();
            if let Some(query) = url.query().filter(|q| !q.is_empty()) {
                path.push('?');
                path.push_str(query);
            }
        }
        let unknown = countries.iter().filter(|iso| !listed.contains(iso)).map(String::as_str).collect::<Vec<_>>();
        if !unknown.is_empty() {
            return Ok(Done::refused(format!("The carrier calls no country {}.", unknown.join(", "))));
        }
        let post = |path: &str| Call::new("POST", path).host("voice").auth(account, token);
        self.request(post("/v1/Settings").form(json!({"DialingPermissionsInheritance":false}))).await?;
        self.keep_own_countries(account, under, true).await?;
        for chunk in listed.chunks(50) {
            let batch = Value::Array(
                chunk
                    .iter()
                    .map(|iso| {
                        json!({
                            "iso_code":iso,"low_risk_numbers_enabled":on.contains(iso).to_string(),
                            "high_risk_special_numbers_enabled":"false","high_risk_tollfraud_numbers_enabled":"false"
                        })
                    })
                    .collect(),
            );
            self.request(post("/v1/DialingPermissions/BulkCountryUpdates").form(json!({"UpdateRequest":stringify(&batch)})))
                .await?;
        }
        Ok(Done::Ok(Nothing {}))
    }

    pub(crate) async fn call_countries(&self, account: &str, countries: &[String]) -> Result<Done<Nothing>, Error> {
        let connection = self.find_connection(account).await?;
        let Some(token) = connection.as_ref().and_then(|c| c.secrets.first()) else {
            return Ok(Done::refused("The carrier account has no credentials to sign in with."));
        };
        let under = self.parent_of(account).await?;
        match self.set_countries(account, token, &under, countries).await {
            Ok(result) => Ok(result),
            Err(e) if (1..500).contains(&e.status) => Ok(Done::refused(e.message)),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) async fn open_account(&self, sub_account_id: &str, options: Option<&OpenAccountOptions>) -> Result<OpenedAccount, Error> {
        let name = format!("{SUBACCOUNT_NAME}{sub_account_id}");
        let path = "/2010-04-01/Accounts.json";
        let mut open = None;
        for parent in self.parents() {
            let found = self
                .request(Call::new("GET", path).query(json!({"FriendlyName":name,"Status":"active"})).parent(parent))
                .await?;
            if let Some(a) = found["accounts"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|a| a["sid"].is_string() && a["auth_token"].is_string() && a["sid"] != parent)
            {
                open = Some((parent.to_owned(), a.clone()));
                break;
            }
        }
        let (under, account) = if let Some(existing) = open {
            existing
        } else {
            let under = if let Some(beside) = options.and_then(|o| o.beside.as_deref()) {
                self.parent_of(beside).await?
            } else if options.and_then(|o| o.group) == Some(CarrierGroup::Light)
                && let Some(light) = &self.settings.light
            {
                light.account_sid.clone()
            } else {
                self.settings.account_sid.clone()
            };
            let made = self.request(Call::new("POST", path).form(json!({"FriendlyName":name})).parent(&under)).await?;
            (under, made)
        };
        let (Some(sid), Some(token)) = (account["sid"].as_str(), account["auth_token"].as_str()) else {
            return Err(Error::other("The carrier did not open an account."));
        };
        if token.is_empty() {
            return Err(Error::other(format!(
                "Twilio withheld the auth token of subaccount {sid}: sign in with the parent account's auth token (TWILIO_AUTH_TOKEN), not an API key."
            )));
        }
        self.keep_account(sid, &under).await?;
        if let Err(e) = self.inherit_dialing(sid, token).await {
            report_error("twilio", &e.message)
        }
        Ok(OpenedAccount {
            account: sid.into(),
            secret: token.into(),
            softphone_key: Some(self.make_key(sid).await?),
        })
    }
}
