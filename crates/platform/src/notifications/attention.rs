// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::cmp::Ordering;
use std::collections::HashMap;

use madops_base::context::{Ctx, NestedCallOptions};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::js::{date_parse, truthy};
use madops_base::json::{iso_ms, js_number};
use madops_base::kit::{FixTool, fix_page, fix_problem, wallet_top_up_page};
use madops_base::record::{db_of, one, rows};
use madops_base::roles::{Role, allows, find_role, role_of_user};
use madops_base::permission::RoleRef;
use madops_base::tool::{ActionClass, Permission, ROLE_ACTIONS, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use super::js_string;
use crate::store::{list, list_kinds};
use crate::util::{defaults, id, instant, platform_of, platform_tool, role_here};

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
    ])
}

fn kept_item() -> z::Schema {
    let actions: Vec<&str> = ROLE_ACTIONS.iter().map(|a| a.as_str()).collect();
    attention_item().extend([
        ("right", z::object([("module", z::string()), ("action", z::enumeration(&actions))])),
        ("forAccount", z::boolean().optional()),
        ("othersSee", z::string().min(1).optional()),
        ("accountSees", z::string().min(1).optional()),
    ])
}

#[derive(Clone, Debug)]
struct Item {
    id: String,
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
}

impl Item {
    fn new(id: String, kind: &str, title: String, detail: String, sub_account_id: Option<String>, about: Option<(&str, String)>, fix: Map<String, Value>, created_at: String, deadline: Option<String>, right: (&str, &str)) -> Self {
        Self {
            id,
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
        }
    }

    fn about_is(&self, kind: &str) -> Option<&str> {
        self.about.as_ref().filter(|(k, _)| k == kind).map(|(_, id)| id.as_str())
    }

    fn out(&self) -> Value {
        let mut out = Map::new();
        out.insert("id".into(), json!(self.id));
        out.insert("kind".into(), json!(self.kind));
        out.insert("title".into(), json!(self.title));
        out.insert("detail".into(), json!(self.detail));
        out.insert("subAccountId".into(), json!(self.sub_account_id));
        out.insert("about".into(), self.about.as_ref().map_or(Value::Null, |(kind, id)| json!({ "kind": kind, "id": id })));
        out.insert("fix".into(), Value::Object(self.fix.clone()));
        out.insert("createdAt".into(), json!(self.created_at));
        out.insert("deadline".into(), json!(self.deadline));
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

fn str_at<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn present<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key).filter(|v| !v.is_null())
}

fn array_at(value: &Value, key: &str) -> Vec<Value> {
    value.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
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
    }
}

fn utc_month_start(ms: i64) -> Option<i64> {
    use chrono::{Datelike, TimeZone, Utc};
    let day = Utc.timestamp_millis_opt(ms).single()?;
    Utc.with_ymd_and_hms(day.year(), day.month(), 1, 0, 0, 0).single().map(|d| d.timestamp_millis())
}

async fn attention_items(ctx: &Ctx, title_of: &(dyn Fn(&str) -> String + Sync)) -> Result<Vec<Item>, Error> {
    let db = db_of(ctx)?;
    let now = ctx.now();
    let now_iso = iso_ms(now);
    let mut items: Vec<Item> = Vec::new();
    let approvals = rows(
        db,
        "SELECT id, sub_account_id, tool, reason, module, action, created_at, expires_at FROM approvals
     WHERE account_id = tenancy.account_id() AND status = 'waiting' AND expires_at > now()
       AND (sub_account_id IS NULL OR tenancy.sub_account_live(account_id, sub_account_id))
       AND public.approval_in_reach(named_sub_accounts, filer_reach)",
        &[],
    )
    .await?;
    for a in &approvals {
        let id = a.string("id");
        let sub = a.str("sub_account_id");
        items.push(Item::new(
            format!("approval:{id}"),
            "approval-waiting",
            format!("An agent asks to {}", title_of(&a.string("tool"))),
            a.string("reason"),
            sub.clone(),
            Some(("approval", id.clone())),
            fix("Review the request", Some("approvals.decide"), json!({ "id": id }), Some(fix_page(sub.as_deref(), "approvals"))),
            iso_at(a, "created_at").unwrap_or_default(),
            iso_at(a, "expires_at"),
            (&a.string("module"), &a.string("action")),
        ));
    }
    let raised = rows(
        db,
        "SELECT id, sub_account_id, data, updated_at FROM platform_attention WHERE account_id = tenancy.account_id() AND (sub_account_id IS NULL OR tenancy.sub_account_live(account_id, sub_account_id))",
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
                status == Some("healthy")
            };
            if fine {
                continue;
            }
            if let Some(reason) = account.as_ref().and_then(|a| a.get("statusReason")).filter(|r| truthy(r)) {
                let reason = js_string(Some(reason));
                if !item.detail.contains(&reason) {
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
        let listed = call_data(ctx, "calendars.connections.list", json!({})).await?;
        let all = listed.map(|d| array_at(&d, "connections")).unwrap_or_default();
        let google_broken = |user: Option<&str>| all.iter().any(|g| str_at(g, "provider") == Some("google") && str_at(g, "status") == Some("broken") && str_at(g, "userId") == user);
        for c in all.iter().cloned() {
            let status = str_at(&c, "status");
            if str_at(&c, "provider") == Some("google-meet") && status == Some("broken") && google_broken(str_at(&c, "userId")) {
                continue;
            }
            let calendar = if status == Some("connected") { present(&c, "refusedCalendar").map(|v| js_string(Some(v))) } else { None };
            if status != Some("broken") && calendar.is_none() {
                continue;
            }
            let missed: Vec<String> = array_at(&c, "withoutLink")
                .iter()
                .map(|b| {
                    let start: String = js_string(b.get("start")).chars().take(16).collect();
                    format!("{} ({} UTC)", js_string(b.get("calendar")), start.replacen('T', " ", 1))
                })
                .collect();
            let without = if missed.is_empty() {
                String::new()
            } else {
                format!(" {} made without a video link: {}.", if missed.len() == 1 { "This appointment was" } else { "These appointments were" }, missed.join(", "))
            };
            let kind = str_at(&c, "kind");
            let provider = match str_at(&c, "provider") {
                Some("google") => "Google Calendar".to_owned(),
                Some("google-meet") => "Google Meet".to_owned(),
                Some("outlook") => "Outlook".to_owned(),
                Some("teams") => "Microsoft Teams".to_owned(),
                Some("icloud") => "iCloud Calendar".to_owned(),
                Some("zoom") => "Zoom".to_owned(),
                _ => js_string(c.get("provider")),
            };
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
                (None, _) => "Its busy times are not seen and new appointments are not added to it".to_owned(),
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
    }
    let slack = match &here {
        None => None,
        Some(_) => call_data(ctx, "slack.connections.list", json!({})).await?,
    };
    for connection in slack.map(|d| array_at(&d, "connections")).unwrap_or_default() {
        if str_at(&connection, "status") == Some("connected") {
            continue;
        }
        let used = call_data(ctx, "workflows.usage.find", json!({ "kind": "connection", "ref": connection.get("id") })).await?;
        let mut workflows: Vec<String> = Vec::new();
        if let Some(data) = &used {
            for u in array_at(data, "uses") {
                let name = js_string(u.get("workflowName"));
                if !workflows.contains(&name) {
                    workflows.push(name);
                }
            }
        }
        let revoked = str_at(&connection, "status") == Some("revoked");
        if !revoked && workflows.is_empty() {
            continue;
        }
        let workspace = js_string(connection.get("workspace"));
        let steps = if workflows.is_empty() { String::new() } else { format!("Used in: {}", workflows.join(", ")) };
        let title = if revoked {
            format!("Slack took back access to {workspace}")
        } else {
            format!("Slack is disconnected, and {} to it", if workflows.len() == 1 { "a workflow still posts".to_owned() } else { format!("{} workflows still post", workflows.len()) })
        };
        items.push(Item::new(
            format!("slack-connection:{}", js_string(connection.get("id"))),
            "slack-disconnected",
            title,
            steps,
            here.clone(),
            Some(("slack-connection", js_string(connection.get("id")))),
            fix("Reconnect Slack", None, Value::Null, here.as_deref().map(|sub| fix_page(Some(sub), "settings/slack"))),
            js_string(connection.get("connectedAt")),
            None,
            ("integrations", "manage-settings"),
        ));
    }
    if let Some(view) = call_data(ctx, "wallet.get", json!({})).await? {
        let account_id = ctx.tenant.account_id.clone();
        let account = present(&view, "account").cloned();
        let sub_wallet = present(&view, "subAccountWallet").cloned();
        let sub_wallet_of = |id: &str| sub_wallet.as_ref().filter(|w| str_at(w, "subAccountId") == Some(id));
        let pays = |id: &str| -> Result<Option<bool>, Error> {
            if id == account_id {
                return match &account {
                    Some(account) => Ok(Some(big(present(account, "row").or_else(|| account.get("balance")).and_then(|a| a.get("amountMicros")))? > 0)),
                    None => Ok(present(&view, "accountPays").and_then(Value::as_bool)),
                };
            }
            match sub_wallet_of(id) {
                Some(w) => Ok(Some(big(w.get("available").and_then(|a| a.get("amountMicros")))? > 0)),
                None => Ok(None),
            }
        };
        let mut sub_paused: HashMap<String, Option<bool>> = HashMap::new();
        let mut i = items.len();
        while i > 0 {
            i -= 1;
            let (kind, wallet) = (items[i].kind.clone(), items[i].about_is("wallet").map(str::to_owned));
            let Some(wallet) = wallet else { continue };
            if kind == "wallet-empty" && pays(&wallet)? == Some(true) {
                items.remove(i);
            } else if kind == "wallet-dispute" {
                let paused = if let Some(w) = sub_wallet_of(&wallet) {
                    match present(w, "paused") {
                        Some(p) => p.as_bool(),
                        None => Some(big(w.get("available").and_then(|a| a.get("amountMicros")))? < 0),
                    }
                } else if here.is_some() {
                    None
                } else {
                    if !sub_paused.contains_key(&wallet) {
                        let read = call_data(ctx, "wallet.get", json!({ "subAccountId": wallet })).await?;
                        let sub = read.as_ref().and_then(|d| present(d, "subAccountWallet")).cloned();
                        let paused = match sub {
                            Some(sub) => match present(&sub, "paused") {
                                Some(p) => p.as_bool(),
                                None => Some(big(sub.get("available").and_then(|a| a.get("amountMicros")))? < 0),
                            },
                            None => None,
                        };
                        sub_paused.insert(wallet.clone(), paused);
                    }
                    sub_paused.get(&wallet).cloned().flatten()
                };
                if paused == Some(false) {
                    items.remove(i);
                }
            }
        }
        if items.iter().any(|item| item.kind == "wallet-empty") {
            let problems = call_data(ctx, "workflows.problems.list", json!({})).await?.map(|d| array_at(&d, "problems")).unwrap_or_default();
            let waiting = problems.iter().fold(0f64, |sum, p| sum + if p.get("wallet") == Some(&Value::Bool(true)) { js_num(p.get("waiting")) } else { 0.0 });
            if waiting > 0.0 {
                let runs = format!("{} {} in workflows until the Wallet can pay.", js_number(waiting), if waiting == 1.0 { "Record waits" } else { "Records wait" });
                for item in items.iter_mut().filter(|item| item.kind == "wallet-empty") {
                    item.detail = if item.detail.is_empty() { runs.clone() } else { format!("{}. {runs}", item.detail.trim_end_matches('.')) };
                }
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
        if let Some(b) = call_data(ctx, "billing.get", json!({})).await? {
            let open = b.get("openInvoiceId");
            let suspended = b.get("suspended").is_some_and(truthy);
            if open != Some(&Value::Null) && (str_at(&b, "status") == Some("past_due") || suspended) {
                let open = js_string(open);
                let suspends_at = b.get("suspendsAt").filter(|v| truthy(v)).map(|v| js_string(Some(v)));
                items.push(Item::new(
                    format!("billing-payment:{open}"),
                    "billing-payment-failed",
                    if suspended { "The Account is suspended until its invoice is paid".into() } else { "A payment for the Plan failed".into() },
                    if suspended {
                        "Only billing works until then".into()
                    } else {
                        suspends_at.as_deref().map_or_else(
                            || "The card was declined".to_owned(),
                            |at| format!("The card was declined. Pay by {} to keep the Account working", at.chars().take(10).collect::<String>()),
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
            ("own-provider", "o.data->>'status' = 'failing'"),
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
            fix("See the deliveries", None, Value::Null, s.sub_account_id.as_deref().map(|sub| fix_page(Some(sub), "settings/webhooks"))),
            s.updated_at.clone(),
            None,
            ("apps", "manage-settings"),
        ));
    }
    for r in objects.of("erasure-request") {
        let deadline = js_string(r.get("deadline"));
        items.push(Item::new(
            format!("erasure:{}", r.id),
            "erasure-request",
            "A person asked to have their data erased".into(),
            format!("Due by {deadline}"),
            r.sub_account_id.clone(),
            Some(("erasure-request", r.id.clone())),
            fix("Complete the erasure", Some("erasure-requests.complete"), json!({ "id": r.id }), None),
            r.created_at.clone(),
            r.get("deadline").and_then(Value::as_str).map(str::to_owned),
            ("contacts", "delete"),
        ));
    }
    for p in objects.of("own-provider") {
        items.push(Item::new(
            format!("own-provider:{}", p.id),
            "integration-disconnected",
            format!("Your own {} {} provider is {}", js_string(p.get("provider")), js_string(p.get("kind")), js_string(p.get("status"))),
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
    let at = |deadline: &Option<String>| deadline.as_deref().map_or(f64::INFINITY, |d| date_parse(d).map_or(f64::NAN, |ms| ms as f64));
    let (da, dbt) = (at(&a.deadline), at(&b.deadline));
    if da != dbt {
        return (da - dbt).partial_cmp(&0.0).unwrap_or(Ordering::Equal);
    }
    let created = |item: &Item| date_parse(&item.created_at).map_or(f64::NAN, |ms| ms as f64);
    (created(b) - created(a)).partial_cmp(&0.0).unwrap_or(Ordering::Equal)
}

const PERSONAL_KINDS: [&str; 2] = ["own-email-bounced", "grant-held-after-restore"];
const ACCOUNT_WALLET_KINDS: [&str; 2] = ["wallet-empty", "wallet-dispute"];

fn shown_here(item: &Item, here: Option<&str>, account_id: &str, whole_account: bool, single: bool) -> bool {
    if PERSONAL_KINDS.contains(&item.kind.as_str()) {
        return true;
    }
    let Some(here) = here else { return whole_account || item.sub_account_id.is_none() || item.for_account == Some(true) };
    if item.sub_account_id.as_deref() == Some(here) {
        return true;
    }
    if item.sub_account_id.is_some() {
        return false;
    }
    single || (ACCOUNT_WALLET_KINDS.contains(&item.kind.as_str()) && item.about_is("wallet") == Some(account_id))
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
    let label = item.fix.get("label").cloned().unwrap_or(Value::Null);
    let mut fixed = Map::new();
    fixed.insert("label".into(), label);
    fixed.insert("tool".into(), Value::Null);
    fixed.insert("input".into(), Value::Null);
    fixed.insert("url".into(), Value::Null);
    Some(Item { detail: others, fix: fixed, ..item })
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
    let mut items: Vec<Item> = Vec::new();
    for item in attention_items(&ctx, &title_of).await? {
        let item = runnable_fix(item, &ctx, &tool_of)?;
        if !shown_here(&item, here.as_deref(), &ctx.tenant.account_id, whole_account, single) {
            continue;
        }
        let item = match (&here, item.account_sees.clone()) {
            (None, Some(sees)) => Item { detail: sees, ..item },
            _ => item,
        };
        if let Some(seen) = as_seen_by(role.as_ref(), item) {
            items.push(seen);
        }
    }
    items.sort_by(rank);
    Ok(json!({ "items": items.iter().map(Item::out).collect::<Vec<Value>>() }))
}

pub fn attention_tool() -> Tool {
    platform_tool(Tool {
        name: "needs-attention.list",
        title: "List what needs attention",
        description: "The one ranked list of things to fix here, most urgent first, each with its fix: approvals waiting, disconnected accounts, expiring keys, failing webhooks, erasure requests and more. Only items your Role can fix are shown. In a Sub-account it lists that Sub-account's items and your own; the Account's items show at Account scope, where wholeAccount adds every Sub-account in your reach.",
        input: z::object([("wholeAccount", z::query_boolean().optional())]),
        output: z::object([("items", z::array(attention_item()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(needs_attention),
        ..defaults()
    })
}
