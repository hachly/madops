// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use super::*;
use madops_base::{json::js_cmp, shared::js::SPACE_CLASS};
use regex::Regex;
use std::sync::LazyLock;

const USE_CASE: &[(&str, &str)] = &[
    ("appointment-reminders", "ACCOUNT_NOTIFICATION"),
    ("customer-care", "CUSTOMER_CARE"),
    ("marketing", "MARKETING"),
    ("notifications", "ACCOUNT_NOTIFICATION"),
    ("delivery-notifications", "DELIVERY_NOTIFICATION"),
    ("two-factor", "2FA"),
    ("security-alerts", "SECURITY_ALERT"),
    ("fraud-alerts", "FRAUD_ALERT"),
    ("higher-education", "HIGHER_EDUCATION"),
    ("polling-voting", "POLLING_VOTING"),
    (
        "public-service-announcements",
        "PUBLIC_SERVICE_ANNOUNCEMENT",
    ),
    ("mixed", "MIXED"),
    ("low-volume-mixed", "LOW_VOLUME"),
    ("charity", "CHARITY"),
    ("emergency", "EMERGENCY"),
    ("k12-education", "K12_EDUCATION"),
    ("proxy", "PROXY"),
    ("social", "SOCIAL"),
    ("agents-franchises", "AGENTS_FRANCHISES"),
];
fn campaign_field(key: &str) -> Option<&'static str> {
    match key {
        "MESSAGE_FLOW" => Some("optIn"),
        "USE_CASE_DESCRIPTION" => Some("description"),
        "DESCRIPTION" => Some("description"),
        "OPT_IN_MESSAGE" => Some("optIn"),
        "OPT_OUT_MESSAGE" => Some("optOutReply"),
        "HELP_MESSAGE" => Some("helpReply"),
        "PRIVACY_POLICY_URL" => Some("privacyPolicyUrl"),
        "TERMS_AND_CONDITIONS_URL" => Some("termsUrl"),
        "USE_CASE" => Some("useCase"),
        "AGE_GATED" => Some("ageGated"),
        "DIRECT_LENDING" => Some("directLending"),
        _ => None,
    }
}

fn service_name(asked_as: &str) -> String {
    short(&format!("mados campaign {asked_as}"))
}

fn keywords(v: &Value, split: bool) -> Vec<String> {
    let words = if split && !v.is_array() {
        text(v).split(',').collect::<Vec<_>>()
    } else {
        strings(v)
    };
    words
        .into_iter()
        .map(|k| trim(k).to_uppercase())
        .filter(|k| !k.is_empty())
        .collect()
}

struct Forms {
    content: Value,
    create: Value,
}

impl Forms {
    fn new(d: &Value, brand: &str, sole: bool) -> Self {
        static PHONE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(&format!(r"\+?[0-9][0-9{SPACE_CLASS}().-]{{7,}}[0-9]")).unwrap()
        });
        let samples = strings(&d["samples"]);
        let joined = samples.join(" ");
        let content = json!({
            "Description":text(&d["description"]),"MessageFlow":text(&d["optIn"]),"MessageSamples":samples,
            "HasEmbeddedLinks":joined.contains("http://")||joined.contains("https://"),
            "HasEmbeddedPhone":PHONE.is_match(&joined),
            "AgeGated":d["ageGated"]==true,"DirectLending":d["directLending"]==true,
            "PrivacyPolicyUrl":nonempty(&d["privacyPolicyUrl"]),"TermsAndConditionsUrl":nonempty(&d["termsUrl"])
        });
        let keys = keywords(&d["optInKeywords"], false);
        let use_case = if sole {
            "SOLE_PROPRIETOR"
        } else if d["brandType"] == "low-volume" && d["useCase"] == "mixed" {
            "LOW_VOLUME"
        } else {
            USE_CASE
                .iter()
                .find_map(|(name, code)| (d["useCase"] == *name).then_some(*code))
                .unwrap_or("MIXED")
        };
        let mut create = json!({"BrandRegistrationSid":brand});
        create
            .as_object_mut()
            .unwrap()
            .extend(content.as_object().unwrap().clone());
        create["UsAppToPersonUsecase"] = json!(use_case);
        create["OptOutMessage"] = json!(text(&d["optOutReply"]));
        create["HelpMessage"] = json!(text(&d["helpReply"]));
        if !keys.is_empty() {
            create["OptInKeywords"] = json!(keys);
            create["OptInMessage"] = json!(text(&d["optInMessage"]));
        }
        Self { content, create }
    }
    fn same_fixed(&self, got: &Value) -> bool {
        let mut theirs = keywords(&got["opt_in_keywords"], true);
        let mut ours = strings(&self.create["OptInKeywords"]);
        theirs.sort_by(|a, b| js_cmp(a, b));
        ours.sort_by(|a, b| js_cmp(a, b));
        text(&got["us_app_to_person_usecase"]) == text(&self.create["UsAppToPersonUsecase"])
            && text(&got["opt_out_message"]) == text(&self.create["OptOutMessage"])
            && text(&got["help_message"]) == text(&self.create["HelpMessage"])
            && text(&got["opt_in_message"]) == text(&self.create["OptInMessage"])
            && theirs == ours
    }
}

pub(super) struct Held {
    sid: String,
    tcr: Option<String>,
    pub brand: Option<String>,
}
impl Held {
    fn of(c: &Value) -> Option<Self> {
        let sid = c["sid"].as_str()?.strip_prefix("QE")?;
        Some(Self {
            sid: format!("QE{sid}"),
            tcr: nonempty(&c["campaign_id"]).map(str::to_owned),
            brand: nonempty(&c["brand_registration_sid"]).map(str::to_owned),
        })
    }
    pub fn resources(&self, service: &str) -> Value {
        let mut r = json!({"service":service,"campaign":self.sid});
        if let Some(tcr) = &self.tcr {
            r["tcr"] = json!(tcr);
        }
        r
    }
}

fn campaign_path(review: &Review) -> String {
    format!(
        "/v1/Services/{}/Compliance/Usa2p/{}",
        text(&review.resources["service"]),
        text(&review.resources["campaign"])
    )
}

impl Signed<'_> {
    pub(super) async fn service_named(
        &self,
        asked_as: &str,
    ) -> Result<Option<String>, TwilioError> {
        let listing = self
            .list("messaging", "/v1/Services", json!({"PageSize":1000}))
            .await?;
        let name = service_name(asked_as);
        Ok(array(&listing["services"])
            .iter()
            .find(|s| s["friendly_name"] == name)
            .and_then(|s| s["sid"].as_str())
            .map(str::to_owned))
    }
    pub(super) async fn campaign_in(&self, service: &str) -> Result<Option<Held>, TwilioError> {
        let listed = self
            .get(
                "messaging",
                &format!("/v1/Services/{service}/Compliance/Usa2p"),
            )
            .await?;
        Ok(array(&listed["compliance"]).iter().find_map(Held::of))
    }
    async fn make_service(&self, name: String) -> Result<String, TwilioError> {
        sid_of(
            self.post(
                "messaging",
                "/v1/Services",
                json!({"FriendlyName":name,"UseInboundWebhookOnNumber":true}),
            )
            .await?,
            "MG",
        )
    }
    async fn finish_campaign(
        &self,
        row: &Review,
        create: Value,
        again: bool,
    ) -> Result<ReviewAnswer, TwilioError> {
        let service = match row.resource("service") {
            Some(s) => Some(s.to_owned()),
            None if again => self.service_named(&row.asked_as).await?,
            None => None,
        };
        let made = service.is_none();
        let service = match service {
            Some(s) => s,
            None => self.make_service(service_name(&row.asked_as)).await?,
        };
        self.client.kept(row, json!({"service":service})).await?;
        let campaign = if made {
            None
        } else {
            self.campaign_in(&service).await?
        };
        let campaign = if let Some(held) = campaign {
            held
        } else {
            match self
                .post(
                    "messaging",
                    &format!("/v1/Services/{service}/Compliance/Usa2p"),
                    create,
                )
                .await
            {
                Ok(got) => Held::of(&got).ok_or_else(|| {
                    TwilioError::new(502, "The carrier did not say which campaign it made.", None)
                })?,
                Err(e) if refusal(&e) => {
                    if let Some(held) = self.campaign_in(&service).await? {
                        held
                    } else {
                        if made
                            && let Err(error) =
                                self.delete(&format!("/v1/Services/{service}")).await
                        {
                            fail(error);
                        }
                        self.client.drop_review(&row.reference).await?;
                        return Err(e);
                    }
                }
                Err(e) => return Err(e),
            }
        };
        Ok(self
            .client
            .kept(row, campaign.resources(&service))
            .await?
            .answer())
    }
    async fn withdraw_campaign(
        &self,
        review: &Review,
    ) -> Result<Done<Nothing, NotDone>, TwilioError> {
        let service = match review.resource("service") {
            Some(s) => Some(s.to_owned()),
            None if review.resource("campaign").is_none() => {
                self.service_named(&review.asked_as).await?
            }
            None => None,
        };
        if let Some(service) = service {
            let shared = self.client.shared_with(review, &service).await?;
            let campaign = match review.resource("campaign") {
                Some(c) => Some(c.to_owned()),
                None if !shared => self.campaign_in(&service).await?.map(|c| c.sid),
                None => None,
            };
            if let Some(campaign) = campaign
                && let Err(e) = self
                    .delete(&format!(
                        "/v1/Services/{service}/Compliance/Usa2p/{campaign}"
                    ))
                    .await
                && e.status != 404
            {
                if refusal(&e) {
                    return Ok(Done::Not(NotDone::new(carrier_words(&e, None))));
                }
                return Err(e);
            }
            if !shared
                && let Err(e) = self.delete(&format!("/v1/Services/{service}")).await
                && e.status != 404
            {
                fail(e);
            }
        }
        self.client.withdraw_review(&review.reference).await?;
        Ok(Done::Ok(Nothing {}))
    }
    async fn use_cases_for(&self, brand: &Review, sid: &str) -> Result<Vec<UseCase>, TwilioError> {
        let service = if let Some(service) = brand.resource("useCases") {
            service.to_owned()
        } else {
            let service = self
                .make_service(short(&format!("mados use cases {sid}")))
                .await?;
            self.client.kept(brand, json!({"useCases":service})).await?;
            service
        };
        let listed = self
            .list(
                "messaging",
                &format!("/v1/Services/{service}/Compliance/Usa2p/Usecases"),
                json!({"BrandRegistrationSid":sid}),
            )
            .await?;
        Ok(USE_CASE
            .iter()
            .filter_map(|(name, code)| {
                let found = array(&listed["us_app_to_person_usecases"])
                    .iter()
                    .find(|c| c["code"] == *code)?;
                Some(UseCase {
                    use_case: (*name).into(),
                    post_approval: found["post_approval_required"] == true,
                })
            })
            .collect())
    }
}

impl Twilio {
    pub(super) async fn shared_with(&self, review: &Review, service: &str) -> Result<bool, Error> {
        Ok(self
            .campaigns_of(&review.account)
            .await?
            .into_iter()
            .any(|r| {
                r.reference != review.reference
                    && r.status != "withdrawn"
                    && r.resources["service"] == service
                    && r.resource("campaign").is_some()
            }))
    }
    async fn corrected_in_place(
        &self,
        earlier: &Review,
        asked_as: &str,
        unknown: bool,
    ) -> Result<ReviewAnswer, TwilioError> {
        let again = self
            .refile_review(&earlier.reference, asked_as, &json!({"corrected":asked_as}))
            .await?;
        Ok(ReviewAnswer {
            in_place: Some(true),
            unknown: unknown.then_some(true),
            ..again.answer()
        })
    }
    pub(super) async fn file_campaign(
        &self,
        account: &str,
        d: &Value,
        asked_as: &str,
    ) -> Result<ReviewAnswer, TwilioError> {
        let brand = self.review(text(&d["brandRef"])).await?;
        let Some(sid) = brand
            .as_ref()
            .filter(|b| b.account == account)
            .and_then(|b| b.resource("brand"))
        else {
            return Ok(refused(
                asked_as,
                "The carrier does not know this brand in the Sub-account.",
                Some("brandId"),
            ));
        };
        let call = self.review_sign_in(account).await?;
        let sole = d["carrierGroup"] == "light";
        let forms = Forms::new(d, sid, sole);
        if let Some(asked) = self.review_asked(account, CAMPAIGN, asked_as).await? {
            if asked.status != "pending" || asked.resource("campaign").is_some() {
                return Ok(ReviewAnswer {
                    in_place: (asked.resources["corrected"] == asked_as).then_some(true),
                    ..asked.answer()
                });
            }
            if asked.reference.starts_with(UNKNOWN) {
                return Ok(ReviewAnswer {
                    unknown: Some(true),
                    ..answer(&asked.reference, "pending", None)
                });
            }
            return call.finish_campaign(&asked, forms.create, true).await;
        }
        let earlier = if let Some(replaces) = nonempty(&d["replaces"]) {
            self.review(replaces)
                .await?
                .filter(|r| r.kind == CAMPAIGN && r.account == account && r.status != "withdrawn")
        } else {
            None
        };
        if let Some(earlier) = &earlier
            && self.settings.campaign_updates
            && earlier.resource("service").is_some()
            && earlier.resource("campaign").is_some()
        {
            let path = campaign_path(earlier);
            let got = call.get("messaging", &path).await?;
            let status = text(&got["campaign_status"]);
            if status != "FAILED" {
                if earlier.resources["correcting"] == asked_as {
                    return self.corrected_in_place(earlier, asked_as, false).await;
                }
                let state = if status.is_empty() {
                    "not failed".into()
                } else {
                    status.to_lowercase().replace('_', " ")
                };
                return Ok(refused(
                    asked_as,
                    format!("The carrier's campaign is {state}, so it is not filed again."),
                    None,
                ));
            }
            if forms.same_fixed(&got) {
                self.kept(earlier, json!({"correcting":asked_as})).await?;
                let unknown = match call.post("messaging", &path, forms.content).await {
                    Ok(_) => false,
                    Err(e) if refusal(&e) => return Err(e),
                    Err(e) => {
                        fail(e);
                        true
                    }
                };
                return self.corrected_in_place(earlier, asked_as, unknown).await;
            }
        }
        if d["inPlaceOnly"] == true {
            return Ok(refused(
                asked_as,
                "The carrier registers this correction as a new campaign in place of the failed one, vetted again for its fee.",
                None,
            ));
        }
        let mut marks = json!({"brand":sid});
        if sole {
            marks["sole"] = json!("1");
        }
        let reference = format!(
            "campaign:{}",
            &sha256_hex(&format!("{account}:{asked_as}"))[..40]
        );
        let row = self
            .keep_review(&reference, account, CAMPAIGN, asked_as, &marks)
            .await?;
        if let Some(earlier) = earlier {
            match call.withdraw_campaign(&earlier).await {
                Ok(Done::Ok(_)) => {}
                Ok(Done::Not(n)) => {
                    self.drop_review(&row.reference).await?;
                    return Ok(refused(asked_as, n.reason, None));
                }
                Err(e) => {
                    self.drop_review(&row.reference).await?;
                    return Err(e);
                }
            }
        }
        call.finish_campaign(&row, forms.create, false).await
    }

    pub(crate) async fn use_cases(
        &self,
        brand_ref: &str,
        options: &OnAccount,
    ) -> Result<Option<Vec<UseCase>>, Error> {
        let brand = self.review(brand_ref).await?;
        let Some((brand, sid)) = brand
            .as_ref()
            .filter(|b| b.kind == BRAND && b.account == options.account)
            .and_then(|b| Some((b, b.resource("brand")?)))
        else {
            return Ok(None);
        };
        let listed = async {
            self.review_sign_in(&brand.account)
                .await?
                .use_cases_for(brand, sid)
                .await
        }
        .await;
        match listed {
            Ok(rows) => Ok(Some(rows)),
            Err(e) => {
                fail(e);
                Ok(None)
            }
        }
    }

    pub(crate) async fn withdraw(
        &self,
        kind: ReviewKind,
        reference: &str,
        opts: &OnAccount,
    ) -> Result<Done<Nothing, NotDone>, Error> {
        let Some(row) = self
            .review(reference)
            .await?
            .filter(|r| r.kind == text(&json!(kind)) && r.status != "withdrawn")
        else {
            return Ok(Done::Ok(Nothing {}));
        };
        if !matches!(kind, ReviewKind::A2pCampaign | ReviewKind::Port) {
            return Ok(Done::Not(NotDone::new(
                "Only an A2P campaign or a number move is withdrawn from the carrier here.",
            )));
        }
        if row.account != opts.account {
            return Ok(Done::Not(NotDone::new(
                "The carrier does not know this campaign in the Sub-account.",
            )));
        }
        if kind == ReviewKind::Port {
            return self.cancel_port(row).await;
        }
        let call = self.review_sign_in(&row.account).await?;
        match call.withdraw_campaign(&row).await {
            Ok(done) => Ok(done),
            Err(e) => {
                fail(&e);
                let mut issue = NotDone::new(carrier_words(
                    &e,
                    Some(
                        "The carrier has not confirmed the campaign is deleted, so it is kept; delete it again.",
                    ),
                ));
                issue.unknown = Some(true);
                Ok(Done::Not(issue))
            }
        }
    }
}
fn field_of(name: &str) -> String {
    if let Some(sample) = name.strip_prefix("SAMPLE_MESSAGE") {
        let digits = sample.strip_prefix('_').unwrap_or(sample);
        if !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()) {
            let index = (number(digits) - 1.0).max(0.0);
            return format!(
                "samples.{}",
                if index.is_finite() {
                    js_number(index)
                } else {
                    "Infinity".into()
                }
            );
        }
    }
    campaign_field(name)
        .map(str::to_owned)
        .unwrap_or_else(|| name.to_lowercase().replace('_', "-"))
}

fn problems_of(errors: &Value) -> Vec<Value> {
    array(errors).iter().filter_map(|e|{
        let description=slice(trim(text(&e["description"])),0,Some(2000));
        if description.is_empty(){return None}
        let fields=strings(&e["fields"]).into_iter().take(20).map(field_of).collect::<Vec<_>>();
        Some(json!({"errorCode":code_of(&e["error_code"]),"description":description,"fields":fields}))
    }).take(50).collect()
}

fn limits_of(r: &Value, sole: bool) -> Vec<Value> {
    fn count(v: &Value) -> Option<f64> {
        let n = if let Some(s) = v.as_str().map(trim).filter(|s| !s.is_empty()) {
            number(s)
        } else {
            v.as_f64()?
        };
        (n.is_finite() && n >= 0.0).then_some(n)
    }
    let mut out = Vec::new();
    let att = &r["att"];
    let tm = &r["tmobile"];
    if truthy(att) {
        out.push(json!({"carrier":"AT&T","perSecond":count(&att["mps"]),"perMinute":count(&att["tpm"]),"perDay":null,"tier":nonempty(&att["msg_class"]),"shared":false}));
    }
    if truthy(tm) {
        out.push(json!({"carrier":"T-Mobile","perSecond":null,"perMinute":null,"perDay":count(&tm["daily_cap"]).or_else(||count(&tm["brand_daily_cap"])),"tier":nonempty(&tm["brand_tier"]),"shared":!sole}));
    }
    out
}

fn same_limits(a: &Value, b: &Value) -> bool {
    fn plain(list: &Value) -> String {
        stringify(&Value::Array(
            array(list)
                .iter()
                .map(|l| {
                    json!([
                        l["carrier"],
                        l["perSecond"],
                        l["perMinute"],
                        l["perDay"],
                        l["tier"],
                        l["shared"]
                    ])
                })
                .collect(),
        ))
    }
    plain(a) == plain(b)
}

impl Signed<'_> {
    pub(super) async fn read_campaign(
        &self,
        review: &Review,
    ) -> Result<(&'static str, Option<String>, Value), TwilioError> {
        let limits = array(&review.detail["limits"]);
        let got = match self.get("messaging", &campaign_path(review)).await {
            Ok(got) => got,
            Err(e) if e.status == 404 => {
                return Ok(if review.status == "pending" {
                    (
                        "rejected",
                        Some("The carrier no longer has this campaign; submit it again.".into()),
                        json!({"vetted":false}),
                    )
                } else {
                    (
                        "expired",
                        Some("The carriers ended the campaign.".into()),
                        json!({"limits":limits,"vetted":true}),
                    )
                });
            }
            Err(e) => return Err(e),
        };
        let status = text(&got["campaign_status"]);
        if status == "VERIFIED" {
            let mut detail = json!({"limits":limits_of(&got["rate_limits"],review.resources["sole"]=="1"),"vetted":true});
            if let Some(at) = date_parse(text(&got["date_updated"])) {
                detail["decidedAt"] = json!(iso_ms(at));
            }
            return Ok(("approved", None, detail));
        }
        let problems = problems_of(&got["errors"]);
        let said = problems
            .iter()
            .map(|p| text(&p["description"]))
            .collect::<Vec<_>>()
            .join(" ");
        let (outcome, plain) = match status {
            "FAILED" if problems.is_empty() => (
                "rejected",
                "The carriers did not approve the campaign. Check its wording and links, then resubmit.",
            ),
            "FAILED" => (
                "rejected",
                "The carriers did not approve the campaign. Fix what they found in it, then resubmit.",
            ),
            "SUSPENDED" => (
                "suspended",
                "The carriers suspended the campaign, so its numbers stop texting US numbers. Contact support to have it looked at.",
            ),
            "EXPIRED" => (
                "expired",
                "The carriers ended the campaign. Register a new one and add its numbers to it.",
            ),
            _ => return Ok(("pending", None, json!({}))),
        };
        let detail = if status == "FAILED" {
            json!({"problems":problems,"vetted":true})
        } else {
            json!({"problems":problems,"limits":limits,"vetted":true})
        };
        Ok((outcome, Some(with_details(plain, Some(&said))), detail))
    }
}

impl Twilio {
    pub(super) async fn watch_campaign(&self, mut row: Review) -> Result<Review, Error> {
        if row.resource("campaign").is_none() || row.resource("service").is_none() {
            return Ok(row);
        }
        let call = self.review_sign_in(&row.account).await?;
        let (status, reason, detail) = call.read_campaign(&row).await?;
        if status == "pending"
            || (status == row.status && same_limits(&detail["limits"], &row.detail["limits"]))
        {
            return Ok(row);
        }
        self.redecide_review(&row.reference, status, reason.as_deref(), &detail)
            .await?;
        row.status = status.into();
        row.reason = reason;
        row.detail = detail;
        row.decisions += 1;
        row.reported = false;
        Ok(row)
    }
}
