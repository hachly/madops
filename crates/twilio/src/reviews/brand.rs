// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use super::*;
use uuid::Uuid;

fn entity(key: &str) -> &'static str {
    match key {
        "corporation" => "Corporation",
        "llc" => "Limited Liability Corporation",
        "partnership" => "Partnership",
        "co-operative" => "Co-operative",
        "non-profit" => "Non-profit Corporation",
        "government" => "Non-profit Corporation",
        "sole-proprietorship" => "Sole Proprietorship",
        _ => "Limited Liability Corporation",
    }
}
fn vertical(key: &str) -> Option<&'static str> {
    match key {
        "agriculture" => Some("AGRICULTURE"),
        "energy" => Some("ENERGY"),
        "oil-and-gas" => Some("ENERGY"),
        "banking" => Some("FINANCIAL"),
        "financial" => Some("FINANCIAL"),
        "fintech" => Some("FINANCIAL"),
        "government" => Some("GOVERNMENT"),
        "healthcare" => Some("HEALTHCARE"),
        "hospitality" => Some("HOSPITALITY"),
        "food-and-beverage" => Some("HOSPITALITY"),
        "travel" => Some("HOSPITALITY"),
        "insurance" => Some("INSURANCE"),
        "legal" => Some("LEGAL"),
        "manufacturing" => Some("MANUFACTURING"),
        "not-for-profit" => Some("NGO"),
        "religion" => Some("NGO"),
        "professional-services" => Some("PROFESSIONAL"),
        "real-estate" => Some("REAL_ESTATE"),
        "retail" => Some("RETAIL"),
        "consumer" => Some("RETAIL"),
        "fast-moving-consumer-goods" => Some("RETAIL"),
        "jewelry" => Some("RETAIL"),
        "raw-materials" => Some("MANUFACTURING"),
        "technology" => Some("TECHNOLOGY"),
        "online" => Some("TECHNOLOGY"),
        "electronics" => Some("TECHNOLOGY"),
        "telecommunications" => Some("COMMUNICATION"),
        "media" => Some("ENTERTAINMENT"),
        "transportation" => Some("TRANSPORTATION"),
        "automotive" => Some("TRANSPORTATION"),
        _ => None,
    }
}
fn registration_kind(key: &str) -> &'static str {
    match key {
        "US" => "EIN",
        "CA" => "CBN",
        "GB" => "CN",
        "AU" => "ACN",
        "IN" => "CIN",
        "EE" => "VAT",
        "RO" => "VATRN",
        "IL" => "RN",
        _ => "Other",
    }
}
fn brand_status(key: &str) -> &'static str {
    match key {
        "PENDING" => "pending",
        "IN_REVIEW" => "in-review",
        "APPROVED" => "approved",
        "FAILED" => "failed",
        "SUSPENDED" => "suspended",
        "DELETION_PENDING" => "deletion-pending",
        "DELETION_FAILED" => "deletion-failed",
        "DELETED" => "deleted",
        _ => "pending",
    }
}
fn identity(key: &str) -> Option<&'static str> {
    match key {
        "SELF_DECLARED" => Some("self-declared"),
        "UNVERIFIED" => Some("unverified"),
        "VERIFIED" => Some("verified"),
        "VETTED_VERIFIED" => Some("vetted-verified"),
        _ => None,
    }
}

fn region_of(country: &str) -> &'static str {
    const REGIONS: &[(&str, &str)] = &[
        (
            "EUROPE",
            "AD AL AM AT AZ BA BE BG BY CH CY CZ DE DK EE ES FI FO FR GB GE GG GI GR HR HU IE IM IS IT JE LI LT LU LV MC MD ME MK MT NL NO PL PT RO RS SE SI SK SM UA VA XK",
        ),
        (
            "LATIN_AMERICA",
            "AR BO BR BZ CL CO CR CU DO EC GT HN HT JM MX NI PA PE PY SV TT UY VE",
        ),
        (
            "AFRICA",
            "AO BF BI BJ BW CD CF CG CI CM CV DJ DZ EG ER ET GA GH GM GN GQ GW KE KM LR LS LY MA MG ML MR MU MW MZ NA NE NG RW SC SD SL SN SO SS ST SZ TD TG TN TZ UG ZA ZM ZW",
        ),
        (
            "ASIA",
            "AE AF BD BH BN BT CN HK ID IL IN IQ IR JO JP KG KH KR KW KZ LA LB LK MM MN MO MV MY NP OM PH PK PS QA SA SG SY TH TJ TL TM TR TW UZ VN YE",
        ),
    ];
    REGIONS
        .iter()
        .find(|(_, codes)| codes.split(' ').any(|c| c == country))
        .map_or("USA_AND_CANADA", |(region, _)| *region)
}

struct Filing<'a> {
    legal_name: &'a str,
    sole: bool,
    listed: bool,
    address: &'a Value,
    email: &'a str,
    contact_name: &'a str,
    info_type: &'static str,
    info: Value,
    representative: Option<Value>,
    messaging_type: &'static str,
    messaging: Value,
    profile_policy: &'static str,
    messaging_policy: &'static str,
}

fn brand_filing(d: &Value) -> Filing<'_> {
    let contact = &d["contact"];
    let contact_name = text(&contact["name"]);
    let (first, last) = names(contact_name);
    let email = text(&contact["email"]);
    let phone = text(&contact["phone"]);
    let legal_name = text(&d["legalName"]);
    let address = &d["address"];
    let company = text(&d["entityType"]);
    let industry = text(&d["industry"]);
    let sole = d["type"] == "sole-proprietor";
    let exchange = text(&d["stock"]["exchange"]);
    let ticker = text(&d["stock"]["ticker"]);
    let listed = !sole && !exchange.is_empty() && !ticker.is_empty();
    let country = address["country"].as_str().unwrap_or("US").to_uppercase();
    let (
        info_type,
        info,
        representative,
        messaging_type,
        messaging,
        profile_policy,
        messaging_policy,
    ) = if sole {
        let mut messaging = json!({"brand_name":legal_name});
        if let Some(v) = vertical(industry) {
            messaging["vertical"] = json!(v);
        }
        messaging["mobile_phone_number"] = json!(phone);
        (
            "starter_customer_profile_information",
            json!({"first_name":first,"last_name":last,"email":email,"phone_number":phone}),
            None,
            "sole_proprietor_information",
            messaging,
            "RN806dd6cd175f314e1f96a9727ee271f4",
            "RN670d5d2e282a6130ae063b234b6019c8",
        )
    } else {
        let industry = match company {
            "non-profit" => "NOT_FOR_PROFIT".to_owned(),
            "government" => "GOVERNMENT".to_owned(),
            _ if industry.is_empty() => "PROFESSIONAL_SERVICES".to_owned(),
            _ => industry.to_uppercase().replace('-', "_"),
        };
        let info = json!({
            "business_name":legal_name,"business_identity":"direct_customer","business_type":entity(company),
            "business_industry":industry,"business_registration_identifier":registration_kind(&country),
            "business_registration_number":text(&d["taxId"]),"business_regions_of_operation":region_of(&country),
            "website_url":text(&d["website"]),"social_media_profile_urls":""
        });
        let representative = json!({"first_name":first,"last_name":last,"email":email,"phone_number":phone,"business_title":contact["title"].as_str().unwrap_or("Owner"),"job_position":"Other"});
        let messaging = if listed {
            json!({"company_type":"public","stock_exchange":exchange,"stock_ticker":ticker,"brand_contact_email":email})
        } else {
            json!({"company_type":if matches!(company,"government"|"non-profit"){company}else{"private"}})
        };
        (
            "customer_profile_business_information",
            info,
            Some(representative),
            "us_a2p_messaging_profile_information",
            messaging,
            "RNdfbf3fae0e1107f8aded0e7cead80bf5",
            "RNb0d4771c2c98518d916a3d4cd70a8f8b",
        )
    };
    Filing {
        legal_name,
        sole,
        listed,
        address,
        email,
        contact_name,
        info_type,
        info,
        representative,
        messaging_type,
        messaging,
        profile_policy,
        messaging_policy,
    }
}

impl Signed<'_> {
    async fn file_bundle(
        &self,
        kind: &str,
        sid: &str,
        policy: &str,
        assign: &[String],
    ) -> Result<Option<String>, TwilioError> {
        let path = format!("/v1/{kind}/{sid}");
        for object in assign {
            self.post(
                "trusthub",
                &format!("{path}/EntityAssignments"),
                json!({"ObjectSid":object}),
            )
            .await?;
        }
        let result = self
            .post(
                "trusthub",
                &format!("{path}/Evaluations"),
                json!({"PolicySid":policy}),
            )
            .await?;
        if result["status"] == "noncompliant" {
            let missing = array(&result["results"])
                .iter()
                .filter(|r| r["passed"] == false)
                .flat_map(|r| array(&r["fields"]))
                .filter(|f| f["passed"] == false)
                .filter_map(|f| nonempty(&f["friendly_name"]))
                .collect::<Vec<_>>();
            let suffix = if missing.is_empty() {
                String::new()
            } else {
                format!(": {}", missing.join(", "))
            };
            return Ok(Some(format!(
                "The carrier finds the registration incomplete{suffix}."
            )));
        }
        self.post("trusthub", &path, json!({"Status":"pending-review"}))
            .await?;
        Ok(None)
    }

    async fn end_user(
        &self,
        name: &str,
        kind: &str,
        attributes: &Value,
    ) -> Result<String, TwilioError> {
        sid_of(
            self.post(
                "trusthub",
                "/v1/EndUsers",
                json!({"FriendlyName":name,"Type":kind,"Attributes":stringify(attributes)}),
            )
            .await?,
            "IT",
        )
    }

    async fn end_users_of(&self, kind: &str, bundle: &str) -> Result<Value, TwilioError> {
        let listed = self
            .get(
                "trusthub",
                &format!("/v1/{kind}/{bundle}/EntityAssignments"),
            )
            .await?;
        let mut out = json!({});
        for a in array(&listed["results"]) {
            let sid = text(&a["object_sid"]);
            let resource = if sid.starts_with("IT") {
                "EndUsers"
            } else if sid.starts_with("RD") {
                "SupportingDocuments"
            } else {
                continue;
            };
            let got = self
                .get("trusthub", &format!("/v1/{resource}/{sid}"))
                .await?;
            if let Some(kind) = nonempty(&got["type"]) {
                out[kind] = json!(sid);
            }
        }
        Ok(out)
    }

    async fn update_user(
        &self,
        sid: &Value,
        name: &str,
        attributes: &Value,
    ) -> Result<(), TwilioError> {
        if let Some(sid) = sid.as_str() {
            self.post(
                "trusthub",
                &format!("/v1/EndUsers/{sid}"),
                json!({"FriendlyName":name,"Attributes":stringify(attributes)}),
            )
            .await?;
        }
        Ok(())
    }

    async fn contact_email_in(&self, r: &Value, email: &str) -> Result<(), TwilioError> {
        if email.is_empty() {
            return Ok(());
        }
        let discovered;
        let sid = if let Some(sid) = r["messagingInfo"].as_str() {
            sid
        } else if let Some(profile) = r["messagingProfile"].as_str() {
            discovered = self.end_users_of("TrustProducts", profile).await?;
            let Some(sid) = discovered["us_a2p_messaging_profile_information"].as_str() else {
                return Ok(());
            };
            sid
        } else {
            return Ok(());
        };
        let path = format!("/v1/EndUsers/{sid}");
        let got = self.get("trusthub", &path).await?;
        let mut attributes = got["attributes"].as_object().cloned().unwrap_or_default();
        if attributes
            .get("brand_contact_email")
            .is_some_and(|v| v == email)
        {
            return Ok(());
        }
        attributes.insert("brand_contact_email".into(), json!(email));
        self.post(
            "trusthub",
            &path,
            json!({"Attributes":stringify(&Value::Object(attributes))}),
        )
        .await?;
        Ok(())
    }
}

impl Twilio {
    pub(super) async fn file_brand(
        &self,
        account: &str,
        d: &Value,
        asked_as: &str,
    ) -> Result<Filed, TwilioError> {
        let isv = if let Some(light) = &self.settings.light
            && self.parent_of(account).await? == light.account_sid
        {
            &light.isv_profile
        } else {
            &self.settings.isv_profile
        };
        let Some(isv) = isv else {
            return Ok(Filed::refused(
                "A2P registration is not set up on this server yet (our ISV profile in this carrier parent account, TWILIO_ISV_PROFILE_SID or TWILIO_LIGHT_ISV_PROFILE_SID).",
                None,
            ));
        };
        let call = self.review_sign_in(account).await?;
        let f = brand_filing(d);
        let name = f.legal_name;
        if !truthy(f.address) {
            return Ok(Filed::refused(
                "Give the business address.",
                Some("address"),
            ));
        }
        let mut r = json!({});
        if f.sole {
            r["sole"] = json!("1");
        }
        if f.listed {
            r["listed"] = json!("1");
        }
        if self.settings.mock_brands {
            r["mock"] = json!("1");
        }
        let address = self.address_in(account, name, f.address, false).await?;
        r["address"] = json!(address);
        let profile=sid_of(call.post("trusthub","/v1/CustomerProfiles",json!({
            "FriendlyName":short(&format!("mados {name}")),"Email":f.email,"PolicySid":f.profile_policy,"StatusCallback":self.review_callback()
        })).await?,"BU")?;
        r["profile"] = json!(profile);
        let info = call.end_user(name, f.info_type, &f.info).await?;
        r["info"] = json!(info);
        let mut assign = vec![info];
        if let Some(representative) = &f.representative {
            let rep = call
                .end_user(
                    f.contact_name,
                    "authorized_representative_1",
                    representative,
                )
                .await?;
            r["representative"] = json!(rep);
            assign.push(rep);
        }
        let document=sid_of(call.post("trusthub","/v1/SupportingDocuments",json!({"FriendlyName":format!("{name} address"),"Type":"customer_profile_address","Attributes":stringify(&json!({"address_sids":address}))})).await?,"RD")?;
        r["addressDocument"] = json!(document);
        assign.push(document);
        assign.push(isv.clone());
        if let Some(reason) = call
            .file_bundle("CustomerProfiles", &profile, f.profile_policy, &assign)
            .await?
        {
            return Ok(Filed::refused(reason, None));
        }
        let messaging=sid_of(call.post("trusthub","/v1/TrustProducts",json!({
            "FriendlyName":short(&format!("mados {name} A2P")),"Email":f.email,"PolicySid":f.messaging_policy,"StatusCallback":self.review_callback()
        })).await?,"BU")?;
        r["messagingProfile"] = json!(messaging);
        let info = call.end_user(name, f.messaging_type, &f.messaging).await?;
        r["messagingInfo"] = json!(info);
        if let Some(reason) = call
            .file_bundle(
                "TrustProducts",
                &messaging,
                f.messaging_policy,
                &[info, profile.clone()],
            )
            .await?
        {
            return Ok(Filed::refused(reason, None));
        }
        self.handing_over(BRAND, account, asked_as, &r).await?;
        let brand=sid_of(call.post("messaging","/v1/a2p/BrandRegistrations",json!({
            "CustomerProfileBundleSid":profile,"A2PProfileBundleSid":messaging,"BrandType":if f.sole{"SOLE_PROPRIETOR"}else{"STANDARD"},
            "SkipAutomaticSecVet":(d["type"]=="low-volume").then_some(true),"Mock":self.settings.mock_brands.then_some(true)
        })).await?,"BN")?;
        r["brand"] = json!(brand);
        if let Err(e) = call.review_streams().await {
            fail(e.message);
        }
        Ok(Filed::kept(r))
    }

    pub(super) async fn resubmit_brand(
        &self,
        account: &str,
        d: &Value,
        earlier: &Review,
        asked_as: &str,
    ) -> Result<Option<Filed>, TwilioError> {
        let (Some(brand), Some(profile), Some(messaging)) = (
            earlier.resource("brand"),
            earlier.resource("profile"),
            earlier.resource("messagingProfile"),
        ) else {
            return Ok(None);
        };
        let call = self.review_sign_in(account).await?;
        let path = format!("/v1/a2p/BrandRegistrations/{brand}");
        let got = call.get("messaging", &path).await?;
        let mut known = earlier.resources.clone();
        if !matches!(text(&got["status"]), "FAILED" | "DELETION_FAILED") {
            known["resubmitted"] = json!(asked_as);
            self.reopen_review(&earlier.reference, &known).await?;
            return Ok(Some(Filed::kept(known)));
        }
        if nonempty(&got["tcr_id"]).is_none() {
            return Ok(None);
        }
        let f = brand_filing(d);
        if !truthy(f.address) {
            return Ok(Some(Filed::refused(
                "Give the business address.",
                Some("address"),
            )));
        }
        if ["info", "messagingInfo", "addressDocument"]
            .iter()
            .any(|key| known.get(*key).is_none())
        {
            let users = call.end_users_of("CustomerProfiles", profile).await?;
            let products = call.end_users_of("TrustProducts", messaging).await?;
            for (key, value) in [
                ("info", &users[f.info_type]),
                ("representative", &users["authorized_representative_1"]),
                ("addressDocument", &users["customer_profile_address"]),
                ("messagingInfo", &products[f.messaging_type]),
            ] {
                if !value.is_null() && known.get(key).is_none() {
                    known[key] = value.clone();
                }
            }
        }
        call.update_user(&known["info"], f.legal_name, &f.info)
            .await?;
        if let Some(rep) = &f.representative {
            call.update_user(&known["representative"], f.contact_name, rep)
                .await?;
        }
        call.update_user(&known["messagingInfo"], f.legal_name, &f.messaging)
            .await?;
        let address = self.address_in(account, f.legal_name, f.address, false).await?;
        known["address"] = json!(address);
        if let Some(sid) = known["addressDocument"].as_str() {
            call.post("trusthub",&format!("/v1/SupportingDocuments/{sid}"),json!({"FriendlyName":format!("{} address",f.legal_name),"Attributes":stringify(&json!({"address_sids":address}))})).await?;
        }
        for (kind, bundle, policy) in [
            ("CustomerProfiles", profile, f.profile_policy),
            ("TrustProducts", messaging, f.messaging_policy),
        ] {
            if let Some(reason) = call.file_bundle(kind, bundle, policy, &[]).await? {
                return Ok(Some(Filed::refused(reason, None)));
            }
        }
        let key = format!("ask:resubmit:{asked_as}");
        if self.claim_ask(&earlier.reference, &key, json!({})).await?
            && let Err(e) = call.post("messaging", &path, Value::Null).await
        {
            if refusal(&e) {
                self.drop_ask(&earlier.reference, &key).await?;
            }
            return Err(e);
        }
        known["resubmitted"] = json!(asked_as);
        if f.listed {
            known["listed"] = json!("1");
        }
        self.reopen_review(&earlier.reference, &known).await?;
        Ok(Some(Filed::kept(known)))
    }

    pub(crate) async fn brand(
        &self,
        reference: &str,
        ask: &BrandAsk,
        opts: &BrandOptions,
    ) -> Result<BrandAnswer, Error> {
        let review = self.review(reference).await?;
        let Some((review, sid)) = review
            .as_ref()
            .filter(|r| r.kind == BRAND && r.account == opts.account)
            .and_then(|r| Some((r, r.resource("brand")?)))
        else {
            return Ok(Done::Not(NotDone::new(
                "The carrier does not know this brand in the Sub-account.",
            )));
        };
        let by_hand = matches!(
            ask,
            BrandAsk::Vet | BrandAsk::Appeal { .. } | BrandAsk::Delete
        );
        let kind = json!(ask);
        let marker = format!(
            "ask:{}:{}",
            text(&kind["kind"]),
            opts.ask
                .clone()
                .unwrap_or_else(|| Uuid::new_v4().to_string())
        );
        let done = Done::Ok(BrandAnswered {
            facts: None,
            by_hand: by_hand.then_some(true),
        });
        let note = if let BrandAsk::Appeal {
            category,
            explanation,
        } = ask
        {
            json!({"category":category,"explanation":explanation})
        } else {
            json!({})
        };
        if !self.claim_ask(reference, &marker, note).await? {
            self.reopen_review(reference, &json!({})).await?;
            return Ok(done);
        }
        let call = match self.review_sign_in(&review.account).await {
            Ok(call) => call,
            Err(e) => {
                fail(e);
                self.drop_ask(reference, &marker).await?;
                return Ok(Done::Not(NotDone::new(UNREACHABLE)));
            }
        };
        let result = match ask {
            BrandAsk::ResendCode => {
                call.post(
                    "messaging",
                    &format!("/v1/a2p/BrandRegistrations/{sid}/SmsOtp"),
                    Value::Null,
                )
                .await
            }
            BrandAsk::RetryAuthentication { email } => {
                if let Err(e) = call.contact_email_in(&review.resources, email).await {
                    self.drop_ask(reference, &marker).await?;
                    return Ok(Done::Not(NotDone::new(carrier_words(
                        &e,
                        Some(
                            "Authentication+ was not sent again: the contact's email could not be given to the carrier first.",
                        ),
                    ))));
                }
                call.post(
                    "messaging",
                    &format!("/v1/a2p/BrandRegistrations/{sid}/2fa"),
                    Value::Null,
                )
                .await
            }
            _ => Ok(Value::Null),
        };
        if let Err(e) = result {
            let mut trouble = NotDone::new(carrier_words(&e, None));
            if refusal(&e) || e.not_written {
                self.drop_ask(reference, &marker).await?;
            } else {
                fail(e.message);
                self.reopen_review(reference, &json!({})).await?;
                trouble.unknown = Some(true);
            }
            return Ok(Done::Not(trouble));
        }
        self.reopen_review(reference, &json!({})).await?;
        Ok(done)
    }

    pub(crate) async fn confirm(
        &self,
        kind: ReviewKind,
        reference: &str,
        _code: &str,
    ) -> Result<bool, Error> {
        let review = self.review(reference).await?;
        let Some(review) = review.filter(|_| kind == ReviewKind::A2pBrand) else {
            return Ok(false);
        };
        let Some(sid) = nonempty(&review.resources["brand"]) else {
            return Ok(false);
        };
        let call = self.review_sign_in(&review.account).await?;
        Ok(call
            .get("messaging", &format!("/v1/a2p/BrandRegistrations/{sid}"))
            .await?["identity_status"]
            == "VERIFIED")
    }
}
fn first<'a>(o: &'a Value, names: &[&str]) -> &'a Value {
    names
        .iter()
        .find_map(|k| o.get(*k).filter(|v| !v.is_null()))
        .unwrap_or(&Value::Null)
}

fn brand_errors(value: &Value) -> Vec<Value> {
    array(value)
        .iter()
        .filter_map(|o| {
            let code = code_of(first(o, &["error_code", "code", "registrationerrorcode"]));
            let description = trim(text(first(
                o,
                &["description", "registrationerrordescription", "message"],
            )));
            (!description.is_empty() || code.is_some())
                .then(|| json!({"errorCode":code,"description":description}))
        })
        .collect()
}

fn asked_at(review: &Review, kind: &str) -> Option<i64> {
    let prefix = format!("ask:{kind}:");
    review
        .resources
        .as_object()?
        .iter()
        .filter_map(|(key, v)| {
            if !key.starts_with(&prefix) {
                return None;
            }
            let note: Value = serde_json::from_str(v.as_str()?).ok()?;
            date_parse(note["at"].as_str()?)
        })
        .max()
}

impl Signed<'_> {
    pub(super) async fn brand_facts(
        &self,
        review: &Review,
    ) -> Result<Option<(Value, &'static str)>, TwilioError> {
        let Some(sid) = review.resource("brand") else {
            return Ok(None);
        };
        let path = format!("/v1/a2p/BrandRegistrations/{sid}");
        let got = match self.get("messaging", &path).await {
            Ok(got) => got,
            Err(e) if e.status == 404 && review.has_ask("delete") => Value::Null,
            Err(e) => return Err(e),
        };
        if got.is_null() {
            return Ok(Some((json!({"status":"deleted"}), "approved")));
        }
        let status = brand_status(text(&got["status"]));
        let identity = identity(text(&got["identity_status"]));
        let errors = brand_errors(&got["errors"]);
        let mut facts = json!({
            "status":status,"identity":identity,"score":got["brand_score"].as_f64(),
            "registryId":nonempty(&got["tcr_id"]),"russell3000":got["russell_3000"]==true,
            "feedback":strings(&got["brand_feedback"]),"reason":nonempty(&got["failure_reason"]),
            "errors":errors,"at":nonempty(&got["date_updated"])
        });
        let verified = matches!(identity, Some("verified" | "vetted-verified"));
        let sole = review.resources["sole"] == "1" || got["brand_type"] == "SOLE_PROPRIETOR";
        if sole {
            facts["confirmation"] = json!(if verified { "confirmed" } else { "sent" });
        }
        if review.resources["listed"] == "1" {
            let mut failed = errors
                .iter()
                .filter(|e| {
                    matches!(
                        text(&e["errorCode"]),
                        "21736" | "21737" | "21738" | "21739" | "21740" | "21741"
                    )
                })
                .peekable();
            let auth = if verified {
                "verified"
            } else if failed.peek().is_none() {
                "pending"
            } else if failed.any(|e| {
                let s = text(&e["description"]).to_ascii_lowercase();
                s.contains("expire") || s.contains("time")
            }) {
                "expired"
            } else {
                "failed"
            };
            facts["authentication"] = json!(auth);
        }
        if review.has_ask("vet") {
            let vettings = self
                .list(
                    "messaging",
                    &format!("{path}/Vettings"),
                    json!({"VettingProvider":"aegis"}),
                )
                .await
                .unwrap_or_default();
            let since = asked_at(review, "vet").map(|ms| ms.div_euclid(1000) * 1000);
            let states = array(&vettings["data"])
                .iter()
                .chain(array(&vettings["results"]))
                .filter(|v| {
                    since.is_none_or(|since| {
                        date_parse(text(&v["date_created"])).is_some_and(|at| at >= since)
                    })
                })
                .map(|v| text(&v["vetting_status"]).to_uppercase())
                .collect::<HashSet<_>>();
            facts["vetting"] = json!(if identity == Some("vetted-verified")
                || states.contains("SUCCESS")
            {
                "vetted"
            } else if states.contains("FAILED") {
                "failed"
            } else {
                "pending"
            });
        }
        let in_flight = (sole && !verified)
            || facts["vetting"] == "pending"
            || facts["authentication"] == "pending"
            || review.has_ask("delete");
        let decision = match status {
            "failed" | "suspended" => "rejected",
            "deletion-failed" | "deleted" => "approved",
            "approved" if !in_flight => "approved",
            _ => "pending",
        };
        Ok(Some((facts, decision)))
    }
}
