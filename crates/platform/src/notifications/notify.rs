// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::js::truthy;
use madops_base::record::{CONTACT_NEWS, MEMBER_WROTE, PAYMENT_FAILED};
use madops_base::shared::phone::display_phones;
use serde_json::{Map, Value, json};

use crate::settings::read_setting;
use crate::store::{FindOptions, find};
use crate::util::derived_id;

pub const SITE_REVIEW: &str = "site.review";
pub const WAITING: &str = "conversation.waiting";
pub const NOBODY_ANSWERED: &str = "Nobody has answered ";
pub const RECORD_CHANGED: &str = "record.changed";
pub const NOTIFICATION_KINDS: [&str; 12] = ["message.new", WAITING, "record.assigned", RECORD_CHANGED, "booking.new", CONTACT_NEWS, PAYMENT_FAILED, MEMBER_WROTE, "task.due", "mention", "workflow", "grant.revoked"];

pub const CHOICES_KIND: &str = "notification-choices";
pub const DEFAULTS_KEY: &str = "notifications.defaults";
pub const WAYS: [&str; 4] = ["inApp", "email", "push", "sms"];

#[derive(Clone, Debug, PartialEq)]
pub struct Choice(pub Map<String, Value>);

impl Choice {
    fn built_in(kind: &str) -> Self {
        let mut out = Map::new();
        out.insert("kind".into(), json!(kind));
        for way in WAYS {
            out.insert(way.into(), Value::Bool(way == "inApp" || !matches!(kind, CONTACT_NEWS | MEMBER_WROTE)));
        }
        Self(out)
    }

    pub fn way(&self, way: &str) -> &Value {
        self.0.get(way).unwrap_or(&Value::Null)
    }

    pub fn wants(&self, way: &str) -> bool {
        truthy(self.way(way))
    }

    pub fn kind(&self) -> Option<&str> {
        self.0.get("kind").and_then(Value::as_str)
    }
}

pub fn spread(into: &mut Map<String, Value>, value: Option<&Value>) {
    match value {
        Some(Value::Object(map)) => {
            for key in madops_base::js::js_keys(map) {
                if let Some(v) = map.get(key) {
                    into.insert(key.clone(), v.clone());
                }
            }
        }
        Some(Value::String(text)) => {
            for (n, unit) in text.encode_utf16().collect::<Vec<u16>>().into_iter().enumerate() {
                into.insert(n.to_string(), Value::String(String::from_utf16_lossy(&[unit])));
            }
        }
        Some(Value::Array(items)) => {
            for (n, item) in items.iter().enumerate() {
                into.insert(n.to_string(), item.clone());
            }
        }
        _ => {}
    }
}

pub fn choices_id(account_id: &str, user_id: &str) -> String {
    derived_id(&["notification-choices", account_id, user_id])
}

fn member<'a>(set: &'a Value, kind: &str) -> Option<&'a Value> {
    match set {
        Value::Object(map) => map.get(kind),
        _ => None,
    }
}

pub async fn defaults_in(db: &Db, account_id: &str, sub_account_id: Option<&str>) -> Result<Vec<Choice>, Error> {
    let read = read_setting(db, account_id, sub_account_id, DEFAULTS_KEY).await?;
    let set = if read.value.is_null() { json!({}) } else { read.value };
    Ok(NOTIFICATION_KINDS
        .iter()
        .map(|kind| {
            let mut choice = Choice::built_in(kind);
            spread(&mut choice.0, member(&set, kind).filter(|v| !v.is_null()));
            choice
        })
        .collect())
}

pub async fn choices_for_realm(db: &Db, account_id: &str, sub_account_id: Option<&str>, user_id: &str, operator: bool) -> Result<Vec<(Choice, bool)>, Error> {
    let defaults = if operator {
        let mut choice = Choice::built_in(SITE_REVIEW);
        for way in ["inApp", "push", "sms"] {
            choice.0.insert(way.into(), Value::Bool(false));
        }
        vec![choice]
    } else {
        defaults_in(db, account_id, sub_account_id).await?
    };
    let own = find(db, CHOICES_KIND, &choices_id(account_id, user_id), FindOptions { lock: false, deleted: false, account_id: Some(account_id) }).await?;
    let mine = own.as_ref().and_then(|o| o.data.get("choices")).filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!({}));
    Ok(defaults
        .into_iter()
        .map(|d| {
            let kind = d.kind().unwrap_or("").to_owned();
            match member(&mine, &kind).filter(|v| truthy(v)) {
                Some(given) => {
                    let mut choice = d.0.clone();
                    spread(&mut choice, Some(given));
                    (Choice(choice), true)
                }
                None => (d, false),
            }
        })
        .collect())
}

pub fn with_own(choice: &Choice, own: bool) -> Value {
    let mut out = choice.0.clone();
    out.insert("own".into(), Value::Bool(own));
    Value::Object(out)
}

pub async fn choice_for(db: &Db, account_id: &str, sub_account_id: Option<&str>, user_id: &str, kind: &str) -> Result<Choice, Error> {
    let all = choices_for_realm(db, account_id, sub_account_id, user_id, kind == SITE_REVIEW).await?;
    Ok(all.into_iter().map(|(c, own)| with_own_choice(c, own)).find(|c| c.kind() == Some(kind)).unwrap_or_else(|| Choice::built_in(kind)))
}

fn with_own_choice(choice: Choice, own: bool) -> Choice {
    let mut out = choice.0;
    out.insert("own".into(), Value::Bool(own));
    Choice(out)
}

pub const ABOUT: &str = "{about}";

pub fn titled(title: &str, name: Option<&str>) -> String {
    let said = title
        .split(ABOUT)
        .enumerate()
        .map(|(n, part)| {
            if n == 0 {
                part.to_owned()
            } else {
                let filler = name.unwrap_or(if n == 1 && title.starts_with(ABOUT) { "A Record" } else { "a Record" });
                format!("{filler}{part}")
            }
        })
        .collect::<Vec<String>>()
        .join("");
    display_phones(&said)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Recipients {
    pub user_ids: Vec<String>,
    pub others: Vec<String>,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub body24h: Option<String>,
    pub by_user: Map<String, Value>,
    pub record_id: Option<String>,
    pub record_kind: Option<String>,
}

impl Recipients {
    pub fn as_told(&self, user_id: &str) -> (&str, bool) {
        let theirs = self.user_ids.iter().any(|id| id == user_id);
        match (self.kind.as_str(), theirs) {
            (CONTACT_NEWS, true) => (RECORD_CHANGED, false),
            (CONTACT_NEWS, false) => (CONTACT_NEWS, false),
            (kind, theirs) => (kind, !theirs),
        }
    }

    pub fn bodies_for(&self, user_id: &str) -> (String, Option<String>) {
        match self.by_user.get(user_id) {
            Some(own) => (filled(own.get("body")).unwrap_or("").to_owned(), filled(own.get("body24h")).map(str::to_owned)),
            None => (self.body.clone(), self.body24h.clone()),
        }
    }
}

fn filled(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|text| !crate::util::js_trim(text).is_empty())
}

fn strings_in(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

fn untitled(type_: &str) -> &'static str {
    match type_ {
        "conversations.comment.added" => "You were mentioned in a comment",
        "tickets.opened" => "A new Ticket was assigned to you",
        "tickets.updated" => "A Ticket was assigned to you",
        _ => "Something changed",
    }
}

pub fn recipients_of(type_: &str, data: &Map<String, Value>, record_id: Option<&str>) -> Option<Recipients> {
    let text = |value: Option<&Value>, fallback: &str| filled(value).unwrap_or(fallback).to_owned();
    let notify = data.get("notify");
    if let Some(notify @ (Value::Array(_) | Value::Object(_))) = notify {
        let spec = match notify {
            Value::Array(_) => {
                let mut map = Map::new();
                map.insert("userIds".into(), notify.clone());
                map
            }
            Value::Object(map) => map.clone(),
            _ => Map::new(),
        };
        let (user_ids, others) = (strings_in(spec.get("userIds")), strings_in(spec.get("others")));
        if user_ids.is_empty() && others.is_empty() && !spec.contains_key("module") {
            return None;
        }
        return Some(Recipients {
            user_ids,
            others,
            kind: text(spec.get("kind"), "record.changed"),
            title: text(spec.get("title"), untitled(type_)),
            body: text(spec.get("body"), ""),
            body24h: filled(spec.get("body24h")).map(str::to_owned),
            by_user: spec.get("byUser").and_then(Value::as_object).cloned().unwrap_or_default(),
            record_id: match spec.get("recordId") {
                Some(Value::String(id)) => Some(id.clone()),
                _ => record_id.map(str::to_owned),
            },
            record_kind: filled(spec.get("recordKind")).map(str::to_owned),
        });
    }
    if type_ == "tasks.assigned" || type_ == "tasks.can-start" {
        let user_ids = strings_in(data.get("userIds"));
        if user_ids.is_empty() {
            return None;
        }
        let task_id = match data.get("taskId") {
            Some(Value::String(id)) => Some(id.clone()),
            _ => record_id.map(str::to_owned),
        };
        return Some(if type_ == "tasks.assigned" {
            Recipients { user_ids, others: Vec::new(), kind: "record.assigned".into(), title: format!("You were assigned {ABOUT}"), body: String::new(), body24h: None, by_user: Map::new(), record_id: task_id, record_kind: Some("task".into()) }
        } else {
            Recipients {
                user_ids,
                others: Vec::new(),
                kind: "record.changed".into(),
                title: format!("{ABOUT} can start now"),
                body: String::new(),
                body24h: None,
                by_user: Map::new(),
                record_id: task_id,
                record_kind: Some("task".into()),
            }
        });
    }
    let Some(Value::String(user_id)) = data.get("userId") else { return None };
    let one = |kind: &str, title: String| Recipients {
        user_ids: vec![user_id.clone()],
        others: Vec::new(),
        kind: kind.into(),
        title,
        body: String::new(),
        body24h: None,
        by_user: Map::new(),
        record_id: record_id.map(str::to_owned),
        record_kind: None,
    };
    match type_ {
        "records.owner.assigned" => Some(one("record.assigned", format!("You are now the owner of {ABOUT}"))),
        "records.follower.added" => Some(one("record.assigned", format!("You now follow {ABOUT}"))),
        "records.note.mentioned" => Some(one("mention", format!("You were mentioned in a note on {ABOUT}"))),
        _ => None,
    }
}
