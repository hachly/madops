// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use super::*;
use madops_base::js::node_base64;

fn toll_free_use(key: &str) -> &'static str {
    match key {
        "customer-care" => "CUSTOMER_CARE",
        "marketing" => "MARKETING",
        "appointment-reminders" => "ACCOUNT_NOTIFICATIONS",
        "notifications" => "ACCOUNT_NOTIFICATIONS",
        "account-notifications" => "ACCOUNT_NOTIFICATIONS",
        "two-factor" => "TWO_FACTOR_AUTHENTICATION",
        "delivery" => "DELIVERY_NOTIFICATIONS",
        "delivery-notifications" => "DELIVERY_NOTIFICATIONS",
        "fraud-alerts" => "FRAUD_ALERT_MESSAGING",
        "security-alerts" => "SECURITY_ALERT",
        "events" => "EVENTS",
        "charity-nonprofit" => "CHARITY_NONPROFIT",
        "polling" => "POLLING_AND_VOTING_NON_POLITICAL",
        "public-service" => "PUBLIC_SERVICE_ANNOUNCEMENT",
        _ => "ACCOUNT_NOTIFICATIONS",
    }
}
fn opt_in(key: &str) -> Option<&'static str> {
    match key {
        "web-form" => Some("WEB_FORM"),
        "verbal" => Some("VERBAL"),
        "paper-form" => Some("PAPER_FORM"),
        "text" => Some("VIA_TEXT"),
        "qr-code" => Some("MOBILE_QR_CODE"),
        "import" => Some("IMPORT"),
        _ => None,
    }
}
fn business_type(key: &str) -> &'static str {
    match key {
        "sole-proprietorship" => "SOLE_PROPRIETOR",
        "non-profit" => "NON_PROFIT",
        "government" => "GOVERNMENT",
        "public" => "PUBLIC_PROFIT",
        _ => "PRIVATE_PROFIT",
    }
}
fn registration_authority(key: &str) -> &'static str {
    match key {
        "US" => "EIN",
        "CA" => "CBN",
        "GB" => "CRN",
        "AU" => "ABN",
        "NZ" => "NZBN",
        "FR" => "SIREN",
        "DE" => "USt-IdNr",
        "ES" => "CIF",
        "PT" => "NIF",
        "BR" => "CNPJ",
        "CH" => "UID",
        _ => "OTHER",
    }
}

fn volume_of(n: f64) -> &'static str {
    [
        (10, "10"),
        (100, "100"),
        (1000, "1,000"),
        (10000, "10,000"),
        (100000, "100,000"),
        (250000, "250,000"),
        (500000, "500,000"),
        (750000, "750,000"),
        (1000000, "1,000,000"),
        (5000000, "5,000,000"),
    ]
    .into_iter()
    .find_map(|(v, label)| (n <= v as f64).then_some(label))
    .unwrap_or("10,000,000+")
}

fn opt_in_type(d: &Value) -> &'static str {
    if let Some(kind) = opt_in(text(&d["optInType"])) {
        return kind;
    }
    let s = text(&d["optIn"]).to_ascii_lowercase();
    if s.match_indices("text").any(|(i, _)| {
        i == 0 || (!s.as_bytes()[i - 1].is_ascii_alphanumeric() && s.as_bytes()[i - 1] != b'_')
    }) {
        "VIA_TEXT"
    } else if ["web", "online", "form", "site"]
        .iter()
        .any(|word| s.contains(word))
    {
        "WEB_FORM"
    } else if s.contains("paper") {
        "PAPER_FORM"
    } else {
        "VERBAL"
    }
}

pub(super) fn is_upload(v: &Value) -> bool {
    v["fileName"].is_string() && v["contentBase64"].is_string() && v["contentType"].is_string()
}
pub(super) fn upload(path: &str, fields: Value, v: &Value) -> Call {
    Call::new("POST", path).host("numbersUpload").multipart(
        fields,
        "File",
        text(&v["fileName"]),
        text(&v["contentType"]),
        node_base64(text(&v["contentBase64"])),
    )
}

impl Signed<'_> {
    pub(super) async fn verification_for(
        &self,
        number: &str,
    ) -> Result<Option<Value>, TwilioError> {
        let listed = self
            .list(
                "messaging",
                "/v1/Tollfree/Verifications",
                json!({"TollfreePhoneNumberSid":number,"PageSize":20}),
            )
            .await?;
        Ok(array(&listed["verifications"])
            .iter()
            .find(|v| v["sid"].is_string())
            .cloned())
    }
}

impl Twilio {
    async fn editable(&self, v: &Value) -> Result<bool, Error> {
        if v["edit_allowed"] != true {
            return Ok(false);
        }
        let Some(until) = date_parse(text(&v["edit_expiration"])) else {
            return Ok(true);
        };
        Ok(until > self.review_time().await?)
    }

    pub(super) async fn file_toll_free(
        &self,
        account: &str,
        d: &Value,
        asked_as: &str,
    ) -> Result<Filed, TwilioError> {
        let Some(number) = self
            .number_by_ref(text(&d["numberRef"]))
            .await?
            .filter(|r| r.account_sid == account)
            .and_then(|r| r.number_sid)
        else {
            return Ok(Filed::refused(
                "The number is not in service in the Sub-account’s carrier account.",
                Some("id"),
            ));
        };
        let call = self.review_sign_in(account).await?;
        let earlier = call.verification_for(&number).await?;
        if let Some(v) = &earlier
            && v["status"] != "TWILIO_REJECTED"
        {
            return Ok(Filed::Kept {
                resources: json!({"verification":v["sid"]}),
                standing: Some(if v["status"] == "TWILIO_APPROVED" {
                    "approved"
                } else {
                    "pending"
                }),
            });
        }
        let business = &d["business"];
        let contact = &business["contact"];
        let Some(email) = self
            .settings
            .notices_email
            .as_deref()
            .or_else(|| nonempty(&contact["email"]))
        else {
            return Ok(Filed::not_set_up("toll-free verification"));
        };
        let Some(name) = nonempty(&business["name"]) else {
            return Ok(Filed::refused(
                "The carrier needs the business name for toll-free verification.",
                Some("business.name"),
            ));
        };
        let Some(website) = nonempty(&business["website"]) else {
            return Ok(Filed::refused(
                "The carrier needs the business website for toll-free verification.",
                Some("business.website"),
            ));
        };
        let proof = strings(&d["optInProof"])
            .into_iter()
            .filter(|s| s.starts_with("https://"))
            .collect::<Vec<_>>();
        if proof.is_empty() {
            return Ok(Filed::refused(
                "The carrier needs a link (https) to a picture of how people opt in, such as the form they fill in.",
                Some("optInProof"),
            ));
        }
        let privacy = nonempty(&d["privacyPolicyUrl"]);
        let terms = nonempty(&d["termsUrl"]);
        let use_case = text(&d["useCase"]);
        let summary = nonempty(&d["description"])
            .map(str::to_owned)
            .unwrap_or_else(|| {
                slice(
                    &format!(
                        "{} texts from {name} to people who opted in: {}",
                        use_case.replace('-', " "),
                        text(&d["optIn"])
                    ),
                    0,
                    Some(1000),
                )
            });
        let kind = business_type(text(&business["type"]));
        let (first, last) = names(text(&contact["name"]));
        let a = &business["address"];
        let mut form = json!({
            "BusinessName":name,"BusinessWebsite":website,"NotificationEmail":email,"UseCaseCategories":[toll_free_use(use_case)],
            "UseCaseSummary":summary,"ProductionMessageSample":slice(&strings(&d["samples"]).join("\n"),0,Some(1000)),
            "OptInImageUrls":proof,"OptInType":opt_in_type(d),"MessageVolume":volume_of(d["monthlyVolume"].as_f64().unwrap_or(1000.0)),
            "TollfreePhoneNumberSid":number,"ExternalReferenceId":asked_as,"BusinessType":kind
        });
        if truthy(a) {
            let (street, other) = street(a);
            form["BusinessStreetAddress"] = json!(street);
            if !other.is_empty() {
                form["BusinessStreetAddress2"] = json!(other);
            }
            for (key, field) in [
                ("BusinessCity", "city"),
                ("BusinessStateProvinceRegion", "region"),
                ("BusinessPostalCode", "postalCode"),
                ("BusinessCountry", "country"),
            ] {
                form[key] = a[field].clone();
            }
        }
        if !first.is_empty() {
            form["BusinessContactFirstName"] = json!(first);
            form["BusinessContactLastName"] = json!(last);
        }
        form["BusinessContactEmail"] = json!(nonempty(&contact["email"]));
        form["BusinessContactPhone"] = json!(nonempty(&contact["phone"]));
        if kind != "SOLE_PROPRIETOR"
            && let Some(registration) = nonempty(&business["registrationNumber"])
        {
            let country = nonempty(&business["registrationCountry"])
                .or_else(|| nonempty(&a["country"]))
                .unwrap_or("US")
                .to_uppercase();
            form["BusinessRegistrationNumber"] = json!(registration);
            form["BusinessRegistrationAuthority"] = json!(registration_authority(&country));
            form["BusinessRegistrationCountry"] = json!(country);
        }
        form["PrivacyPolicyUrl"] = json!(privacy);
        form["TermsAndConditionsUrl"] = json!(terms);
        form["OptInConfirmationMessage"] = json!(nonempty(&d["optInConfirmation"]));
        form["HelpMessageSample"] = json!(nonempty(&d["helpReply"]));
        form["AgeGatedContent"] = json!(d["ageGated"].as_bool());
        let path = "/v1/Tollfree/Verifications";
        if let Some(v) = &earlier
            && self.editable(v).await?
        {
            form["TollfreePhoneNumberSid"] = Value::Null;
            form["ExternalReferenceId"] = Value::Null;
            form["EditReason"] = json!("Corrected as the carrier asked.");
            self.handing_over(TOLL_FREE, account, asked_as, &json!({"number":number})).await?;
            call.post("messaging", &format!("{path}/{}", text(&v["sid"])), form)
                .await?;
            return Ok(Filed::kept(json!({"verification":v["sid"]})));
        }
        if privacy.is_none() {
            return Ok(Filed::refused(
                "The carrier needs a link to the business's privacy policy for toll-free verification.",
                Some("privacyPolicyUrl"),
            ));
        }
        if terms.is_none() {
            return Ok(Filed::refused(
                "The carrier needs a link to the business's terms and conditions for toll-free verification.",
                Some("termsUrl"),
            ));
        }
        if let Some(v) = &earlier
            && let Err(e) = call.delete(&format!("{path}/{}", text(&v["sid"]))).await
            && e.status != 404
        {
            return Err(e);
        }
        self.handing_over(TOLL_FREE, account, asked_as, &json!({"number":number})).await?;
        let sid = sid_of(call.post("messaging", path, form).await?, "HH")?;
        Ok(Filed::kept(json!({"verification":sid})))
    }

    pub(super) async fn file_port(&self, account: &str, d: &Value, asked_as: &str) -> Result<Filed, TwilioError> {
        if !self.settings.porting_enabled {
            return Ok(Filed::refused(
                "Number transfers are disabled in this environment.",
                None,
            ));
        }
        let numbers = strings(&d["numbers"]);
        let bill = &d["bill"];
        if !is_upload(bill) {
            return Ok(Filed::refused(
                "The carrier needs the latest bill from the current carrier, showing the account holder, the address and these numbers.",
                Some("bill"),
            ));
        }
        let Some(email) = nonempty(&d["authorisedEmail"]) else {
            return Ok(Filed::refused(
                "The carrier sends the letter of authorisation to the account holder to sign: give their email.",
                Some("authorisedEmail"),
            ));
        };
        let a = &d["address"];
        if !truthy(a) {
            return Ok(Filed::refused(
                "A port needs the address on the current carrier’s account.",
                Some("address"),
            ));
        }
        let parent = self.parent_of(account).await?;
        if !self.reviews.port_hooks.lock().await.contains(&parent) {
            let call = Call::new("POST", "/v1/Porting/Configuration/Webhook")
                .host("numbers")
                .json(json!({"port_in_target_url":format!("{}?port=1",self.review_callback())}))
                .parent(&parent);
            if let Err(error) = self.request(call).await {
                fail(error);
            }
            self.reviews.port_hooks.lock().await.insert(parent.clone());
        }
        let fields =
            json!({"document_type":"utility_bill","friendly_name":short(text(&bill["fileName"]))});
        let document = sid_of(
            self.request(upload("/v1/Documents", fields, bill).parent(&parent))
                .await?,
            "RD",
        )?;
        let pin = nonempty(&d["accountPin"]);
        let phone_numbers = numbers
            .iter()
            .map(|n| match pin {
                Some(pin) => json!({"phone_number":n,"pin":pin}),
                None => json!({"phone_number":n}),
            })
            .collect::<Vec<_>>();
        let (street, other) = street(a);
        let mut body = json!({
            "account_sid":account,"documents":[document],"phone_numbers":phone_numbers,
            "losing_carrier_information":{
                "customer_type":"Business","customer_name":nonempty(&d["businessName"]).unwrap_or_else(||text(&d["authorisedName"])),
                "account_number":text(&d["accountNumber"]),"account_telephone_number":numbers.first().copied().unwrap_or(""),
                "address":{"street":street,"street_2":other,"city":a["city"],"state":text(&a["region"]),"zip":text(&a["postalCode"]),"country":a["country"]},
                "authorized_representative":text(&d["authorisedName"]),"authorized_representative_email":email
            }
        });
        if let Some(email) = &self.settings.notices_email {
            body["notification_emails"] = json!([email]);
        }
        if let Some(submitted) = date_parse(text(&d["submittedAt"])) {
            body["target_port_in_date"] =
                json!(slice(&iso_ms(submitted + 8 * 86_400_000), 0, Some(10)));
        }
        self.handing_over(PORT, account, asked_as, &json!({"numbers":numbers.join(" ")})).await?;
        let made = self
            .request(
                Call::new("POST", "/v1/Porting/PortIn")
                    .host("numbers")
                    .parent(&parent)
                    .json(body),
            )
            .await?;
        let sid = text(&made["port_in_request_sid"]);
        if !sid.starts_with("KW") {
            return Err(TwilioError::new(
                502,
                "The carrier did not say which port request it made.",
                None,
            ));
        }
        Ok(Filed::kept(json!({"port":sid})))
    }
}
