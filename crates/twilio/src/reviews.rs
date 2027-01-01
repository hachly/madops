// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use crate::{
    Twilio,
    client::{Call, TwilioError, carrier_words},
    numbers::NOT_HELD,
    paths::REVIEWS_PATH,
    store::NumberRow,
};
use madops_base::{
    error::Error,
    front::log::report_error,
    identity::crypto::sha256_hex,
    js::{date_parse, truthy},
    json::{iso_ms, js_number, stringify},
    seams::declared::{Done, Nothing, phone::*},
    shared::{
        js::{is_space, number, slice, trim},
        with_details,
    },
};
use serde_json::{Map, Value, json};
use std::{collections::HashSet, sync::Arc};
use store::Review;

mod brand;
mod campaign;
mod filings;
mod polling;
mod registration;
mod regulatory;
mod store;

const BRAND: &str = "a2p-brand";
const CAMPAIGN: &str = "a2p-campaign";
const BUNDLE: &str = "regulatory-bundle";
const TOLL_FREE: &str = "toll-free";
const PORT: &str = "port";
const EMERGENCY: &str = "emergency-address";
const UNKNOWN: &str = "unknown:";
const UNREACHABLE: &str = "The carrier could not be reached; try again.";

#[derive(Default)]
pub(crate) struct Reviews {
    regulations: regulatory::Regulations,
    port_hooks: tokio::sync::Mutex<HashSet<String>>,
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn nonempty(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty())
}
fn strings(v: &Value) -> Vec<&str> {
    array(v).iter().filter_map(nonempty).collect()
}
fn code_of(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::to_owned)
        .or_else(|| v.as_f64().map(js_number))
}
fn short(s: &str) -> String {
    slice(s, 0, Some(64))
}
fn names(s: &str) -> (&str, String) {
    let mut parts = s.split(is_space).filter(|s| !s.is_empty());
    let first = parts.next().unwrap_or_default();
    let rest = parts.collect::<Vec<_>>().join(" ");
    (
        first,
        if rest.is_empty() {
            first.to_owned()
        } else {
            rest
        },
    )
}
fn street(a: &Value) -> (&str, String) {
    let first = text(&a["lines"][0]);
    let rest = array(&a["lines"])
        .iter()
        .skip(1)
        .map(text)
        .collect::<Vec<_>>()
        .join(", ");
    (first, rest)
}
fn sid_of(answer: Value, prefix: &str) -> Result<String, TwilioError> {
    answer["sid"]
        .as_str()
        .filter(|s| s.starts_with(prefix))
        .map(str::to_owned)
        .ok_or_else(|| {
            TwilioError::new(
                502,
                format!("The carrier did not say which {prefix} resource it made."),
                None,
            )
        })
}
fn refusal(e: &TwilioError) -> bool {
    (400..500).contains(&e.status)
}
fn fail(error: impl std::fmt::Display) {
    madops_base::front::log::report_error("twilio", &error.to_string());
}
fn answered(status: &str) -> ReviewStatus {
    match status {
        "pending" => ReviewStatus::Pending,
        "rejected" | "withdrawn" => ReviewStatus::Rejected,
        _ => ReviewStatus::Approved,
    }
}
fn answer(reference: &str, status: &str, reason: Option<String>) -> ReviewAnswer {
    ReviewAnswer {
        reference: reference.into(),
        status: answered(status),
        reason,
        field: None,
        unknown: None,
        mock: None,
        in_place: None,
    }
}
fn refused(asked_as: &str, reason: impl Into<String>, field: Option<&str>) -> ReviewAnswer {
    ReviewAnswer {
        field: field.map(str::to_owned),
        ..answer(
            &format!("refused:{asked_as}"),
            "rejected",
            Some(reason.into()),
        )
    }
}

impl Review {
    fn answer(&self) -> ReviewAnswer {
        answer(&self.reference, &self.status, self.reason.clone())
    }
    fn answer_of(&self, mock: bool) -> ReviewAnswer {
        ReviewAnswer {
            unknown: (self.reference.starts_with(UNKNOWN) && self.status == "pending")
                .then_some(true),
            mock: mock.then_some(true),
            ..self.answer()
        }
    }
}

enum Filed {
    Kept {
        resources: Value,
        standing: Option<&'static str>,
    },
    Refused {
        reason: String,
        field: Option<&'static str>,
    },
}

impl Filed {
    fn kept(resources: Value) -> Self {
        Self::Kept {
            resources,
            standing: None,
        }
    }
    fn refused(reason: impl Into<String>, field: Option<&'static str>) -> Self {
        Self::Refused {
            reason: reason.into(),
            field,
        }
    }
    fn not_set_up(what: &str) -> Self {
        Self::refused(
            with_details(
                &format!("Filing {what} with the carrier is not set up yet. Contact support."),
                Some("TWILIO_NOTICES_EMAIL is not set on this server."),
            ),
            None,
        )
    }
}

struct Signed<'a> {
    client: &'a Twilio,
    account: &'a str,
    token: String,
}

impl Signed<'_> {
    async fn request(&self, call: Call) -> Result<Value, TwilioError> {
        self.client
            .request(call.auth(self.account, &self.token))
            .await
    }
    async fn get(&self, host: &'static str, path: &str) -> Result<Value, TwilioError> {
        self.request(Call::new("GET", path).host(host)).await
    }
    async fn list(
        &self,
        host: &'static str,
        path: &str,
        query: Value,
    ) -> Result<Value, TwilioError> {
        self.request(Call::new("GET", path).host(host).query(query))
            .await
    }
    async fn post(
        &self,
        host: &'static str,
        path: &str,
        form: Value,
    ) -> Result<Value, TwilioError> {
        let mut call = Call::new("POST", path).host(host);
        if !form.is_null() {
            call = call.form(form);
        }
        self.request(call).await
    }
    async fn delete(&self, path: &str) -> Result<Value, TwilioError> {
        self.request(Call::new("DELETE", path).host("messaging"))
            .await
    }
}

impl Twilio {
    fn review_callback(&self) -> String {
        format!("{}{REVIEWS_PATH}", self.hook_base)
    }
    async fn review_sign_in<'a>(&'a self, account: &'a str) -> Result<Signed<'a>, Error> {
        let token = self
            .find_connection(account)
            .await?
            .and_then(|c| c.secrets.into_iter().next())
            .ok_or_else(|| {
                Error::other(format!(
                    "The carrier account {account} has no connection to sign in with."
                ))
            })?;
        Ok(Signed {
            client: self,
            account,
            token,
        })
    }
    async fn address_in(
        &self,
        account: &str,
        name: &str,
        a: &Value,
        emergency: bool,
    ) -> Result<String, TwilioError> {
        let mut region = trim(text(&a["region"]));
        if region.is_empty() && !matches!(text(&a["country"]), "US" | "CA") {
            region = trim(text(&a["city"]));
        }
        let (street, other) = street(a);
        sid_of(self.request(Call::new("POST",format!("/2010-04-01/Accounts/{account}/Addresses.json")).form(json!({
            "CustomerName":name,"Street":street,"StreetSecondary":(!other.is_empty()).then_some(other),
            "City":a["city"],"Region":region,"PostalCode":text(&a["postalCode"]),"IsoCountry":a["country"],
            "EmergencyEnabled":emergency.then_some(true),"AutoCorrectAddress":emergency.then_some(false)
        }))).await?,"AD")
    }

    async fn handing_over(&self, kind: &str, account: &str, asked_as: &str, resources: &Value) -> Result<(), Error> {
        self.keep_review(&format!("{UNKNOWN}{asked_as}"), account, kind, asked_as, resources).await.map(drop)
    }

    pub(crate) async fn submit(
        &self,
        kind: ReviewKind,
        _subject: &str,
        details: &Map<String, Value>,
        opts: Option<&SubmitOptions>,
    ) -> Result<ReviewAnswer, Error> {
        let account = opts.and_then(|o| o.account.as_deref()).ok_or_else(|| {
            Error::other("A review is filed from the Sub-account’s carrier account.")
        })?;
        let kind_value = json!(kind);
        let kind = text(&kind_value);
        let id = opts.and_then(|o| o.id.as_deref());
        if !matches!(kind, BRAND | CAMPAIGN | BUNDLE | TOLL_FREE | PORT) {
            return Ok(refused(
                id.unwrap_or(kind),
                with_details(
                    "This cannot be filed with the carrier from here yet. Contact support.",
                    Some(&format!(
                        "No filing of kind {kind} is set up on this server."
                    )),
                ),
                None,
            ));
        }
        let d = Value::Object(details.clone());
        let hash;
        let asked_as = match id {
            Some(id) => id,
            None => {
                hash = sha256_hex(&stringify(&d));
                &hash
            }
        };
        if kind == CAMPAIGN {
            return match Box::pin(self.file_campaign(account, &d, asked_as)).await {
                Ok(done) => Ok(done),
                Err(e) if refusal(&e) => Ok(refused(asked_as, carrier_words(&e, None), None)),
                Err(e) => {
                    let Some(begun) = self.review_asked(account, kind, asked_as).await? else {
                        return Err(e.into());
                    };
                    fail(e.message);
                    Ok(ReviewAnswer {
                        in_place: (begun.resources["corrected"] == asked_as).then_some(true),
                        unknown: (begun.status == "pending").then_some(true),
                        ..begun.answer()
                    })
                }
            };
        }
        if let Some(earlier) = self.review_asked(account, kind, asked_as).await? {
            return Ok(earlier.answer_of(earlier.resources["mock"] == "1"));
        }
        if kind == BRAND && d["confirmed"] == true {
            return Err(Error::other(
                "The carrier confirms a sole proprietor by their reply to its text, not by a code.",
            ));
        }
        if let Err(e) = self.review_sign_in(account).await {
            fail(e);
            return Ok(refused(asked_as, UNREACHABLE, None));
        }
        if kind == BRAND
            && let Some(reference) = d["resubmits"].as_str()
            && let Some(earlier) = self.review(reference).await?
            && earlier.account == account
            && earlier.kind == BRAND
        {
            let mock = (earlier.resources["mock"] == "1").then_some(true);
            if earlier.resources["resubmitted"] == asked_as {
                return Ok(ReviewAnswer {
                    mock,
                    ..earlier.answer()
                });
            }
            let pending = ReviewAnswer {
                mock,
                ..answer(reference, "pending", None)
            };
            match Box::pin(self.resubmit_brand(account, &d, &earlier, asked_as)).await {
                Ok(None) => {}
                Ok(Some(Filed::Kept { .. })) => return Ok(pending),
                Ok(Some(Filed::Refused { reason, field })) => {
                    return Ok(refused(asked_as, reason, field));
                }
                Err(e) if refusal(&e) => {
                    return Ok(refused(asked_as, carrier_words(&e, None), None));
                }
                Err(e) => {
                    fail(e.message);
                    self.reopen_review(reference, &json!({"resubmitted":asked_as}))
                        .await?;
                    return Ok(pending);
                }
            }
        }
        let filed = match kind {
            BRAND => Box::pin(self.file_brand(account, &d, asked_as)).await,
            BUNDLE => Box::pin(self.file_regulatory(account, &d, asked_as)).await,
            TOLL_FREE => Box::pin(self.file_toll_free(account, &d, asked_as)).await,
            _ => Box::pin(self.file_port(account, &d, asked_as)).await,
        };
        let handed = format!("{UNKNOWN}{asked_as}");
        let (resources, standing) = match filed {
            Err(e) if !e.unanswered() => {
                self.drop_review(&handed).await?;
                return Ok(refused(asked_as, carrier_words(&e, None), None));
            }
            Err(e) => {
                let reason = carrier_words(&e, None);
                fail(e.message);
                return Ok(match self.review(&handed).await? {
                    Some(kept) => kept.answer_of(kept.resources["mock"] == "1"),
                    None => refused(asked_as, reason, None),
                });
            }
            Ok(Filed::Refused { reason, field }) => return Ok(refused(asked_as, reason, field)),
            Ok(Filed::Kept {
                resources,
                standing,
            }) => (resources, standing),
        };
        let key = match kind {
            BRAND => "brand",
            BUNDLE => "bundle",
            TOLL_FREE => "verification",
            _ => "port",
        };
        let reference = resources[key].as_str().unwrap_or(asked_as);
        let known = if kind == TOLL_FREE {
            self.review(reference).await?
        } else {
            None
        };
        if let Some(fresh) = standing {
            if let Some(row) = known {
                if row.status != fresh {
                    if fresh == "pending" {
                        self.reopen_review(reference, &resources).await?;
                    } else {
                        if row.status == "pending" {
                            self.decide_review(reference, "approved", None, &json!({}))
                                .await?;
                        } else {
                            self.redecide_review(reference, "approved", None, &json!({}))
                                .await?;
                        }
                        self.reported_review(reference).await?;
                    }
                }
                return Ok(answer(reference, fresh, None));
            }
            let kept = self
                .keep_review(reference, account, kind, asked_as, &resources)
                .await?;
            if fresh == "approved" {
                self.decide_review(&kept.reference, "approved", None, &json!({}))
                    .await?;
                self.reported_review(&kept.reference).await?;
                return Ok(answer(&kept.reference, "approved", None));
            }
            return Ok(kept.answer());
        }
        let kept = if known.is_some() {
            self.drop_review(&handed).await?;
            self.refile_review(reference, asked_as, &resources).await?
        } else {
            self.keep_review(reference, account, kind, asked_as, &resources)
                .await?
        };
        Ok(kept.answer_of(resources["mock"] == "1"))
    }

    pub(crate) async fn emergency_address(&self, reference: &str, address: &Value) -> Result<Done<Nothing>, Error> {
        let Some(NumberRow { account_sid, number_sid: Some(sid), .. }) = self.number_by_ref(reference).await? else {
            return Ok(Done::refused(NOT_HELD));
        };
        let name = nonempty(&address["name"]).unwrap_or("Business location");
        let address_sid = match self.address_in(&account_sid, name, address, true).await {
            Ok(saved) => saved,
            Err(e) => return Ok(Done::refused(carrier_words(&e, None))),
        };
        self.drop_review(reference).await?;
        let mut review = self.keep_review(reference, &account_sid, EMERGENCY, &address_sid, &json!({"number":sid,"address":address_sid})).await?;
        if let Err(e) = self.emergency_decision(&mut review).await {
            report_error("twilio", &e.to_string());
        }
        if review.status == "rejected" {
            self.drop_review(reference).await?;
            return Ok(Done::refused(review.reason.unwrap_or_default()));
        }
        Ok(Done::Ok(Nothing {}))
    }

    pub(crate) async fn verification_call(
        &self,
        phone: &str,
        options: Option<&VerificationOptions>,
    ) -> Result<VerificationCall, Error> {
        let supplied = options.and_then(|o| o.account.as_deref());
        let account = supplied.unwrap_or(&self.settings.account_sid);
        let made=self.request(Call::new("POST",format!("/2010-04-01/Accounts/{account}/OutgoingCallerIds.json")).form(json!({"PhoneNumber":phone,"CallDelay":2,"StatusCallback":self.review_callback(),"StatusCallbackMethod":"POST"}))).await?;
        let (Some(reference), Some(code)) =
            (made["call_sid"].as_str(), code_of(&made["validation_code"]))
        else {
            return Err(Error::other(
                "The carrier did not place the verification call.",
            ));
        };
        if supplied.is_some() {
            self.keep_review(
                reference,
                account,
                "caller-id",
                reference,
                &json!({"phone":phone}),
            )
            .await?;
        }
        Ok(VerificationCall {
            reference: reference.into(),
            code,
            flow: Some(VerificationFlow::Keypad),
        })
    }
}
