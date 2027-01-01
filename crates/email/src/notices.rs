// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::shared::email::{EMAIL_VERDICTS, Header, SenderAuthentication, normalise_email, sent_by_machine};
use madops_base::shared::js;
use madops_base::shared::person_name::heard_name;
use serde_json::{Map, Value, json};

#[derive(Clone, Debug)]
pub struct InboundAttachment {
    pub file_name: String,
    pub content_type: String,
    pub content_base64: String,
    pub infected: bool,
}

#[derive(Clone, Debug)]
pub struct InboundMail {
    pub from: String,
    pub from_name: Option<String>,
    pub reply_to: Option<(String, Option<String>)>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: String,
    pub text: String,
    pub html: Option<String>,
    pub attachments: Vec<InboundAttachment>,
    pub stored_attachments: Option<String>,
    pub spam: bool,
    pub authentication: Option<SenderAuthentication>,
    pub automated: bool,
    pub message_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Notice {
    pub id: String,
    pub type_: &'static str,
    pub provider_id: Option<String>,
    pub at: Option<String>,
    pub bounce: Option<&'static str>,
    pub undetermined: bool,
    pub feedback_id: Option<String>,
    pub url: Option<String>,
    pub automated: Option<bool>,
    pub recipients: Option<Vec<String>>,
    pub mail: Option<InboundMail>,
    pub ref_: Option<String>,
}

type Json = Map<String, Value>;

fn obj(v: Option<&Value>) -> Option<&Json> {
    v.and_then(Value::as_object)
}

fn text(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn texts(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        Some(Value::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    }
}

const SES_TYPES: [(&str, &str); 7] = [
    ("delivery", "delivered"),
    ("deliverydelay", "deferred"),
    ("bounce", "bounced"),
    ("complaint", "complained"),
    ("open", "opened"),
    ("click", "clicked"),
    ("received", "received"),
];
const PLAIN_TYPES: [&str; 8] = ["sent", "delivered", "deferred", "bounced", "complained", "opened", "clicked", "received"];
const BOUNCES: [&str; 7] = ["mailbox-does-not-exist", "permanent-other", "unsubscribed-recipient", "tenant-suppressed", "validation-suppressed", "already-suppressed", "temporary"];

pub fn apple_proxy_open(user_agent: Option<&str>, ip_address: Option<&str>) -> Option<bool> {
    let (user_agent, ip_address) = (user_agent?, ip_address?);
    let octets: Vec<&str> = js::trim(ip_address).split('.').collect();
    let apple = octets.len() == 4 && octets[0] == "17" && octets.iter().all(|o| (1..=3).contains(&o.len()) && o.bytes().all(|b| b.is_ascii_digit()) && o.parse::<u32>().is_ok_and(|n| n <= 255));
    (js::trim(user_agent) == "Mozilla/5.0" && apple).then_some(true)
}

pub fn bounce_kind_of(type_: Option<&str>, subtype: Option<&str>) -> &'static str {
    let t = js::to_lower(type_.unwrap_or(""));
    let s = js::to_lower(subtype.unwrap_or(""));
    if let Some(found) = BOUNCES.iter().find(|b| **b == s) {
        return found;
    }
    if t == "transient" || t == "undetermined" || t == "temporary" {
        return "temporary";
    }
    match s.as_str() {
        "noemail" => "mailbox-does-not-exist",
        "suppressed" | "onaccountsuppressionlist" => "already-suppressed",
        "unsubscribedrecipient" => "unsubscribed-recipient",
        _ => "permanent-other",
    }
}

fn plain_of(text: Option<&str>, html: Option<&str>, html_text: &dyn Fn(&str) -> String) -> String {
    if let Some(text) = text.filter(|t| !js::trim(t).is_empty()) {
        return text.to_owned();
    }
    html.map_or_else(String::new, html_text)
}

fn headers_of(value: Option<&Value>) -> Vec<Header> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|h| {
                let name = text(h.as_object().and_then(|o| o.get("name")))?;
                Some(Header { name, value: text(h.as_object().and_then(|o| o.get("value"))).unwrap_or_default() })
            })
            .collect(),
        Some(Value::Object(map)) => map.iter().filter_map(|(name, v)| v.as_str().map(|v| Header { name: name.clone(), value: v.to_owned() })).collect(),
        _ => Vec::new(),
    }
}

fn recipients_of(value: Option<&Value>) -> Option<Vec<String>> {
    let items = value?.as_array()?;
    let out: Vec<String> = items
        .iter()
        .filter_map(|r| match r {
            Value::String(s) => (!s.is_empty()).then(|| s.clone()),
            other => text(other.as_object().and_then(|o| o.get("emailAddress"))),
        })
        .collect();
    (!out.is_empty()).then_some(out)
}

fn inbound(body: &Json, html_text: &dyn Fn(&str) -> String) -> Option<InboundMail> {
    let mail = obj(body.get("mail")).unwrap_or(body);
    let empty = Json::new();
    let headers = obj(mail.get("commonHeaders")).unwrap_or(&empty);
    let from = text(mail.get("from")).or_else(|| texts(headers.get("from")).into_iter().next()).or_else(|| text(mail.get("source")))?;
    let mut to = texts(mail.get("to"));
    to.extend(texts(headers.get("to")));
    to.extend(texts(mail.get("destination")));
    if from.is_empty() || to.is_empty() {
        return None;
    }
    let attachments: Vec<InboundAttachment> = mail
        .get("attachments")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|a| {
                    let x = a.as_object()?;
                    let file_name = text(x.get("fileName"))?;
                    Some(InboundAttachment {
                        file_name,
                        content_type: text(x.get("contentType")).unwrap_or_else(|| "application/octet-stream".into()),
                        content_base64: text(x.get("contentBase64")).unwrap_or_default(),
                        infected: x.get("infected") == Some(&Value::Bool(true)),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let verdict = |name: &str| text(obj(obj(body.get("receipt")).and_then(|r| r.get(name))).and_then(|v| v.get("status")));
    let checked = |name: &str| {
        let found = verdict(name).map(|v| js::to_lower(&v).replace('_', "-"))?;
        EMAIL_VERDICTS.contains(&found.as_str()).then(|| serde_json::from_value(json!(found)).ok()).flatten()
    };
    let authentication = SenderAuthentication { spf: checked("spfVerdict"), dkim: checked("dkimVerdict"), dmarc: checked("dmarcVerdict") };
    let mut seen = Vec::new();
    for t in to {
        let lower = js::to_lower(&t);
        if !seen.contains(&lower) {
            seen.push(lower);
        }
    }
    let virus = verdict("virusVerdict").as_deref() == Some("FAIL");
    let html = text(mail.get("html"));
    let asked = obj(mail.get("replyTo"));
    let asked_name = asked.and_then(|a| text(a.get("name"))).as_deref().and_then(heard_name);
    Some(InboundMail {
        from: js::to_lower(&from),
        from_name: text(mail.get("fromName")).as_deref().and_then(heard_name),
        reply_to: asked.and_then(|a| normalise_email(&text(a.get("address"))?)).map(|address| (address, asked_name)),
        to: seen,
        cc: texts(mail.get("cc")).iter().map(|t| js::to_lower(t)).collect(),
        subject: text(mail.get("subject")).or_else(|| text(headers.get("subject"))).unwrap_or_default(),
        text: plain_of(text(mail.get("text")).as_deref(), html.as_deref(), html_text),
        html,
        stored_attachments: text(mail.get("storedAttachments")),
        attachments: attachments.into_iter().map(|a| InboundAttachment { infected: a.infected || virus, ..a }).collect(),
        spam: mail.get("spam") == Some(&Value::Bool(true)) || verdict("spamVerdict").as_deref() == Some("FAIL"),
        authentication: if authentication.spf.is_none() && authentication.dkim.is_none() && authentication.dmarc.is_none() { None } else { Some(authentication) },
        automated: mail.get("automated") == Some(&Value::Bool(true)) || sent_by_machine(&headers_of(mail.get("headers"))),
        message_id: text(headers.get("messageId")).or_else(|| text(mail.get("messageId"))),
    })
}

fn parsed(payload: &str) -> Option<Json> {
    match serde_json::from_str::<Value>(payload) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

fn first_lower(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}", js::to_lower(&first.to_string()), chars.as_str()),
        None => String::new(),
    }
}

pub fn parse_notice(payload: &str, html_text: &dyn Fn(&str) -> String) -> Option<Notice> {
    let mut body = parsed(payload)?;
    let mut envelope_id = None;
    if let (Some(Value::String(message)), Some("Notification")) = (body.get("Message"), text(body.get("Type")).as_deref()) {
        envelope_id = text(body.get("MessageId"));
        body = parsed(&message.clone())?;
    }
    if let Some(ses_type) = text(body.get("eventType")).or_else(|| text(body.get("notificationType"))) {
        let lowered = js::to_lower(&ses_type);
        let type_ = SES_TYPES.iter().find(|(k, _)| *k == lowered).map(|(_, v)| *v)?;
        let empty = Json::new();
        let mail = obj(body.get("mail")).unwrap_or(&empty);
        let provider_id = text(mail.get("messageId"));
        let part = obj(body.get(&first_lower(&ses_type))).or_else(|| obj(body.get(type_))).unwrap_or(&empty);
        let at = text(part.get("timestamp")).or_else(|| text(mail.get("timestamp")));
        let bounce = (type_ == "bounced").then(|| bounce_kind_of(text(part.get("bounceType")).as_deref(), text(part.get("bounceSubType")).as_deref()));
        let id = envelope_id
            .or_else(|| text(body.get("eventId")))
            .or_else(|| text(part.get("feedbackId")))
            .or_else(|| provider_id.as_ref().map(|p| format!("{p}:{type_}:{}", at.clone().unwrap_or_default())))?;
        let recipients = match type_ {
            "bounced" => recipients_of(part.get("bouncedRecipients")),
            "complained" => recipients_of(part.get("complainedRecipients")),
            _ => None,
        };
        let undetermined = type_ == "bounced" && js::to_lower(&text(part.get("bounceType")).unwrap_or_default()) == "undetermined";
        let automated = if type_ == "opened" { apple_proxy_open(text(part.get("userAgent")).as_deref(), text(part.get("ipAddress")).as_deref()) } else { None };
        return Some(Notice {
            id,
            type_,
            provider_id,
            at,
            bounce,
            undetermined,
            feedback_id: text(part.get("feedbackId")),
            url: text(part.get("link")),
            automated,
            recipients,
            mail: if type_ == "received" { inbound(&body, html_text) } else { None },
            ref_: None,
        });
    }
    let plain = text(body.get("type"))?;
    let type_ = *PLAIN_TYPES.iter().find(|t| **t == plain)?;
    let id = envelope_id.or_else(|| text(body.get("id"))).or_else(|| text(body.get("eventId")))?;
    let bounce_value = text(body.get("bounce"));
    let undetermined_value = bounce_value.as_deref() == Some("undetermined");
    Some(Notice {
        id,
        type_,
        provider_id: text(body.get("providerId")).or_else(|| text(body.get("messageId"))),
        at: text(body.get("at")),
        bounce: (type_ == "bounced").then(|| bounce_kind_of(undetermined_value.then_some("undetermined"), Some(bounce_value.as_deref().unwrap_or("permanent-other")))),
        undetermined: type_ == "bounced" && undetermined_value,
        feedback_id: None,
        url: text(body.get("url")),
        automated: match body.get("scanner") {
            Some(Value::Bool(b)) => Some(*b),
            _ if type_ == "opened" => apple_proxy_open(text(body.get("userAgent")).as_deref(), text(body.get("ipAddress")).as_deref()),
            _ => None,
        },
        recipients: if type_ == "bounced" || type_ == "complained" { recipients_of(body.get("recipients")) } else { None },
        mail: if type_ == "received" { inbound(&body, html_text) } else { None },
        ref_: if type_ == "sent" { text(body.get("ref")) } else { None },
    })
}

pub fn parse_mailbox_notice(payload: &str) -> Option<String> {
    let body = parsed(payload)?;
    let id = text(body.get("id"))?;
    (text(body.get("type")).as_deref() == Some("mailbox.changed")).then_some(id)
}
