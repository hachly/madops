// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::kit::{linked_copy, override_copy_edited};
use madops_base::record::country::place_country;
use madops_base::record::{Place, db_of, forbidden};
use madops_base::seams::copying::setting_id as copied_setting_id;
use madops_base::shared::wall_clock::{DateOrder, date_order_of};
use serde_json::{Map, Value, json};

use crate::store::{FindOptions, NewObject, PlatformObject, create, find, save_as};
use crate::util::{derived_id, same};

#[derive(Clone, Debug)]
pub struct SettingDef {
    pub key: &'static str,
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub area: &'static str,
    pub path: &'static str,
    pub module: &'static str,
    pub every_tool: bool,
    pub default: Option<fn() -> Value>,
    pub layered: bool,
}

pub const GEMINI_SEARCH_SETTING: &str = "ai.gemini-web-search";

macro_rules! def {
    ($key:expr, $name:expr, [$($alias:expr),*], $area:expr, $path:expr, $module:expr, every: $every:expr, default: $default:expr, layered: $layered:expr) => {
        SettingDef { key: $key, name: $name, aliases: &[$($alias),*], area: $area, path: $path, module: $module, every_tool: $every, default: $default, layered: $layered }
    };
}

fn tracking_default() -> Value {
    json!({ "opens": false, "clicks": false, "marketingOpens": true, "marketingClicks": true, "callRecording": false, "transcription": false, "emailRules": [] })
}

pub static SETTINGS: &[SettingDef] = &[
    def!(GEMINI_SEARCH_SETTING, "Allow Gemini web search", ["Google Search", "grounding", "AI web search"], "account", "Agency Settings > Privacy", "settings", every: true, default: Some(|| json!(false)), layered: false),
    def!("general.time-zone", "Time zone", ["timezone", "clock", "local time"], "sub-account", "Settings > General", "settings", every: true, default: Some(|| json!("UTC")), layered: false),
    def!("general.date-format", "Date format", ["dates", "day month year"], "sub-account", "Settings > General", "settings", every: false, default: Some(|| json!("month-day-year")), layered: false),
    def!("general.number-format", "Number format", ["decimal", "thousands separator"], "sub-account", "Settings > General", "settings", every: false, default: Some(|| json!("en")), layered: false),
    def!("general.language", "Language", ["locale", "translation"], "sub-account", "Settings > General", "settings", every: true, default: Some(|| json!("en")), layered: false),
    def!("general.business-hours", "Business hours", ["opening hours", "office hours", "hours", "holidays", "closures", "closed days"], "sub-account", "Settings > Business profile", "settings", every: false, default: Some(|| Value::Null), layered: false),
    def!("general.business-name", "Business name", ["company name", "business profile"], "sub-account", "Settings > Business profile", "settings", every: true, default: Some(|| json!("")), layered: false),
    def!("record-labels", "Record labels", ["rename objects", "object names", "labels", "rename records"], "sub-account", "Settings > Records", "settings", every: false, default: Some(|| json!([])), layered: false),
    def!("custom-values", "Custom values", ["merge fields", "placeholders", "variables"], "sub-account", "Settings > Custom values", "settings", every: false, default: None, layered: false),
    def!("custom-fields", "Custom fields", ["fields", "contact fields", "extra fields"], "sub-account", "Settings > Custom fields", "contacts", every: false, default: None, layered: false),
    def!("contacts.duplicates", "Duplicate rules", ["duplicates", "duplicate contacts", "merge rules", "allow duplicates", "same email or phone"], "sub-account", "Settings > Duplicate rules", "contacts", every: false, default: None, layered: false),
    def!("opportunities.pipelines", "Pipelines for Opportunities", ["deal stages", "stages", "pipeline", "sales pipeline", "deals"], "sub-account", "Settings > Opportunities > Pipelines", "opportunities", every: false, default: None, layered: false),
    def!("calendars", "Calendars", ["booking", "appointments", "availability"], "sub-account", "Settings > Calendars", "calendars", every: false, default: None, layered: false),
    def!("conversations.channel-accounts", "Channel accounts", ["phone numbers", "email addresses", "whatsapp", "inboxes"], "sub-account", "Settings > Channels", "conversations", every: false, default: None, layered: false),
    def!("roles", "Roles", ["permissions", "access", "staff roles", "rights"], "sub-account", "Settings > Team > Roles", "roles", every: false, default: None, layered: false),
    def!("users", "Users", ["team", "staff", "invite", "seats"], "sub-account", "Settings > Team > Users", "users", every: false, default: None, layered: false),
    def!("keys", "API keys", ["api", "tokens", "master key", "scoped key"], "sub-account", "Settings > Developers > Keys", "keys", every: false, default: None, layered: false),
    def!("apps", "Apps", ["integrations", "oauth", "installed apps", "marketplace"], "sub-account", "Settings > Apps", "apps", every: false, default: None, layered: false),
    def!("webhooks", "Webhooks", ["events", "subscriptions", "callbacks"], "sub-account", "Settings > Developers > Webhooks", "apps", every: false, default: None, layered: false),
    def!("send-limit", "Send limit", ["assistant sending", "agent sends", "recipient limit"], "sub-account", "Settings > AI > Send limit", "settings", every: false, default: Some(|| json!("off")), layered: false),
    def!("notifications.defaults", "Notification defaults", ["notifications", "alerts", "email notifications"], "sub-account", "Settings > Notifications", "settings", every: false, default: None, layered: true),
    def!("retention", "Data retention", ["privacy", "keep data", "delete old data"], "sub-account", "Settings > Privacy > Retention", "settings", every: false, default: None, layered: false),
    def!("tracking", "Open and click tracking", ["call recording", "transcription", "email tracking"], "sub-account", "Settings > Privacy > Tracking", "settings", every: false, default: Some(tracking_default), layered: true),
    def!("erasure-requests", "Erasure requests", ["delete my data", "right to be forgotten", "gdpr"], "sub-account", "Settings > Privacy > Requests", "settings", every: false, default: None, layered: false),
    def!("wallet", "Wallet", ["credits", "balance", "billing", "top up"], "sub-account", "Settings > Billing > Wallet", "billing", every: false, default: None, layered: false),
    def!("two-factor", "Two-factor sign-in", ["2fa", "mfa", "security", "authenticator"], "account", "Settings > Security", "settings", every: false, default: None, layered: false),
    def!("sso", "Single sign-on", ["saml", "oidc", "identity provider"], "account", "Settings > Security > Single sign-on", "settings", every: false, default: None, layered: false),
    def!("scripts", "Account scripts", ["custom javascript", "custom js", "scripts"], "account", "Settings > Account scripts", "settings", every: false, default: None, layered: false),
];

pub fn setting_def(key: &str) -> Option<&'static SettingDef> {
    SETTINGS.iter().find(|s| s.key == key)
}

impl SettingDef {
    /// None when the setting has no default.
    pub fn default_value(&self) -> Option<Value> {
        self.default.map(|make| make())
    }
}

pub const GENERAL_SETTINGS: [&str; 5] = ["general.time-zone", "general.date-format", "general.number-format", "general.language", "general.business-name"];

pub const SETTING_KIND: &str = "setting";

pub fn setting_id(account_id: &str, sub_account_id: Option<&str>, key: &str) -> String {
    derived_id(&["setting", account_id, sub_account_id.unwrap_or(""), key])
}

#[derive(Clone, Debug, PartialEq)]
pub struct SettingRead {
    pub value: Value,
    pub source: &'static str,
    pub locked: bool,
    pub sources: Option<Map<String, Value>>,
}

impl SettingRead {
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("value".into(), self.value.clone());
        out.insert("source".into(), json!(self.source));
        out.insert("locked".into(), json!(self.locked));
        if let Some(sources) = &self.sources {
            out.insert("sources".into(), Value::Object(sources.clone()));
        }
        Value::Object(out)
    }
}

fn account_of(account_id: &str) -> FindOptions<'_> {
    FindOptions { lock: false, deleted: false, account_id: Some(account_id) }
}

fn value_of(object: Option<&PlatformObject>) -> Option<Value> {
    object.map(|o| o.data.get("value").cloned().unwrap_or(Value::Null))
}

const DATE_FORMAT_SETTING: &str = "general.date-format";

fn date_format(order: DateOrder) -> &'static str {
    match order {
        DateOrder::Dmy => "day-month-year",
        DateOrder::Mdy => "month-day-year",
        DateOrder::Ymd => "year-month-day",
    }
}

pub struct AccountZone;

#[async_trait::async_trait]
impl madops_base::seams::declared::platform::AccountTimeZone for AccountZone {
    async fn of(&self, db: &Db, account_id: &str) -> Result<String, Error> {
        let read = read_setting(db, account_id, None, "general.time-zone").await?;
        Ok(read.value.as_str().filter(|s| !s.is_empty()).unwrap_or("UTC").to_owned())
    }
}

pub async fn read_setting(db: &Db, account_id: &str, sub_account_id: Option<&str>, key: &str) -> Result<SettingRead, Error> {
    let account = find(db, SETTING_KIND, &setting_id(account_id, None, key), account_of(account_id)).await?;
    if key == GEMINI_SEARCH_SETTING {
        let on = value_of(account.as_ref()) == Some(Value::Bool(true));
        return Ok(SettingRead { value: Value::Bool(on), source: if account.is_some() { "account" } else { "default" }, locked: sub_account_id.is_some(), sources: None });
    }
    let own = match sub_account_id {
        None => None,
        Some(sub) => find(db, SETTING_KIND, &setting_id(account_id, Some(sub), key), account_of(account_id)).await?,
    };
    let locked = account.as_ref().and_then(|a| a.data.get("locked")) == Some(&Value::Bool(true));
    let def = setting_def(key);
    if let Some(def) = def.filter(|d| d.layered) {
        let mine = if locked { None } else { value_of(own.as_ref()) };
        let base = def.default_value();
        let value = layer(layer(base.clone(), value_of(account.as_ref())), mine.clone()).unwrap_or(Value::Null);
        let sources = sources_of(&[("default", base), ("account", value_of(account.as_ref())), ("sub-account", mine.clone())]);
        let source = if mine.is_some() {
            "sub-account"
        } else if account.is_some() {
            "account"
        } else {
            "default"
        };
        return Ok(SettingRead {
            value,
            source,
            locked: if mine.is_some() { false } else { locked },
            sources: match sources {
                Value::Object(map) => Some(map),
                _ => None,
            },
        });
    }
    if let Some(own) = own.as_ref().filter(|_| !locked) {
        return Ok(SettingRead { value: own.data.get("value").cloned().unwrap_or(Value::Null), source: "sub-account", locked: false, sources: None });
    }
    if let Some(account) = &account {
        return Ok(SettingRead { value: account.data.get("value").cloned().unwrap_or(Value::Null), source: "account", locked, sources: None });
    }
    if key == DATE_FORMAT_SETTING {
        if let Some(sub) = sub_account_id {
            let country = place_country(db, &Place::new(sub, account_id)).await?;
            if let Some(order) = date_order_of(country.as_deref()) {
                return Ok(SettingRead { value: json!(date_format(order)), source: "default", locked: false, sources: None });
            }
        }
    }
    Ok(SettingRead { value: def.and_then(SettingDef::default_value).unwrap_or(Value::Null), source: "default", locked: false, sources: None })
}

fn plain(value: &Value) -> bool {
    value.is_object()
}

fn layer(base: Option<Value>, over: Option<Value>) -> Option<Value> {
    let over = match over {
        None | Some(Value::Null) => return base,
        Some(over) => over,
    };
    match (base, over) {
        (Some(Value::Object(base)), Value::Object(over)) => {
            let mut out = base;
            for (field, value) in over {
                if let Some(merged) = layer(out.get(&field).cloned(), Some(value)) {
                    out.insert(field, merged);
                }
            }
            Some(Value::Object(out))
        }
        (_, over) => Some(over),
    }
}

fn sources_of(layers: &[(&'static str, Option<Value>)]) -> Value {
    let set: Vec<&(&str, Option<Value>)> = layers.iter().filter(|(_, v)| v.as_ref().is_some_and(|v| !v.is_null())).collect();
    let Some(top) = set.last() else { return json!("default") };
    let top_value = top.1.as_ref().unwrap_or(&Value::Null);
    if !plain(top_value) {
        return json!(top.0);
    }
    let mut fields: Vec<String> = Vec::new();
    for (_, value) in &set {
        if let Some(Value::Object(map)) = value {
            for key in madops_base::js::js_keys(map) {
                if !fields.contains(key) {
                    fields.push(key.clone());
                }
            }
        }
    }
    let mut out = Map::new();
    for field in fields {
        let inner: Vec<(&'static str, Option<Value>)> = set
            .iter()
            .map(|(source, value)| {
                let v = match value {
                    Some(Value::Object(map)) => map.get(&field).cloned(),
                    _ => None,
                };
                (*source, v)
            })
            .collect();
        out.insert(field, sources_of(&inner));
    }
    Value::Object(out)
}

fn as_account(sources: &Value) -> Value {
    match sources {
        Value::String(s) if s == "sub-account" => json!("account"),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), as_account(v))).collect()),
        other => other.clone(),
    }
}

pub async fn own_setting(db: &Db, account_id: &str, sub_account_id: Option<&str>, key: &str) -> Result<Option<Value>, Error> {
    let found = find(db, SETTING_KIND, &setting_id(account_id, sub_account_id, key), account_of(account_id)).await?;
    Ok(found.and_then(|o| o.data.get("value").cloned()))
}

pub async fn setting_here(ctx: &Ctx, key: &str) -> Result<SettingRead, Error> {
    let account_id = ctx.tenant.account_id.as_str();
    let sub = ctx.tenant.sub_account_id.as_deref();
    let read = read_setting(db_of(ctx)?, account_id, sub, key).await?;
    let Some(sub) = sub else { return Ok(read) };
    if read.source == "account" || key == GEMINI_SEARCH_SETTING {
        return Ok(read);
    }
    let copy = linked_copy(ctx, &copied_setting_id(sub, key)).await?;
    if !copy.linked {
        return Ok(read);
    }
    if copy.following {
        let sources = read.sources.as_ref().map(|s| match as_account(&Value::Object(s.clone())) {
            Value::Object(map) => map,
            _ => Map::new(),
        });
        return Ok(SettingRead { source: "account", locked: copy.locked, sources: sources.or(read.sources.clone()), ..read });
    }
    Ok(SettingRead { locked: copy.locked, ..read })
}

pub async fn write_setting(ctx: &Ctx, key: &str, value: Value) -> Result<Option<PlatformObject>, Error> {
    let db = db_of(ctx)?;
    let account_id = ctx.tenant.account_id.as_str();
    let sub = ctx.tenant.sub_account_id.as_deref();
    if sub.is_some() {
        let account = find(db, SETTING_KIND, &setting_id(account_id, None, key), FindOptions::default()).await?;
        if account.as_ref().and_then(|a| a.data.get("locked")) == Some(&Value::Bool(true)) {
            return Err(forbidden("The Account set this and locked it, so it cannot be changed here.", None).into());
        }
    }
    let copy = match sub {
        None => None,
        Some(sub) => Some(linked_copy(ctx, &copied_setting_id(sub, key)).await?),
    };
    if copy.as_ref().is_some_and(|c| !c.may_edit) {
        return Err(forbidden("The Account set this as a locked Shared item, so it cannot be changed here.", None).into());
    }
    let id = setting_id(account_id, sub, key);
    let existing = find(db, SETTING_KIND, &id, FindOptions { lock: true, deleted: true, account_id: None }).await?;
    if let Some(existing) = &existing {
        if existing.deleted_at.is_none() && same(existing.data.get("value").unwrap_or(&Value::Null), &value) {
            ctx.activity.keep();
            return Ok(Some(existing.clone()));
        }
    }
    let written = match existing {
        Some(existing) => {
            let mut data = existing.data_map();
            data.insert("key".into(), json!(key));
            data.insert("value".into(), value);
            save_as(ctx, &existing, Value::Object(data), Some(false)).await?
        }
        None => create(ctx, NewObject::new(SETTING_KIND, json!({ "key": key, "value": value })).with_id(id)).await?,
    };
    if let Some(copy) = &copy {
        override_copy_edited(ctx, copy).await?;
    }
    Ok(Some(written))
}
