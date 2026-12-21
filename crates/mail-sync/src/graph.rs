// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use crate::mime::{arrived_at, text_of};
use madops_base::identity::crypto::{hex, random_bytes};
use madops_base::js::{date_parse, encode_uri_component as q, js_keys};
use madops_base::json::{iso_ms, stringify};
use madops_base::seams::mail_sync::{BACKFILL_DAYS, MailFolder, OrderedMailboxSend, SendOutcome, SyncedMail};
use serde_json::{Value, json};

use crate::http::{Client, Failure, Kind, Result, failure, list, nonempty};
use crate::provider::{DAY, HOUR, Pulled, Watch};
use crate::service::SendHooks;

const GRAPH: &str = "https://graph.microsoft.com/v1.0";
const PREFER: &str = r#"IdType="ImmutableId", outlook.body-content-type="text", odata.maxpagesize=50"#;
const IMMUTABLE: &str = r#"IdType="ImmutableId""#;
const PER_PULL: usize = 200;
const FOLDERS: [(&str, &str, MailFolder); 2] = [("inbox", "inbox", MailFolder::Inbox), ("sent", "sentitems", MailFolder::Sent)];

pub struct Graph {
    pub http: Client,
    pub tenant: String,
    pub notification: String,
    pub lifecycle: Option<String>,
}

fn start(path: &str, from: i64) -> Value {
    let filter = q(&format!("receivedDateTime ge {}", iso_ms(from)));
    json!({"start": format!("{GRAPH}/me/mailFolders('{path}')/messages/delta?$filter={filter}")})
}

fn state(value: &Value) -> Option<Value> {
    for key in ["next", "delta", "start"] {
        if let Some(url) = value[key].as_str().filter(|url| url.starts_with("https://graph.microsoft.com/v1.0/")) {
            return Some(json!({(key):url}));
        }
    }
    None
}

fn read_cursor(cursor: Option<&str>) -> Option<(i64, Value)> {
    let c: Value = serde_json::from_str(cursor?).ok()?;
    if c["p"] != "outlook" {
        return None;
    }
    let t = c["t"].as_f64()? as i64;
    let f = &c["f"];
    let mut under = json!({});
    if let Some(map) = f["under"].as_object() {
        for key in js_keys(map) {
            if let Some(s) = state(&map[key]) {
                under[key] = s;
            }
        }
    }
    Some((t, json!({"inbox":state(&f["inbox"])?, "sent":state(&f["sent"])?, "under":under})))
}

fn addresses(values: &Value) -> Vec<String> {
    list(values).iter().filter_map(|r| nonempty(&r["emailAddress"]["address"])).map(str::to_lowercase).collect()
}

fn mail_of(m: &Value, folder: MailFolder, now: i64) -> Result<Option<SyncedMail>> {
    let Some(id) = nonempty(&m["id"]) else { return Ok(None) };
    if m.get("@removed").is_some() || m["isDraft"] == true {
        return Ok(None);
    }
    let body = &m["body"];
    let content = body["content"].as_str().unwrap_or_default();
    let html = body["contentType"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("html"));
    let text = if html { text_of(content)? } else { content.to_owned() };
    let at = if folder == MailFolder::Sent && !m["sentDateTime"].is_null() { &m["sentDateTime"] } else { &m["receivedDateTime"] };
    let at = at.as_str().or_else(|| m["createdDateTime"].as_str()).and_then(date_parse).map(|ms| arrived_at(ms, now)).unwrap_or(now);
    let cc = addresses(&m["ccRecipients"]);
    let bcc = addresses(&m["bccRecipients"]);
    Ok(Some(SyncedMail {
        id: id.into(),
        folder,
        from: m["from"]["emailAddress"]["address"].as_str().unwrap_or_default().to_lowercase(),
        to: addresses(&m["toRecipients"]),
        cc: (!cc.is_empty()).then_some(cc),
        bcc: (!bcc.is_empty()).then_some(bcc),
        subject: m["subject"].as_str().unwrap_or_default().into(),
        text,
        html: Some(html.then(|| content.to_owned())),
        at: iso_ms(at),
        thread_id: nonempty(&m["conversationId"]).map(str::to_owned),
        message_id: nonempty(&m["internetMessageId"]).map(str::to_owned),
        authentication: None,
        bounce: None,
        automated: None,
        in_reply_to: None,
        references: None,
        ours: None,
    }))
}

async fn children(http: &Client, access: &str, now: i64) -> Result<Vec<String>> {
    let page = http.token(access).read(&format!("{GRAPH}/me/mailFolders('inbox')/childFolders?$select=id&$top=20"), now, "listing the folders under the Outlook Inbox").await?;
    Ok(list(&page["value"]).iter().filter_map(|f| f["id"].as_str()).take(20).map(str::to_owned).collect())
}

async fn folder(http: &Client, access: &str, state: &mut Value, path: &str, which: MailFolder, t: i64, now: i64, mail: &mut Vec<SyncedMail>) -> Result<()> {
    let mut recovered = false;
    while mail.len() < PER_PULL {
        let url = ["next", "delta", "start"].iter().find_map(|k| state[*k].as_str()).unwrap_or_default();
        let page = match http.token(access).header("prefer", PREFER).read(url, now, &format!("reading Outlook {path}")).await {
            Err(e) if e.kind == Kind::Gone && !recovered => {
                recovered = true;
                *state = start(path, t.saturating_sub(HOUR));
                continue;
            }
            page => page?,
        };
        for item in list(&page["value"]) {
            if let Some(one) = mail_of(item, which, now)? {
                mail.push(one);
            }
        }
        if let Some(next) = nonempty(&page["@odata.nextLink"]) {
            *state = json!({"next":next});
            continue;
        }
        if let Some(delta) = nonempty(&page["@odata.deltaLink"]) {
            *state = json!({"delta":delta});
        }
        break;
    }
    Ok(())
}

fn recipient(address: &str) -> Value {
    json!({"emailAddress":{"address":address}})
}

fn outgoing(mail: &OrderedMailboxSend) -> Value {
    let body = match mail.html.as_deref().filter(|s| !s.is_empty()) {
        Some(html) => json!({"contentType":"html","content":html}),
        None => json!({"contentType":"text","content":mail.body}),
    };
    let mut message = json!({"subject":mail.subject.as_deref().unwrap_or_default(), "body":body, "toRecipients":[recipient(&mail.to)]});
    for (key, list) in [("ccRecipients", &mail.cc), ("bccRecipients", &mail.bcc)] {
        if let Some(list) = list.as_ref().filter(|l| !l.is_empty()) {
            message[key] = Value::Array(list.iter().map(|a| recipient(a)).collect());
        }
    }
    if let Some(reply) = mail.reply_to.as_ref().filter(|s| !s.is_empty()) {
        message["replyTo"] = json!([recipient(reply)]);
    }
    if let Some(media) = mail.media.as_ref().filter(|m| !m.is_empty()) {
        message["attachments"] = Value::Array(
            media
                .iter()
                .map(|m| {
                    json!({
                        "@odata.type":"#microsoft.graph.fileAttachment", "name":m.file_name, "contentType":m.content_type,"contentBytes":m.content_base64
                    })
                })
                .collect(),
        );
    }
    message
}

impl Graph {
    pub async fn identify(&self, access: &str, now: i64) -> Result<(String, String)> {
        let me = self.http.token(access).read(&format!("{GRAPH}/me"), now, "reading the Microsoft account").await?;
        let address = me["mail"].as_str().or_else(|| me["userPrincipalName"].as_str()).unwrap_or_default().to_lowercase();
        let Some(id) = nonempty(&me["id"]).filter(|_| !address.is_empty()) else {
            return Err(Failure::refused("Microsoft gave no address for this mailbox"));
        };
        Ok((address, id.into()))
    }

    pub async fn watch(&self, access: &str, current: Option<&str>, now: i64) -> Result<Watch> {
        let until = now + 3 * DAY;
        if let Some(id) = current {
            let renewal = self.http.token(access)
                .method("PATCH")
                .json(json!({"expirationDateTime":iso_ms(until)}))
                .read(&format!("{GRAPH}/subscriptions/{}", q(id)), now, "renewing the Graph subscription")
                .await;
            match renewal {
                Ok(_) => return Ok(Watch { id: Some(id.into()), until, client_state: None }),
                Err(e) if e.kind == Kind::Gone => {}
                Err(e) => return Err(e),
            }
        }
        let client_state = hex(&random_bytes(24));
        let mut subscription = json!({"changeType":"created", "notificationUrl":self.notification});
        if let Some(url) = self.lifecycle.as_deref().filter(|s| !s.is_empty()) {
            subscription["lifecycleNotificationUrl"] = json!(url);
        }
        subscription["resource"] = json!("me/messages");
        subscription["expirationDateTime"] = json!(iso_ms(until));
        subscription["clientState"] = json!(client_state);
        let made = self.http.token(access)
            .json(subscription)
            .read(&format!("{GRAPH}/subscriptions"), now, "subscribing to the Outlook mailbox")
            .await?;
        let id = nonempty(&made["id"]).ok_or_else(|| Failure::refused("Graph made no subscription"))?;
        Ok(Watch { id: Some(id.into()), until, client_state: Some(client_state) })
    }

    pub async fn unwatch(&self, access: &str, id: Option<&str>, now: i64) -> Result<()> {
        let Some(id) = id else { return Ok(()) };
        match self.http.token(access).method("DELETE").read(&format!("{GRAPH}/subscriptions/{}", q(id)), now, "ending the Graph subscription").await {
            Err(e) if e.kind != Kind::Gone => Err(e),
            _ => Ok(()),
        }
    }

    pub async fn pull(&self, access: &str, cursor: Option<&str>, now: i64, from: i64) -> Result<Pulled> {
        let (t, mut f) = read_cursor(cursor).unwrap_or_else(|| (now, json!({"inbox":start("inbox",from),"sent":start("sentitems",from)})));
        let mut mail = Vec::new();
        for (key, path, which) in FOLDERS {
            folder(&self.http, access, &mut f[key], path, which, t, now, &mut mail).await?;
        }
        let mut under = json!({});
        for id in children(&self.http, access, now).await? {
            under[&id] = state(&f["under"][&id]).unwrap_or_else(|| start(&id, now - BACKFILL_DAYS * DAY));
            folder(&self.http, access, &mut under[&id], &id, MailFolder::Inbox, t, now, &mut mail).await?;
        }
        let more = FOLDERS.iter().any(|(key, _, _)| f[*key].get("delta").is_none()) || under.as_object().is_some_and(|map| map.values().any(|s| s.get("delta").is_none()));
        f["under"] = under;
        mail.sort_by_key(|m| date_parse(&m.at));
        Ok(Pulled { mail, cursor: stringify(&json!({"p":"outlook","t":now,"f":f})), more, backlog: i64::from(more) })
    }

    pub async fn probe(&self, access: &str, cursor: Option<&str>, now: i64) -> Result<bool> {
        let Some((_, f)) = read_cursor(cursor) else { return Ok(true) };
        if children(&self.http, access, now).await?.iter().any(|id| f["under"].get(id).is_none()) {
            return Ok(true);
        }
        let mut folders: Vec<_> = FOLDERS.iter().map(|(key, path, kind)| (*path, *kind, &f[*key])).collect();
        if let Some(under) = f["under"].as_object() {
            folders.extend(under.iter().map(|(path, s)| (path.as_str(), MailFolder::Inbox, s)));
        }
        for (path, which, s) in folders {
            let Some(url) = s["delta"].as_str() else { return Ok(true) };
            let page = match self.http.token(access).header("prefer", PREFER).read(url, now, &format!("checking Outlook {path}")).await {
                Err(e) if e.kind == Kind::Gone => return Ok(true),
                page => page?,
            };
            for m in list(&page["value"]) {
                if mail_of(m, which, now)?.is_some() {
                    return Ok(true);
                }
            }
            if nonempty(&page["@odata.nextLink"]).is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn draft(&self, access: &str, mail: &OrderedMailboxSend, now: i64) -> Result<Value> {
        let message = outgoing(mail);
        if let Some(answers) = &mail.answers {
            let reply = self.http.token(access)
                .header("prefer", IMMUTABLE)
                .json(json!({"message": message}))
                .read(&format!("{GRAPH}/me/messages/{}/createReply", q(&answers.provider_id)), now, "drafting the Outlook reply")
                .await;
            match reply {
                Err(e) if e.kind == Kind::Gone => {}
                other => return other,
            }
        }
        self.http.token(access).header("prefer", IMMUTABLE).json(message).read(&format!("{GRAPH}/me/messages"), now, "drafting the Outlook message").await
    }

    pub async fn send(&self, access: &str, mail: &OrderedMailboxSend, hooks: &SendHooks<'_>, now: i64) -> Result<SendOutcome> {
        let draft = match self.draft(access, mail, now).await {
            Ok(draft) => draft,
            Err(e) => return e.send_result(false),
        };
        let Some(id) = nonempty(&draft["id"]) else { return Ok(SendOutcome::Refused { reason: "Graph made no draft to send.".into(), code: None }) };
        let url = format!("{GRAPH}/me/messages/{}", q(id));
        let key = format!("id:{id}");
        let allowed = hooks.may_write();
        if allowed {
            hooks.record(&key).await?;
        }
        if !allowed || !hooks.may_write() {
            if allowed {
                hooks.discard(&key).await?;
            }
            let _ = self.http.token(access).method("DELETE").send(&url).await;
            return Ok(SendOutcome::NotWritten);
        }
        let answer = self.http.token(access).method("POST").header("prefer", IMMUTABLE).send(&format!("{url}/send")).await;
        match answer {
            Err(_) => Ok(SendOutcome::Uncertain),
            Ok(answer) if (200..300).contains(&answer.status) => Ok(SendOutcome::Sent { provider_id: id.into() }),
            Ok(answer) => failure(&answer, now, "sending through Outlook").send_result(true),
        }
    }
}
