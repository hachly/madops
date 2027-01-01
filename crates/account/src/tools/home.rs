// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::runtime::operations::operation_token;
use madops_base::collate::locale_compare;
use madops_base::context::{CallResult, ChangeLine, Ctx, Place as LinePlace};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::{js_cmp, num, stringify};
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::{EXAMPLE_ID, KindHooks, PRINCIPALS, Place, account_zone, db_of, forbidden, invalid, json_object, kept, not_found, one, register_kind_hooks, rows, util::derived_id};
use madops_base::seams::declared::media::media_links;
use madops_base::shared::wall_clock::date_of;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::words::right_in_words;
use madops_base::z::{self, Schema};
use madops_base::{Module, Platform};
use serde_json::{Map, Value, json};

use super::get_started::PROGRESS_KIND;
use super::text;
use crate::services::platform_of;
use crate::shapes::{account_tool, defaults, id, local_date, money};
use crate::store::{ClientOrder, PAYMENT_ACCOUNTS, acting_user, all_clients, attention_by_client, is_owner, may_do};

pub const CHECKLIST_KIND: &str = "onboarding-checklist";
pub const SKIP_KIND: &str = "onboarding-skip";

fn figures() -> Schema {
    z::object([("newContacts", z::number().int()), ("bookedAppointments", z::number().int()), ("wonRevenue", z::array(money()))])
}

fn this_month(now: i64, zone: &str) -> (String, String) {
    let to = date_of(now, zone).into_string();
    (format!("{}01", &to[..8]), to)
}

pub const NEW_CONTACTS: &str = "contacts.new";
const BOOKED_APPOINTMENTS: &str = "calendars.bookings";
const WON_REVENUE: &str = "opportunities.won-revenue";

pub async fn figures_by_client(ctx: &Ctx, metric: &str, client_ids: &[String], zone: &str, from: &str, to: &str) -> Result<HashMap<String, Value>, Error> {
    let mut out = HashMap::new();
    if client_ids.is_empty() {
        return Ok(out);
    }
    let mut asked = json!({
        "metric": metric,
        "period": { "from": from, "to": to },
        "timeZone": zone,
        "breakdowns": ["clientId"],
        "clientIds": client_ids,
    });
    if metric == BOOKED_APPOINTMENTS {
        asked["dateBy"] = json!("booked");
    }
    let answer = ctx.tools().call("metrics.query", asked).await?;
    let CallResult::Ok { data, .. } = answer else { return Ok(out) };
    for row in data.get("rows").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
        if let Some(id) = row.get("key").and_then(|k| k.get("clientId")).and_then(Value::as_str).filter(|id| !id.is_empty()) {
            out.insert(id.to_owned(), row.clone());
        }
    }
    Ok(out)
}

fn sum_money(lists: &[Vec<Value>]) -> Vec<Value> {
    let mut by: Vec<(String, i128)> = Vec::new();
    for list in lists {
        for m in list {
            let currency = m.get("currency").and_then(Value::as_str).unwrap_or_default().to_owned();
            let amount = m.get("amountMicros").and_then(Value::as_f64).unwrap_or(0.0) as i128;
            match by.iter_mut().find(|(c, _)| *c == currency) {
                Some((_, total)) => *total += amount,
                None => by.push((currency, amount)),
            }
        }
    }
    by.sort_by(|a, b| locale_compare(&a.0, &b.0));
    by.into_iter().map(|(currency, amount)| json!({ "amountMicros": amount as i64, "currency": currency })).collect()
}

async fn setup_exists(checks: &mut super::setup::Checklist, ctx: &Ctx, db: &Db, kind: Option<&str>) -> Result<bool, Error> {
    let own = async |column: &str| -> Result<bool, Error> {
        let sql = format!("SELECT 1 FROM client_settings WHERE account_id = tenancy.account_id() AND sub_account_id = $1 AND {column} IS NOT NULL");
        Ok(one(db, &sql, &[Param::from(ctx.tenant.sub_account_id.clone())]).await?.is_some())
    };
    let list = async |tool: &str, input: Value, field: &str| -> Result<Option<Vec<Value>>, Error> {
        Ok(ctx.tools().call(tool, input).await?.data().and_then(|d| d.get(field)).and_then(Value::as_array).cloned())
    };
    let live = async |tool: &str, field: &str, draft: Value, published: Value| -> Result<bool, Error> {
        Ok(list(tool, published, field).await?.is_some_and(|l| !l.is_empty()) || list(tool, draft, field).await?.is_some_and(|l| l.is_empty()))
    };
    match kind {
        None => Ok(false),
        Some("logo") => own("logo_file_id").await,
        Some("address") => own("address").await,
        Some("forms") => {
            let forms = |status: &str| json!({ "type": "form", "status": status, "limit": 1 });
            live("sites.projects.list", "projects", forms("draft"), forms("published")).await
        }
        Some("workflows") => {
            let workflows = |status: &str| json!({ "status": [status], "limit": 1 });
            live("workflows.list", "workflows", workflows("draft"), workflows("published")).await
        }
        Some("registration") => {
            let Some(numbers) = list("phone-numbers.list", json!({}), "numbers").await? else { return Ok(false) };
            let active = |n: &&Value| n["status"] == "active" && n["source"] != "own-provider";
            if numbers.iter().filter(active).any(|n| n["type"] == "toll-free" && n["tollFree"]["status"] != "verified") {
                return Ok(false);
            }
            Ok(!numbers.iter().filter(active).any(|n| n["type"] == "local" && n["country"] == "US")
                || list("a2p-campaigns.list", json!({ "limit": 100 }), "campaigns").await?.is_some_and(|l| l.iter().any(|c| c["status"] == "approved")))
        }
        Some("payments") => Ok(list(PAYMENT_ACCOUNTS, json!({}), "accounts").await?.is_some_and(|l| l.iter().any(|a| a["canTakePayments"] == true))),
        Some(kind) => checks.done(ctx, kind).await,
    }
}

#[derive(Clone, Debug)]
struct ChecklistState {
    brand_id: String,
    on: bool,
    steps: Vec<Value>,
}

impl ChecklistState {
    fn to_json(&self) -> Value {
        json!({ "brandId": self.brand_id, "on": self.on, "steps": self.steps })
    }

    fn from_json(v: &Value) -> Self {
        Self {
            brand_id: v.get("brandId").and_then(Value::as_str).unwrap_or_default().to_owned(),
            on: v.get("on").and_then(Value::as_bool).unwrap_or(false),
            steps: v.get("steps").and_then(Value::as_array).cloned().unwrap_or_default(),
        }
    }
}

struct Loaded {
    id: String,
    state: ChecklistState,
    version: i64,
    stored: bool,
}

const DEFAULT_STEPS: [(&str, &str); 7] = [
    ("Add your address", "address"),
    ("Set up a calendar", "calendar"),
    ("Publish your forms", "forms"),
    ("Publish your workflows", "workflows"),
    ("Get a phone number", "phone-number"),
    ("Register your number for texts", "registration"),
    ("Connect payments", "payments"),
];

fn default_steps(id: &str) -> Vec<Value> {
    DEFAULT_STEPS
        .iter()
        .enumerate()
        .map(|(i, (title, kind))| json!({ "id": derived_id(&["onboarding-step", id, &i.to_string()]), "title": title, "kind": kind }))
        .collect()
}

fn checklist_id(account_id: &str, brand_id: &str) -> String {
    derived_id(&["onboarding-checklist", account_id, brand_id])
}

async fn load_checklist(db: &Db, account_id: &str, brand_id: &str, lock: bool) -> Result<Loaded, Error> {
    if one(db, "SELECT 1 FROM brands WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(brand_id)]).await?.is_none() {
        return Err(not_found().into());
    }
    let row = one(
        db,
        &format!(
            "SELECT id, is_on, steps, version::text AS version FROM onboarding_checklists WHERE account_id = tenancy.account_id() AND brand_id = $1 {}",
            if lock { "FOR UPDATE" } else { "" }
        ),
        &[Param::from(brand_id)],
    )
    .await?;
    let id = checklist_id(account_id, brand_id);
    let Some(row) = row else {
        return Ok(Loaded { state: ChecklistState { brand_id: brand_id.to_owned(), on: true, steps: default_steps(&id) }, id, version: 0, stored: false });
    };
    Ok(Loaded {
        id: row.string("id"),
        state: ChecklistState { brand_id: brand_id.to_owned(), on: row.bool("is_on").unwrap_or(false), steps: row.value("steps").as_array().cloned().unwrap_or_default() },
        version: row.i64("version").unwrap_or(0),
        stored: true,
    })
}

async fn write_checklist(db: &Db, id: &str, s: &ChecklistState) -> Result<i64, Error> {
    let row = one(
        db,
        "INSERT INTO onboarding_checklists (account_id, id, brand_id, is_on, steps) VALUES (tenancy.account_id(), $1, $2, $3, $4)
     ON CONFLICT (account_id, id) DO UPDATE SET is_on = EXCLUDED.is_on, steps = EXCLUDED.steps, version = onboarding_checklists.version + 1
     RETURNING version::text AS version",
        &[Param::from(id), Param::from(s.brand_id.as_str()), Param::from(s.on), Param::from(stringify(&Value::Array(s.steps.clone())))],
    )
    .await?;
    Ok(row.and_then(|r| r.i64("version")).unwrap_or(1))
}

pub struct ChecklistUndo;

#[async_trait]
impl RecordUndoTarget for ChecklistUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("clients".to_owned(), RoleAction::ManageSettings))
    }

    async fn lock_version(&self, db: &Db, _place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version::text AS version FROM onboarding_checklists WHERE account_id = tenancy.account_id() AND id = $1 FOR UPDATE", &[Param::from(id)]).await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, _place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if state.is_null() {
            let row = one(db, "SELECT brand_id FROM onboarding_checklists WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(id)]).await?;
            let s = ChecklistState { brand_id: row.map(|r| r.string("brand_id")).unwrap_or_default(), on: true, steps: default_steps(id) };
            return Ok(Restored { version: write_checklist(db, id, &s).await?, ..Restored::default() });
        }
        Ok(Restored { version: write_checklist(db, id, &ChecklistState::from_json(state)).await?, ..Restored::default() })
    }
}

fn place_sub(place: &Place) -> Option<String> {
    (!place.sub_account_id.is_empty()).then(|| place.sub_account_id.clone())
}

pub struct SkipUndo;

#[async_trait]
impl RecordUndoTarget for SkipUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("clients".to_owned(), RoleAction::View))
    }

    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(
            db,
            "SELECT version::text AS version FROM checklist_progress WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = $2 FOR UPDATE",
            &[Param::from(place_sub(place)), Param::from(id)],
        )
        .await?;
        Ok(row.and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let skipped = !state.is_null() && state.get("skipped") == Some(&Value::Bool(true));
        let row = one(
            db,
            "UPDATE checklist_progress SET skipped = $3, version = version + 1 WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = $2 RETURNING version::text AS version",
            &[Param::from(place_sub(place)), Param::from(id), Param::from(skipped)],
        )
        .await?;
        Ok(Restored { version: row.and_then(|r| r.i64("version")).unwrap_or(0), ..Restored::default() })
    }
}

struct Skip {
    id: String,
    skipped: bool,
    version: i64,
}

async fn skipped_by(db: &Db, sub_account_id: &str, user_id: Option<&str>) -> Result<Option<Skip>, Error> {
    let Some(user_id) = user_id else { return Ok(None) };
    let row = one(
        db,
        "SELECT id, skipped, version::text AS version FROM checklist_progress WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND user_id = $2 AND step_id IS NULL",
        &[Param::from(sub_account_id), Param::from(user_id)],
    )
    .await?;
    Ok(row.map(|r| Skip { id: r.string("id"), skipped: r.bool("skipped").unwrap_or(false), version: r.i64("version").unwrap_or(0) }))
}

async fn checklist_out(db: &Db, ctx: &Ctx, list: &ChecklistState) -> Result<Value, Error> {
    let sub = ctx.tenant.sub_account_id.clone();
    let progress = match &sub {
        None => Vec::new(),
        Some(sub) => {
            rows(
                db,
                "SELECT step_id, done, skipped FROM checklist_progress WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND step_id IS NOT NULL",
                &[Param::from(sub.as_str())],
            )
            .await?
        }
    };
    let skip = match &sub {
        None => None,
        Some(sub) => skipped_by(db, sub, acting_user(&ctx.tenant).as_deref()).await?,
    };
    let mut steps = Vec::new();
    let mut checks = super::setup::Checklist::default();
    for s in &list.steps {
        let step_id = s.get("id").and_then(Value::as_str).unwrap_or_default();
        let kind = s.get("kind").and_then(Value::as_str);
        let p = progress.iter().find(|x| x.str("step_id").as_deref() == Some(step_id));
        let done = p.and_then(|p| p.bool("done")).unwrap_or(false) || (sub.is_some() && list.on && setup_exists(&mut checks, ctx, db, kind).await?);
        steps.push(json!({
            "id": s.get("id").cloned().unwrap_or(Value::Null),
            "title": s.get("title").cloned().unwrap_or(Value::Null),
            "kind": s.get("kind").cloned().unwrap_or(Value::Null),
            "done": done,
            "skipped": p.and_then(|p| p.bool("skipped")).unwrap_or(false),
        }));
    }
    Ok(json!({ "brandId": list.brand_id, "on": list.on, "steps": steps, "visible": list.on && !skip.is_some_and(|s| s.skipped) }))
}

fn checklist() -> Schema {
    z::object([
        ("brandId", id()),
        ("on", z::boolean()),
        ("steps", z::array(z::object([("id", id()), ("title", z::string()), ("kind", z::string().nullable()), ("done", z::boolean()), ("skipped", z::boolean())]))),
        ("visible", z::boolean()),
    ])
}

async fn session_brand(db: &Db, ctx: &Ctx) -> Result<String, Error> {
    let row = one(db, "SELECT brand_id FROM sub_accounts WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(ctx.tenant.sub_account_id.clone())]).await?;
    let Some(row) = row else { return Err(not_found().into()) };
    Ok(row.string("brand_id"))
}

const ONBOARDING_VIDEO: &str = "MADOS_ONBOARDING_VIDEO_URL";
const VIDEO_LINK_MS: i64 = 12 * 3_600_000;

async fn onboarding_video(ctx: &Ctx, db: &Db) -> Result<Option<Value>, Error> {
    let Some(platform) = platform_of(ctx) else { return Ok(None) };
    let Some(url) = platform.env(ONBOARDING_VIDEO).filter(|url| url.starts_with("https://") || url.starts_with("http://")) else { return Ok(None) };
    let Some((folder, file)) = url.rsplit_once('/') else { return Ok(None) };
    if ctx.tenant.sub_account_id.is_some() || !is_owner(db, &ctx.tenant).await? {
        return Ok(None);
    }
    let kind = one(db, "SELECT kind::text AS kind FROM accounts WHERE id = tenancy.account_id()", &[]).await?.and_then(|row| row.str("kind"));
    if kind.as_deref() != Some("agency") {
        return Ok(None);
    }
    let name = file.rsplit_once('.').map_or(file, |(name, _)| name);
    let query = media_links(&platform.seams).and_then(|links| links.folder_query(url, ctx.now() + VIDEO_LINK_MS));
    let link = |address: String| match &query {
        Some(query) => format!("{address}?{query}"),
        None => address,
    };
    Ok(Some(json!({
        "url": link(url.to_owned()),
        "captionsUrl": link(format!("{folder}/{name}.vtt")),
        "posterUrl": link(format!("{folder}/{name}.jpg")),
    })))
}

fn permission(action: RoleAction) -> Permission {
    Permission { module: "clients", action }
}

async fn home(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let zone = account_zone(db_of(&ctx)?, &ctx.tenant.account_id).await?;
    let (month_from, month_to) = this_month(ctx.now(), &zone);
    let from = match (text(&input, "from"), text(&input, "to")) {
        (Some(from), _) => from.to_owned(),
        (None, Some(to)) if js_cmp(to, &month_from).is_lt() => format!("{}01", &to[..8]),
        _ => month_from.clone(),
    };
    let to = text(&input, "to").map_or(month_to, str::to_owned);
    if js_cmp(&to, &from).is_lt() {
        return Err(invalid("to", format!("The range {from} to {to} ends before it starts.")).into());
    }
    let db = db_of(&ctx)?;
    let clients: Vec<_> = all_clients(db, ClientOrder::Name, None).await?.into_iter().filter(|c| c.deleted_at.is_none()).collect();
    let ids: Vec<String> = clients.iter().map(|c| c.id.clone()).collect();
    let attention = attention_by_client(&ctx, &clients.iter().collect::<Vec<_>>()).await?;
    let new_contacts = figures_by_client(&ctx, NEW_CONTACTS, &ids, &zone, &from, &to).await?;
    let booked = figures_by_client(&ctx, BOOKED_APPOINTMENTS, &ids, &zone, &from, &to).await?;
    let won = figures_by_client(&ctx, WON_REVENUE, &ids, &zone, &from, &to).await?;
    let value = |found: &HashMap<String, Value>, id: &str| found.get(id).and_then(|r| r.get("value")).and_then(Value::as_f64).unwrap_or(0.0);
    let mut totals_contacts = 0.0;
    let mut totals_booked = 0.0;
    let mut all_won = Vec::new();
    let mut out = Vec::new();
    for c in &clients {
        let won_here: Vec<Value> = won
            .get(&c.id)
            .and_then(|r| r.get("byCurrency"))
            .and_then(Value::as_array)
            .map(|list| list.iter().filter(|m| m.get("amountMicros").and_then(Value::as_f64) != Some(0.0)).cloned().collect())
            .unwrap_or_default();
        let mut won_revenue = sum_money(&[won_here]);
        if won_revenue.is_empty() && c.stored {
            won_revenue.push(json!({ "amountMicros": 0, "currency": c.currency }));
        }
        let contacts = value(&new_contacts, &c.id);
        let bookings = value(&booked, &c.id);
        totals_contacts += contacts;
        totals_booked += bookings;
        all_won.push(won_revenue.clone());
        let mut row = Map::new();
        row.insert("subAccountId".into(), json!(c.id));
        row.insert("name".into(), json!(c.name));
        if c.operating_business {
            row.insert("operatingBusiness".into(), json!(true));
        }
        let needs = attention.get(&c.id).cloned().unwrap_or_default();
        row.insert("needsAttention".into(), json!(needs.count));
        row.insert("attentionReason".into(), json!(needs.reason));
        row.insert("figures".into(), json!({ "newContacts": num(contacts), "bookedAppointments": num(bookings), "wonRevenue": won_revenue }));
        out.push(Value::Object(row));
    }
    let totals = json!({ "newContacts": num(totals_contacts), "bookedAppointments": num(totals_booked), "wonRevenue": sum_money(&all_won) });
    let eligible = ctx.tenant.sub_account_id.is_none()
        && clients.is_empty()
        && is_owner(db, &ctx.tenant).await?
        && one(db, "SELECT account_free_client_reserved() AND held = 0 AS eligible FROM tenancy.sub_account_counts()", &[]).await?.and_then(|r| r.bool("eligible")).unwrap_or(false);
    let mut result = Map::new();
    result.insert("clients".into(), Value::Array(out));
    result.insert("totals".into(), totals);
    if eligible {
        result.insert("canOpenOperatingBusiness".into(), json!(true));
    }
    if one(db, "SELECT account_asks_found_us() AS asks", &[]).await?.and_then(|r| r.bool("asks")) == Some(true) {
        result.insert("askFoundUs".into(), json!(true));
    }
    if let Some(video) = onboarding_video(&ctx, db).await? {
        result.insert("onboardingVideo".into(), video);
    }
    Ok(Value::Object(result))
}

fn home_tool() -> Tool {
    account_tool(Tool {
        name: "account.home.get",
        title: "Read the Account's home page",
        description: "Every Sub-account in reach at a glance: its count of Needs-attention items, why it needs a look (attentionReason: its most urgent item, or that new Contacts stopped) and its own figures for the period (new Contacts, booked appointments, won revenue per currency, never converted), and their sum. No health score, no badge, no promotion. Absent dates: this month so far. For an Agency's Owner, onboardingVideo links the install's onboarding video, its English captions and its poster, when the install has one. askFoundUs: the Owner who signed up has not yet said where they found madOps, or skipped it (accounts.found-us.set).",
        input: z::object([("from", local_date().optional()), ("to", local_date().optional())]),
        output: z::object([
            ("canOpenOperatingBusiness", z::literal(true).optional()),
            ("askFoundUs", z::literal(true).optional()),
            ("onboardingVideo", z::object([("url", z::string()), ("captionsUrl", z::string()), ("posterUrl", z::string())]).optional()),
            (
                "clients",
                z::array(z::object([
                    ("subAccountId", id()),
                    ("name", z::string()),
                    ("operatingBusiness", z::literal(true).optional()),
                    ("needsAttention", z::number().int()),
                    ("attentionReason", z::string().nullable()),
                    ("figures", figures()),
                ])),
            ),
            ("totals", figures()),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({}), json!({ "from": "2026-10-01", "to": "2026-10-31" })],
        handler: handler(home),
        ..defaults()
    })
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let brand_id = match text(&input, "brandId") {
        Some(b) => Some(b.to_owned()),
        None if ctx.tenant.sub_account_id.is_none() => None,
        None => Some(session_brand(db, &ctx).await?),
    };
    let Some(brand_id) = brand_id else { return Err(invalid("brandId", "Name the Brand whose checklist to read.").into()) };
    let list = load_checklist(db, &ctx.tenant.account_id, &brand_id, false).await?;
    checklist_out(db, &ctx, &list.state).await
}

fn get_tool() -> Tool {
    account_tool(Tool {
        name: "onboarding-checklists.get",
        title: "Read a Brand's onboarding checklist",
        description: "At Account scope, a Brand's checklist. From a Sub-account session with no brandId, that Sub-account's, as the caller sees it: each step done or skipped, and whether it shows on their home page.",
        input: z::object([("brandId", id().optional())]),
        output: checklist(),
        scope: ToolScope::Either,
        principals: PRINCIPALS.to_vec(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        examples: vec![json!({ "brandId": EXAMPLE_ID }), json!({})],
        handler: handler(get),
        ..defaults()
    })
}

async fn tick_step(db: &Db, ctx: &Ctx, sub: &str, tick: &Value) -> Result<Value, Error> {
    if !may_do(ctx, db, "clients", RoleAction::Edit).await? {
        return Err(forbidden(format!("Your Role does not allow you to {}, which ticking a step needs.", right_in_words("clients", "edit")), None).into());
    }
    let step_id = text(tick, "stepId").unwrap_or_default().to_owned();
    let done = tick.get("done").and_then(Value::as_bool).unwrap_or(true);
    let list = load_checklist(db, &ctx.tenant.account_id, &session_brand(db, ctx).await?, false).await?;
    let step = list.state.steps.iter().find(|s| s.get("id").and_then(Value::as_str) == Some(step_id.as_str()));
    let Some(step) = step else { return Err(invalid("tick.stepId", "That step is not on this checklist.").into()) };
    if step.get("kind").and_then(Value::as_str).is_some() {
        return Err(invalid("tick.stepId", "This step ticks itself once what it asks for exists.").into());
    }
    let id = derived_id(&["onboarding-step-done", sub, &step_id]);
    let before = one(
        db,
        "SELECT done, version::text AS version FROM checklist_progress WHERE sub_account_id = $1 AND account_id = tenancy.account_id() AND id = $2 FOR UPDATE",
        &[Param::from(sub), Param::from(id.as_str())],
    )
    .await?;
    if before.as_ref().and_then(|r| r.bool("done")).unwrap_or(false) == done {
        return Ok(kept(ctx, checklist_out(db, ctx, &list.state).await?));
    }
    let row = one(
        db,
        "INSERT INTO checklist_progress (sub_account_id, account_id, id, step_id, done) VALUES ($1, tenancy.account_id(), $2, $3, $4)
       ON CONFLICT (sub_account_id, account_id, id) DO UPDATE SET done = EXCLUDED.done, version = checklist_progress.version + 1
       RETURNING version::text AS version",
        &[Param::from(sub), Param::from(id.as_str()), Param::from(step_id.as_str()), Param::from(done)],
    )
    .await?;
    let line = |finished: bool| json_object(&json!({ "step": step.get("title"), "skipped": false, "finished": finished }));
    ctx.activity.change(ChangeLine::new(
        PROGRESS_KIND,
        &id,
        before.as_ref().map(|r| line(r.bool("done").unwrap_or(false))),
        Some(line(done)),
        before.as_ref().and_then(|r| r.i64("version")),
        row.and_then(|r| r.i64("version")).unwrap_or(1),
    ));
    checklist_out(db, ctx, &list.state).await
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let sub = ctx.tenant.sub_account_id.clone();
    if let Some(skip) = input.get("skip").and_then(Value::as_bool) {
        let Some(sub) = sub else { return Err(invalid("skip", "Skipping hides the checklist for you in one Sub-account; open it from that Sub-account.").into()) };
        if input.get("on").is_some() || input.get("steps").is_some() {
            return Err(invalid("skip", "Skip the checklist on its own, without changing it.").into());
        }
        let Some(user_id) = acting_user(&ctx.tenant) else { return Err(forbidden("Only a User skips their own checklist.", None).into()) };
        let now = skipped_by(db, &sub, Some(&user_id)).await?;
        if now.as_ref().is_some_and(|n| n.skipped) == skip {
            let list = load_checklist(db, &ctx.tenant.account_id, &session_brand(db, &ctx).await?, false).await?;
            return Ok(kept(&ctx, checklist_out(db, &ctx, &list.state).await?));
        }
        let id = now.as_ref().map(|n| n.id.clone()).unwrap_or_else(|| derived_id(&["onboarding-skip", &sub, &user_id]));
        let row = one(
            db,
            "INSERT INTO checklist_progress (sub_account_id, account_id, id, user_id, skipped) VALUES ($1, tenancy.account_id(), $2, $3, $4)
           ON CONFLICT (sub_account_id, account_id, id) DO UPDATE SET skipped = EXCLUDED.skipped, version = checklist_progress.version + 1
           RETURNING version::text AS version",
            &[Param::from(sub.as_str()), Param::from(id.as_str()), Param::from(user_id.as_str()), Param::from(skip)],
        )
        .await?;
        ctx.activity.change(ChangeLine::new(
            SKIP_KIND,
            &id,
            now.as_ref().map(|n| json_object(&json!({ "userId": user_id, "skipped": n.skipped }))),
            Some(json_object(&json!({ "userId": user_id, "skipped": skip }))),
            now.as_ref().map(|n| n.version),
            row.and_then(|r| r.i64("version")).unwrap_or(1),
        ));
        let list = load_checklist(db, &ctx.tenant.account_id, &session_brand(db, &ctx).await?, false).await?;
        return checklist_out(db, &ctx, &list.state).await;
    }
    if let Some(sub) = sub {
        let Some(tick) = input.get("tick") else { return Err(forbidden("A Brand's checklist is changed by the Account, not from a Sub-account.", None).into()) };
        return tick_step(db, &ctx, &sub, tick).await;
    }
    if input.get("tick").is_some() {
        return Err(invalid("tick", "A step is ticked in one Sub-account; open the checklist from that Sub-account.").into());
    }
    if !may_do(&ctx, db, "clients", RoleAction::ManageSettings).await? {
        return Err(forbidden(format!("Your Role does not allow you to {}, which changing a Brand's checklist needs.", right_in_words("clients", "manage-settings")), None).into());
    }
    let Some(brand_id) = text(&input, "brandId").map(str::to_owned) else { return Err(invalid("brandId", "Name the Brand whose checklist to change.").into()) };
    let before = load_checklist(db, &ctx.tenant.account_id, &brand_id, true).await?;
    let mut steps = before.state.steps.clone();
    if let Some(given) = input.get("steps").and_then(Value::as_array) {
        let mut next_steps = Vec::new();
        for (n, s) in given.iter().enumerate() {
            let title = madops_base::shared::js::trim(s.get("title").and_then(Value::as_str).unwrap_or_default()).to_owned();
            if title.is_empty() {
                return Err(invalid(&format!("steps.{n}.title"), "A step needs a title.").into());
            }
            let step_id = s.get("id").and_then(Value::as_str);
            if let Some(step_id) = step_id {
                if !before.state.steps.iter().any(|x| x.get("id").and_then(Value::as_str) == Some(step_id)) {
                    return Err(invalid(&format!("steps.{n}.id"), "That step is not on this checklist; leave the id out for a new step.").into());
                }
            }
            let id = step_id.map(str::to_owned).unwrap_or_else(|| derived_id(&["onboarding-step", &before.id, &ctx.operation_id.as_deref().map(|id| operation_token(&ctx.tenant, id)).unwrap_or_default(), &n.to_string(), &title]));
            next_steps.push(json!({ "id": id, "title": title, "kind": s.get("kind").and_then(Value::as_str) }));
        }
        steps = next_steps;
    }
    let next = ChecklistState { brand_id: brand_id.clone(), on: input.get("on").and_then(Value::as_bool).unwrap_or(before.state.on), steps };
    let was = before.state.clone();
    if stringify(&was.to_json()) == stringify(&next.to_json()) {
        return Ok(kept(&ctx, checklist_out(db, &ctx, &was).await?));
    }
    let version = write_checklist(db, &before.id, &next).await?;
    let mut line = ChangeLine::new(
        CHECKLIST_KIND,
        &before.id,
        before.stored.then(|| json_object(&was.to_json())),
        Some(json_object(&next.to_json())),
        before.stored.then_some(before.version),
        version,
    );
    line.sub_account = LinePlace::Account;
    ctx.activity.change(line);
    checklist_out(db, &ctx, &next).await
}

fn update_tool() -> Tool {
    account_tool(Tool {
        name: "onboarding-checklists.update",
        title: "Change a Brand's onboarding checklist",
        description: "At Account scope, changes a Brand's checklist (needs manage-settings in Sub-accounts): on or off, and its steps in order (a step without id is new). From a Sub-account session, skip hides the whole checklist for the caller only, and tick marks one step done or not done for everyone there (needs edit in Sub-accounts). Only a step without a kind is ticked; a step with a kind ticks itself once what it asks for exists. Every module stays usable.",
        input: z::object([
            ("brandId", id().optional()),
            ("on", z::boolean().optional()),
            ("steps", z::array(z::object([("id", id().optional()), ("title", z::string()), ("kind", z::string().optional())])).optional()),
            ("skip", z::boolean().optional()),
            ("tick", z::object([("stepId", id()), ("done", z::boolean())]).optional()),
        ]),
        output: checklist(),
        scope: ToolScope::Either,
        principals: PRINCIPALS.to_vec(),
        tables: vec!["onboarding_checklists", "checklist_progress"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::View),
        examples: vec![json!({ "skip": true }), json!({ "skip": false }), json!({ "tick": { "stepId": EXAMPLE_ID, "done": true } }), json!({ "brandId": EXAMPLE_ID, "on": false })],
        handler: handler(update),
        ..defaults()
    })
}

pub fn tools() -> Vec<Tool> {
    vec![home_tool(), get_tool(), update_tool()]
}

pub fn register(module: Module) -> Module {
    module.keyed::<dyn RecordUndoTarget>(CHECKLIST_KIND, Arc::new(ChecklistUndo)).keyed::<dyn RecordUndoTarget>(SKIP_KIND, Arc::new(SkipUndo))
}

pub fn provide(_platform: &Platform) {
    register_kind_hooks(SKIP_KIND, KindHooks { private: true, ..KindHooks::default() }, "");
}
