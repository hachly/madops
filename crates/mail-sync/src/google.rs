// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::Mutex;

use async_trait::async_trait;
use madops_base::identity::jwt::{JoseError, JwkSet, KeyError, VerifyKey, VerifyOptions, b64url, decode_jwt, jwt_verify};
use madops_base::identity::provider::{JsonObject, OidcProvider};
use madops_base::js::{date_parse, encode_uri_component as q, node_base64};
use madops_base::json::{iso_ms, stringify};
use madops_base::seams::mail_sync::{BACKFILL_DAYS, MailFile, MailFolder, OrderedMailboxSend, SendOutcome, SyncedMail};
use madops_base::shared::js::number;
use serde_json::{Value, json};

use crate::http::{Client, Failure, Kind, Result, failure, list, nonempty, numeric};
use crate::mime::{self, Outgoing};
use crate::provider::{DAY, Grant, HOUR, Pulled, Watch};
use crate::service::SendHooks;

const GMAIL: &str = "https://gmail.googleapis.com/gmail/v1/users/me";
const CERTS: &str = "https://www.googleapis.com/oauth2/v3/certs";
const PER_PULL: usize = 100;

pub struct Google {
    pub http: Client,
    pub topic: String,
    pub service_account: String,
    pub app_name: Option<String>,
    pub audience: String,
    pub identity_keys: Keys,
    pub push_keys: Keys,
}

#[derive(Default)]
pub struct Keys(Mutex<Option<(i64, JwkSet)>>);

struct LocalKeys(JwkSet);

#[async_trait]
impl OidcProvider for LocalKeys {
    async fn key(&self, _: &str, header: &JsonObject) -> std::result::Result<VerifyKey, KeyError> {
        self.0.select(header)
    }
}

impl Keys {
    async fn load(&self, http: &Client, force: bool, now: i64) -> Result<LocalKeys> {
        if !force
            && let Some((at, keys)) = &*self.0.lock().unwrap()
            && now - *at < HOUR
        {
            return Ok(LocalKeys(keys.clone()));
        }
        let body = http.call().read(CERTS, now, "reading Google's signing keys").await?;
        let keys = JwkSet::parse(&body).map_err(|e| Failure::new(Kind::Other, e.to_string()))?;
        *self.0.lock().unwrap() = Some((now, keys.clone()));
        Ok(LocalKeys(keys))
    }

    pub fn clear(&self) {
        *self.0.lock().unwrap() = None;
    }

    pub async fn verify(&self, http: &Client, token: &str, audience: &str, now: i64, tolerance: f64) -> Result<Option<JsonObject>> {
        let algorithms = ["RS256", "RS384", "RS512", "PS256", "PS384", "PS512", "ES256", "ES384"].map(str::to_owned);
        let short = decode_jwt(token).is_some_and(|c| c.get("iss").and_then(Value::as_str) == Some("accounts.google.com"));
        let options = VerifyOptions {
            issuer: if short { "accounts.google.com" } else { "https://accounts.google.com" },
            algorithms: &algorithms,
            clock_tolerance_seconds: tolerance,
            now_ms: now,
            required_claims: &["aud"],
        };
        for force in [false, true] {
            let keys = match self.load(http, force, now).await {
                Err(e) if e.kind == Kind::Other => return Ok(None),
                keys => keys?,
            };
            match jwt_verify(token, &keys, &options).await {
                Ok(claims) => {
                    let matches = claims.get("aud").is_some_and(|aud| aud == audience || list(aud).iter().any(|a| a == audience));
                    return Ok(matches.then_some(claims));
                }
                Err(JoseError::NoMatchingKey) if !force => continue,
                Err(_) => break,
            }
        }
        Ok(None)
    }
}

struct Listing {
    query: String,
    page: Option<String>,
    seen: i64,
}

struct Cursor {
    history: String,
    at: i64,
    listing: Option<Listing>,
}

fn read_cursor(cursor: Option<&str>) -> Option<Cursor> {
    let c: Value = serde_json::from_str(cursor?).ok()?;
    let history = nonempty(&c["h"])?;
    if c["p"] != "gmail" || !history.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let b = &c["b"];
    let listing = b["q"].as_str().map(|query| Listing { query: query.into(), page: b["page"].as_str().map(str::to_owned), seen: b["n"].as_f64().unwrap_or_default() as i64 });
    Some(Cursor { history: history.into(), at: c["t"].as_f64()? as i64, listing })
}

fn skip(m: &Value) -> bool {
    list(&m["labelIds"]).iter().any(|s| matches!(s.as_str(), Some("DRAFT" | "CHAT" | "SPAM" | "TRASH")))
}

async fn profile(http: &Client, access: &str, now: i64) -> Result<(String, String)> {
    let body = http.token(access).read(&format!("{GMAIL}/profile"), now, "reading the Gmail profile").await?;
    match (nonempty(&body["emailAddress"]), nonempty(&body["historyId"])) {
        (Some(address), Some(history)) => Ok((address.to_lowercase(), history.into())),
        _ => Err(Failure::refused("Gmail gave no address or history id")),
    }
}

async fn raw_message(http: &Client, access: &str, id: &str, now: i64) -> Result<Value> {
    http.token(access).read(&format!("{GMAIL}/messages/{}?format=raw", q(id)), now, "reading a Gmail message").await
}

async fn message(http: &Client, access: &str, id: &str, now: i64) -> Result<Option<SyncedMail>> {
    let body = match raw_message(http, access, id, now).await {
        Err(e) if e.kind == Kind::Gone => return Ok(None),
        body => body?,
    };
    let Some(raw) = nonempty(&body["raw"]).filter(|_| !skip(&body)) else { return Ok(None) };
    let folder = if list(&body["labelIds"]).iter().any(|label| label == "SENT") { MailFolder::Sent } else { MailFolder::Inbox };
    let mut mail = mime::read(&node_base64(raw), folder, now, || id.into());
    mail.id = id.into();
    mail.thread_id = nonempty(&body["threadId"]).map(str::to_owned);
    if let Some(internal) = body["internalDate"].as_str().map(number).filter(|n| n.is_finite()) {
        mail.at = iso_ms(internal as i64);
        if mail.at.is_empty() {
            return Err(Failure::new(Kind::Other, "Invalid time value"));
        }
    }
    Ok(Some(mail))
}

async fn listing(http: &Client, access: &str, h: &str, b: Listing, now: i64) -> Result<Pulled> {
    let mut url = format!("{GMAIL}/messages?q={}&maxResults={PER_PULL}", q(&b.query));
    if let Some(page) = b.page.filter(|p| !p.is_empty()) {
        url.push_str(&format!("&pageToken={}", q(&page)));
    }
    let page = http.token(access).read(&url, now, "listing Gmail messages").await?;
    let ids: Vec<_> = list(&page["messages"]).iter().filter_map(|m| nonempty(&m["id"])).collect();
    let seen = b.seen.saturating_add(ids.len() as i64);
    let mut mail = Vec::new();
    for id in ids.into_iter().rev() {
        if let Some(m) = message(http, access, id, now).await? {
            mail.push(m);
        }
    }
    let mut cursor = json!({"p":"gmail","h":h,"t":now});
    let next = page["nextPageToken"].as_str();
    let mut backlog = 0;
    if let Some(next) = next.filter(|s| !s.is_empty()) {
        cursor["b"] = json!({"q":b.query,"page":next,"n":seen});
        backlog = (numeric(&page["resultSizeEstimate"]) as i64).saturating_sub(seen).max(1);
    }
    Ok(Pulled { mail, cursor: stringify(&cursor), more: next.is_some(), backlog })
}

async fn history(http: &Client, access: &str, h: &str, now: i64) -> Result<Pulled> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    let mut last = h.to_owned();
    let mut page_token = String::new();
    let more = 'pages: loop {
        let mut url = format!("{GMAIL}/history?startHistoryId={}&historyTypes=messageAdded&historyTypes=labelAdded&maxResults=500", q(h));
        if !page_token.is_empty() {
            url.push_str(&format!("&pageToken={}", q(&page_token)));
        }
        let page = http.token(access).read(&url, now, "reading Gmail history").await?;
        let records = list(&page["history"]);
        let next = page["nextPageToken"].as_str();
        for (i, record) in records.iter().enumerate() {
            let added = list(&record["messagesAdded"]);
            let moved = list(&record["labelsAdded"]).iter().filter(|l| list(&l["labelIds"]).iter().any(|id| id == "INBOX"));
            for (n, item) in added.iter().chain(moved).enumerate() {
                let m = &item["message"];
                if let Some(id) = nonempty(&m["id"])
                    && !skip(m)
                    && seen.insert(id.to_owned())
                {
                    ids.push((id.to_owned(), n >= added.len()));
                }
            }
            if let Some(id) = record["id"].as_str() {
                last = id.into();
            }
            if ids.len() >= PER_PULL && (i + 1 < records.len() || next.is_some()) {
                break 'pages true;
            }
        }
        match next {
            Some(token) => page_token = token.into(),
            None => {
                if let Some(id) = page["historyId"].as_str() {
                    last = id.into();
                }
                break false;
            }
        }
    };
    let mut mail = Vec::new();
    for (id, moved) in ids {
        if let Some(m) = message(http, access, &id, now).await?
            && !(moved && date_parse(&m.at).is_some_and(|at| at < now - BACKFILL_DAYS * DAY))
        {
            mail.push(m);
        }
    }
    Ok(Pulled { mail, cursor: stringify(&json!({"p":"gmail","h":last,"t":now})), more, backlog: i64::from(more) })
}

impl Google {
    pub async fn identify(&self, grant: &Grant, client_id: &str, now: i64) -> Result<(String, String)> {
        let (address, _) = profile(&self.http, &grant.access, now).await?;
        let user_id = match grant.id_token.as_deref().filter(|t| !t.is_empty()) {
            None => address.clone(),
            Some(token) => self
                .identity_keys
                .verify(&self.http, token, client_id, now, 30.)
                .await?
                .and_then(|claims| claims.get("sub").and_then(Value::as_str).map(str::to_owned))
                .ok_or_else(|| Failure::refused("Google's sign-in answer carried an ID token that did not check out. Sign in again.").status(400))?,
        };
        Ok((address, user_id))
    }

    pub async fn watch(&self, access: &str, now: i64) -> Result<Watch> {
        let body = self.http.token(access)
            .json(json!({"topicName":self.topic,"labelIds":["INBOX","SENT"],"labelFilterBehavior":"include"}))
            .read(&format!("{GMAIL}/watch"), now, "watching the Gmail mailbox")
            .await?;
        let until = body.get("expiration").map(numeric).filter(|n| n.is_finite()).map(|n| n as i64).unwrap_or(now + 7 * DAY);
        Ok(Watch { id: None, until, client_state: None })
    }

    pub async fn unwatch(&self, access: &str, now: i64) -> Result<()> {
        self.http.token(access).method("POST").read(&format!("{GMAIL}/stop"), now, "stopping the Gmail watch").await?;
        Ok(())
    }

    pub async fn pull(&self, access: &str, cursor: Option<&str>, now: i64, from: i64) -> Result<Pulled> {
        let since = if let Some(c) = read_cursor(cursor) {
            if let Some(b) = c.listing {
                return listing(&self.http, access, &c.history, b, now).await;
            }
            match history(&self.http, access, &c.history, now).await {
                Err(e) if e.kind == Kind::Gone => c.at.saturating_sub(HOUR),
                result => return result,
            }
        } else {
            from
        };
        let (_, h) = profile(&self.http, access, now).await?;
        let query = format!("after:{} -in:drafts -in:chats -in:spam -in:trash", since.div_euclid(1000));
        listing(&self.http, access, &h, Listing { query, page: None, seen: 0 }, now).await
    }

    pub async fn files(&self, access: &str, id: &str, now: i64) -> Result<Vec<MailFile>> {
        let body = raw_message(&self.http, access, id, now).await?;
        Ok(mime::files(&node_base64(body["raw"].as_str().unwrap_or_default()))?)
    }

    pub async fn probe(&self, access: &str, cursor: Option<&str>, now: i64) -> Result<bool> {
        let Some(c) = read_cursor(cursor).filter(|c| c.listing.is_none()) else { return Ok(true) };
        let (_, h) = profile(&self.http, access, now).await?;
        if !h.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Failure::new(Kind::Other, format!("Cannot convert {h} to a BigInt")));
        }
        let a = h.trim_start_matches('0');
        let b = c.history.trim_start_matches('0');
        Ok((a.len(), a) > (b.len(), b))
    }

    pub async fn send(&self, access: &str, mail: &OrderedMailboxSend, address: &str, hooks: &SendHooks<'_>, now: i64) -> Result<SendOutcome> {
        let outgoing = Outgoing::new(mail, address, now);
        let raw = b64url(&outgoing.build(true)?);
        hooks.record(&format!("mid:{}", outgoing.message_id)).await?;
        let mut thread = mail.answers.as_ref().and_then(|a| a.thread_id.as_deref()).filter(|s| !s.is_empty());
        let answer = loop {
            if !hooks.may_write() {
                return Ok(SendOutcome::NotWritten);
            }
            let mut body = json!({"raw":raw});
            if let Some(id) = thread {
                body["threadId"] = json!(id);
            }
            match self.http.token(access).json(body).send(&format!("{GMAIL}/messages/send")).await {
                Err(e) if e.unconnected => return Ok(SendOutcome::Unavailable { retry_after_seconds: None, reason: "Google could not be reached.".into() }),
                Err(_) => return Ok(SendOutcome::Uncertain),
                Ok(answer) if answer.status == 404 && thread.is_some() => thread = None,
                Ok(answer) => break answer,
            }
        };
        if !(200..300).contains(&answer.status) {
            return failure(&answer, now, "sending through Gmail").send_result(true);
        }
        let response: Value = serde_json::from_str(&answer.text()).map_err(|e| Failure::new(Kind::Other, e.to_string()))?;
        Ok(match nonempty(&response["id"]) {
            Some(id) => SendOutcome::Sent { provider_id: id.to_owned() },
            None => SendOutcome::Uncertain,
        })
    }

    pub async fn find(&self, access: &str, message_id: &str, now: i64) -> Result<Option<String>> {
        let query = q(&format!("in:sent rfc822msgid:{message_id}"));
        let page = self.http.token(access).read(&format!("{GMAIL}/messages?q={query}&maxResults=1"), now, "looking for a sent message in Gmail").await?;
        Ok(page["messages"][0]["id"].as_str().map(str::to_owned))
    }
}
