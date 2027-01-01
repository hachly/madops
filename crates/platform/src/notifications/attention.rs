// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::cmp::Ordering;
use std::collections::HashMap;

use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, NestedCallOptions};
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode};
use madops_base::front::start::url_host;
use madops_base::indexmap::IndexSet;
use madops_base::js::{date_parse, encode_uri_component, truthy};
use madops_base::json::{iso_ms, js_number};
use madops_base::kit::approvals::APPROVAL_TTL_MS;
use madops_base::kit::{FixTool, fix_page, fix_problem, is_app_page, wallet_top_up_page, work_apps};
use madops_base::record::running_ads;
use madops_base::record::access::may_do_in;
use madops_base::record::country::reader_language;
use madops_base::record::filter::Sql;
use madops_base::record::{Place, account_zone, acting_user, db_of, json_object, not_found, one, reads_contacts, rows, sight_of};
use madops_base::roles::{INVITATION_REACHED, Role, allows, approval_reached, find_role, role_of_user};
use madops_base::permission::RoleRef;
use madops_base::seams::calendar_providers::{UNREAD_CALENDAR, last_busy_words, outside_provider_title};
use madops_base::seams::declared::wallet::{UnitsAsk, UsagePricing};
use madops_base::shared::email::{EmailsInText, replace_emails};
use madops_base::shared::hidden_addresses::{HIDDEN_ADDRESS, HiddenAddresses, hidden_addresses, words_as_seen};
use madops_base::shared::phone::display_phones;
use madops_base::shared::words::words;
use madops_base::tool::{ActionClass, Calls, Permission, ROLE_ACTIONS, RoleAction, Tool, handler};
use madops_base::z;
use madops_base::shared::wall_clock::date_of;
use serde_json::{Map, Value, json};

use super::js_string;
use super::subjects::{subject_action, subject_page};
use crate::auth::company;
use crate::people::time_zone_for;
use crate::store::{list, list_kinds};
use crate::util::{PEOPLE, defaults, id, instant, platform_of, platform_tool, role_here};
use madops_base::json::list_of as array_at;
use madops_base::json::str_of as str_at;

pub const DISMISSED: &str = "needs-attention.dismissed";

const WAITING_HERE: &str = "o.data->>'status' = 'waiting' AND NOT EXISTS (SELECT 1 FROM jsonb_array_elements_text(o.data->'subAccountIds') x WHERE NOT (x::uuid = ANY ((SELECT tenancy.sub_account_ids())::uuid[])))";

fn attention_item() -> z::Schema {
    z::object([
        ("id", z::string()),
        ("kind", z::string()),
        ("title", z::string()),
        ("detail", z::string()),
        ("subAccountId", id().nullable()),
        ("about", z::object([("kind", z::string()), ("id", z::string())]).nullable()),
        ("fix", z::object([("label", z::string()), ("tool", z::string().nullable()), ("input", z::unknown()), ("url", z::string().nullable())])),
        ("createdAt", instant()),
        ("deadline", instant().nullable()),
        ("dismissible", z::boolean()),
    ])
}

fn kept_item() -> z::Schema {
    let actions: Vec<&str> = ROLE_ACTIONS.iter().map(|a| a.as_str()).collect();
    attention_item().extend([
        ("key", z::string().optional()),
        ("right", z::object([("module", z::string()), ("action", z::enumeration(&actions))])),
        ("forAccount", z::boolean().optional()),
        ("othersSee", z::string().min(1).optional()),
        ("accountSees", z::string().min(1).optional()),
        ("refused", z::object([("item", z::string()), ("units", z::number())]).optional()),
    ])
}

#[derive(Clone, Debug)]
struct Item {
    id: String,
    key: String,
    kind: String,
    title: String,
    detail: String,
    sub_account_id: Option<String>,
    about: Option<(String, String)>,
    fix: Map<String, Value>,
    created_at: String,
    deadline: Option<String>,
    right: (String, String),
    for_account: Option<bool>,
    others_see: Option<String>,
    account_sees: Option<String>,
    dismissible: bool,
    refused: Option<UnitsAsk>,
    held_up: Vec<String>,
}

impl Item {
    fn new(id: String, kind: &str, title: String, detail: String, sub_account_id: Option<String>, about: Option<(&str, String)>, fix: Map<String, Value>, created_at: String, deadline: Option<String>, right: (&str, &str)) -> Self {
        Self {
            id,
            key: String::new(),
            kind: kind.to_owned(),
            title,
            detail,
            sub_account_id,
            about: about.map(|(kind, id)| (kind.to_owned(), id)),
            fix,
            created_at,
            deadline,
            right: (right.0.to_owned(), right.1.to_owned()),
            for_account: None,
            others_see: None,
            account_sees: None,
            dismissible: false,
            refused: None,
            held_up: Vec::new(),
        }
    }

    fn about_is(&self, kind: &str) -> Option<&str> {
        self.about.as_ref().filter(|(k, _)| k == kind).map(|(_, id)| id.as_str())
    }

    fn out(&self) -> Value {
        let mut out = Map::new();
        out.insert("id".into(), json!(self.id));
        out.insert("kind".into(), json!(self.kind));
        out.insert("title".into(), json!(display_phones(&self.title)));
        out.insert("detail".into(), json!(display_phones(&self.detail)));
        out.insert("subAccountId".into(), json!(self.sub_account_id));
        out.insert("about".into(), self.about.as_ref().map_or(Value::Null, |(kind, id)| json!({ "kind": kind, "id": id })));
        out.insert("fix".into(), Value::Object(self.fix.clone()));
        out.insert("createdAt".into(), json!(self.created_at));
        out.insert("deadline".into(), json!(self.deadline));
        out.insert("dismissible".into(), json!(self.dismissible));
        Value::Object(out)
    }
}

fn reconnect_page(channel: &str, id: &str) -> String {
    match channel {
        "sms" | "mms" | "call" => "settings/phone-numbers".to_owned(),
        "live-chat" => "settings/live-chat".to_owned(),
        "email" => "settings/email".to_owned(),
        _ => format!("settings/channels?reconnect={id}"),
    }
}

fn fix(label: impl Into<String>, tool: Option<&str>, input: Value, url: Option<String>) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("label".into(), json!(label.into()));
    out.insert("tool".into(), json!(tool));
    out.insert("input".into(), input);
    out.insert("url".into(), json!(url));
    out
}

fn present<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key).filter(|v| !v.is_null())
}

fn last_by_id<'a>(list: &'a [Value], id: &str) -> Option<&'a Value> {
    list.iter().rev().find(|a| a.get("id").and_then(Value::as_str) == Some(id))
}

fn map_values(list: &[Value]) -> Vec<Value> {
    let mut keys: Vec<Value> = Vec::new();
    for a in list {
        let key = a.get("id").cloned().unwrap_or(Value::Null);
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys.iter().filter_map(|key| list.iter().rev().find(|a| a.get("id").unwrap_or(&Value::Null) == key).cloned()).collect()
}

fn iso_at(row: &madops_base::db::Row, column: &str) -> Option<String> {
    row.ms(column).map(iso_ms)
}

fn big(value: Option<&Value>) -> Result<i128, Error> {
    let bad = || Error::other(format!("Cannot convert {} to a BigInt", js_string(value)));
    match value {
        Some(Value::Number(n)) => match n.as_i64() {
            Some(i) => Ok(i128::from(i)),
            None => n.as_f64().filter(|f| f.fract() == 0.0 && f.is_finite()).map(|f| f as i128).ok_or_else(bad),
        },
        Some(Value::String(s)) => {
            let t = crate::util::js_trim(s);
            if t.is_empty() { Ok(0) } else { t.parse::<i128>().map_err(|_| bad()) }
        }
        Some(Value::Bool(b)) => Ok(i128::from(*b)),
        _ => Err(bad()),
    }
}

fn person_name(contact: &Value) -> Option<String> {
    let said = |key: &str| str_at(contact, key).map(str::trim).filter(|v| !v.is_empty());
    let name = [said("firstName"), said("lastName")].into_iter().flatten().collect::<Vec<_>>().join(" ");
    if name.is_empty() { said("email").or_else(|| said("phone")).map(str::to_owned) } else { Some(name) }
}

fn js_num(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => {
            let t = crate::util::js_trim(s);
            if t.is_empty() { 0.0 } else { t.parse::<f64>().ok().filter(|_| !t.chars().any(|c| c.is_ascii_alphabetic() && c != 'e' && c != 'E')).unwrap_or(f64::NAN) }
        }
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Null) => 0.0,
        _ => f64::NAN,
    }
}

fn to_fixed2(value: f64) -> String {
    if !value.is_finite() || value.abs() >= 1e21 {
        return js_number(value);
    }
    let wide = format!("{:.27}", value.abs());
    let (whole, fraction) = wide.split_once('.').unwrap_or((wide.as_str(), ""));
    let mut kept: Vec<u8> = whole.bytes().chain(fraction.bytes().take(2)).collect();
    if fraction.as_bytes().get(2).is_some_and(|d| *d >= b'5') {
        let mut i = kept.len();
        loop {
            if i == 0 {
                kept.insert(0, b'1');
                break;
            }
            i -= 1;
            if kept[i] == b'9' {
                kept[i] = b'0';
            } else {
                kept[i] += 1;
                break;
            }
        }
    }
    let split = kept.len() - 2;
    let mut out = String::from_utf8_lossy(&kept[..split]).into_owned();
    out.push('.');
    out.push_str(&String::from_utf8_lossy(&kept[split..]));
    if value < 0.0 {
        out.insert(0, '-');
    }
    out
}

fn amount_text(amount: &Value) -> String {
    format!("{} {}", to_fixed2(js_num(amount.get("amountMicros")) / 1_000_000.0), js_string(amount.get("currency")))
}

fn without_final_dot(text: &str) -> &str {
    text.strip_suffix('.').unwrap_or(text)
}

fn action_words(title: &str) -> String {
    let mut chars = title.chars();
    match (chars.next(), chars.next()) {
        (Some(first), Some(second)) if first.is_ascii_uppercase() && (second.is_ascii_lowercase() || second == ' ') => {
            let mut out = first.to_ascii_lowercase().to_string();
            out.push_str(&title[first.len_utf8()..]);
            out
        }
        _ => title.to_owned(),
    }
}

struct Lists<'a> {
    ctx: &'a Ctx,
    found: HashMap<String, Option<Vec<Value>>>,
}

impl Lists<'_> {
    async fn listed_in(&mut self, tool: &str, field: &str, input: Value, sub_account_id: &str) -> Result<Option<Vec<Value>>, Error> {
        let key = format!("{tool}:{sub_account_id}");
        if !self.found.contains_key(&key) {
            let here = self.ctx.tenant.sub_account_id.as_deref();
            let found = if here == Some(sub_account_id) || here.is_none() {
                let options = if here.is_none() { NestedCallOptions { sub_account_id: Some(sub_account_id.to_owned()), ..NestedCallOptions::default() } } else { NestedCallOptions::default() };
                match self.ctx.tools().call_with(tool, input, options).await?.into_result() {
                    Ok(data) => Some(array_at(&data, field)),
                    Err(_) => None,
                }
            } else {
                None
            };
            self.found.insert(key.clone(), found);
        }
        Ok(self.found.get(&key).cloned().flatten())
    }

    async fn accounts_in(&mut self, sub_account_id: &str) -> Result<Option<Vec<Value>>, Error> {
        self.listed_in("channel-accounts.list", "channelAccounts", json!({ "includeDisconnected": true }), sub_account_id).await
    }
}

async fn call_data(ctx: &Ctx, tool: &str, input: Value) -> Result<Option<Value>, Error> {
    Ok(ctx.tools().call(tool, input).await?.into_result().ok())
}

async fn client_wallet(ctx: &Ctx, own: &Option<Value>, sub_account_id: &str) -> Result<Option<Option<Value>>, Error> {
    match ctx.tenant.sub_account_id.as_deref() {
        Some(here) => Ok((here == sub_account_id).then(|| own.clone())),
        None => Ok(match ctx.tools().call("wallet.get", json!({ "subAccountId": sub_account_id })).await?.into_result() {
            Ok(view) => Some(present(&view, "subAccountWallet").cloned()),
            Err(error) if error.code == ErrorCode::InvalidInput => Some(None),
            Err(_) => None,
        }),
    }
}

async fn asked_now(ctx: &Ctx, developer_app_ids: &[String]) -> Result<HashMap<String, Value>, Error> {
    let mut asked: HashMap<String, Value> = HashMap::new();
    let mut ids: Vec<String> = Vec::new();
    for id in developer_app_ids {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    if ids.is_empty() {
        return Ok(asked);
    }
    for own in list(db_of(ctx)?, "developer-app", "o.id = ANY ($2::uuid[])", &[Param::array(&ids)]).await? {
        asked.insert(own.id.clone(), own.get("scopes").cloned().unwrap_or(Value::Null));
    }
    let others: Vec<String> = ids.iter().filter(|id| !asked.contains_key(*id)).cloned().collect();
    for chunk in others.chunks(500) {
        let Some(says) = call_data(ctx, "marketplace.apps.versions", json!({ "developerAppIds": chunk })).await? else { continue };
        for app in array_at(&says, "apps") {
            asked.insert(js_string(app.get("developerAppId")), app.get("scopes").cloned().unwrap_or(Value::Null));
        }
    }
    Ok(asked)
}

fn strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items.iter().map(|v| js_string(Some(v))).collect(),
        _ => Vec::new(),
    }
}

fn kept_from(raw: &Value) -> Item {
    let text = |key: &str| str_at(raw, key).unwrap_or("").to_owned();
    let about = raw.get("about").filter(|a| a.is_object()).map(|a| (str_at(a, "kind").unwrap_or("").to_owned(), str_at(a, "id").unwrap_or("").to_owned()));
    let fix = match raw.get("fix") {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    let right = raw.get("right").map_or((String::new(), String::new()), |r| (str_at(r, "module").unwrap_or("").to_owned(), str_at(r, "action").unwrap_or("").to_owned()));
    Item {
        id: text("id"),
        key: text("key"),
        kind: text("kind"),
        title: text("title"),
        detail: text("detail"),
        sub_account_id: str_at(raw, "subAccountId").map(str::to_owned),
        about,
        fix,
        created_at: text("createdAt"),
        deadline: str_at(raw, "deadline").map(str::to_owned),
        right,
        for_account: raw.get("forAccount").and_then(Value::as_bool),
        others_see: str_at(raw, "othersSee").map(str::to_owned),
        account_sees: str_at(raw, "accountSees").map(str::to_owned),
        dismissible: true,
        refused: raw.get("refused").and_then(|r| Some(UnitsAsk { item: str_at(r, "item")?.to_owned(), units: r.get("units")?.as_f64()? })),
        held_up: Vec::new(),
    }
}

fn utc_month_start(ms: i64) -> Option<i64> {
    use chrono::{Datelike, TimeZone, Utc};
    let day = Utc.timestamp_millis_opt(ms).single()?;
    Utc.with_ymd_and_hms(day.year(), day.month(), 1, 0, 0, 0).single().map(|d| d.timestamp_millis())
}

const APPROVALS_NAMED: usize = 20;
const REFUNDS_NAMED: usize = 20;

async fn requests_on_whatsapp(ctx: &Ctx, accounts: &[Value]) -> Result<Vec<(&'static str, Value)>, Error> {
    if !accounts.iter().any(|a| str_at(a, "channel") == Some("whatsapp") && str_at(a, "status") != Some("disconnected")) {
        return Ok(Vec::new());
    }
    let Some(settings) = call_data(ctx, "review-requests.settings.get", json!({})).await? else { return Ok(Vec::new()) };
    let whatsapp = &settings["whatsapp"];
    let went = async |tool: &str, key: &str| -> Result<bool, Error> { Ok(call_data(ctx, tool, json!({ "channel": "whatsapp", "limit": 1 })).await?.is_some_and(|d| !array_at(&d, key).is_empty())) };
    let mut out = Vec::new();
    if whatsapp["enabled"] == true && (str_at(&settings, "channel") == Some("whatsapp") || went("review-requests.list", "requests").await?) {
        out.push(("review requests", json!({ "templateId": whatsapp["fallbackTemplateId"] })));
    }
    if went("testimonials.list", "testimonials").await? {
        out.push(("video testimonials", json!({ "templateId": whatsapp["testimonialTemplateId"] })));
    }
    Ok(out)
}

fn work_app_page(sub_account_id: &str, app: &str) -> String {
    let own = fix_page(Some(sub_account_id), &format!("settings/{app}"));
    if is_app_page(&own) { own } else { fix_page(Some(sub_account_id), "settings/connections") }
}

async fn attention_items(ctx: &Ctx, title_of: &(dyn Fn(&str) -> String + Sync)) -> Result<Vec<Item>, Error> {
    let db = db_of(ctx)?;
    let now = ctx.now();
    let now_iso = iso_ms(now);
    let mut items: Vec<Item> = Vec::new();
    let approvals = rows(
        db,
        &format!(
            "SELECT id, sub_account_id, tool, reason, module, action, created_at, expires_at FROM approvals
     WHERE account_id = tenancy.account_id() AND status = 'waiting' AND expires_at > now()
       AND (sub_account_id IS NULL OR tenancy.sub_account_live(account_id, sub_account_id))
       AND {}",
            approval_reached()
        ),
        &[],
    )
    .await?;
    let told = if approvals.is_empty() { None } else { call_data(ctx, "approvals.list", json!({ "status": "waiting", "limit": APPROVALS_NAMED })).await? };
    let told = told.map(|d| array_at(&d, "approvals")).unwrap_or_default();
    for a in &approvals {
        let id = a.string("id");
        let named = told.iter().find(|t| str_at(t, "id") == Some(id.as_str()) && t.get("button").is_some()).and_then(|t| str_at(t, "summary"));
        let sub = a.str("sub_account_id");
        items.push(Item::new(
            format!("approval:{id}"),
            "approval-waiting",
            format!("An agent asks to {}", named.map_or_else(|| title_of(&a.string("tool")), action_words)),
            a.string("reason"),
            sub.clone(),
            Some(("approval", id.clone())),
            fix("Review the request", Some("approvals.decide"), json!({ "id": id }), Some(fix_page(sub.as_deref(), "approvals"))),
            iso_at(a, "created_at").unwrap_or_default(),
            iso_at(a, "expires_at"),
            (&a.string("module"), &a.string("action")),
        ));
    }
    for r in call_data(ctx, "workflows.approvals.list", json!({ "status": "waiting", "limit": 100 })).await?.map(|d| array_at(&d, "requests")).unwrap_or_default() {
        let text = |key: &str| str_at(&r, key).unwrap_or("").to_owned();
        let sub = str_at(&r, "subAccountId").map(str::to_owned);
        let kind = r["record"]["kind"].as_str();
        let page = subject_page(kind, sub.as_deref(), r["record"]["id"].as_str().unwrap_or(""));
        let about: Vec<String> = ["recordName", "workflowName"].iter().map(|key| text(key)).filter(|said| !said.is_empty()).collect();
        items.push(Item::new(
            format!("workflow-approval:{}", text("id")),
            "workflow-approval",
            text("subject"),
            about.join(" · "),
            sub.clone(),
            Some(("workflow-approval-request", text("id"))),
            match page {
                Some(page) => fix(subject_action(kind), None, json!({ "seen": r["seen"] }), Some(page)),
                None => fix(subject_action(Some("approval")), None, json!({ "seen": r["seen"] }), Some(fix_page(sub.as_deref(), "approvals"))),
            },
            text("createdAt"),
            str_at(&r, "expiresAt").map(str::to_owned),
            ("workflows", "view"),
        ));
    }
    let raised = rows(
        db,
        &format!(
            "SELECT id, sub_account_id, data, updated_at FROM platform_attention a WHERE account_id = tenancy.account_id() AND (sub_account_id IS NULL OR tenancy.sub_account_live(account_id, sub_account_id))
       AND (sub_account_id IS NOT NULL OR data->>'kind' NOT IN ('invitation-email-failed', 'ad-audience-left') OR (SELECT tenancy.whole_account())
         OR EXISTS (SELECT 1 FROM platform_objects o WHERE o.account_id = a.account_id AND o.kind = 'invitation' AND o.sub_account_id IS NULL AND 'invitation-mail:' || lower(o.data->>'email') = a.data->>'key' AND {INVITATION_REACHED}))"
        ),
        &[],
    )
    .await?;
    let mut lists = Lists { ctx, found: HashMap::new() };
    let shape = kept_item();
    for o in &raised {
        let data = o.value("data");
        let mut given = Map::new();
        given.insert("id".into(), json!(format!("attention:{}", o.string("id"))));
        if let Value::Object(map) = &data {
            for (key, value) in map {
                given.insert(key.clone(), value.clone());
            }
        }
        given.insert("subAccountId".into(), json!(o.str("sub_account_id")));
        given.insert("createdAt".into(), json!(iso_at(o, "updated_at").unwrap_or_default()));
        given.insert("dismissible".into(), json!(true));
        let parsed = match shape.parse(&Value::Object(given)) {
            Ok(parsed) => parsed,
            Err(issues) => {
                let said: Vec<String> = issues.iter().map(|i| format!("{}: {}", i.path.iter().map(ToString::to_string).collect::<Vec<String>>().join("."), i.message)).collect();
                ctx.services.report(&format!(
                    "Needs attention item {} ({}) does not fit, so the list leaves it out: {}",
                    o.string("id"),
                    js_string(data.get("key")),
                    said.join("; ")
                ));
                continue;
            }
        };
        let mut item = kept_from(&parsed);
        if js_num(data.get("count")) > 1.0 && item.kind == "workflow-step-failed" && item.fix.get("url").and_then(Value::as_str).is_some_and(|url| url.contains("&run=")) {
            let language = reader_language(db, &ctx.tenant.account_id, ctx.tenant.brand_id.as_deref(), acting_user(&ctx.tenant).as_deref()).await?;
            item.fix.insert("label".into(), json!(words(language, "server.notice.seeLatest", &[])));
        }
        if item.kind == "message-not-sent" && date_parse(&item.created_at).is_some_and(|at| at + 7 * 86_400_000 < now) {
            continue;
        }
        if let Some(mailbox) = item.about_is("mailbox").map(str::to_owned) {
            let listed = match &item.sub_account_id {
                None => None,
                Some(sub) => lists.listed_in("mailboxes.list", "mailboxes", json!({}), sub).await?,
            };
            if !listed.is_some_and(|l| last_by_id(&l, &mailbox).is_some()) {
                continue;
            }
        }
        if let Some(capped) = item.about_is("wallet-cap").map(str::to_owned) {
            let Some(cap) = call_data(ctx, "wallet.caps.get", json!({ "subAccountId": capped })).await? else { continue };
            let resets = cap.get("resetsAt").and_then(Value::as_str).and_then(date_parse);
            let day = resets.map(|r| r - 86_400_000);
            let monthly = data.get("period").and_then(Value::as_str) == Some("month");
            let since = if monthly { day.and_then(utc_month_start) } else { day };
            let limit = if monthly { cap.get("monthly") } else { cap.get("daily") };
            let removed = cap.get("spentToday") != Some(&Value::Null) && limit == Some(&Value::Null);
            let older = matches!((o.ms("updated_at"), since), (Some(at), Some(since)) if at < since);
            if removed || older {
                continue;
            }
        }
        if let (Some(account_id), Some(sub)) = (item.about_is("channel-account").map(str::to_owned), item.sub_account_id.clone()) {
            let listed = lists.accounts_in(&sub).await?;
            let account = listed.as_ref().and_then(|l| last_by_id(l, &account_id)).cloned();
            let status = account.as_ref().and_then(|a| str_at(a, "status"));
            if status == Some("disconnected") || (listed.is_some() && account.is_none()) {
                continue;
            }
            let fine = if item.kind == "whatsapp-quality" {
                account.as_ref().and_then(|a| a.get("quality")).and_then(|q| str_at(q, "rating")) == Some("high")
            } else {
                status == Some("healthy") && !account.as_ref().and_then(|a| a.get("statusReason")).is_some_and(truthy)
            };
            if fine {
                continue;
            }
            if let Some(reason) = account.as_ref().and_then(|a| a.get("statusReason")).filter(|r| truthy(r)) {
                let reason = js_string(Some(reason));
                let reason = without_final_dot(&reason);
                if !item.detail.contains(reason) {
                    item.detail = format!("{reason}. {}", item.detail);
                }
            }
        }
        items.push(item);
    }
    let here = ctx.tenant.sub_account_id.clone();
    let here_accounts = match &here {
        None => Vec::new(),
        Some(here) => map_values(&lists.accounts_in(here).await?.unwrap_or_default()),
    };
    for account in &here_accounts {
        if str_at(account, "status") != Some("disconnected") {
            continue;
        }
        let account_id = js_string(account.get("id"));
        let name = js_string(account.get("name"));
        let used = call_data(ctx, "workflows.usage.find", json!({ "kind": "channel-account", "ref": account.get("id") })).await?;
        let workflows: Vec<String> = match &used {
            Some(data) => {
                let uses = array_at(data, "uses");
                let keyed: Vec<Value> = uses.iter().map(|u| json!({ "id": u.get("workflowId").cloned().unwrap_or(Value::Null), "name": u.get("workflowName").cloned().unwrap_or(Value::Null) })).collect();
                map_values(&keyed).iter().map(|u| js_string(u.get("name"))).collect()
            }
            None => Vec::new(),
        };
        let reason = account.get("statusReason").filter(|r| truthy(r)).map(|r| js_string(Some(r)));
        if !workflows.is_empty() {
            let count = if workflows.len() == 1 { "A workflow still sends".to_owned() } else { format!("{} workflows still send", workflows.len()) };
            items.push(Item::new(
                format!("channel-account-used:{account_id}"),
                "channel-account-disconnected",
                format!("{count} from {name}, which is closed"),
                format!("{}Used in: {}. Choose another account in each.", reason.as_deref().map_or(String::new(), |r| format!("{}. ", without_final_dot(r))), workflows.join(", ")),
                here.clone(),
                Some(("channel-account", account_id.clone())),
                fix("Open the workflows", None, Value::Null, Some(fix_page(here.as_deref(), "automation"))),
                present(account, "disconnectedAt").or_else(|| present(account, "refusedSendAt")).map_or_else(|| now_iso.clone(), |v| js_string(Some(v))),
                None,
                ("workflows", "edit"),
            ));
        }
        let Some(refused) = account.get("refusedSendAt").filter(|v| truthy(v)) else { continue };
        let mut input = Map::new();
        input.insert("channel".into(), account.get("channel").cloned().unwrap_or(Value::Null));
        input.insert("channelAccountId".into(), json!(account_id));
        items.push(Item::new(
            format!("channel-account-refused:{account_id}"),
            "channel-account-disconnected",
            format!("{name} is disconnected, and messages on it are not sent"),
            String::new(),
            here.clone(),
            Some(("channel-account", account_id.clone())),
            fix(format!("Reconnect {name}"), None, Value::Object(input), Some(fix_page(here.as_deref(), &reconnect_page(str_at(&account, "channel").unwrap_or(""), &account_id)))),
            js_string(Some(refused)),
            None,
            ("conversations", "manage-settings"),
        ));
    }
    if let Some(here_sub) = &here {
        let calendars = call_data(ctx, "calendars.list", json!({})).await?.map(|d| array_at(&d, "calendars")).unwrap_or_default();
        for c in &calendars {
            let people = c.get("assignment").map(|a| array_at(a, "userIds")).unwrap_or_default();
            if c.get("active") != Some(&Value::Bool(true)) || people.is_empty() || people.len() != array_at(c, "goneUserIds").len() {
                continue;
            }
            let id = js_string(c.get("id"));
            items.push(Item::new(
                format!("calendar-nobody:{id}"),
                "calendar-nobody",
                format!("Nobody takes bookings on {}", js_string(c.get("name"))),
                "Everyone it books has left, so it shows no times".into(),
                here.clone(),
                Some(("calendar", id.clone())),
                fix("Choose who takes them", None, Value::Null, Some(fix_page(Some(here_sub), &format!("calendars/settings/{id}")))),
                now_iso.clone(),
                None,
                ("calendars", "manage-settings"),
            ));
        }
        let paid_into = |c: &Value| c.get("payment").and_then(|p| str_at(p, "paymentAccountId")).map(str::to_owned);
        let selling: Vec<&Value> = calendars.iter().filter(|c| c["active"] == true && paid_into(c).is_some()).collect();
        let accounts = if selling.is_empty() { None } else { call_data(ctx, "payments.accounts.list", json!({})).await? };
        let accounts = accounts.map(|d| array_at(&d, "accounts"));
        for c in selling {
            let Some(accounts) = &accounts else { break };
            if accounts.iter().any(|a| a["canTakePayments"] == true && str_at(a, "id") == paid_into(c).as_deref()) {
                continue;
            }
            let id = js_string(c.get("id"));
            items.push(Item::new(
                format!("calendar-not-payable:{id}"),
                "calendar-not-payable",
                format!("Nobody can book {} online", js_string(c.get("name"))),
                "It takes payment, but its Payment account can't take any".into(),
                here.clone(),
                Some(("calendar", id.clone())),
                fix("Choose where it is paid", None, Value::Null, Some(fix_page(Some(here_sub), &format!("calendars/settings/{id}")))),
                now_iso.clone(),
                None,
                ("calendars", "manage-settings"),
            ));
        }
        let listed = call_data(ctx, "calendars.connections.list", json!({})).await?;
        let all = listed.map(|d| array_at(&d, "connections")).unwrap_or_default();
        let google_broken = |user: Option<&str>| all.iter().any(|g| str_at(g, "provider") == Some("google") && str_at(g, "status") == Some("broken") && str_at(g, "userId") == user);
        for c in all.iter().cloned() {
            let status = str_at(&c, "status");
            if str_at(&c, "provider") == Some("google-meet") && status == Some("broken") && google_broken(str_at(&c, "userId")) {
                continue;
            }
            let calendar = if status == Some("connected") { present(&c, "refusedCalendar").map(|v| js_string(Some(v))) } else { None };
            let when = |b: &Value| {
                let start: String = js_string(b.get("start")).chars().take(16).collect();
                format!("{} UTC", start.replacen('T', " ", 1))
            };
            let unlinked = array_at(&c, "withoutLink");
            let missed: Vec<String> = unlinked.iter().map(|b| format!("{} ({})", js_string(b.get("calendar")), when(b))).collect();
            let without = if missed.is_empty() {
                String::new()
            } else {
                format!(" {} made without a video link: {}.", if missed.len() == 1 { "This appointment was" } else { "These appointments were" }, missed.join(", "))
            };
            let kind = str_at(&c, "kind");
            let provider = outside_provider_title(str_at(&c, "provider").unwrap_or_default());
            if status == Some("connected") {
                for b in &unlinked {
                    let booking = js_string(b.get("bookingId"));
                    items.push(Item::new(
                        format!("calendar-no-video-link:{booking}"),
                        "calendar-no-video-link",
                        format!("{provider} made no video link for {}", js_string(b.get("calendar"))),
                        format!("{}. Send the Contact another link.", when(b)),
                        here.clone(),
                        Some(("booking", booking.clone())),
                        fix("Open the appointment", None, Value::Null, Some(fix_page(Some(here_sub), &format!("calendars/appointments/{booking}")))),
                        now_iso.clone(),
                        None,
                        ("calendars", "edit"),
                    ));
                }
            }
            if status != Some("broken") && calendar.is_none() {
                continue;
            }
            let url = Some(fix_page(Some(here_sub), "settings/calendar-sync"));
            let fixed = match &calendar {
                None => {
                    let mut input = Map::new();
                    if let Some(p) = c.get("provider") {
                        input.insert("provider".into(), p.clone());
                    }
                    if let Some(k) = c.get("kind") {
                        input.insert("kind".into(), k.clone());
                    }
                    fix("Reconnect", Some("calendars.connections.connect"), Value::Object(input), url)
                }
                Some(_) => fix("Choose another calendar or reconnect", None, Value::Null, url),
            };
            let title = match &calendar {
                Some(calendar) => format!("{calendar} can't receive bookings"),
                None => format!("{provider} needs to reconnect"),
            };
            let detail = match (&calendar, kind) {
                (Some(_), _) => "It was deleted or we lost access to it".to_owned(),
                (None, Some("video")) => if without.is_empty() { "New appointments get no video link".to_owned() } else { format!("New appointments get no video link.{without}") },
                (None, _) => {
                    let zone = time_zone_for(db, &ctx.tenant.account_id, str_at(&c, "userId").unwrap_or_default(), Some(here_sub)).await?;
                    last_busy_words(&c, &zone).unwrap_or_else(|| UNREAD_CALENDAR.to_owned())
                }
            };
            items.push(Item::new(
                format!("calendar-connection:{}", js_string(c.get("id"))),
                "calendar-connection-broken",
                title,
                detail,
                here.clone(),
                Some(("calendar-connection", js_string(c.get("id")))),
                fixed,
                now_iso.clone(),
                None,
                ("calendars", "edit"),
            ));
        }
        let on_whatsapp = |list: &[Value]| list.iter().filter(|m| str_at(m, "channel") == Some("whatsapp")).cloned().collect::<Vec<_>>();
        let uses: Vec<(Value, Vec<(&str, Vec<Value>)>)> = calendars
            .into_iter()
            .filter(|cal| cal["active"] == true)
            .map(|cal| {
                let booked = on_whatsapp(&array_at(&cal, "confirmations"));
                let change = |key: &str| if present(&cal, key).is_some() { on_whatsapp(&array_at(&cal, key)) } else { booked.iter().map(|_| Value::Null).collect() };
                let uses = vec![
                    ("reminders", on_whatsapp(&array_at(&cal, "reminders"))),
                    ("cancellations", change("cancellationMessages")),
                    ("changed times", change("rescheduleMessages")),
                    ("follow-ups", on_whatsapp(&array_at(&cal["followUp"], "messages"))),
                    ("confirmations", booked),
                ];
                (cal, uses)
            })
            .filter(|(_, uses)| uses.iter().any(|(_, messages)| !messages.is_empty()))
            .collect();
        let requests = requests_on_whatsapp(ctx, &here_accounts).await?;
        let approved = if uses.is_empty() && requests.is_empty() { None } else { call_data(ctx, "whatsapp-templates.list", json!({ "status": ["approved"] })).await? };
        let known: Option<Vec<Value>> = approved.filter(|d| present(d, "nextCursor").is_none()).map(|d| array_at(&d, "templates"));
        let chosen = |m: &Value| str_at(m, "templateId").is_some_and(|id| known.as_ref().is_none_or(|all| all.iter().any(|t| str_at(t, "id") == Some(id))));
        for (cal, uses) in &uses {
            let open: Vec<&str> = uses.iter().filter(|(_, messages)| messages.iter().any(|m| !chosen(m))).map(|(name, _)| *name).collect();
            let Some((last, rest)) = open.split_last() else { continue };
            let named = if rest.is_empty() { *last } else { "messages" };
            let id = js_string(cal.get("id"));
            items.push(Item::new(
                format!("calendar-whatsapp-template:{id}"),
                "calendar-whatsapp-template",
                format!("Choose a WhatsApp template for {named} of {}", js_string(cal.get("name"))),
                "They reach only people who wrote in the last 24 hours".into(),
                here.clone(),
                Some(("calendar", id.clone())),
                fix("Choose a template", None, Value::Null, Some(fix_page(Some(here_sub), &format!("calendars/settings/{id}?section=notifications")))),
                now_iso.clone(),
                None,
                ("calendars", "manage-settings"),
            ));
        }
        let open: Vec<&str> = requests.iter().filter(|(_, m)| !chosen(m)).map(|(name, _)| *name).collect();
        if !open.is_empty() {
            items.push(Item::new(
                format!("request-whatsapp-template:{here_sub}"),
                "request-whatsapp-template",
                format!("Choose a WhatsApp template for {}", open.join(" and ")),
                "They reach only people who wrote in the last 24 hours".into(),
                here.clone(),
                None,
                fix("Choose a template", None, Value::Null, Some(fix_page(Some(here_sub), "reputation/settings?section=whatsapp"))),
                now_iso.clone(),
                None,
                ("reputation", "manage-settings"),
            ));
        }
    }
    let chats = match &here {
        None => None,
        Some(_) => call_data(ctx, "assistant.chats.list", json!({})).await?,
    };
    for chat in chats.map(|d| array_at(&d, "chats")).unwrap_or_default() {
        let chat_id = js_string(chat.get("id"));
        for card in array_at(&chat, "waiting") {
            let listed = str_at(&card, "approvalId").is_some_and(|id| approvals.iter().any(|a| a.string("id") == id));
            if listed || str_at(&card, "at").and_then(date_parse).is_none_or(|at| at + APPROVAL_TTL_MS <= now) {
                continue;
            }
            items.push(Item::new(
                format!("assistant-card:{}", js_string(card.get("id"))),
                "assistant-card",
                "The assistant is waiting for you to check something".into(),
                js_string(card.get("summary")),
                here.clone(),
                Some(("assistant-chat", chat_id.clone())),
                fix("Open the chat", None, Value::Null, Some(fix_page(here.as_deref(), &format!("home?assistant={chat_id}")))),
                js_string(card.get("at")),
                None,
                ("contacts", "view"),
            ));
        }
    }
    let mut connected_apps = Vec::new();
    if here.is_some() {
        for app in work_apps(&ctx.services.seams()) {
            let listed = call_data(ctx, app.list, json!({})).await?;
            connected_apps.extend(listed.map(|d| array_at(&d, "connections")).unwrap_or_default().into_iter().map(|connection| (app.clone(), connection)));
        }
    }
    let live: Vec<&str> = connected_apps.iter().filter(|(_, connection)| str_at(connection, "status") == Some("connected")).map(|(app, _)| app.id).collect();
    for (app, connection) in &connected_apps {
        let connected = str_at(connection, "status") == Some("connected");
        let problems = array_at(connection, "problems");
        if connected && problems.is_empty() {
            continue;
        }
        let started = app.starts.filter(|_| !live.contains(&app.id)).map(|kind| json!({ "kind": "trigger", "ref": kind }));
        let mut workflows: Vec<String> = Vec::new();
        for asked in [Some(json!({ "kind": "connection", "ref": connection.get("id") })), started].into_iter().flatten() {
            let used = call_data(ctx, "workflows.usage.find", asked).await?;
            for u in used.iter().flat_map(|data| array_at(data, "uses")) {
                let name = js_string(u.get("workflowName"));
                if !workflows.contains(&name) {
                    workflows.push(name);
                }
            }
        }
        let steps = if workflows.is_empty() { String::new() } else { format!("Used in: {}", workflows.join(", ")) };
        if connected {
            for problem in &problems {
                let place = js_string(problem.get("place"));
                items.push(Item::new(
                    format!("{}:{}:{place}", app.kind, js_string(connection.get("id"))),
                    &format!("{}-place-lost", app.id),
                    format!("{} refused {place}, so its steps wait", app.name),
                    format!("{} {steps}", js_string(problem.get("message"))).trim().to_owned(),
                    here.clone(),
                    Some((app.kind, js_string(connection.get("id")))),
                    fix(format!("Open {} settings", app.name), None, Value::Null, here.as_deref().map(|sub| work_app_page(sub, app.id))),
                    js_string(connection.get("connectedAt")),
                    None,
                    ("integrations", "manage-settings"),
                ));
            }
            continue;
        }
        let revoked = str_at(connection, "status") == Some("revoked");
        if !revoked && workflows.is_empty() {
            continue;
        }
        let workspace = js_string(present(&connection, "workspaceName").or_else(|| connection.get("workspace")));
        let title = if revoked {
            format!("{} took back access to {workspace}", app.name)
        } else {
            format!("{} is disconnected, and {} it", app.name, if workflows.len() == 1 { "a workflow still uses".to_owned() } else { format!("{} workflows still use", workflows.len()) })
        };
        items.push(Item::new(
            format!("{}:{}", app.kind, js_string(connection.get("id"))),
            &format!("{}-disconnected", app.id),
            title,
            steps,
            here.clone(),
            Some((app.kind, js_string(connection.get("id")))),
            fix(format!("Reconnect {}", app.name), None, Value::Null, here.as_deref().map(|sub| work_app_page(sub, app.id))),
            js_string(connection.get("connectedAt")),
            None,
            ("integrations", "manage-settings"),
        ));
    }
    let stopped = match &here {
        None => None,
        Some(_) => call_data(ctx, "workflows.problems.list", json!({})).await?,
    };
    for problem in stopped.map(|d| array_at(&d, "problems")).unwrap_or_default().iter().filter(|p| p.get("stopped") == Some(&Value::Bool(true))) {
        let (workflow, waiting) = (js_string(problem.get("workflowId")), js_num(problem.get("waiting")));
        let name = str_at(problem, "workflowName").unwrap_or("A workflow");
        let runs = if waiting == 1.0 { "1 Record waits".to_owned() } else { format!("{} Records wait", js_number(waiting)) };
        let step = str_at(problem, "stepId").map_or(String::new(), |step| format!("&step={}", encode_uri_component(step)));
        items.push(Item::new(
            format!("workflow-runs-stopped:{}", js_string(problem.get("id"))),
            "workflow-runs-stopped",
            format!("{name}: {runs} at a step that could not run"),
            js_string(problem.get("message")),
            here.clone(),
            Some(("workflow", workflow.clone())),
            fix("See who is waiting", None, Value::Null, Some(fix_page(here.as_deref(), &format!("automation/workflows/{workflow}?tab=history{step}")))),
            str_at(problem, "lastAt").map_or_else(|| now_iso.clone(), str::to_owned),
            None,
            ("workflows", "edit"),
        ));
    }
    if let Some(view) = call_data(ctx, "wallet.get", json!({})).await? {
        let account_id = ctx.tenant.account_id.clone();
        let account = present(&view, "account").cloned();
        let sub_wallet = present(&view, "subAccountWallet").cloned();
        let mut names: HashMap<String, String> = HashMap::new();
        let (at, refused): (Vec<usize>, Vec<(String, UnitsAsk)>) = items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.kind == "wallet-empty")
            .filter_map(|(i, item)| {
                let wallet = item.about_is("wallet")?;
                let place = if wallet == account_id { item.sub_account_id.as_deref().unwrap_or(&account_id) } else { wallet };
                Some((i, (place.to_owned(), item.refused.clone()?)))
            })
            .unzip();
        let mut short = vec![(None, None); items.len()];
        if let Some(pricing) = ctx.services.seams().find::<dyn UsagePricing>().filter(|_| !refused.is_empty()) {
            for (i, answer) in at.into_iter().zip(pricing.short(&account_id, &refused).await?) {
                short[i] = answer;
            }
            let ids: Vec<&str> = refused.iter().map(|(place, _)| place.as_str()).collect();
            names = rows(db, "SELECT id, name FROM sub_accounts WHERE id = ANY ($1::uuid[])", &[Param::array(&ids)]).await?.iter().map(|r| (r.string("id"), r.string("name"))).collect();
        }
        let mut read: HashMap<String, Option<Option<Value>>> = HashMap::new();
        let mut i = items.len();
        while i > 0 {
            i -= 1;
            let empty = items[i].kind == "wallet-empty";
            let Some(wallet) = items[i].about_is("wallet").filter(|_| empty || items[i].kind == "wallet-dispute").map(str::to_owned) else { continue };
            if empty {
                let (client, account) = short[i];
                let Some(left) = (if wallet == account_id { account } else { client }) else {
                    items.remove(i);
                    continue;
                };
                let item = &mut items[i];
                if wallet != account_id {
                    item.fix.insert("url".into(), json!(wallet_top_up_page(Some(&wallet))));
                }
                let whose = names.get(&wallet).map_or_else(|| "The Wallet".to_owned(), |name| format!("{name}'s Wallet"));
                item.title = format!("{whose} is {}", if left { "too low" } else { "empty" });
                continue;
            }
            if wallet == account_id {
                continue;
            }
            if !read.contains_key(&wallet) {
                read.insert(wallet.clone(), client_wallet(ctx, &sub_wallet, &wallet).await?);
            }
            let holds = match read.get(&wallet).and_then(Option::as_ref) {
                None | Some(None) => None,
                Some(Some(w)) => Some(big(w.get("available").and_then(|a| a.get("amountMicros")))?),
            };
            if holds.is_some_and(|holds| holds >= 0) {
                items.remove(i);
            }
        }
        let of_account = |item: &Item| item.kind == "wallet-empty" && item.about_is("wallet") == Some(account_id.as_str());
        if here.is_none() && account.as_ref().is_some_and(|a| a.get("paused") == Some(&Value::Bool(true))) {
            items.retain(|item| !of_account(item));
        }
        if here.is_none() && items.iter().any(of_account) {
            let mut held_up: Vec<String> = items.iter().filter(|item| of_account(item)).filter_map(|item| item.sub_account_id.clone()).collect();
            held_up.sort_by_key(|sub| names.get(sub).cloned());
            let mut one = true;
            items.retain(|item| !of_account(item) || std::mem::take(&mut one));
            if let Some(item) = items.iter_mut().find(|item| of_account(item) && !held_up.is_empty()) {
                let mut who: Vec<String> = held_up.iter().take(3).filter_map(|sub| names.get(sub).cloned()).collect();
                if held_up.len() > 3 {
                    who.push(format!("{} more", held_up.len() - 3));
                }
                item.detail = format!("Held up: {}. {}", who.join(", "), item.detail);
                item.sub_account_id = Some(held_up[0].clone()).filter(|_| held_up.len() == 1);
                item.held_up = held_up;
            }
        }
        for item in items.iter_mut().filter(|item| item.kind == "wallet-empty") {
            let mut problems = Vec::new();
            for sub in item.held_up.iter().chain(item.sub_account_id.iter().filter(|_| item.held_up.is_empty())) {
                problems.extend(lists.listed_in("workflows.problems.list", "problems", json!({}), sub).await?.unwrap_or_default());
            }
            if item.held_up.is_empty() && item.sub_account_id.is_none() {
                problems = call_data(ctx, "workflows.problems.list", json!({})).await?.map(|d| array_at(&d, "problems")).unwrap_or_default();
            }
            let waiting = problems.iter().fold(0f64, |sum, p| sum + if p.get("wallet") == Some(&Value::Bool(true)) { js_num(p.get("waiting")) } else { 0.0 });
            if waiting > 0.0 {
                let runs = format!("{} {} in workflows until the Wallet can pay.", js_number(waiting), if waiting == 1.0 { "Record waits" } else { "Records wait" });
                item.detail = if item.detail.is_empty() { runs } else { format!("{}. {runs}", item.detail.trim_end_matches('.')) };
            }
        }
        if here.is_none()
            && let Some(account) = account.as_ref().filter(|a| a.get("paused") == Some(&Value::Bool(true)))
        {
            let balance = account.get("balance").cloned().unwrap_or(Value::Null);
            items.push(Item::new(
                "wallet-paused:account".into(),
                "wallet-dispute",
                "Paid sending is paused: the Wallet is below zero".into(),
                format!("A top-up was disputed or refunded: the Wallet holds {}", amount_text(&balance)),
                None,
                Some(("wallet", account_id.clone())),
                fix("Top up the Wallet", Some("wallet.topups.create"), json!({}), Some(wallet_top_up_page(None))),
                now_iso.clone(),
                None,
                ("billing", "create"),
            ));
        }
        let low = match &here {
            None => account.as_ref().map(|a| (a.get("balance").cloned().unwrap_or(Value::Null), present(a, "alertLevel").cloned())),
            Some(_) => sub_wallet.as_ref().map(|w| (w.get("available").cloned().unwrap_or(Value::Null), present(w, "alertLevel").cloned())),
        };
        if let Some((has, Some(level))) = low
            && truthy(&level)
            && big(has.get("amountMicros"))? < big(level.get("amountMicros"))?
        {
            let place = here.clone().unwrap_or_else(|| "account".into());
            items.push(Item::new(
                format!("wallet-low:{place}"),
                "wallet-low",
                "The Wallet is below its alert level".into(),
                format!("It holds {}", amount_text(&has)),
                here.clone(),
                Some(("wallet", here.clone().unwrap_or_else(|| account_id.clone()))),
                fix("Top up", Some(if here.is_none() { "wallet.topups.create" } else { "wallet.client-topups.create" }), json!({}), Some(wallet_top_up_page(here.as_deref()))),
                now_iso.clone(),
                None,
                ("billing", "create"),
            ));
        }
        let auto = match &here {
            None => account.as_ref().and_then(|a| present(a, "autoRecharge")).cloned(),
            Some(_) => sub_wallet.as_ref().and_then(|w| present(w, "autoRecharge")).cloned(),
        };
        if let Some(auto) = auto
            && auto.get("on").is_some_and(truthy)
            && let Some(reason) = auto.get("stoppedReason").filter(|r| truthy(r))
        {
            let place = here.clone().unwrap_or_else(|| "account".into());
            items.push(Item::new(
                format!("wallet-auto-recharge:{place}"),
                "wallet-auto-recharge",
                "Automatic top-up has stopped".into(),
                js_string(Some(reason)),
                here.clone(),
                Some(("wallet", here.clone().unwrap_or_else(|| account_id.clone()))),
                fix("Check automatic top-up", Some("wallet.auto-recharge.update"), if here.is_none() { json!({}) } else { json!({ "subAccountId": here }) }, Some(fix_page(here.as_deref(), "wallet"))),
                now_iso.clone(),
                None,
                ("billing", "manage-settings"),
            ));
        }
    } else {
        items.retain(|item| item.about_is("wallet").is_none());
    }
    if ctx.tenant.sub_account_id.is_none() {
        let resold = call_data(ctx, "reselling.products.list", json!({})).await?.map(|d| array_at(&d, "products")).unwrap_or_default();
        let mut charged: Vec<(String, String, Vec<String>)> = Vec::new();
        for product in &resold {
            for held in array_at(product, "holders").iter().filter(|h| h.get("deleted") == Some(&Value::Bool(true)) && matches!(str_at(h, "status"), Some("active" | "past-due"))) {
                let (id, title) = (js_string(held.get("subAccountId")), js_string(product.get("title")));
                match charged.iter_mut().find(|(known, ..)| *known == id) {
                    Some((.., titles)) => titles.push(title),
                    None => charged.push((id, js_string(held.get("name")), vec![title])),
                }
            }
        }
        for (id, name, titles) in charged {
            items.push(Item::new(
                format!("resale-of-deleted:{id}"),
                "reselling",
                format!("{name} is deleted, but {} still {} them", titles.join(" and "), if titles.len() > 1 { "charge" } else { "charges" }),
                String::new(),
                None,
                None,
                fix("See who holds it", None, Value::Null, Some(fix_page(None, "reselling"))),
                now_iso.clone(),
                None,
                ("reselling", "manage-settings"),
            ));
        }
        let mut spending: Vec<(String, String, Vec<Value>)> = Vec::new();
        for ad in call_data(ctx, running_ads::RUNNING, json!({ "planEnded": true })).await?.map(|d| array_at(&d, "ads")).unwrap_or_default() {
            let id = js_string(ad["subAccount"].get("id"));
            match spending.iter_mut().find(|(known, ..)| *known == id) {
                Some((.., ads)) => ads.push(ad),
                None => spending.push((id, js_string(ad["subAccount"].get("name")), vec![ad])),
            }
        }
        for (id, name, ads) in spending {
            let runs = if ads.iter().all(|ad| ad["unanswered"] == true) { "may still run" } else { "still run" };
            let mut named: Vec<String> = ads.iter().take(3).map(|ad| format!("{} ({})", js_string(ad.get("name")), js_string(ad.get("network")))).collect();
            if ads.len() > 3 {
                named.push(format!("{} more", ads.len() - 3));
            }
            items.push(Item::new(
                format!("ads-of-paused:{id}"),
                "client-plans",
                format!("{name} is paused, but its ads {runs}"),
                named.join(", "),
                None,
                None,
                fix("Open its ads", None, Value::Null, Some(fix_page(Some(&id), "marketing/ads"))),
                now_iso.clone(),
                None,
                ("clients", "edit"),
            ));
        }
        if let Some(b) = call_data(ctx, "billing.get", json!({})).await? {
            let open = b.get("openInvoiceId");
            let suspended = b.get("suspended").is_some_and(truthy);
            if open != Some(&Value::Null) && (str_at(&b, "status") == Some("past_due") || suspended) {
                let open = js_string(open);
                let zone = account_zone(db_of(ctx)?, &ctx.tenant.account_id).await?;
                let suspends_at = b.get("suspendsAt").filter(|v| truthy(v)).map(|v| js_string(Some(v)));
                items.push(Item::new(
                    format!("billing-payment:{open}"),
                    "billing-payment-failed",
                    if suspended { "The Account is suspended until its invoice is paid".into() } else { "A payment for the Plan failed".into() },
                    if suspended {
                        "Until then your team can only open billing".into()
                    } else {
                        suspends_at.as_deref().map_or_else(
                            || "The card was declined".to_owned(),
                            |at| format!("The card was declined. Pay by {} to keep the Account working", date_parse(at).map(|at| date_of(at, &zone).into_string()).unwrap_or_default()),
                        )
                    },
                    None,
                    Some(("billing-invoice", open.clone())),
                    fix("Pay the invoice", Some("billing.invoices.pay"), json!({ "id": b.get("openInvoiceId") }), None),
                    present(&b, "pastDueSince").map_or_else(|| now_iso.clone(), |v| js_string(Some(v))),
                    if suspended { None } else { present(&b, "suspendsAt").map(|v| js_string(Some(v))) },
                    ("billing", "edit"),
                ));
            }
        }
        let plan_brands: Vec<String> = match call_data(ctx, "client-plans.list", json!({})).await? {
            Some(data) => array_at(&data, "plans").iter().map(|p| js_string(p.get("brandId"))).collect(),
            None => Vec::new(),
        };
        if !plan_brands.is_empty() {
            let brands = call_data(ctx, "brands.list", json!({})).await?;
            let accounts = call_data(ctx, "payments.accounts.list", json!({})).await?;
            let runs: Vec<String> = accounts
                .map(|d| array_at(&d, "accounts").iter().filter(|a| a.get("runsSubscriptions").is_some_and(truthy)).map(|a| js_string(a.get("id"))).collect())
                .unwrap_or_default();
            for brand in brands.map(|d| array_at(&d, "brands")).unwrap_or_default() {
                let brand_id = js_string(brand.get("id"));
                let payment_account = present(&brand, "paymentAccountId").map(|v| js_string(Some(v)));
                if !plan_brands.contains(&brand_id) || payment_account.as_ref().is_some_and(|p| runs.contains(p)) {
                    continue;
                }
                let name = js_string(brand.get("name"));
                items.push(Item::new(
                    format!("plans-no-subscription-page:{brand_id}"),
                    "client-plans",
                    format!("{name} sells Client plans but takes no subscriptions"),
                    "Its Payment account must run subscriptions (Stripe)".to_owned(),
                    None,
                    Some(("brand", brand_id.clone())),
                    fix("Choose a Payment account", Some("brands.payment-account.set"), json!({ "brandId": brand.get("id") }), Some(fix_page(None, "settings/brands"))),
                    now_iso.clone(),
                    None,
                    ("client-plans", "manage-settings"),
                ));
            }
        }
    }
    let soon = now + 7 * 86_400_000;
    let objects = list_kinds(
        db,
        &[
            ("key", "o.data->>'status' = 'active'"),
            ("webhook-subscription", "o.data->>'status' = 'failing'"),
            ("erasure-request", "o.data->>'status' = 'open'"),
            ("own-provider", "o.data->>'status' = 'failing' OR (o.data->>'status' = 'healthy' AND o.data->>'problem' IS NOT NULL)"),
            ("app", "o.data->>'status' = 'needs-approval' OR (o.data->>'status' = 'active' AND jsonb_typeof(o.data->'asked') = 'array')"),
            ("operator-access", WAITING_HERE),
        ],
    )
    .await?;
    let keys = objects.of("key");
    for key in &keys {
        let rights = key.get("rights");
        if rights == Some(&Value::Null) {
            continue;
        }
        let capping = if let Some(role_id) = key.get("cappedByRoleId").filter(|v| truthy(v)) {
            find_role(db, &RoleRef::RoleId(js_string(Some(role_id)))).await?
        } else if let Some(built_in) = key.get("cappedByBuiltIn").filter(|v| truthy(v)) {
            find_role(db, &RoleRef::BuiltIn(js_string(Some(built_in)))).await?
        } else {
            None
        };
        let approver = match capping {
            Some(role) => Some(role),
            None => {
                let by = present(&key.data, "approvedBy").or_else(|| key.get("createdBy"));
                role_of_user(db, key.sub_account_id.as_deref(), &js_string(by)).await?
            }
        };
        if let Some(role) = &approver {
            let Some(rights) = rights else { return Err(Error::other("Cannot convert undefined or null to object")) };
            if nothing_missing(role, rights) {
                continue;
            }
        }
        items.push(Item::new(
            format!("key-approval:{}", key.id),
            "app-approval",
            format!("The key \"{}\" needs its rights approved again", js_string(key.get("name"))),
            "The Role that capped it changed, so its calls are refused".into(),
            key.sub_account_id.clone(),
            Some(("key", key.id.clone())),
            fix("Approve it again", Some("apps.scopes.approve"), json!({ "id": key.id }), None),
            key.updated_at.clone(),
            None,
            ("apps", "manage-settings"),
        ));
    }
    for key in &keys {
        let Some(expires) = key.get("expiresAt").filter(|v| !v.is_null()) else { continue };
        let expires = js_string(Some(expires));
        let at = date_parse(&expires);
        if at.is_some_and(|at| at > soon) {
            continue;
        }
        items.push(Item::new(
            format!("key:{}", key.id),
            "key-expiring",
            format!("The key \"{}\" {}", js_string(key.get("name")), if at.is_some_and(|at| at <= now) { "has expired" } else { "expires soon" }),
            "Scripts and Apps that use it need its new secret".into(),
            key.sub_account_id.clone(),
            Some(("key", key.id.clone())),
            fix("Rotate the key", Some("keys.rotate"), json!({ "id": key.id }), Some(fix_page(key.sub_account_id.as_deref(), "settings/api-keys"))),
            key.updated_at.clone(),
            Some(expires),
            ("settings", "manage-settings"),
        ));
    }
    for s in objects.of("webhook-subscription") {
        items.push(Item::new(
            format!("webhook:{}", s.id),
            "webhook-failing",
            "A webhook address keeps failing".into(),
            js_string(s.get("url")),
            s.sub_account_id.clone(),
            Some(("webhook-subscription", s.id.clone())),
            fix("Turn on again", Some("webhooks.subscriptions.resume"), json!({ "id": s.id }), s.sub_account_id.as_deref().map(|sub| fix_page(Some(sub), "settings/webhooks"))),
            s.updated_at.clone(),
            None,
            ("apps", "manage-settings"),
        ));
    }
    for r in objects.of("erasure-request") {
        let options = NestedCallOptions { sub_account_id: if here.is_none() { r.sub_account_id.clone() } else { None }, ..NestedCallOptions::default() };
        let person = ctx.tools().call_with("contacts.get", json!({ "id": r.get("contactId") }), options).await?.into_result().ok();
        items.push(Item::new(
            format!("erasure:{}", r.id),
            "erasure-request",
            format!("{} asked to have their data erased", person.as_ref().and_then(person_name).unwrap_or_else(|| "A person".into())),
            String::new(),
            r.sub_account_id.clone(),
            Some(("erasure-request", r.id.clone())),
            fix("Erase their data", Some("erasure-requests.complete"), json!({ "id": r.id }), None),
            r.created_at.clone(),
            r.get("deadline").and_then(Value::as_str).map(str::to_owned),
            ("contacts", "delete"),
        ));
    }
    for p in objects.of("own-provider") {
        items.push(Item::new(
            format!("own-provider:{}", p.id),
            "integration-disconnected",
            if p.text("status") == Some("failing") {
                format!("Your own {} {} provider is failing", js_string(p.get("provider")), js_string(p.get("kind")))
            } else {
                "A number of your own carrier doesn't reach us".to_owned()
            },
            present(&p.data, "problem").map_or_else(|| "Messages through it cannot go out".to_owned(), |v| js_string(Some(v))),
            p.sub_account_id.clone(),
            Some(("own-provider", p.id.clone())),
            fix("Reconnect it, or switch back to ours", Some("own-providers.check"), json!({ "id": p.id }), p.sub_account_id.as_deref().map(|sub| fix_page(Some(sub), "settings/own-providers"))),
            p.updated_at.clone(),
            None,
            ("settings", "view"),
        ));
    }
    let apps = objects.of("app");
    for app in &apps {
        if app.text("status") != Some("needs-approval") {
            continue;
        }
        items.push(Item::new(
            format!("app:{}", app.id),
            "app-approval",
            format!("The App \"{}\" needs its scopes approved again", js_string(app.get("name"))),
            "The Role that capped its rights changed".into(),
            app.sub_account_id.clone(),
            Some(("app", app.id.clone())),
            fix("Approve its scopes", Some("apps.scopes.approve"), json!({ "id": app.id }), None),
            app.updated_at.clone(),
            None,
            ("apps", "manage-settings"),
        ));
    }
    let approving: Vec<_> = apps.iter().filter(|app| app.text("status") == Some("active")).collect();
    let asked_for = asked_now(ctx, &approving.iter().map(|app| js_string(app.get("developerAppId"))).collect::<Vec<String>>()).await?;
    for app in approving {
        let asking = strings(asked_for.get(&js_string(app.get("developerAppId"))));
        let asked = strings(app.get("asked"));
        let scopes = strings(app.get("scopes"));
        let added: Vec<String> = asking.into_iter().filter(|scope| !asked.contains(scope) && !scopes.contains(scope)).collect();
        if added.is_empty() {
            continue;
        }
        let mut all: Vec<String> = Vec::new();
        for scope in scopes.iter().chain(added.iter()) {
            if !all.contains(scope) {
                all.push(scope.clone());
            }
        }
        items.push(Item::new(
            format!("app-scopes:{}", app.id),
            "app-approval",
            format!("The App \"{}\" asks for new scopes", js_string(app.get("name"))),
            added.join(", "),
            app.sub_account_id.clone(),
            Some(("app", app.id.clone())),
            fix("Approve the new scopes", Some("apps.scopes.approve"), json!({ "id": app.id, "scopes": all }), None),
            app.updated_at.clone(),
            None,
            ("apps", "manage-settings"),
        ));
    }
    for access in objects.of("operator-access") {
        let sub = access.sub_account_id.clone().or_else(|| ctx.tenant.sub_account_id.clone());
        items.push(Item::new(
            format!("operator:{}", access.id),
            "operator-access",
            "Our support asks for access to your data".into(),
            js_string(access.get("reason")),
            sub.clone(),
            Some(("operator-access", access.id.clone())),
            fix("Approve or decline", Some("operator-access.decide"), json!({ "id": access.id }), Some(fix_page(sub.as_deref(), "settings/operator-access"))),
            access.created_at.clone(),
            None,
            ("operator-access", "manage-settings"),
        ));
    }
    for script in call_data(ctx, "scripts.list", json!({})).await?.map(|d| array_at(&d, "scripts")).unwrap_or_default() {
        if let Some(ask) = array_at(&script, "asks").last() {
            let script_id = js_string(script.get("id"));
            let new = [strings(ask.get("hosts")), strings(ask.get("scopes"))].concat();
            items.push(Item::new(
                format!("script-waiting:{script_id}"),
                "script-approval",
                format!("Version {} of the script '{}' waits for approval", js_string(ask.get("version")), js_string(script.get("name"))),
                if new.is_empty() { "It asks for nothing new".into() } else { format!("New: {}", new.join(", ")) },
                None,
                Some(("script", script_id)),
                fix("Look at it", None, Value::Null, Some(fix_page(None, "settings/account-scripts"))),
                now_iso.clone(),
                None,
                ("settings", "manage-settings"),
            ));
        }
        let blocked = strings(script.get("blockedHosts"));
        if blocked.is_empty() {
            continue;
        }
        let hosts = blocked.join(", ");
        let script_id = js_string(script.get("id"));
        items.push(Item::new(
            format!("script-blocked:{script_id}"),
            "script-host-blocked",
            format!("The script '{}' does not run: {hosts} {} blocked", js_string(script.get("name")), if blocked.len() == 1 { "is" } else { "are" }),
            format!("Publish a version that no longer loads {}", if blocked.len() == 1 { "it" } else { "them" }),
            None,
            Some(("script", script_id.clone())),
            fix("Publish a new version", Some("scripts.publish"), json!({ "id": script.get("id") }), Some(fix_page(None, "settings/account-scripts"))),
            now_iso.clone(),
            None,
            ("settings", "manage-settings"),
        ));
    }
    for left in company::left_by_their_owner(ctx).await? {
        let made_by = left.get("connectedBy").map_or_else(String::new, |by| js_string(by.get("name")));
        items.push(Item::new(
            format!("company-sign-in:{}", js_string(left.get("id"))),
            "company-sign-in-left",
            format!("{made_by} connected a company sign-in and is no longer an Owner"),
            format!("{} signs in everyone at {}", str_at(&left, "issuer").and_then(url_host).unwrap_or_default(), strings(left.get("emailDomains")).join(", ")),
            None,
            None,
            fix("Disconnect it or keep it", None, Value::Null, Some(fix_page(None, "settings/sso"))),
            now_iso.clone(),
            None,
            ("settings", "manage-settings"),
        ));
    }
    if let Some(own) = call_data(ctx, "email.platform-mail.mine", json!({})).await?
        && own.get("stopped") == Some(&Value::Bool(true))
        && str_at(&own, "reason") == Some("bounce")
        && own.get("address") != Some(&Value::Null)
    {
        let address = js_string(own.get("address"));
        items.push(Item::new(
            format!("own-email-bounced:{address}"),
            "own-email-bounced",
            "Email to you is bouncing".into(),
            format!("We stopped sending email to {address}"),
            None,
            None,
            fix("Check your email address", None, Value::Null, None),
            present(&own, "since").map_or_else(|| now_iso.clone(), |v| js_string(Some(v))),
            None,
            ("contacts", "view"),
        ));
    }
    if let Some(link) = call_data(ctx, "relay-connection.get", json!({})).await?
        && let Some(problem) = link.get("problem").filter(|p| truthy(p))
    {
        let problem = js_string(Some(problem));
        let (title, detail, label) = match problem.as_str() {
            "key" => (
                "The relay no longer accepts this install".to_owned(),
                "Messages through the relay wait".to_owned(),
                "Connect again",
            ),
            "suspended" => (
                "The relay suspended this install".to_owned(),
                format!(
                    "Messages through the relay wait until it lifts the suspension{}",
                    link.get("suspended").filter(|s| truthy(s)).map_or_else(String::new, |s| format!(": {}", js_string(Some(s))))
                ),
                "See why at the relay",
            ),
            "balance" => (
                "This install's balance at the relay is empty".to_owned(),
                "Messages through the relay wait".to_owned(),
                "Top up at the relay",
            ),
            _ => return Err(Error::other("Cannot read properties of undefined (reading 'title')")),
        };
        let is_key = problem == "key";
        items.push(Item::new(
            format!("relay:{problem}"),
            "relay-waiting",
            title,
            detail,
            None,
            None,
            fix(
                label,
                is_key.then_some("relay-connection.start"),
                if is_key { json!({}) } else { Value::Null },
                if is_key { Some(fix_page(None, "settings/relay")) } else { present(&link, "account").map(|a| js_string(Some(a))) },
            ),
            now_iso.clone(),
            None,
            ("settings", "manage-settings"),
        ));
    }
    let held = rows(
        db,
        "SELECT id, sub_account_id, kind, data->>'name' AS name, data->>'clientId' AS client_id, data->>'sponsorId' AS sponsor_id, data->>'heldSince' AS held_since
       FROM platform_objects
      WHERE account_id = tenancy.account_id() AND kind IN ('key', 'grant') AND deleted_at IS NULL AND data->>'status' = 'active' AND data ? 'heldSince'",
        &[],
    )
    .await?;
    for h in &held {
        let id = h.string("id");
        if h.str("kind").as_deref() == Some("key") {
            items.push(Item::new(
                format!("restore-held:{id}"),
                "key-held-after-restore",
                format!("Confirm the key '{}' should still work", h.string("name")),
                "Paused in case it had been revoked".to_owned(),
                h.str("sub_account_id"),
                Some(("key", id.clone())),
                fix("Confirm the key", Some("keys.confirm"), json!({ "id": id }), None),
                h.string("held_since"),
                None,
                ("settings", "manage-settings"),
            ));
        } else if h.str("sponsor_id").as_deref() == Some(ctx.tenant.principal.id.as_str()) {
            items.push(Item::new(
                format!("restore-held:{id}"),
                "grant-held-after-restore",
                format!("Confirm your assistant {} may still act", h.string("client_id")),
                "Paused in case you had revoked it".to_owned(),
                h.str("sub_account_id"),
                Some(("grant", id.clone())),
                fix("Confirm the assistant", Some("grants.confirm"), json!({ "id": id }), None),
                h.string("held_since"),
                None,
                ("contacts", "view"),
            ));
        }
    }
    let restored_work = rows(
        db,
        "SELECT sub_account_id, count(*) FILTER (WHERE kind = 'send')::int AS sends, count(*) FILTER (WHERE kind = 'step')::int AS steps,
            count(*) FILTER (WHERE kind = 'due')::int AS dues, count(*) FILTER (WHERE charges)::int AS charging, min(restored_at) AS first,
            (array_agg(what ORDER BY restored_at, id))[1:3] AS whats
       FROM engine.restored_work
      WHERE account_id = tenancy.account_id() AND sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[])
      GROUP BY sub_account_id",
        &[],
    )
    .await?;
    let counted = |n: i64, one: &str, many: &str| if n == 0 { Vec::new() } else { vec![format!("{n} {}", if n == 1 { one } else { many })] };
    for w in &restored_work {
        let (sends, steps, dues, charging) = (w.i64("sends").unwrap_or(0), w.i64("steps").unwrap_or(0), w.i64("dues").unwrap_or(0), w.i64("charging").unwrap_or(0));
        let parts: Vec<String> = [counted(sends, "send", "sends"), counted(steps, "workflow step", "workflow steps"), counted(dues, "reminder or timed task", "reminders or timed tasks")].concat();
        let charge = if charging == 0 { String::new() } else { format!(" {} the Wallet when it goes.", if charging == 1 { "One send charges".to_owned() } else { format!("{charging} sends charge") }) };
        let whats = strings(Some(&w.value("whats")));
        let sub = w.string("sub_account_id");
        items.push(Item::new(
            format!("restored-work:{sub}"),
            "restored-work-held",
            format!("{} from a restore wait for you", parts.join(", ")),
            format!("None runs until you resume or drop it: {}{}{}", whats.join("; "), if (whats.len() as i64) < sends + steps + dues { "; and more" } else { "" }, if charge.is_empty() { String::new() } else { format!(".{charge}") }),
            Some(sub.clone()),
            None,
            fix("Review them", None, Value::Null, None),
            iso_at(w, "first").unwrap_or_default(),
            None,
            ("settings", "manage-settings"),
        ));
    }
    Ok(items)
}

fn nothing_missing(role: &Role, rights: &Value) -> bool {
    let Value::Object(rights) = rights else { return true };
    rights.iter().all(|(module, actions)| match actions {
        Value::Array(actions) => actions.iter().all(|action| action.as_str().and_then(RoleAction::parse).is_some_and(|a| allows(role, module, a))),
        _ => true,
    })
}

fn rank(a: &Item, b: &Item) -> Ordering {
    let stops = |item: &Item| item.kind == "wallet-empty";
    if stops(a) != stops(b) {
        return stops(b).cmp(&stops(a));
    }
    let at = |deadline: &Option<String>| deadline.as_deref().map_or(f64::INFINITY, |d| date_parse(d).map_or(f64::NAN, |ms| ms as f64));
    let (da, dbt) = (at(&a.deadline), at(&b.deadline));
    if da != dbt {
        return (da - dbt).partial_cmp(&0.0).unwrap_or(Ordering::Equal);
    }
    let created = |item: &Item| date_parse(&item.created_at).map_or(f64::NAN, |ms| ms as f64);
    (created(b) - created(a)).partial_cmp(&0.0).unwrap_or(Ordering::Equal)
}

const PERSONAL_KINDS: [&str; 3] = ["own-email-bounced", "grant-held-after-restore", "assistant-card"];
pub(super) const AGENCY_MODULES: [&str; 4] = ["brands", "client-plans", "clients", "reselling"];
const SPENDING_CAP: &str = "wallet-cap";

fn for_agency(item: &Item) -> bool {
    let agency_page = item.fix.get("url").and_then(Value::as_str).is_some_and(|url| url.starts_with("/agency/"));
    item.kind != "approval-waiting" && item.account_sees.is_none() && !item.key.starts_with("reselling:subscription:") && (agency_page || AGENCY_MODULES.contains(&item.right.0.as_str()))
}

fn shown_here(item: &Item, here: Option<&str>, whole_account: bool, single: bool) -> bool {
    if PERSONAL_KINDS.contains(&item.kind.as_str()) {
        return true;
    }
    let Some(here) = here else { return whole_account || item.sub_account_id.is_none() || item.for_account == Some(true) || for_agency(item) };
    if item.sub_account_id.as_deref() == Some(here) {
        return (single || item.kind == SPENDING_CAP || !for_agency(item)) && (item.about_is("workflow").is_none() || item.for_account != Some(true));
    }
    single && item.sub_account_id.is_none()
}

fn can_fix(role: Option<&Role>, item: &Item) -> bool {
    role.is_some_and(|role| RoleAction::parse(&item.right.1).is_some_and(|action| allows(role, &item.right.0, action)))
}

fn as_seen_by(role: Option<&Role>, item: Item) -> Option<Item> {
    if can_fix(role, &item) {
        return Some(item);
    }
    if item.about_is("wallet").is_some() {
        return None;
    }
    let others = item.others_see.clone()?;
    role?;
    Some(without_button(Item { detail: others, ..item }))
}

fn without_button(item: Item) -> Item {
    let label = str_at(&Value::Object(item.fix.clone()), "label").unwrap_or("").to_owned();
    Item { fix: fix(label, None, Value::Null, None), dismissible: false, ..item }
}

fn without_customer_address(item: Item, reads: bool, hidden: &HiddenAddresses) -> Item {
    if ["approval-waiting", "invoice-unsent", "payment-failed", "workflow-step-failed"].contains(&item.kind.as_str()) {
        return Item { title: words_as_seen(&item.title, hidden), detail: words_as_seen(&item.detail, hidden), ..item };
    }
    if reads || !["memberships-portal-link", "app-link-email-failed", "erasure-request"].contains(&item.kind.as_str()) {
        return item;
    }
    let hide = |words: &str| replace_emails(words, HIDDEN_ADDRESS, &EmailsInText { stops: None, dotted: true });
    let item = Item { title: hide(&item.title), detail: hide(&item.detail), ..item };
    if item.kind == "memberships-portal-link" { without_button(item) } else { item }
}

fn runnable_fix(item: Item, ctx: &Ctx, tool_of: &dyn Fn(&str) -> Option<FixTool>) -> Result<Item, Error> {
    let Some(problem) = fix_problem(&Value::Object(item.fix.clone()), tool_of) else { return Ok(item) };
    let bug = format!("Needs attention item {} ({}) has a fix the app cannot run: {problem}", item.id, item.kind);
    if std::env::var("NODE_ENV").ok().as_deref() != Some("production") {
        return Err(Error::other(bug));
    }
    ctx.services.report(&bug);
    let mut fixed = item.fix.clone();
    fixed.insert("tool".into(), Value::Null);
    fixed.insert("input".into(), Value::Null);
    Ok(Item { fix: fixed, ..item })
}

async fn name_refund(ctx: &Ctx, item: &mut Item) -> Result<(), Error> {
    let (Some(sub), Some(mut input)) = (item.sub_account_id.clone(), item.fix.get("input").cloned()) else { return Ok(()) };
    if ctx.tenant.sub_account_id.as_ref().is_some_and(|here| *here != sub) {
        return Ok(());
    }
    let there = || NestedCallOptions { sub_account_id: ctx.tenant.sub_account_id.is_none().then(|| sub.clone()), ..NestedCallOptions::default() };
    let name_of = async |id: &str| Ok::<_, Error>(ctx.tools().call_with("contacts.get", json!({ "id": id }), there()).await?.into_result().ok().as_ref().and_then(person_name));
    if input["paymentId"].is_null() {
        let Some(booking) = item.about_is("booking") else { return Ok(()) };
        let place = [Param::from(sub.as_str()), Param::from(ctx.tenant.account_id.as_str()), Param::from(booking)];
        let ids = rows(db_of(ctx)?, "SELECT jsonb_array_elements_text(payment->'paymentIds') AS id FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &place).await?;
        let mut payers = IndexSet::new();
        for id in ids {
            let Ok(payment) = ctx.tools().call_with("payments.payments.get", json!({ "id": id.string("id") }), there()).await?.into_result() else { return Ok(()) };
            payers.insert(str_at(&payment, "contactId").map(str::to_owned));
        }
        if let (1, Some(Some(payer))) = (payers.len(), payers.first())
            && let Some(who) = name_of(payer).await?.map(|who| display_phones(&who)).filter(|who| !item.title.contains(who.as_str()))
        {
            item.title = format!("{} ({who})", item.title);
        }
        return Ok(());
    }
    let Ok(payment) = ctx.tools().call_with("payments.payments.get", json!({ "id": input["paymentId"] }), there()).await?.into_result() else { return Ok(()) };
    let micros = |money: &Value| js_num(money.get("amountMicros")) as i64;
    let amount = present(&input, "amount").unwrap_or(&payment["refundable"]).clone();
    if micros(&amount) <= 0 {
        return Ok(());
    }
    let who = match str_at(&payment, "contactId") {
        Some(id) => name_of(id).await?,
        None => None,
    };
    let what = if payment["byHand"] == true { "Record the refund of" } else { "Refund" };
    let fee = if micros(&payment["fee"]) > micros(&payment["feeRefunded"]) { " plus fee" } else { "" };
    let to = who.map_or_else(String::new, |who| format!(" to {who}"));
    let said = madops_base::shared::money::format(micros(&amount), str_at(&amount, "currency").unwrap_or(""));
    item.fix.insert("label".into(), json!(display_phones(&format!("{what} {said}{fee}{to}"))));
    if input["amount"].is_null() {
        input["left"] = amount;
        item.fix.insert("input".into(), input);
    }
    Ok(())
}

async fn without_unseen_bookings(ctx: &Ctx, items: Vec<Item>) -> Result<Vec<Item>, Error> {
    let subs: IndexSet<String> = items.iter().filter(|item| item.about_is("booking").is_some()).filter_map(|item| item.sub_account_id.clone()).collect();
    let mut out = items;
    for sub in subs {
        let place = Place { sub_account_id: sub.clone(), account_id: ctx.tenant.account_id.clone() };
        let mut reader = ctx.clone();
        if ctx.tenant.sub_account_id.is_none() {
            reader.visibility = ctx.services.visibility_in(&sub).await?;
        }
        let Some(limit) = sight_of(&reader, &place, "booking").await?.where_ else { continue };
        let ids: Vec<String> = out.iter().filter(|item| item.sub_account_id.as_ref() == Some(&sub)).filter_map(|item| item.about_is("booking").map(str::to_owned)).collect();
        let mut sql = Sql::new(vec![Param::array(&ids)]);
        let seen = limit(&mut |v| sql.p(v));
        let unseen: IndexSet<String> = rows(db_of(ctx)?, &format!("SELECT r.id FROM bookings r WHERE r.id = ANY ($1::uuid[]) AND NOT ({seen})"), &sql.params).await?.iter().map(|r| r.string("id")).collect();
        out.retain(|item| item.sub_account_id.as_ref() != Some(&sub) || item.about_is("booking").is_none_or(|id| item.kind != "booking-clash" && !unseen.contains(id)));
    }
    Ok(out)
}

async fn needs_attention(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let role = role_here(&ctx).await?;
    let here = ctx.tenant.sub_account_id.clone();
    let catalogue = platform_of(&ctx)?.catalogue();
    let tool_named = |name: &str| catalogue.iter().find(|t| t.name == name).cloned();
    let single = match &here {
        None => false,
        Some(_) => one(db_of(&ctx)?, "SELECT kind FROM accounts WHERE id = tenancy.account_id()", &[]).await?.and_then(|r| r.str("kind")).as_deref() == Some("single-business"),
    };
    let title_of = |name: &str| action_words(tool_named(name).map_or(name, |t| t.title));
    let tool_of = |name: &str| tool_named(name).map(|t| FixTool { action_class: t.action_class, input: t.input.clone() });
    let whole_account = input.get("wholeAccount") == Some(&Value::Bool(true));
    let reads = match &here {
        Some(sub) => reads_contacts(&ctx, &Place { sub_account_id: sub.clone(), account_id: ctx.tenant.account_id.clone() }).await?,
        None => role.as_ref().is_none_or(|role| allows(role, "contacts", RoleAction::View)),
    };
    let mut items: Vec<Item> = Vec::new();
    let found = without_unseen_bookings(&ctx, attention_items(&ctx, &title_of).await?).await?;
    let from_account = here.is_none() && acting_user(&ctx.tenant).is_some();
    let places: Vec<Place> = found.iter().filter(|_| from_account).filter_map(|item| Some(Place::new(item.sub_account_id.clone()?, ctx.tenant.account_id.clone()))).collect();
    let read_there = may_do_in(&ctx, &places, "contacts", RoleAction::View).await?;
    let seen_there = ctx.services.visibility_across(&places.iter().map(|place| place.sub_account_id.clone()).collect::<Vec<_>>()).await?;
    for item in found {
        let item = runnable_fix(item, &ctx, &tool_of)?;
        if !shown_here(&item, here.as_deref(), whole_account, single) {
            continue;
        }
        let told_only = here.is_some() && !single && for_agency(&item);
        let item = match (&here, item.account_sees.clone()) {
            (None, Some(sees)) => Item { detail: sees, ..item },
            _ => item,
        };
        let unread_there = from_account && item.sub_account_id.as_ref().is_some_and(|sub| !read_there.contains(sub));
        let reads = reads && !unread_there;
        let hides_there = item.sub_account_id.as_ref().and_then(|sub| seen_there.get(sub)).map_or(&[][..], |seen| &seen.hidden_fields);
        let hidden = if reads { hidden_addresses(&[&ctx.visibility.hidden_fields[..], hides_there].concat()) } else { HiddenAddresses { email: true, phone: true } };
        let item = without_customer_address(item, reads, &hidden);
        if let Some(seen) = as_seen_by(role.as_ref(), item) {
            items.push(if told_only { without_button(seen) } else { seen });
        }
    }
    items.sort_by(rank);
    for item in items.iter_mut().filter(|item| item.kind == "refund-due" && item.fix.get("label") == Some(&json!("Refund the payment"))).take(REFUNDS_NAMED) {
        name_refund(&ctx, item).await?;
    }
    Ok(json!({ "items": items.iter().map(Item::out).collect::<Vec<Value>>() }))
}

async fn dismiss(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let asked = str_at(&input, "id").unwrap_or("").to_owned();
    let listed = needs_attention(json!({ "wholeAccount": true }), ctx.clone()).await?;
    let item = array_at(&listed, "items").into_iter().find(|i| str_at(i, "id") == Some(asked.as_str()) && i.get("dismissible") == Some(&Value::Bool(true)));
    let Some(item) = item else { return Err(not_found().into()) };
    let id = asked.trim_start_matches("attention:");
    let same_wallet = rows(
        db_of(&ctx)?,
        "SELECT o.id FROM platform_attention a JOIN platform_attention o ON o.account_id = a.account_id AND o.data->>'kind' = 'wallet-empty' AND o.data->>'key' = a.data->>'key'
          WHERE a.account_id = tenancy.account_id() AND a.id::text = $1",
        &[Param::from(id)],
    )
    .await?;
    let ids: Vec<String> = same_wallet.iter().map(|row| row.string("id")).collect();
    let data = json!({ "attentionId": id, "attentionIds": ids, "kind": item.get("kind") });
    ctx.activity.change(ChangeLine::new("platform.attention", id, Some(json_object(&json!({ "kind": item.get("kind") }))), None, None, 0));
    ctx.activity.event(BusinessEventInput::new(DISMISSED, json_object(&data)));
    Ok(json!({ "id": asked }))
}

pub fn dismiss_tool() -> Tool {
    platform_tool(Tool {
        name: "needs-attention.dismiss",
        title: "Put away a Needs attention item",
        description: "Takes an item off Needs attention for everyone, once a person has dealt with it: only one marked dismissible in needs-attention.list, which your Role can fix. It comes back if the same thing happens again. The others go by themselves when their cause is fixed.",
        input: z::object([("id", z::string().min(1).max(200))]),
        output: z::object([("id", z::string())]),
        tables: vec!["outbox_events"],
        action_class: ActionClass::Compensatable,
        principals: PEOPLE.to_vec(),
        permission: Permission { module: "contacts", action: RoleAction::View },
        any_role: true,
        calls: Some(Calls::Only(vec!["approvals.list", "workflows.approvals.list"])),
        examples: vec![json!({ "id": "attention:0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(dismiss),
        ..defaults()
    })
}

pub fn attention_tool() -> Tool {
    platform_tool(Tool {
        name: "needs-attention.list",
        title: "List what needs attention",
        description: "The one ranked list of things to fix here, most urgent first, each with its fix: approvals waiting, disconnected accounts, expiring keys, failing webhooks, erasure requests and more. Only items your Role can fix are shown. In a Sub-account it lists that Sub-account's items and your own; the Account's items, and what only the Account can settle about a Sub-account, show at Account scope, where wholeAccount adds every Sub-account in your reach.",
        input: z::object([("wholeAccount", z::query_boolean().optional())]),
        output: z::object([("items", z::array(attention_item()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        any_role: true,
        calls: Some(Calls::Only(vec!["approvals.list", "workflows.approvals.list"])),
        examples: vec![json!({})],
        handler: handler(needs_attention),
        ..defaults()
    })
}
