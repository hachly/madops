// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use futures::future::join_all;
use madops_base::error::Error;
use madops_base::front::log::report_error;
use madops_base::identity::crypto::{hex, random_bytes};
use madops_base::indexmap::IndexSet;
use madops_base::record::invalid;
use madops_base::seams::declared::{
    Done,
    conversations::{
        ChannelError, ChannelQuality, ChannelStanding, ConnectResult, Connected, ConnectedAccount, OfferedAccount, PageChannel, PageFieldsPort,
        PageRevoked, PageSubscribe, PageSubscribed, SignedIn, whatsapp_pin,
    },
};
use madops_base::seams::networks::{CallError, Method, SignIn, TroubleKind, str};
use serde_json::{Value, json};
use std::collections::BTreeMap;

use super::{
    Meta, digits,
    graph::{Request, error, failure},
    items, label,
    templates::template_changes,
    valid_id,
};

const LIMIT: &str = "whatsapp_business_manager_messaging_limit";

struct Phone {
    waba: String,
    id: String,
    display: String,
    name: Option<String>,
    business: bool,
    cloud: bool,
}

struct Page {
    id: String,
    name: String,
    token: String,
    instagram: Option<(String, Option<String>, Option<String>)>,
}

fn account(channel: &str, id: &str, name: String, address: Option<String>, display_name: Option<String>, token: &str) -> ConnectedAccount {
    let abilities = if channel == "whatsapp" {
        vec!["messages", "templates", "calls"]
    } else {
        vec!["messages", "comments"]
    };
    ConnectedAccount {
        channel: channel.into(),
        name,
        address,
        external_id: id.into(),
        display_name,
        abilities: abilities.into_iter().map(str::to_owned).collect(),
        webhook_secret: Some(hex(&random_bytes(32))),
        key: Some(token.into()),
        business_app: None,
        quality: None,
        standing: None,
        direction: None,
    }
}

fn tier_limit(value: &Value) -> Option<f64> {
    let value = value.as_str()?.to_ascii_uppercase();
    let tier = value.strip_prefix("TIER_")?;
    let digits = tier.strip_suffix('K').unwrap_or(tier);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(digits.parse::<f64>().ok()? * if tier.ends_with('K') { 1000. } else { 1. })
}

fn verification(got: &Value) -> Option<String> {
    let status = str(&got["business_verification_status"])?.to_lowercase();
    let value = match status.as_str() {
        "pending_need_more_info" | "pending_submission" => "pending",
        "not_verified" => "not-verified",
        "verified" | "pending" | "rejected" | "expired" | "revoked" | "ineligible" | "failed" => status.as_str(),
        _ => return None,
    };
    Some(value.to_owned())
}

fn name_status(got: &Value) -> Option<String> {
    let status = str(&got["name_status"])?.to_uppercase();
    matches!(status.as_str(), "APPROVED" | "AVAILABLE_WITHOUT_REVIEW" | "PENDING_REVIEW" | "DECLINED" | "EXPIRED" | "NONE")
        .then(|| status.to_lowercase().replace('_', "-"))
}

fn rating(got: &Value) -> Option<&'static str> {
    match str(&got["quality_rating"])?.to_uppercase().as_str() {
        "GREEN" => Some("high"),
        "YELLOW" => Some("medium"),
        "RED" => Some("low"),
        _ => None,
    }
}

fn throttled(failed: &CallError) -> bool {
    matches!(failed, CallError::Trouble(trouble) if trouble.kind == TroubleKind::Throttled)
}

fn standing_changes(said: &Value, kept: &Value) -> Vec<Value> {
    if let Some(reason) = str(&said["revoked"]) {
        return vec![json!({"field":"deauthorize","value":{"reason":reason}})];
    }
    let (business, number, limit, standing) = (&said["business"], &said["number"], &said["limit"], &kept["standing"]);
    let mut changes = vec![];
    if kept["mayHeal"] == true && matches!(str(&number["health_status"]["can_send_message"]), Some("AVAILABLE" | "LIMITED")) {
        changes.push(json!({"field":"account_update","value":{"event":"DISABLED_UPDATE","ban_info":{"waba_ban_state":"REINSTATE"}}}));
    }
    if let Some(now) = rating(number).filter(|now| *now != "high" || kept["unchanged"] == true) {
        let was = &kept["quality"]["messagingLimit"];
        let limit = if limit.is_null() { was.clone() } else { json!(tier_limit(limit)) };
        if kept["quality"]["rating"] != now || limit.as_f64() != was.as_f64() {
            changes.push(json!({"field":"phone_number_quality_update","value":{"quality_rating":number["quality_rating"],"messaging_limit":limit}}));
        }
    }
    if verification(business).is_some_and(|now| standing["businessVerification"] != now) {
        changes.push(json!({"field":"account_update","value":{"business_verification_status":business["business_verification_status"]}}));
    }
    if name_status(number).is_some_and(|now| standing["nameStatus"] != now) {
        changes.push(json!({"field":"phone_number_name_update","value":{"decision":number["name_status"]}}));
    }
    changes
}

impl Meta {
    pub async fn connect(&self, channel: &str, credentials: &BTreeMap<String, String>, include_linked: bool) -> Result<ConnectResult, Error> {
        let result = if channel == "whatsapp" {
            self.connect_whatsapp(credentials).await
        } else {
            self.connect_pages(channel, credentials, include_linked).await
        };
        let label = label(channel);
        let error = match result {
            Err(CallError::Other(error)) if error.as_tool().is_some() => return Err(error),
            Err(error) => error,
            Ok(done) => return Ok(done),
        };
        Ok(Done::refused(match error {
            CallError::Trouble(t) => t.message,
            CallError::Unreached(e) => format!("{label} could not be reached: {}", e.message),
            CallError::Other(e) => format!("{label} failed: {e}"),
        }))
    }

    async fn connect_whatsapp(&self, c: &BTreeMap<String, String>) -> Result<ConnectResult, CallError> {
        let label = "WhatsApp";
        let Some(code) = c.get("code").filter(|s| !s.is_empty()) else {
            return Ok(Done::refused(
                "WhatsApp connects through its sign-in (Embedded Signup); its code is missing.",
            ));
        };
        let named = c.get("wabaId");
        let number = c.get("phoneNumberId");
        if named.is_some_and(|s| !valid_id(s)) || number.is_some_and(|s| !valid_id(s)) {
            return Ok(Done::refused(
                "The WhatsApp account or number the sign-in named is not an id WhatsApp gives.",
            ));
        }
        let asks_pin = |message: String| CallError::Other(invalid("credentials.pin", message).into());
        let own_pin = c.get("pin").filter(|s| !s.is_empty());
        if own_pin.is_some_and(|pin| pin.len() != 6 || !pin.bytes().all(|b| b.is_ascii_digit())) {
            return Err(asks_pin("A two-step PIN has six digits.".to_owned()));
        }
        let token = self.exchange(code, c.get("redirectUri").map(String::as_str), label).await?;
        let wabas = if let Some(id) = named {
            IndexSet::from([id.clone()])
        } else {
            self.granted(&token, label)
                .await?
                .into_iter()
                .filter(|(scope, _)| matches!(scope.as_str(), "whatsapp_business_management" | "whatsapp_business_messaging"))
                .flat_map(|(_, targets)| targets)
                .filter(|id| valid_id(id))
                .collect()
        };
        if wabas.is_empty() {
            return Ok(Done::refused(
                "The sign-in shared no WhatsApp Business account. Sign in again and choose the account and number to connect.",
            ));
        }
        let mut found = vec![];
        for waba in wabas {
            let req = Request::get(format!("/{waba}/phone_numbers"))
                .with(&[
                    ("fields", "id,display_phone_number,verified_name,platform_type,is_on_biz_app"),
                    ("limit", "100"),
                ])
                .within(30_000);
            let got = self.object(req, Some(&token), label, "reading the account's numbers").await?;
            for n in items(&got["data"]) {
                let (Some(id), Some(display)) = (str(&n["id"]), str(&n["display_phone_number"])) else {
                    continue;
                };
                if !valid_id(id) || number.is_some_and(|s| s != id) {
                    continue;
                }
                found.push(Phone {
                    waba: waba.clone(),
                    id: id.into(),
                    display: digits(display),
                    name: str(&n["verified_name"]).map(str::to_owned),
                    business: n["is_on_biz_app"] == true,
                    cloud: n["platform_type"] == "CLOUD_API",
                });
            }
        }
        if found.is_empty() {
            return Ok(Done::refused(
                "The sign-in shared no WhatsApp number we can connect. Sign in again and add a number.",
            ));
        }
        let wabas: IndexSet<_> = found.iter().map(|n| n.waba.as_str()).collect();
        for waba in &wabas {
            self.object(
                Request::post(format!("/{waba}/subscribed_apps")).within(30_000),
                Some(&token),
                label,
                "subscribing to the account's messages",
            )
            .await?;
        }
        let mut pinned: IndexSet<&str> = IndexSet::new();
        for n in &found {
            if n.business || n.cloud {
                continue;
            }
            let pin = match own_pin {
                Some(pin) => pin.clone(),
                None => whatsapp_pin(&self.platform.key("whatsapp-pin")?, &n.id)?,
            };
            let req = Request::post(format!("/{}/register", n.id))
                .json(json!({"messaging_product":"whatsapp","pin":pin}))
                .within(30_000);
            if let Some(e) = failure(&self.request(req, &token).await?) {
                if e.code == Some(133005.) {
                    return Err(asks_pin(if own_pin.is_some() {
                        format!("That is not the two-step PIN of +{}. Check it, or change it in WhatsApp Manager, then connect again.", n.display)
                    } else {
                        format!(
                            "+{} already has a two-step PIN. Connect again with it: it stays as it is. If nobody knows it, change it in WhatsApp Manager first.",
                            n.display
                        )
                    }));
                }
                return Ok(Done::refused(format!("WhatsApp did not register +{} for sending: {}", n.display, e.said)));
            }
            if own_pin.is_none() {
                pinned.insert(&n.id);
            }
        }
        for n in &found {
            self.keep(&n.id, &n.waba, &n.display).await?;
        }
        for n in found.iter().filter(|n| n.business) {
            for sync in ["smb_app_state_sync", "history"] {
                let req = Request::post(format!("/{}/smb_app_data", n.id))
                    .json(json!({"messaging_product":"whatsapp","sync_type":sync}))
                    .within(30_000);
                match self.request(req, &token).await {
                    Err(e) => report_error("conversations.meta", &e.to_string()),
                    Ok(answer) => {
                        if let Some(e) = failure(&answer) {
                            report_error(
                                "conversations.meta",
                                &format!("WhatsApp did not start the {sync} import for +{}: {}", n.display, e.said),
                            );
                        }
                    }
                }
            }
        }
        let (mut verified, mut read) = (vec![], vec![]);
        tokio::join!(
            async {
                for waba in &wabas {
                    verified.push(self.read_fields(&token, waba, "business_verification_status").await);
                }
            },
            async {
                for some in found.chunks(4) {
                    let each = some.iter().map(|n| async { tokio::join!(self.read_fields(&token, &n.id, "quality_rating,name_status"), self.read_fields(&token, &n.id, LIMIT)) });
                    read.extend(join_all(each).await);
                }
            }
        );
        let verified: BTreeMap<_, _> = wabas.iter().zip(&verified).map(|(waba, got)| (*waba, verification(got))).collect();
        let mut standings = BTreeMap::new();
        for (n, (got, limit)) in found.iter().zip(&read) {
            let quality = rating(got).map(|s| ChannelQuality {
                rating: s.into(),
                messaging_limit: tier_limit(&limit[LIMIT]),
            });
            let standing = ChannelStanding {
                name_status: name_status(got),
                name_rejection: None,
                business_verification: verified[n.waba.as_str()].clone(),
                pin_set: pinned.contains(n.id.as_str()).then_some(true),
            };
            standings.insert(&n.id, (quality, standing));
        }
        let accounts = found
            .iter()
            .map(|n| {
                let display = format!("+{}", n.display);
                let mut a = account(
                    "whatsapp",
                    &n.id,
                    n.name.clone().unwrap_or_else(|| display.clone()),
                    Some(display),
                    n.name.clone(),
                    &token,
                );
                let (quality, standing) = standings[&n.id].clone();
                a.quality = quality;
                a.standing = Some(standing);
                a.business_app = n.business.then_some(true);
                a
            })
            .collect();
        Ok(Done::Ok(Connected { accounts, offered: vec![], signed_in: None }))
    }

    async fn read_fields(&self, token: &str, id: &str, fields: &str) -> Value {
        let req = Request::get(format!("/{id}")).with(&[("fields", fields)]).within(15_000);
        self.request(req, token)
            .await
            .ok()
            .filter(|a| failure(a).is_none())
            .map(|a| a.json())
            .unwrap_or_default()
    }

    async fn connect_pages(&self, channel: &str, c: &BTreeMap<String, String>, include_linked: bool) -> Result<ConnectResult, CallError> {
        let label = label(channel);
        let given = c.get("userToken").filter(|s| !s.is_empty()).cloned();
        if given.is_some() && c.get("app") != Some(&self.id) {
            return Ok(Done::refused(format!("{label}: that sign-in was for another Meta app.")));
        }
        let only: Option<Vec<&str>> = c.get("only").map(|o| o.split(',').filter(|s| !s.is_empty()).collect());
        let user = match &given {
            Some(user) => user.clone(),
            None => {
                let Some(code) = c.get("code").filter(|s| !s.is_empty()) else {
                    return Ok(Done::refused(format!(
                        "{label} connects through Facebook's sign-in; its code is missing."
                    )));
                };
                let short = self.exchange(code, Some(&self.sign_in()?.redirect_uri(channel)), label).await?;
                self.long_lived(short, label).await?
            }
        };
        let mut pages = vec![];
        let mut after: Option<String> = None;
        for _ in 0..20 {
            let mut req = Request::get("/me/accounts")
                .with(&[
                    ("fields", "id,name,access_token,tasks,instagram_business_account{id,username,name}"),
                    ("limit", "100"),
                ])
                .within(30_000);
            if let Some(v) = after {
                req = req.with(&[("after", &v)]);
            }
            let got = self.object(req, Some(&user), label, "reading the Pages shared").await?;
            let data = items(&got["data"]);
            for p in data {
                let (Some(id), Some(token)) = (str(&p["id"]), str(&p["access_token"])) else {
                    continue;
                };
                if !valid_id(id)
                    || p["tasks"]
                        .as_array()
                        .is_some_and(|t| !t.iter().any(|v| v == "MESSAGING" || v == "MANAGE"))
                {
                    continue;
                }
                let ig = &p["instagram_business_account"];
                let instagram = str(&ig["id"]).filter(|id| valid_id(id)).map(|id| {
                    (
                        id.to_owned(),
                        str(&ig["username"]).map(str::to_owned),
                        str(&ig["name"]).map(str::to_owned),
                    )
                });
                pages.push(Page {
                    id: id.into(),
                    name: str(&p["name"]).unwrap_or(id).into(),
                    token: token.into(),
                    instagram,
                });
            }
            after = str(&got["paging"]["cursors"]["after"]).map(str::to_owned);
            if data.is_empty() || after.is_none() || str(&got["paging"]["next"]).is_none() {
                break;
            }
        }
        if let Some(only) = &only {
            pages.retain(|p| only.contains(&p.id.as_str()) || p.instagram.as_ref().is_some_and(|(id, _, _)| only.contains(&id.as_str())));
        }
        if pages.is_empty() {
            return Ok(Done::refused(
                "The sign-in shared no Page this person can answer messages for. Sign in again and choose the Pages to connect.",
            ));
        }
        if channel == "instagram" && !pages.iter().any(|p| p.instagram.is_some()) {
            return Ok(Done::refused(
                "None of the Pages shared has a professional Instagram account linked. Link the Instagram account to its Facebook Page (a personal account must switch to a professional one first), then sign in again.",
            ));
        }
        for page in &pages {
            if channel == "instagram" && !include_linked && page.instagram.is_none() {
                continue;
            }
            if let Some(reason) = self.subscribe_page(&page.id, &page.token, label, &page.name).await?.refused {
                report_error(
                    "conversations.meta",
                    &format!(
                        "{label}: {} took no reactions or edits ({reason}); subscribed to its messages without them.",
                        page.name
                    ),
                );
            }
        }
        let mut facebook = vec![];
        let mut instagram = vec![];
        for p in pages {
            facebook.push(account("facebook", &p.id, p.name.clone(), None, Some(p.name), &p.token));
            if let Some((id, username, name)) = p.instagram {
                instagram.push(account(
                    "instagram",
                    &id,
                    username.as_ref().or(name.as_ref()).unwrap_or(&id).clone(),
                    username.as_ref().map(|s| format!("@{s}")),
                    name.or(username),
                    &p.token,
                ));
            }
        }
        let (mut accounts, linked) = if channel == "facebook" {
            (facebook, instagram)
        } else {
            (instagram, facebook)
        };
        let offered = linked
            .iter()
            .map(|a| OfferedAccount {
                channel: a.channel.clone(),
                name: a.name.clone(),
                external_id: a.external_id.clone(),
            })
            .collect();
        if include_linked {
            accounts.extend(linked);
        }
        let signed_in = given.is_none().then(|| SignedIn { provider: "meta".into(), app: self.id.clone(), token: user.clone() });
        Ok(Done::Ok(Connected { accounts, offered, signed_in }))
    }

    pub(super) async fn leave_page(&self, channel: &str, key: &str) -> Result<(), CallError> {
        let label = label(channel);
        let page = self.object(Request::get("/me").with(&[("fields", "id,instagram_business_account")]).within(10_000), Some(key), label, "reading its Page").await?;
        let Some(id) = str(&page["id"]).filter(|id| valid_id(id)) else { return Ok(()) };
        let other = if channel == "facebook" { str(&page["instagram_business_account"]["id"]) } else { Some(id) };
        if let Some(other) = other
            && self.connection(other).await?.is_some()
        {
            return Ok(());
        }
        if self.leadgen && self.brings_leads(id).await? {
            return Ok(());
        }
        let app = format!("{}|{}", self.id, self.secret);
        self.object(Request::new(Method::Delete, format!("/{id}/subscribed_apps")).within(10_000), Some(&app), label, "taking our app off its Page").await?;
        Ok(())
    }

    fn page_fields(&self, older: bool) -> Vec<String> {
        let mut fields = vec!["messages", "messaging_postbacks", "message_deliveries", "message_reads", "message_echoes"];
        if !older {
            fields.extend(["message_reactions", "message_edits", "messaging_referrals"]);
        }
        fields.push("feed");
        if self.leadgen {
            fields.push("leadgen");
        }
        fields.into_iter().map(str::to_owned).collect()
    }

    async fn subscribe_page(&self, target: &str, token: &str, label: &str, name: &str) -> Result<PageSubscribed, CallError> {
        let req = |fields: &[String]| {
            Request::post(format!("/{target}/subscribed_apps"))
                .form("subscribed_fields", fields.join(","))
                .within(30_000)
        };
        let fields = self.page_fields(false);
        let answer = self.request(req(&fields), token).await?;
        let Some(e) = failure(&answer) else {
            return Ok(PageSubscribed { fields, refused: None });
        };
        let what = format!("subscribing {name} to its messages");
        if !e.fields_refused() {
            return Err(e.subscribe_trouble(label, &what).into());
        }
        let older = self.page_fields(true);
        if let Some(failed) = failure(&self.request(req(&older), token).await?) {
            return Err(failed.subscribe_trouble(label, &what).into());
        }
        Ok(PageSubscribed {
            fields: older,
            refused: Some(e.said),
        })
    }
}

#[async_trait]
impl PageFieldsPort for Meta {
    fn fields(&self) -> Vec<String> {
        self.page_fields(false)
    }
    async fn subscribe(&self, r: &PageSubscribe) -> Result<PageSubscribed, Error> {
        self.subscribe_detailed(r).await.map_err(|e| e.error)
    }
    async fn subscribe_detailed(&self, r: &PageSubscribe) -> Result<PageSubscribed, ChannelError> {
        let id = &r.account;
        if r.channel == PageChannel::Facebook {
            if !valid_id(id) {
                return Err(Error::other(format!("Messenger: {id} is not an id Meta gives a Page.")).into());
            }
            Ok(self.subscribe_page(id, &r.key, "Messenger", &format!("Page {id}")).await?)
        } else {
            Ok(self
                .subscribe_page("me", &r.key, "Instagram", &format!("the Page of Instagram account {id}"))
                .await?)
        }
    }
    async fn subscribed(&self, r: &PageSubscribe) -> Result<Result<Vec<String>, String>, ChannelError> {
        let (target, label) = if r.channel == PageChannel::Facebook { (r.account.as_str(), "Messenger") } else { ("me", "Instagram") };
        if target != "me" && !valid_id(target) {
            return Err(Error::other(format!("Messenger: {target} is not an id Meta gives a Page.")).into());
        }
        let mut after: Option<String> = None;
        loop {
            let mut req = Request::get(format!("/{target}/subscribed_apps")).with(&[("limit", "100")]).within(30_000);
            if let Some(after) = &after {
                req = req.with(&[("after", after)]);
            }
            let got = self.object(req, Some(&r.key), label, "reading the apps on its Page").await?;
            let apps = got["data"].as_array().filter(|apps| apps.iter().all(|app| str(&app["id"]).is_some()));
            let Some(apps) = apps else {
                return Err(Error::other(format!("{label} did not name the apps on the Page.")).into());
            };
            if let Some(ours) = apps.iter().find(|app| str(&app["id"]) == Some(self.id.as_str())) {
                return Ok(Ok(items(&ours["subscribed_fields"]).iter().filter_map(str).map(str::to_owned).collect()));
            }
            let next = str(&got["paging"]["cursors"]["after"]).filter(|_| str(&got["paging"]["next"]).is_some()).map(str::to_owned);
            if next.is_none() || next == after {
                break;
            }
            after = next;
        }
        let page = self.object(Request::get("/me").with(&[("fields", "id")]).within(30_000), Some(&r.key), label, "reading its Page").await?;
        let page = str(&page["id"]).unwrap_or_default();
        let may_see = self.granted(&r.key, label).await?.iter().any(|(right, pages)| right == "pages_manage_metadata" && (pages.is_empty() || pages.iter().any(|id| id == page)));
        if !may_see {
            return Err(Error::other(format!("{label} shows this key no apps on the Page, and the key may not read them.")).into());
        }
        let mut reason = "Its Page no longer sends messages here: the connection was removed at Facebook.".to_owned();
        if self.leadgen {
            let channel = if r.channel == PageChannel::Facebook { "facebook" } else { "instagram" };
            if self.tells_of_leads(page, channel, &r.account).await? {
                reason.push_str(" Until then, new leads from this Page's ads arrive up to an hour late.");
            }
        }
        Ok(Err(reason))
    }
    async fn read_standing(&self, account: &str, key: &str, templates: bool) -> Result<Value, ChannelError> {
        let Some(n) = self.by_id(account).await? else { return Ok(Value::Null) };
        let read = |id: String, fields: &'static str| async move {
            self.one_account(Request::get(format!("/{id}")).with(&[("fields", fields)]).within(15_000), key, "reading the number again").await
        };
        let (business, number, limit) = tokio::join!(
            read(n.waba.clone(), "business_verification_status"),
            read(n.id.clone(), "name_status,quality_rating,health_status"),
            read(n.id.clone(), LIMIT)
        );
        let limit = match limit {
            Err(failed) if throttled(&failed) => return Err(failed.into()),
            limit => limit.unwrap_or_default(),
        };
        let mut said = json!({ "business": business?, "number": number?, "limit": limit[LIMIT] });
        if templates {
            match self.templates(&n.waba, key).await {
                Ok(listed) => said["templates"] = json!(listed),
                Err(failed) if throttled(&failed) => return Err(failed.into()),
                Err(failed) => report_error("conversations.meta", &format!("The templates of WhatsApp account {account} were not read: {}", error(failed))),
            }
        }
        Ok(said)
    }
    async fn tell_standing(&self, account: &str, said: &Value, kept: &Value) -> Result<(), ChannelError> {
        let mut changes = standing_changes(said, kept);
        if let Some(listed) = said["templates"].as_array() {
            changes.extend(template_changes(listed, items(&kept["templates"])));
        }
        if !changes.is_empty() {
            self.standing_changed(account, changes).await?;
        }
        Ok(())
    }
    async fn revoked(&self, r: &PageRevoked) -> Option<Result<bool, Error>> {
        Some(self.page_revoked(r).await)
    }
}
