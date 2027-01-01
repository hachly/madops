// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::indexmap::IndexSet;
use madops_base::record::hooks::can_see;
use madops_base::record::state::find_records;
use madops_base::record::{invalid, not_found};
use madops_base::shared::email::normalise_email;
use serde_json::{Value, json};

use crate::channels::{Reach, channel_of, same_channel};
use crate::scope::SubPlace;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Dest {
    Phone(String),
    Email(String),
    Handle { channel: String, value: String },
}

fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

impl Dest {
    pub fn of(value: &Value) -> Option<Self> {
        let map = value.as_object()?;
        if map.contains_key("phone") {
            return Some(Self::Phone(text_of(map.get("phone"))));
        }
        if map.contains_key("email") {
            return Some(Self::Email(text_of(map.get("email"))));
        }
        let handle = map.get("handle")?;
        Some(Self::Handle { channel: text_of(handle.get("channel")), value: text_of(handle.get("value")) })
    }

    pub fn to_json(&self) -> Value {
        match self {
            Self::Phone(phone) => json!({ "phone": phone }),
            Self::Email(email) => json!({ "email": email }),
            Self::Handle { channel, value } => json!({ "handle": { "channel": channel, "value": value } }),
        }
    }

    pub fn reach(&self) -> Reach {
        match self {
            Self::Phone(_) => Reach::Phone,
            Self::Email(_) => Reach::Email,
            Self::Handle { .. } => Reach::Handle,
        }
    }

    pub fn is_phone(&self) -> bool {
        matches!(self, Self::Phone(_))
    }

    pub fn is_email(&self) -> bool {
        matches!(self, Self::Email(_))
    }

    pub fn is_chat(&self) -> bool {
        matches!(self, Self::Handle { channel, .. } if channel == "live-chat")
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContactInfo {
    pub id: String,
    pub phone: Option<Value>,
    pub email: Option<Value>,
    pub phones: Vec<Value>,
    pub emails: Vec<Value>,
    pub handles: Vec<(String, String)>,
    pub time_zone: Option<String>,
    pub dnd: Vec<String>,
}

fn values_of(list: Option<&Value>) -> Vec<Value> {
    list.and_then(Value::as_array).map_or_else(Vec::new, |items| items.iter().map(|item| item.get("value").cloned().unwrap_or(Value::Null)).collect())
}

fn present(value: Option<&Value>) -> Option<Value> {
    value.filter(|v| !v.is_null()).cloned()
}

impl ContactInfo {
    pub fn of(data: &Value) -> Self {
        Self {
            id: text_of(data.get("id")),
            phone: present(data.get("phone")),
            email: present(data.get("email")),
            phones: values_of(data.get("phones")),
            emails: values_of(data.get("emails")),
            handles: data
                .get("handles")
                .and_then(Value::as_array)
                .map_or_else(Vec::new, |items| items.iter().map(|h| (text_of(h.get("channel")).replacen("provider-", "provider:", 1), text_of(h.get("value")))).collect()),
            time_zone: data.get("timeZone").and_then(Value::as_str).map(str::to_owned),
            dnd: data.get("dnd").and_then(Value::as_array).map_or_else(Vec::new, |items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect()),
        }
    }
}

pub const ADDRESSES: &str = "contacts.addresses.get";
pub const ADDRESSES_MANY: &str = "contacts.addresses.list";
pub const HOLDERS: &str = "contacts.holders.find";

pub async fn holders_dnd(ctx: &Ctx, destination: &Dest) -> Result<Vec<String>, Error> {
    let input = match destination {
        Dest::Handle { .. } => return Ok(Vec::new()),
        Dest::Phone(phone) => json!({ "phone": phone }),
        Dest::Email(email) => json!({ "email": email }),
    };
    let data = ctx.tools().call(HOLDERS, input).await?.into_result()?;
    let mut out: IndexSet<String> = IndexSet::new();
    for holder in data.get("holders").and_then(Value::as_array).into_iter().flatten() {
        for group in holder.get("dnd").and_then(Value::as_array).into_iter().flatten() {
            if let Some(group) = group.as_str() {
                out.insert(group.to_owned());
            }
        }
    }
    Ok(out.into_iter().collect())
}

pub async fn contact_of(ctx: &Ctx, id: &str, read: &str, trashed: bool) -> Result<ContactInfo, Error> {
    match ctx.tools().call(read, json!({ "id": id, "trashed": trashed })).await? {
        CallResult::Ok { data, .. } => Ok(ContactInfo::of(&data)),
        CallResult::Err(error) if error.code == ErrorCode::NotFound => Err(not_found().into()),
        CallResult::Err(error) => Err(error.into()),
    }
}

pub async fn require_contact(ctx: &Ctx, db: &Db, place: &SubPlace, id: &str) -> Result<(), Error> {
    let found = find_records(db, &place.place(), &[id.to_owned()], false).await?;
    let Some(record) = found.get(id) else { return Err(not_found().into()) };
    if record.kind != "contact" || record.deleted_at.is_some() || !can_see(ctx, Some(&record.id), record.owner_id.as_deref(), &record.follower_ids) {
        return Err(not_found().into());
    }
    Ok(())
}

pub async fn was_erased(ctx: &Ctx, id: &str) -> Result<bool, Error> {
    Ok(ctx.tools().call("contacts.erasures.get", json!({ "id": id })).await?.answered_or(&[ErrorCode::NotFound, ErrorCode::Forbidden])?.is_some())
}

fn phones_of(contact: &ContactInfo) -> Vec<String> {
    let mut out: IndexSet<String> = IndexSet::new();
    for value in contact.phone.iter().chain(contact.phones.iter()) {
        if let Some(phone) = value.as_str().filter(|p| !p.is_empty()) {
            out.insert(phone.to_owned());
        }
    }
    out.into_iter().collect()
}

fn emails_of(contact: &ContactInfo) -> Vec<String> {
    let mut out: IndexSet<String> = IndexSet::new();
    for value in contact.email.iter().chain(contact.emails.iter()) {
        if let Some(email) = value.as_str().filter(|e| !e.is_empty()).and_then(normalise_email) {
            out.insert(email);
        }
    }
    out.into_iter().collect()
}

fn handles_of(contact: &ContactInfo, channel: Option<&str>) -> Vec<Dest> {
    contact
        .handles
        .iter()
        .filter(|(c, _)| channel.is_none_or(|channel| same_channel(c, channel)))
        .map(|(c, v)| Dest::Handle { channel: c.clone(), value: v.clone() })
        .collect()
}

pub fn destinations_of(contact: &ContactInfo, channel: Option<&str>) -> Vec<Dest> {
    let phones = phones_of(contact).into_iter().map(Dest::Phone);
    let emails = emails_of(contact).into_iter().map(Dest::Email);
    let Some(channel) = channel else { return phones.chain(emails).chain(handles_of(contact, None)).collect() };
    match channel_of(channel).reach {
        Reach::Phone => phones.chain(handles_of(contact, Some(channel))).collect(),
        Reach::Email => emails.collect(),
        Reach::Handle => handles_of(contact, Some(channel)),
    }
}

pub fn primary_for(contact: &ContactInfo, channel: Option<&str>) -> Option<Dest> {
    if let Some(channel) = channel {
        if let Some(own) = destinations_of(contact, Some(channel)).into_iter().next() {
            return Some(own);
        }
        if channel_of(channel).reach != Reach::Handle {
            return None;
        }
    }
    destinations_of(contact, Some("sms")).into_iter().next().or_else(|| destinations_of(contact, Some("email")).into_iter().next())
}

pub fn check_destination_kind(destination: &Dest, channel: Option<&str>, path: &str) -> Result<(), ToolError> {
    let reach = channel.map(|c| channel_of(c).reach);
    match destination {
        Dest::Phone(_) if reach == Some(Reach::Email) => Err(invalid(path, "An email needs an email address, not a phone number.")),
        Dest::Email(_) if reach == Some(Reach::Phone) => Err(invalid(path, format!("A {} needs a phone number, not an email address.", channel.unwrap_or("")))),
        Dest::Handle { channel: own, .. } => match channel {
            Some(channel) if !same_channel(own, channel) => {
                Err(invalid(path, format!("A {channel} message goes to the person's {channel} handle, not a {own} one.")))
            }
            _ => Ok(()),
        },
        _ => Ok(()),
    }
}

pub fn holds_destination(contact: &ContactInfo, destination: &Dest) -> bool {
    match destination {
        Dest::Phone(phone) => phones_of(contact).contains(phone),
        Dest::Email(email) => emails_of(contact).contains(&normalise_email(email).unwrap_or_else(|| email.clone())),
        Dest::Handle { channel, value } => handles_of(contact, Some(channel)).iter().any(|d| matches!(d, Dest::Handle { value: v, .. } if v == value)),
    }
}

pub fn check_destination(contact: &ContactInfo, destination: &Dest, channel: Option<&str>, path: &str) -> Result<(), ToolError> {
    check_destination_kind(destination, channel, path)?;
    if holds_destination(contact, destination) {
        return Ok(());
    }
    Err(match destination {
        Dest::Phone(phone) => invalid(path, format!("{phone} is not one of the Contact's phone numbers.")),
        Dest::Email(email) => invalid(path, format!("{email} is not one of the Contact's email addresses.")),
        Dest::Handle { channel, value } => invalid(path, format!("{value} is not one of the Contact's {channel} handles.")),
    })
}
