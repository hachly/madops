// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use super::*;

fn digest_of(facts: &Value) -> String {
    let mut plain = facts.clone();
    if let Some(o) = plain.as_object_mut() {
        o.shift_remove("at");
    }
    sha256_hex(&stringify(&plain))[..16].to_owned()
}

fn review_data(review: &Review) -> Value {
    let mut data = json!({"kind":review.kind,"carrierId":review.reference,"outcome":review.status});
    if let Some(reason) = &review.reason {
        data["reason"] = json!(reason);
    }
    let problems = array(&review.detail["problems"]);
    if review.status == "rejected"
        && let Some(field) = problems.iter().flat_map(|p| array(&p["fields"])).next()
    {
        data["field"] = field.clone();
    }
    if review.kind == PORT && review.status == "approved" {
        let ported = review
            .resources
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| {
                let n = k.strip_prefix("ported:")?;
                Some(json!({"number":n,"ref":v}))
            })
            .collect::<Vec<_>>();
        data["ported"] = Value::Array(ported);
    }
    if let Some(facts) = &review.facts {
        data["brand"] = facts.clone();
    }
    if review.detail["notFiled"] == true
        || (review.reference.starts_with(UNKNOWN)
            && review.status == "rejected"
            && review.kind == BRAND
            && review.resource("brand").is_none()
            && review.facts.is_none())
    {
        data["notFiled"] = json!(true);
    }
    if review.kind == CAMPAIGN {
        data["problems"] = json!(problems);
        data["limits"] = json!(array(&review.detail["limits"]));
        data["vetted"] = json!(review.detail["vetted"] == true);
        if let Some(at) = review.detail.get("decidedAt") {
            data["decidedAt"] = at.clone();
        }
    }
    data
}

impl Signed<'_> {
    async fn find_unknown(&self, review: Review) -> Result<(Review, Option<bool>), Error> {
        let r = &review.resources;
        let mut found = None;
        match review.kind.as_str() {
            BRAND
                if r.get("brand").is_none()
                    && r.get("profile").is_some()
                    && r.get("messagingProfile").is_some() =>
            {
                let listed = self
                    .list(
                        "messaging",
                        "/v1/a2p/BrandRegistrations",
                        json!({"PageSize":1000}),
                    )
                    .await?;
                let brand = array(&listed["data"]).iter().find(|b| {
                    b["customer_profile_bundle_sid"] == r["profile"]
                        && b["a2p_profile_bundle_sid"] == r["messagingProfile"]
                });
                if let Some(sid) = brand.and_then(|b| b["sid"].as_str()) {
                    found = Some(json!({"brand":sid}));
                }
            }
            CAMPAIGN if r.get("campaign").is_none() => {
                let service = match review.resource("service") {
                    Some(s) => Some(s.into()),
                    None => self.service_named(&review.asked_as).await?,
                };
                if let Some(service) = service
                    && !self.client.shared_with(&review, &service).await?
                {
                    if let Some(campaign) = self.campaign_in(&service).await?
                        && (r.get("brand").is_none()
                            || campaign.brand.is_none()
                            || campaign.brand.as_deref() == review.resource("brand"))
                    {
                        found = Some(campaign.resources(&service));
                    } else if r.get("service").is_none() {
                        found = Some(json!({"service":service}));
                    }
                }
            }
            TOLL_FREE if r.get("verification").is_none() => {
                if let Some(number) = review.resource("number")
                    && let Some(v) = self.verification_for(number).await?
                {
                    found = Some(json!({"verification":v["sid"]}));
                }
            }
            BUNDLE => {
                if let Some(bundle) = review.resource("bundle") {
                    let got = self
                        .get(
                            "numbers",
                            &format!("/v2/RegulatoryCompliance/Bundles/{bundle}"),
                        )
                        .await?;
                    if got["status"] != "draft" {
                        return Ok((review, Some(true)));
                    }
                }
            }
            _ => {}
        }
        let age = review.age_seconds;
        let kept = match found {
            Some(found) => self.client.kept(&review, found).await?,
            None => review,
        };
        let key = match kept.kind.as_str() {
            BRAND => Some("brand"),
            CAMPAIGN => Some("campaign"),
            TOLL_FREE => Some("verification"),
            PORT => Some("port"),
            _ => None,
        };
        let filed = if key.is_some_and(|k| kept.resource(k).is_some()) {
            Some(true)
        } else {
            (age >= 3600.0).then_some(false)
        };
        Ok((kept, filed))
    }
}

impl Twilio {
    async fn port_decision(&self, review: &mut Review) -> Result<(), Error> {
        let Some(port) = nonempty(&review.resources["port"]) else {
            return Ok(());
        };
        let parent = self.parent_of(&review.account).await?;
        let path = format!("/v1/Porting/PortIn/{port}");
        let got = self
            .request(Call::new("GET", &path).host("numbers").parent(&parent))
            .await?;
        let state = text(&got["port_in_request_status"])
            .to_lowercase()
            .replace(|c| is_space(c) || matches!(c, '_' | '-'), "");
        let numbers = array(&got["phone_numbers"]);
        match state.as_str() {
            "completed" => {
                let mut ported = json!({});
                let options = BuyOptions {
                    account: review.account.clone(),
                    bundle_ref: None,
                    ask: None,
                };
                for number in numbers.iter().filter_map(|n| nonempty(&n["phone_number"])) {
                    if let Done::Ok(taken) = self.buy(number, &options).await? {
                        ported[format!("ported:{number}")] = json!(taken.reference);
                    }
                }
                self.kept(review, ported.clone()).await?;
                if let Some(object) = review.resources.as_object_mut() {
                    object.extend(ported.as_object().unwrap().clone());
                }
                review.status = "approved".into();
            }
            "canceled" | "cancelled" | "expired" | "actionrequired" => {
                let said = numbers
                    .iter()
                    .filter_map(|n| nonempty(&n["rejection_reason"]))
                    .collect::<Vec<_>>()
                    .join(" ");
                review.status = "rejected".into();
                review.reason = Some(if !said.is_empty() {
                    said
                } else if state == "expired" {
                    "The port request expired before the letter of authorisation was signed.".into()
                } else {
                    "The carrier could not complete the port.".into()
                });
                if state == "actionrequired"
                    && let Err(e) = self
                        .request(Call::new("DELETE", &path).host("numbers").parent(&parent))
                        .await
                {
                    fail(e);
                }
            }
            _ => {}
        }
        Ok(())
    }
    async fn caller_decision(&self, review: &mut Review) -> Result<(), Error> {
        let Some(phone) = nonempty(&review.resources["phone"]) else {
            return Ok(());
        };
        let path = format!("/2010-04-01/Accounts/{}", review.account);
        let ids = self
            .request(
                Call::new("GET", format!("{path}/OutgoingCallerIds.json"))
                    .query(json!({"PhoneNumber":phone})),
            )
            .await?;
        if array(&ids["outgoing_caller_ids"])
            .iter()
            .any(|c| c["phone_number"] == phone)
        {
            review.status = "approved".into();
            return Ok(());
        }
        let got = match self
            .request(Call::new(
                "GET",
                format!("{path}/Calls/{}.json", review.reference),
            ))
            .await
        {
            Ok(got) => got,
            Err(e) if e.status == 404 => json!({"status":"failed"}),
            Err(e) => return Err(e.into()),
        };
        let over = match text(&got["status"]) {
            "completed" => {
                "The call was answered but the code was not typed on the phone's keypad."
            }
            "no-answer" => "Nobody answered the carrier's call.",
            "busy" => "The number was busy.",
            "failed" => "The carrier could not call the number.",
            "canceled" => "The call was cancelled.",
            _ => return Ok(()),
        };
        review.status = "rejected".into();
        review.reason = Some(over.into());
        Ok(())
    }
    async fn check_review(&self, mut row: Review) -> Result<Review, Error> {
        if row.status != "pending" {
            return Ok(row);
        }
        let account = row.account.clone();
        let call = self.review_sign_in(&account).await?;
        if row.reference.starts_with(UNKNOWN)
            || (row.kind == CAMPAIGN && row.resource("campaign").is_none())
        {
            let (found, filed) = call.find_unknown(row).await?;
            row = found;
            match filed {
                None => return Ok(row),
                Some(false) => {
                    row.status = "rejected".into();
                    row.reason=Some("The carrier has no record of this filing, so it was not filed; submit it again.".into());
                    row.detail = json!({"notFiled":true});
                    self.decide_review(
                        &row.reference,
                        &row.status,
                        row.reason.as_deref(),
                        &row.detail,
                    )
                    .await?;
                    return Ok(row);
                }
                Some(true) => {}
            }
        }
        row.status = "pending".into();
        row.reason = None;
        match row.kind.as_str() {
            BRAND => {
                if let Some((facts, status)) = call.brand_facts(&row).await? {
                    row.status = status.into();
                    if status == "rejected" {
                        let said = nonempty(&facts["reason"])
                            .into_iter()
                            .chain(
                                array(&facts["errors"])
                                    .iter()
                                    .filter_map(|e| nonempty(&e["description"])),
                            )
                            .collect::<Vec<_>>()
                            .join(" ");
                        row.reason = Some(if !said.is_empty() {
                            said
                        } else if facts["status"] == "suspended" {
                            "The carriers suspended the brand.".into()
                        } else {
                            "The carrier did not register the brand.".into()
                        });
                    }
                    row.facts = Some(facts);
                }
            }
            CAMPAIGN if truthy(&row.resources["campaign"]) && truthy(&row.resources["service"]) => {
                let (status, reason, detail) = call.read_campaign(&row).await?;
                row.status = status.into();
                row.reason = reason;
                row.detail = detail;
            }
            BUNDLE if truthy(&row.resources["bundle"]) => {
                let path = format!(
                    "/v2/RegulatoryCompliance/Bundles/{}",
                    text(&row.resources["bundle"])
                );
                let got = call.get("numbers", &path).await?;
                match text(&got["status"]) {
                    "twilio-approved" | "provisionally-approved" => row.status = "approved".into(),
                    "twilio-rejected" => {
                        let evaluations = call
                            .get("numbers", &format!("{path}/Evaluations"))
                            .await
                            .unwrap_or_default();
                        let said = nonempty(&got["failure_reason"])
                            .map(str::to_owned)
                            .unwrap_or_else(|| {
                                regulatory::failures(&evaluations["results"][0])
                                    .iter()
                                    .map(|f| f.0)
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            });
                        row.status = "rejected".into();
                        row.reason = Some(with_details(
                            "The carrier did not approve the business details. Correct what it found, then submit them again.",
                            Some(&said),
                        ));
                    }
                    _ => {}
                }
            }
            TOLL_FREE if truthy(&row.resources["verification"]) => {
                let got = call
                    .get(
                        "messaging",
                        &format!(
                            "/v1/Tollfree/Verifications/{}",
                            text(&row.resources["verification"])
                        ),
                    )
                    .await?;
                match text(&got["status"]) {
                    "TWILIO_APPROVED" => row.status = "approved".into(),
                    "TWILIO_REJECTED" => {
                        let said = nonempty(&got["rejection_reason"])
                            .map(str::to_owned)
                            .unwrap_or_else(|| {
                                array(&got["rejection_reasons"])
                                    .iter()
                                    .filter_map(|r| nonempty(&r["reason"]))
                                    .collect::<Vec<_>>()
                                    .join(" ")
                            });
                        row.status = "rejected".into();
                        row.reason = Some(with_details(
                            "The carrier did not verify the number for texting. Correct what it found, then submit the verification again.",
                            Some(&said),
                        ));
                    }
                    _ => {}
                }
            }
            PORT => Box::pin(self.port_decision(&mut row)).await?,
            "caller-id" => self.caller_decision(&mut row).await?,
            _ => {}
        }
        if row.kind != CAMPAIGN
            || !truthy(&row.resources["campaign"])
            || !truthy(&row.resources["service"])
        {
            row.detail = json!({});
        }
        if row.status != "pending" {
            self.decide_review(
                &row.reference,
                &row.status,
                row.reason.as_deref(),
                &row.detail,
            )
            .await?;
        }
        Ok(row)
    }

    async fn report_review(&self, mut row: Review) -> Result<(), Error> {
        let brand = row.kind == BRAND;
        if !brand && (row.status == "pending" || row.reported) {
            return Ok(());
        }
        if brand && row.facts.is_none() && row.status != "pending" && !row.reported {
            row.facts = self
                .review_sign_in(&row.account)
                .await?
                .brand_facts(&row)
                .await?
                .map(|v| v.0);
        }
        let digest = row.facts.as_ref().map(digest_of);
        let report_no = brand.then(|| {
            let n = number(row.resource("reports").unwrap_or("0")) + 1.0;
            if n.is_finite() {
                js_number(n)
            } else {
                madops_base::z::number_string(n)
            }
        });
        let changed = digest
            .as_ref()
            .is_some_and(|hash| row.resources["facts"] != *hash);
        if brand && !changed && (row.status == "pending" || row.reported) {
            return Ok(());
        }
        let signed = self.review_sign_in(&row.account).await?;
        let mut id = format!(
            "review:{}:{}:{}",
            row.reference,
            &sha256_hex(&row.asked_as)[..16],
            row.status
        );
        if row.decisions > 0 {
            id.push_str(&format!(":{}", row.decisions));
        }
        let mut marks = json!({});
        if let Some(hash) = digest {
            id.push_str(&format!(":{hash}"));
            marks["facts"] = json!(hash);
        }
        if let Some(no) = report_no {
            id.push_str(&format!(":{no}"));
            marks["reports"] = json!(no);
        }
        let (status, _) = self
            .phone_event(
                &row.account,
                &signed.token,
                &id,
                "review",
                review_data(&row),
            )
            .await?;
        if !(200..300).contains(&status) {
            if status != 404 || self.not_kept_for(&row.reference).await? < 86_400.0 {
                return Ok(());
            }
        } else if row.resource("notKeptAt").is_some() {
            self.drop_ask(&row.reference, "notKeptAt").await?;
        }
        if !marks.as_object().unwrap().is_empty() {
            self.kept(&row, marks).await?;
        }
        if row.status != "pending" {
            self.reported_review(&row.reference).await?;
        }
        Ok(())
    }
    pub(super) async fn check_and_report(&self, row: Review) -> Result<(), Error> {
        self.report_review(self.check_review(row).await?).await
    }
    async fn follow_review(&self, row: Review) -> Result<(), Error> {
        let signed = self.review_sign_in(&row.account).await?;
        let Some((facts, _)) = signed.brand_facts(&row).await? else {
            return Ok(());
        };
        if row.resources["facts"] != digest_of(&facts)
            && let Some(reopened) = self.reopen_review(&row.reference, &json!({})).await?
        {
            self.check_and_report(reopened).await?;
        }
        Ok(())
    }

    pub(crate) async fn sweep_reviews(&self, account: Option<&str>) -> Result<(), Error> {
        for row in self.pending_reviews(account).await? {
            if let Err(e) = Box::pin(self.check_and_report(row)).await {
                fail(e);
            }
        }
        for row in self.decided_brands(account).await? {
            if let Err(e) = Box::pin(self.follow_review(row)).await {
                fail(e);
            }
        }
        for row in self.watched_reviews(account).await? {
            if let Err(e) =
                async { self.report_review(self.watch_campaign(row).await?).await }.await
            {
                fail(e);
            }
        }
        for row in self.moves().await? {
            if account.is_some_and(|s| s != row.account) {
                continue;
            }
            let id = format!("{}:{}", row.number_sid, js_number(row.asked_hours.floor()));
            if let Err(e) = self
                .finish_move(&row.account, &id, &row.number_sid, None, "retry", None)
                .await
            {
                fail(e);
            }
        }
        Ok(())
    }
}
