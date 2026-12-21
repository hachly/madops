// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::{JsonObject, js_number};
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::util::derived_id;
use madops_base::record::{Place, one, text};
use madops_base::shared::js;
use madops_base::tool::RoleAction;
use serde_json::{Map, Value, json};

use crate::scope::Scope;

pub const SETTINGS_KIND: &str = "consent-settings";

pub const FLOOR_YEARS: i64 = 6;

pub const SETTING_NAMES: [&str; 8] = [
    "doubleOptIn.sms",
    "doubleOptIn.email",
    "doubleOptIn.whatsapp",
    "informationalOptOutsSpanChannels",
    "recordingNotice",
    "aiDisclosure",
    "confirmationRequest",
    "evidenceRetentionYears",
];

pub fn default_of(name: &str) -> Value {
    match name {
        "doubleOptIn.sms" | "doubleOptIn.email" | "doubleOptIn.whatsapp" | "informationalOptOutsSpanChannels" => Value::Bool(false),
        "recordingNotice" | "aiDisclosure" => Value::String(String::new()),
        "confirmationRequest" => Value::String("{business}: reply YES to confirm you want to hear from us here. Reply STOP to opt out.".to_owned()),
        "evidenceRetentionYears" => json!(FLOOR_YEARS),
        _ => Value::Null,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SettingsRow {
    pub id: String,
    pub settings: JsonObject,
    pub version: i64,
    pub stored: bool,
}

pub fn settings_id(account_id: &str, sub_account_id: Option<&str>) -> String {
    derived_id(&["consent-settings", account_id, sub_account_id.unwrap_or("account")])
}

pub async fn load_settings(db: &Db, account_id: &str, sub_account_id: Option<&str>, lock: bool) -> Result<SettingsRow, Error> {
    let sql = format!(
        "SELECT id, settings, version FROM consent_settings WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    let row = one(db, &sql, &[text(account_id), Param::from(sub_account_id)]).await?;
    Ok(match row {
        Some(row) => SettingsRow {
            id: row.string("id"),
            settings: row.value("settings").as_object().cloned().unwrap_or_default(),
            version: row.i64("version").unwrap_or(0),
            stored: true,
        },
        None => SettingsRow { id: settings_id(account_id, sub_account_id), settings: Map::new(), version: 1, stored: false },
    })
}

pub async fn write_settings(db: &Db, account_id: &str, sub_account_id: Option<&str>, settings: &JsonObject) -> Result<i64, Error> {
    let row = one(
        db,
        "INSERT INTO consent_settings (account_id, id, sub_account_id, settings) VALUES ($1, $2, $3, $4)
     ON CONFLICT (account_id, id) DO UPDATE SET settings = EXCLUDED.settings, version = consent_settings.version + 1
     RETURNING version",
        &[text(account_id), text(settings_id(account_id, sub_account_id)), Param::from(sub_account_id), Param::json(&Value::Object(settings.clone()))],
    )
    .await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(1))
}

pub struct Effective {
    pub value: Value,
    pub set_by: &'static str,
    pub locked: bool,
}

fn truthy(value: Option<&Value>) -> bool {
    value.is_some_and(madops_base::js::truthy)
}

fn stored_of<'a>(settings: &'a JsonObject, name: &str) -> Option<&'a Value> {
    settings.get(name).filter(|v| madops_base::js::truthy(v))
}

fn value_in(stored: &Value) -> Value {
    stored.get("value").cloned().unwrap_or(Value::Null)
}

pub fn effective(name: &str, account: &JsonObject, sub: Option<&JsonObject>) -> Effective {
    let a = stored_of(account, name);
    let Some(sub) = sub else {
        return match a {
            Some(a) => Effective { value: value_in(a), set_by: "account", locked: a.get("locked") == Some(&Value::Bool(true)) },
            None => Effective { value: default_of(name), set_by: "default", locked: false },
        };
    };
    if let Some(a) = a.filter(|a| truthy(a.get("locked"))) {
        return Effective { value: value_in(a), set_by: "account", locked: true };
    }
    if let Some(s) = stored_of(sub, name) {
        return Effective { value: value_in(s), set_by: "sub-account", locked: false };
    }
    if let Some(a) = a {
        return Effective { value: value_in(a), set_by: "account", locked: false };
    }
    Effective { value: default_of(name), set_by: "default", locked: false }
}

pub struct Loaded {
    pub account: SettingsRow,
    pub sub: Option<SettingsRow>,
}

pub async fn load_scope(db: &Db, scope: &Scope, lock: bool) -> Result<Loaded, Error> {
    let account = load_settings(db, &scope.account_id, None, lock && scope.sub_account_id.is_none()).await?;
    let sub = match &scope.sub_account_id {
        None => None,
        Some(sub) => Some(load_settings(db, &scope.account_id, Some(sub), lock).await?),
    };
    Ok(Loaded { account, sub })
}

pub fn value_of(loaded: &Loaded, name: &str) -> Value {
    effective(name, &loaded.account.settings, loaded.sub.as_ref().map(|s| &s.settings)).value
}

fn js_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => js_number(n.as_f64().unwrap_or(0.0)),
        Value::Array(items) => items.iter().map(|v| if v.is_null() { String::new() } else { js_string(v) }).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

fn js_number_of(value: &Value) -> Value {
    let n = match value {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Null => 0.0,
        Value::String(s) => js::number(s),
        Value::Array(items) if items.is_empty() => 0.0,
        Value::Array(items) if items.len() == 1 => match &items[0] {
            Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
            Value::String(s) => js::number(s),
            Value::Null => 0.0,
            _ => f64::NAN,
        },
        _ => f64::NAN,
    };
    madops_base::json::num(n)
}

pub fn settings_out(loaded: &Loaded) -> Value {
    let own = loaded.sub.as_ref().unwrap_or(&loaded.account);
    let get = |name: &str| effective(name, &loaded.account.settings, loaded.sub.as_ref().map(|s| &s.settings));
    let boolean = |name: &str| {
        let e = get(name);
        json!({ "value": e.value == Value::Bool(true), "setBy": e.set_by, "locked": e.locked })
    };
    let words = |name: &str| {
        let e = get(name);
        json!({ "value": js_string(&e.value), "setBy": e.set_by, "locked": e.locked })
    };
    let years = get("evidenceRetentionYears");
    json!({
        "id": own.id,
        "scope": if loaded.sub.is_some() { "sub-account" } else { "account" },
        "doubleOptIn": { "sms": boolean("doubleOptIn.sms"), "email": boolean("doubleOptIn.email"), "whatsapp": boolean("doubleOptIn.whatsapp") },
        "informationalOptOutsSpanChannels": boolean("informationalOptOutsSpanChannels"),
        "recordingNotice": words("recordingNotice"),
        "aiDisclosure": words("aiDisclosure"),
        "confirmationRequest": words("confirmationRequest"),
        "evidenceRetentionYears": { "value": js_number_of(&years.value), "setBy": years.set_by, "locked": years.locked },
        "floor": { "evidenceRetentionYears": FLOOR_YEARS, "recordingNoticeCore": "", "aiDisclosureCore": "" },
    })
}

pub struct SettingsUndo;

#[async_trait]
impl RecordUndoTarget for SettingsUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("conversations".to_owned(), RoleAction::ManageSettings))
    }

    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version FROM consent_settings WHERE account_id = $1 AND id = $2 FOR UPDATE", &[text(&place.account_id), text(id)]).await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let settings = match state {
            Value::Object(map) => map.get("settings").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!({})),
            _ => json!({}),
        };
        let row = one(
            db,
            "UPDATE consent_settings SET settings = $3, version = version + 1 WHERE account_id = $1 AND id = $2 RETURNING version",
            &[text(&place.account_id), text(id), Param::json(&settings)],
        )
        .await?;
        let version = row.and_then(|r| r.i64("version")).ok_or_else(|| Error::other(format!("no consent settings {id}")))?;
        Ok(Restored { version, ..Restored::default() })
    }
}
