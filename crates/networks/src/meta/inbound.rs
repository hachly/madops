// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use axum::http::Method;
use madops_base::db::Database;
use madops_base::error::Error;
use madops_base::front::{
    Answer, Incoming, Reply,
    log::{Severity, log, report_error},
    rest::{body_text, parse_json},
};
use madops_base::identity::crypto::same_bytes;
use madops_base::indexmap::IndexMap;
use madops_base::json::{js_cmp, js_number, stringify};
use madops_base::kit::db::find_provider_connection;
use madops_base::seams::declared::{
    conversations::{PageChannel, PageRevoked},
    marketing::meta_lead_receiver,
};
use madops_base::seams::networks::{MetaLeadNotice, app_secret_proof, obj, str};
use madops_base::shared::{delivery::refused_for_now, js::slice};
use madops_base::z::{string_to_number, value_string};
use serde_json::{Value, json};

use super::{Meta, Webhook, items};
use crate::{deliver, sign_in::query};

const MAX_BYTES: usize = 8 * 1024 * 1024;
const RECEIVE: &str = "/conversations/events/receive";

fn signed<'a>(mut secrets: impl Iterator<Item = &'a String>, body: &str, signature: &str) -> bool {
    if signature.len() != 71 || !signature.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("sha256=")) {
        return false;
    }
    let given = signature[7..].to_ascii_lowercase();
    secrets.any(|s| !s.is_empty() && same_bytes(app_secret_proof(s, body).as_bytes(), given.as_bytes()))
}

fn webhook_id(value: &Value) -> Option<String> {
    if let Some(n) = value.as_f64().filter(|n| n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0) {
        return Some(js_number(n));
    }
    str(value).map(str::to_owned)
}

fn text(status: u16, body: &str) -> Answer {
    Reply::default().body(status, Some("text/plain;charset=UTF-8"), body.as_bytes().to_vec())
}
fn received() -> Answer {
    text(200, "EVENT_RECEIVED")
}
fn again() -> Answer {
    text(503, "try again")
}

impl Webhook {
    #[cfg(feature = "harness")]
    pub async fn harness(platform: madops_base::Platform, bridge: std::sync::Arc<dyn madops_base::harness::HarnessBridge>, req: Incoming) -> Answer {
        use madops_base::front::harness::unexpected;
        use madops_base::seams::networks::bridge::call;

        let options = match call(bridge.as_ref(), "fakes/marketing/options", vec![]).await {
            Ok(options) => options,
            Err(error) => {
                unexpected(&error.message, "meta.webhook");
                return again();
            }
        };
        let Some(secret) = str(&options["metaAds"]["appSecret"]) else {
            unexpected("Missing Meta Ads app secret", "meta.webhook");
            return again();
        };
        Self {
            platform,
            verify: "test-verify-token".into(),
            messages: None,
            leads: vec![secret.to_owned()],
        }
        .fetch(req)
        .await
    }

    fn lead_error(&self, error: &Error) {
        #[cfg(feature = "harness")]
        if crate::harness(&self.platform) {
            return madops_base::front::harness::unexpected(&error.to_string(), "meta.webhook");
        }
        report_error("meta.webhook", &error.to_string());
    }

    pub async fn fetch(&self, req: Incoming) -> Answer {
        if req.method == Method::GET {
            let get = query(req.url.query().unwrap_or_default());
            if get("hub.mode").as_deref() == Some("subscribe")
                && get("hub.verify_token").is_some_and(|t| same_bytes(t.as_bytes(), self.verify.as_bytes()))
                && let Some(challenge) = get("hub.challenge")
                    .filter(|c| (1..=128).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
            {
                return Reply::default().body(200, Some("text/plain"), challenge.into_bytes());
            }
            return text(403, "forbidden");
        }
        if req.method != Method::POST {
            return text(405, "method not allowed");
        }
        let length = string_to_number(req.header("content-length").as_deref().unwrap_or("0"));
        if length.is_finite() && length > MAX_BYTES as f64 {
            return text(413, "too large");
        }
        let body = body_text(&req);
        if body.len() > MAX_BYTES {
            return text(413, "too large");
        }
        let signature = req.header("x-hub-signature-256").unwrap_or_default();
        let messages = self
            .messages
            .as_ref()
            .filter(|m| signed(std::iter::once(&m.secret).chain(m.previous.iter()), &body, &signature));
        let leads = signed(self.leads.iter(), &body, &signature);
        if !leads && messages.is_none() {
            return text(401, "unauthenticated");
        }
        let Some(parsed) = parse_json(&body) else {
            return text(400, "not json");
        };
        let object = str(&parsed["object"]).unwrap_or("");
        let entries = items(&parsed["entry"]);
        let mut lead_failed = false;
        if leads
            && object == "page"
            && let Some(receiver) = meta_lead_receiver(&self.platform.seams)
        {
            for entry in entries {
                for change in items(&entry["changes"]) {
                    if change["field"] != "leadgen" {
                        continue;
                    }
                    let v = &change["value"];
                    let (Some(page_id), Some(form_id), Some(lead_id)) =
                        (webhook_id(&v["page_id"]), webhook_id(&v["form_id"]), webhook_id(&v["leadgen_id"]))
                    else {
                        continue;
                    };
                    if webhook_id(&entry["id"]).as_ref() != Some(&page_id) {
                        continue;
                    }
                    let notice = MetaLeadNotice {
                        page_id,
                        form_id,
                        lead_id,
                        ad_id: webhook_id(&v["ad_id"]),
                    };
                    if let Err(e) = receiver.receive(&notice).await {
                        self.lead_error(&e);
                        lead_failed = true;
                    }
                }
            }
        }
        let answer = if let Some(meta) = messages
            && matches!(object, "page" | "instagram" | "whatsapp_business_account")
        {
            meta.receive(object, entries).await
        } else {
            received()
        };
        if lead_failed { again() } else { answer }
    }
}

fn one_time(field: &str) -> bool {
    matches!(field, "history" | "smb_app_state_sync")
}
fn account_field(field: &str) -> bool {
    matches!(
        field,
        "message_template_status_update"
            | "template_category_update"
            | "message_template_quality_update"
            | "phone_number_quality_update"
            | "phone_number_name_update"
            | "account_update"
            | "account_review_update"
            | "business_capability_update"
    )
}

#[derive(Default)]
struct Part {
    time: Option<Value>,
    changes: Vec<Value>,
    messaging: Vec<Value>,
}

impl Part {
    fn shape(&self) -> Vec<String> {
        let mut out = vec![];
        for c in &self.changes {
            let v = &c["value"];
            let mut name = str(&c["field"]).unwrap_or("?").to_owned();
            let types: Vec<_> = items(&v["messages"]).iter().map(|m| str(&m["type"]).unwrap_or("?")).collect();
            if !types.is_empty() {
                name.push_str(&format!("[{}]", types.join(",")));
            }
            let statuses = items(&v["statuses"]).len();
            if statuses > 0 {
                name.push_str(&format!("{{statuses:{statuses}}}"));
            }
            let threads: Vec<_> = items(&v["history"]).iter().flat_map(|h| items(&h["threads"])).collect();
            if !threads.is_empty() {
                let count: usize = threads.iter().map(|t| items(&t["messages"]).len()).sum();
                name.push_str(&format!("{{threads:{},messages:{count}}}", threads.len()));
            } else if let n = items(&v["state_sync"]).len()
                && n > 0
            {
                name.push_str(&format!("{{items:{n}}}"));
            }
            out.push(name);
        }
        for event in &self.messaging {
            let mut keys: Vec<_> = obj(event)
                .keys()
                .map(String::as_str)
                .filter(|s| !matches!(*s, "sender" | "recipient"))
                .collect();
            keys.sort_by(|a, b| js_cmp(a, b));
            out.push(format!("messaging({})", keys.join(",")));
        }
        out
    }

    fn body(&self, object: &str, account: &str) -> String {
        let mut entry = json!({"id":account});
        if let Some(time) = &self.time {
            entry["time"] = time.clone();
        }
        if !self.changes.is_empty() {
            entry["changes"] = json!(self.changes);
        }
        if !self.messaging.is_empty() {
            entry["messaging"] = json!(self.messaging);
        }
        stringify(&json!({"object":object,"entry":[entry]}))
    }
}

impl Meta {
    async fn split(&self, object: &str, entries: &[Value]) -> Result<IndexMap<String, Part>, Error> {
        let mut parts = IndexMap::new();
        for entry in entries {
            let Some(id) = webhook_id(&entry["id"]) else {
                continue;
            };
            let part = || Part {
                time: entry.get("time").cloned(),
                ..Default::default()
            };
            let changes = items(&entry["changes"]);
            if object == "whatsapp_business_account" {
                for c in changes {
                    let field = str(&c["field"]).unwrap_or("");
                    let v = &c["value"];
                    let mut change = c.clone();
                    let to = if let Some(number) = str(&v["metadata"]["phone_number_id"]) {
                        for status in items(&v["statuses"]) {
                            if let (Some(reference), Some(wamid)) = (str(&status["biz_opaque_callback_data"]), str(&status["id"])) {
                                self.named(reference, number, wamid).await?;
                            }
                        }
                        if let Some(messages) = change.get_mut("value").and_then(|v| v.get_mut("messages")).and_then(Value::as_array_mut) {
                            for m in messages {
                                if m["type"] == "reaction"
                                    && let Some(mid) = str(&m["reaction"]["message_id"])
                                {
                                    m["reaction"]["message_id"] = json!(self.inbox_id(number, mid).await?);
                                }
                            }
                        }
                        vec![number.into()]
                    } else if one_time(field) {
                        return Err(Error::other(format!(
                            "A WhatsApp Business app {field} webhook for account {id} named no number."
                        )));
                    } else if account_field(field) {
                        let named = str(&v["display_phone_number"]).or_else(|| str(&v["phone_number"]));
                        let one = match named {
                            Some(n) => self.by_display(n).await?,
                            None => None,
                        };
                        if let Some(n) = one.filter(|n| n.waba == id) {
                            vec![n.id]
                        } else {
                            self.of_account(&id).await?
                        }
                    } else {
                        vec![]
                    };
                    for account in to {
                        parts.entry(account).or_insert_with(part).changes.push(change.clone());
                    }
                }
                continue;
            }
            for c in changes {
                if object != "page" || c["field"] != "leadgen" {
                    parts.entry(id.clone()).or_insert_with(part).changes.push(c.clone());
                }
            }
            for e in items(&entry["messaging"]).iter().chain(items(&entry["standby"])) {
                let m = &e["message"];
                if m["is_echo"] == true && m["is_deleted"] != true {
                    let reference = str(&m["metadata"]);
                    let mid = str(&m["mid"]);
                    if let (Some(r), Some(mid)) = (reference, mid) {
                        self.named(r, &id, mid).await?;
                    }
                    if reference.is_some() || m.get("app_id").map(value_string).unwrap_or_else(|| "undefined".into()) == self.id {
                        continue;
                    }
                    if let Some(mid) = mid
                        && self.ours(&id, mid).await?
                    {
                        continue;
                    }
                }
                let mut event = e.clone();
                for name in ["reaction", "message_edit", "message"] {
                    if name == "message" && m["is_deleted"] != true {
                        continue;
                    }
                    if let Some(mid) = str(&e[name]["mid"]) {
                        event[name]["mid"] = json!(self.inbox_id(&id, mid).await?);
                        break;
                    }
                }
                parts.entry(id.clone()).or_insert_with(part).messaging.push(event);
            }
        }
        Ok(parts)
    }

    pub(super) async fn connection(&self, account: &str) -> Result<Option<String>, Error> {
        let db = Database::borrow(&self.platform.database.app).await?;
        Ok(find_provider_connection(&db, "meta", account)
            .await?
            .and_then(|c| c.secrets.into_iter().next()))
    }

    async fn forward(&self, secret: &str, body: String) -> Result<Answer, Error> {
        let signature = format!("sha256={}", app_secret_proof(secret, &body));
        deliver(&self.platform, RECEIVE, body, &signature, None).await
    }

    async fn receive(&self, object: &str, entries: &[Value]) -> Answer {
        let on_error = |e: Error| report_error("conversations.meta-webhook", &e.to_string());
        let parts = match self.split(object, entries).await {
            Ok(p) => p,
            Err(e) => {
                on_error(e);
                return again();
            }
        };
        let mut retry = false;
        for (id, part) in parts {
            let once = part.changes.iter().any(|c| one_time(str(&c["field"]).unwrap_or("")));
            let connection = match self.connection(&id).await {
                Ok(c) => c,
                Err(e) => {
                    on_error(e);
                    retry = true;
                    None
                }
            };
            let Some(secret) = connection else {
                if once {
                    log(
                        Severity::Warning,
                        "Meta webhook part",
                        json!({"object":object,"account":id,"shape":part.shape(),"status":503,"answer":"no connection yet; asked again"}),
                    );
                    retry = true;
                }
                continue;
            };
            let answer = match self.forward(&secret, part.body(object, &id)).await {
                Ok(a) => a,
                Err(e) => {
                    on_error(e);
                    retry = true;
                    continue;
                }
            };
            let status = answer.status().as_u16();
            let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX).await.unwrap_or_default();
            let text = String::from_utf8_lossy(&bytes);
            log(
                if status >= 400 { Severity::Warning } else { Severity::Info },
                "Meta webhook part",
                json!({"object":object,"account":id,"shape":part.shape(),"status":status,"answer":slice(&text,0,Some(300))}),
            );
            let parsed = parse_json(&text).unwrap_or_default();
            retry |= refused_for_now(status, str(&parsed["error"]["code"])) || (status >= 300 && once);
        }
        if retry { again() } else { received() }
    }

    pub(super) async fn standing_changed(&self, account: &str, changes: Vec<Value>) -> Result<(), Error> {
        let Some(secret) = self.connection(account).await? else { return Ok(()) };
        let part = Part { time: Some(json!(self.platform.now().div_euclid(1000))), changes, ..Default::default() };
        let answer = self.forward(&secret, part.body("whatsapp_business_account", account)).await?;
        let status = answer.status().as_u16();
        log(
            if status >= 400 { Severity::Warning } else { Severity::Info },
            "WhatsApp standing read again",
            json!({"account":account,"shape":part.shape(),"status":status}),
        );
        Ok(())
    }

    pub async fn page_revoked(&self, req: &PageRevoked) -> Result<bool, Error> {
        let Some(secret) = self.connection(&req.account).await? else {
            return Ok(false);
        };
        let object = if req.channel == PageChannel::Facebook { "page" } else { "instagram" };
        let body = stringify(
            &json!({"object":object,"entry":[{"id":req.account,"time":(req.at/1000.).floor(),"changes":[{"field":"deauthorize","value":{"reason":req.reason}}]}]}),
        );
        let answer = self.forward(&secret, body).await?;
        let status = answer.status().as_u16();
        log(
            if status >= 400 { Severity::Warning } else { Severity::Info },
            "Meta sign-in found revoked",
            json!({"object":object,"account":req.account,"status":status}),
        );
        Ok(answer.status().is_success())
    }
}
