// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::front::log::report_error;
use madops_base::identity::crypto::{hex, hmac_sha256, random_bytes};
use madops_base::indexmap::IndexSet;
use madops_base::seams::declared::{
    Done,
    conversations::{
        ChannelError, ChannelQuality, ChannelStanding, ConnectResult, Connected, ConnectedAccount, OfferedAccount, PageChannel, PageFieldsPort,
        PageRevoked, PageSubscribe, PageSubscribed, SignedIn,
    },
};
use madops_base::seams::networks::{CallError, SignIn, str};
use serde_json::{Value, json};
use std::collections::BTreeMap;

use super::{
    Meta, digits,
    graph::{Request, failure},
    items, label, valid_id,
};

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

impl Meta {
    pub async fn connect(&self, channel: &str, credentials: &BTreeMap<String, String>, include_linked: bool) -> ConnectResult {
        let result = if channel == "whatsapp" {
            self.connect_whatsapp(credentials).await
        } else {
            self.connect_pages(channel, credentials, include_linked).await
        };
        let label = label(channel);
        result.unwrap_or_else(|e| {
            Done::refused(match e {
                CallError::Trouble(t) => t.message,
                CallError::Unreached(e) => format!("{label} could not be reached: {}", e.message),
                CallError::Other(e) => format!("{label} failed: {e}"),
            })
        })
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
        for n in &found {
            if n.business || n.cloud {
                continue;
            }
            let hash = hmac_sha256(&self.platform.key("whatsapp-pin")?, n.id.as_bytes());
            let pin = format!("{:06}", u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]]) % 1_000_000);
            let req = Request::post(format!("/{}/register", n.id))
                .json(json!({"messaging_product":"whatsapp","pin":pin}))
                .within(30_000);
            if let Some(e) = failure(&self.request(req, &token).await?) {
                if e.code == Some(133005.) {
                    return Ok(Done::refused(format!(
                        "+{} has a two-step verification PIN set elsewhere: turn it off in WhatsApp Manager, then connect it again.",
                        n.display
                    )));
                }
                return Ok(Done::refused(format!("WhatsApp did not register +{} for sending: {}", n.display, e.said)));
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
        let mut verified = BTreeMap::new();
        for waba in wabas {
            let got = self.read_fields(&token, waba, "business_verification_status").await;
            let status = str(&got["business_verification_status"]).unwrap_or("").to_lowercase();
            let value = match status.as_str() {
                "pending_need_more_info" | "pending_submission" => Some("pending"),
                "not_verified" => Some("not-verified"),
                "verified" | "pending" | "rejected" | "expired" | "revoked" | "ineligible" | "failed" => Some(status.as_str()),
                _ => None,
            };
            verified.insert(waba, value.map(str::to_owned));
        }
        let mut standings = BTreeMap::new();
        for n in &found {
            let got = self.read_fields(&token, &n.id, "quality_rating,name_status").await;
            let limit = self.read_fields(&token, &n.id, "whatsapp_business_manager_messaging_limit").await;
            let rating = match str(&got["quality_rating"]).unwrap_or("").to_uppercase().as_str() {
                "GREEN" => Some("high"),
                "YELLOW" => Some("medium"),
                "RED" => Some("low"),
                _ => None,
            };
            let quality = rating.map(|s| ChannelQuality {
                rating: s.into(),
                messaging_limit: tier_limit(&limit["whatsapp_business_manager_messaging_limit"]),
            });
            let status = str(&got["name_status"]).unwrap_or("").to_uppercase();
            let name_status = matches!(
                status.as_str(),
                "APPROVED" | "AVAILABLE_WITHOUT_REVIEW" | "PENDING_REVIEW" | "DECLINED" | "EXPIRED" | "NONE"
            )
            .then(|| status.to_lowercase().replace('_', "-"));
            let standing = ChannelStanding {
                name_status,
                name_rejection: None,
                business_verification: verified[n.waba.as_str()].clone(),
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

    fn page_fields(&self, older: bool) -> Vec<String> {
        let mut fields = vec!["messages", "messaging_postbacks", "message_deliveries", "message_reads", "message_echoes"];
        if !older {
            fields.extend(["message_reactions", "message_edits"]);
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
    async fn revoked(&self, r: &PageRevoked) -> Option<Result<bool, Error>> {
        Some(self.page_revoked(r).await)
    }
}
