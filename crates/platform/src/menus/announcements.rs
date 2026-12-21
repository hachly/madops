// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::context::{Ctx, kept};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::permission::RoleRef;
use madops_base::record::util::lock_key;
use madops_base::record::{db_of, forbidden, invalid, not_found, rows};
use madops_base::roles::find_role;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::store::{FindOptions, NewObject, PlatformObject, create, find, list, save, save_as};
use crate::util::{EXAMPLE_ID, PEOPLE, defaults, derived_id, id, instant, is_https, platform_tool, require_user, role_here};

pub const ANNOUNCEMENT: &str = "announcement";
pub const ANNOUNCEMENT_DISMISSALS: &str = "announcement-dismissals";

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

fn priority() -> z::Schema {
    z::enumeration(&["critical", "warning", "general"])
}

fn frequency() -> z::Schema {
    z::enumeration(&["once", "daily", "always"])
}

fn body() -> z::Schema {
    z::string().trim().min(1).max(150)
}

fn role_ref() -> z::Schema {
    z::union(vec![z::object([("builtIn", z::enumeration(&["owner", "admin", "user"]))]), z::object([("roleId", id())])])
}

fn button_in() -> z::Schema {
    z::object([("text", z::string().trim().min(1).max(30)), ("link", z::string().trim().min(1).max(2000))])
}

fn button_out() -> z::Schema {
    z::object([("text", z::string()), ("link", z::string()), ("opens", z::enumeration(&["inside", "outside"]))])
}

fn audience_shape() -> z::Schema {
    z::object([
        ("accountStaff", z::boolean()),
        ("subAccountUsers", z::boolean()),
        ("subAccountIds", z::array(id()).min(1).max(1000).nullable()),
        ("roles", z::array(role_ref()).min(1).max(50).nullable()),
    ])
}

fn audience_out() -> z::Schema {
    audience_shape().extend([("subAccountIds", z::array(id()).nullable())])
}

fn announcement() -> z::Schema {
    z::object([
        ("id", id()),
        ("body", z::string()),
        ("priority", priority()),
        ("button", button_out().nullable()),
        ("audience", audience_out()),
        ("subAccountsOutOfReach", z::number().int()),
        ("startAt", z::string().nullable()),
        ("endAt", z::string().nullable()),
        ("frequency", frequency()),
        ("status", z::enumeration(&["draft", "published"])),
        ("state", z::enumeration(&["draft", "scheduled", "live", "ended"])),
        ("publishedAt", z::string().nullable()),
        ("createdAt", z::string()),
        ("updatedAt", z::string()),
        ("version", z::number().int()),
    ])
}

fn banner() -> z::Schema {
    z::object([("id", id()), ("body", z::string()), ("priority", priority()), ("button", button_out().nullable()), ("frequency", frequency())])
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn parsed(value: &Value, key: &str) -> Option<i64> {
    text(value, key).and_then(date_parse)
}

fn state_of(data: &Value, now: i64) -> &'static str {
    if text(data, "status") == Some("draft") {
        return "draft";
    }
    if !data.get("endAt").is_none_or(Value::is_null) && parsed(data, "endAt").is_some_and(|end| end <= now) {
        return "ended";
    }
    if !data.get("startAt").is_none_or(Value::is_null) && parsed(data, "startAt").is_some_and(|start| start > now) {
        return "scheduled";
    }
    "live"
}

fn named_ids(audience: Option<&Value>) -> Vec<String> {
    audience.and_then(|a| a.get("subAccountIds")).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

enum Sight {
    All,
    Only(HashSet<String>),
}

impl Sight {
    fn sees(&self, id: &str) -> bool {
        match self {
            Self::All => true,
            Self::Only(seen) => seen.contains(id),
        }
    }
}

async fn existing(ctx: &Ctx, ids: &[String]) -> Result<HashSet<String>, Error> {
    let found = rows(db_of(ctx)?, "SELECT id FROM sub_accounts WHERE account_id = tenancy.account_id() AND id = ANY($1::uuid[])", &[Param::array(ids)]).await?;
    Ok(found.iter().map(|r| r.string("id")).collect())
}

async fn sight_of(ctx: &Ctx, objects: &[&PlatformObject]) -> Result<Sight, Error> {
    let mut named: Vec<String> = Vec::new();
    for o in objects {
        for id in named_ids(o.get("audience")) {
            if !named.contains(&id) {
                named.push(id);
            }
        }
    }
    if named.is_empty() || crate::access::reaches_whole_account(ctx).await? {
        return Ok(Sight::All);
    }
    Ok(Sight::Only(existing(ctx, &named).await?))
}

fn out(o: &PlatformObject, now: i64, seen: &Sight) -> Value {
    let data = &o.data;
    let field = |key: &str| data.get(key).cloned().unwrap_or(Value::Null);
    let mut audience = match data.get("audience") {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    let named = named_ids(data.get("audience"));
    let shown = match audience.get("subAccountIds") {
        None | Some(Value::Null) => Value::Null,
        Some(_) => Value::Array(named.iter().filter(|id| seen.sees(id)).map(|id| json!(id)).collect()),
    };
    audience.insert("subAccountIds".into(), shown);
    json!({
        "id": o.id,
        "body": field("body"),
        "priority": field("priority"),
        "button": field("button"),
        "audience": audience,
        "subAccountsOutOfReach": named.iter().filter(|id| !seen.sees(id)).count(),
        "startAt": field("startAt"),
        "endAt": field("endAt"),
        "frequency": field("frequency"),
        "status": field("status"),
        "state": state_of(data, now),
        "publishedAt": field("publishedAt"),
        "createdAt": o.created_at,
        "updatedAt": o.updated_at,
        "version": o.version,
    })
}

pub async fn announcement_logged_as(ctx: Ctx, snapshot: Value) -> Result<Value, Error> {
    let Some(audience) = snapshot.get("audience").filter(|a| a.is_object()) else { return Ok(snapshot) };
    let Some(ids) = audience.get("subAccountIds").and_then(Value::as_array) else { return Ok(snapshot) };
    if ids.is_empty() || crate::access::reaches_whole_account(&ctx).await? {
        return Ok(snapshot);
    }
    let named: Vec<String> = ids.iter().filter_map(Value::as_str).map(str::to_owned).collect();
    let reached = existing(&ctx, &named).await?;
    let mut audience = audience.as_object().cloned().unwrap_or_default();
    audience.insert("subAccountIds".into(), Value::Array(named.iter().filter(|id| reached.contains(*id)).map(|id| json!(id)).collect()));
    let mut whole = snapshot.as_object().cloned().unwrap_or_default();
    whole.insert("audience".into(), Value::Object(audience));
    Ok(Value::Object(whole))
}

async fn shown_as(ctx: &Ctx, o: &PlatformObject, now: i64) -> Result<Value, Error> {
    let seen = sight_of(ctx, &[o]).await?;
    Ok(out(o, now, &seen))
}

fn require_account(ctx: &Ctx) -> Result<(), Error> {
    if ctx.tenant.sub_account_id.is_some() {
        return Err(forbidden("Announcements are the Account's: manage them from the agency view.", None).into());
    }
    Ok(())
}

async fn live_announcement(ctx: &Ctx, id: &str, lock: bool) -> Result<PlatformObject, Error> {
    match find(db_of(ctx)?, ANNOUNCEMENT, id, FindOptions { lock, ..FindOptions::default() }).await? {
        Some(found) if found.sub_account_id.is_none() => Ok(found),
        _ => Err(not_found().into()),
    }
}

fn names_someone(link: &str) -> bool {
    let Some(colon) = link.find(':') else { return false };
    let rest = link[colon + 1..].trim_start_matches(['/', '\\']);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let Some(at) = authority.rfind('@') else { return false };
    let userinfo = &authority[..at];
    !userinfo.is_empty() && userinfo != ":"
}

fn button_of(input: &Value, path: &str) -> Result<Value, Error> {
    let button_text = text(input, "text").unwrap_or("");
    let link = text(input, "link").unwrap_or("");
    let control = link.chars().any(|ch| (ch as u32) < 0x20 || ch as u32 == 0x7f);
    let spaced = link.chars().any(|ch| madops_base::shared::js::is_space(ch) || ch == '\\');
    if control || spaced {
        return Err(invalid(format!("{path}.link"), "A link holds no spaces or backslashes.").into());
    }
    if link.starts_with('/') {
        if link.starts_with("//") {
            return Err(invalid(format!("{path}.link"), "An address in the app starts with a single /, such as /contacts.").into());
        }
        return Ok(json!({ "text": button_text, "link": link, "opens": "inside" }));
    }
    if !is_https(link) {
        return Err(invalid(format!("{path}.link"), "An outside link starts with https://; an address in the app starts with /.").into());
    }
    if names_someone(link) {
        return Err(invalid(format!("{path}.link"), "An outside link holds no name or password.").into());
    }
    Ok(json!({ "text": button_text, "link": link, "opens": "outside" }))
}

async fn reached_live(ctx: &Ctx, ids: &[String]) -> Result<HashSet<String>, Error> {
    let found = rows(
        db_of(ctx)?,
        "SELECT id FROM sub_accounts WHERE account_id = tenancy.account_id() AND id = ANY($1::uuid[]) AND tenancy.sub_account_live(account_id, id)",
        &[Param::array(ids)],
    )
    .await?;
    Ok(found.iter().map(|r| r.string("id")).collect())
}

async fn refuse_beyond_reach(ctx: &Ctx, audience: &Value) -> Result<(), Error> {
    if audience.get("subAccountUsers") != Some(&Value::Bool(true)) {
        return Ok(());
    }
    if crate::access::reaches_whole_account(ctx).await? {
        return Ok(());
    }
    if audience.get("subAccountIds").is_none_or(Value::is_null) {
        return Err(forbidden("You reach only some Sub-accounts, so an announcement of yours names the Sub-accounts it shows in.", None).into());
    }
    let ids = named_ids(Some(audience));
    let found = rows(db_of(ctx)?, "SELECT id FROM sub_accounts WHERE account_id = tenancy.account_id() AND id = ANY($1::uuid[])", &[Param::array(&ids)]).await?;
    let distinct: HashSet<&String> = ids.iter().collect();
    if found.len() != distinct.len() {
        return Err(forbidden("This announcement shows in Sub-accounts you do not reach.", None).into());
    }
    Ok(())
}

async fn audience_of(ctx: &Ctx, asked: &Value) -> Result<Value, Error> {
    let staff = asked.get("accountStaff") == Some(&Value::Bool(true));
    let users = asked.get("subAccountUsers") == Some(&Value::Bool(true));
    if !staff && !users {
        return Err(invalid("audience", "Show it to the Account staff, to Sub-account Users, or both.").into());
    }
    let named = !asked.get("subAccountIds").is_none_or(Value::is_null);
    if !users && named {
        return Err(invalid("audience.subAccountIds", "Choose Sub-accounts only for an announcement shown to Sub-account Users.").into());
    }
    let sub_account_ids = if named {
        let given = named_ids(Some(asked));
        let mut unique: Vec<String> = Vec::new();
        for id in &given {
            if !unique.contains(id) {
                unique.push(id.clone());
            }
        }
        let ours = reached_live(ctx, &unique).await?;
        if let Some(missing) = given.iter().position(|id| !ours.contains(id)) {
            return Err(invalid(format!("audience.subAccountIds.{missing}"), "That is not a Sub-account of this Account you reach.").into());
        }
        json!(unique)
    } else {
        Value::Null
    };
    let roles = match asked.get("roles").and_then(Value::as_array) {
        None => Value::Null,
        Some(given) => {
            let mut kept_refs: Vec<Value> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();
            for (n, reference) in given.iter().enumerate() {
                let key = match text(reference, "builtIn") {
                    Some(built_in) => format!("built-in:{built_in}"),
                    None => text(reference, "roleId").unwrap_or("").to_owned(),
                };
                if !seen.insert(key) {
                    continue;
                }
                if let Some(role_id) = text(reference, "roleId") {
                    let role = find_role(db_of(ctx)?, &RoleRef::RoleId(role_id.to_owned())).await?;
                    if role.is_none_or(|r| r.deleted) {
                        return Err(invalid(format!("audience.roles.{n}"), "That Role does not exist here.").into());
                    }
                }
                kept_refs.push(reference.clone());
            }
            Value::Array(kept_refs)
        }
    };
    let audience = json!({ "accountStaff": staff, "subAccountUsers": users, "subAccountIds": sub_account_ids, "roles": roles });
    refuse_beyond_reach(ctx, &audience).await?;
    Ok(audience)
}

fn refuse_schedule(data: &Value, now: i64, end_checked: bool) -> Result<(), Error> {
    let start_set = !data.get("startAt").is_none_or(Value::is_null);
    let end_set = !data.get("endAt").is_none_or(Value::is_null);
    if start_set && end_set {
        if let (Some(end), Some(start)) = (parsed(data, "endAt"), parsed(data, "startAt")) {
            if end <= start {
                return Err(invalid("endAt", "The end must come after the start.").into());
            }
        }
    }
    if end_checked && text(data, "status") == Some("published") && end_set && parsed(data, "endAt").is_some_and(|end| end <= now) {
        return Err(invalid("endAt", "The end time has passed: choose a later one, or none.").into());
    }
    Ok(())
}

fn iso(value: Option<&Value>) -> Result<Value, Error> {
    match value.and_then(Value::as_str) {
        None => Ok(Value::Null),
        Some(text) => match date_parse(text) {
            Some(ms) => Ok(json!(iso_ms(ms))),
            None => Err(Error::other("RangeError: Invalid time value")),
        },
    }
}

fn dismissals_id(account_id: &str, user_id: &str) -> String {
    derived_id(&[ANNOUNCEMENT_DISMISSALS, account_id, user_id])
}

async fn dismissals_of(ctx: &Ctx, user_id: &str, lock: bool) -> Result<Option<PlatformObject>, Error> {
    find(db_of(ctx)?, ANNOUNCEMENT_DISMISSALS, &dismissals_id(&ctx.tenant.account_id, user_id), FindOptions { lock, deleted: true, account_id: None }).await
}

async fn showing_to(ctx: &Ctx, now: i64) -> Result<Vec<PlatformObject>, Error> {
    let here = ctx.tenant.sub_account_id.clone();
    let Some(role) = role_here(ctx).await? else { return Ok(Vec::new()) };
    let published = list(db_of(ctx)?, ANNOUNCEMENT, "o.sub_account_id IS NULL AND o.data->>'status' = 'published'", &[]).await?;
    Ok(published
        .into_iter()
        .filter(|a| {
            if state_of(&a.data, now) != "live" {
                return false;
            }
            let audience = a.get("audience").cloned().unwrap_or(Value::Null);
            let staff = audience.get("accountStaff") == Some(&Value::Bool(true));
            let users = audience.get("subAccountUsers") == Some(&Value::Bool(true));
            let named = !audience.get("subAccountIds").is_none_or(Value::is_null);
            let out = match &here {
                None => !staff,
                Some(here) => !users || (named && !named_ids(Some(&audience)).contains(here)),
            };
            if out {
                return false;
            }
            let Some(roles) = audience.get("roles").and_then(Value::as_array) else { return true };
            roles.iter().any(|reference| match text(reference, "builtIn") {
                Some(built_in) => role.built_in.map(|b| b.as_str()) == Some(built_in),
                None => role.id.as_deref().is_some_and(|id| Some(id) == text(reference, "roleId")),
            })
        })
        .collect())
}

fn hidden(frequency: &str, dismissed_at: Option<&str>, now: i64) -> bool {
    let Some(dismissed_at) = dismissed_at else { return false };
    match frequency {
        "once" => true,
        "daily" => date_parse(dismissed_at).is_some_and(|at| now < at + DAY_MS),
        _ => false,
    }
}

fn priority_order(priority: Option<&str>) -> i64 {
    match priority {
        Some("critical") => 0,
        Some("warning") => 1,
        _ => 2,
    }
}

async fn list_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let now = ctx.now();
    let needle = text(&input, "search").map(str::to_lowercase).unwrap_or_default();
    let wanted = text(&input, "priority");
    let all = list(db_of(&ctx)?, ANNOUNCEMENT, "o.sub_account_id IS NULL", &[]).await?;
    let shown: Vec<&PlatformObject> = all
        .iter()
        .filter(|a| (wanted.is_none() || a.text("priority") == wanted) && (needle.is_empty() || a.text("body").unwrap_or("").to_lowercase().contains(&needle)))
        .collect();
    let seen = sight_of(&ctx, &shown).await?;
    let announcements: Vec<Value> = shown.iter().rev().map(|a| out(a, now, &seen)).collect();
    Ok(json!({ "announcements": announcements }))
}

async fn get_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = live_announcement(&ctx, text(&input, "id").unwrap_or(""), false).await?;
    shown_as(&ctx, &found, ctx.now()).await
}

async fn create_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_account(&ctx)?;
    let now = ctx.now();
    let publish = input.get("publish") == Some(&Value::Bool(true));
    let button = match input.get("button") {
        None | Some(Value::Null) => Value::Null,
        Some(given) => button_of(given, "button")?,
    };
    let audience = audience_of(&ctx, input.get("audience").unwrap_or(&Value::Null)).await?;
    let data = json!({
        "body": input.get("body").cloned().unwrap_or(Value::Null),
        "priority": input.get("priority").cloned().unwrap_or(Value::Null),
        "button": button,
        "audience": audience,
        "startAt": iso(input.get("startAt"))?,
        "endAt": iso(input.get("endAt"))?,
        "frequency": input.get("frequency").cloned().unwrap_or(Value::Null),
        "status": if publish { "published" } else { "draft" },
        "publishedAt": if publish { json!(iso_ms(now)) } else { Value::Null },
    });
    refuse_schedule(&data, now, true)?;
    let made = create(&ctx, NewObject::new(ANNOUNCEMENT, data).account()).await?;
    shown_as(&ctx, &made, now).await
}

async fn update_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_account(&ctx)?;
    let now = ctx.now();
    let found = live_announcement(&ctx, text(&input, "id").unwrap_or(""), true).await?;
    refuse_beyond_reach(&ctx, found.get("audience").unwrap_or(&Value::Null)).await?;
    let mut data = found.data_map();
    let keep_or = |key: &str, data: &mut Map<String, Value>| {
        if let Some(given) = input.get(key) {
            data.insert(key.into(), given.clone());
        }
    };
    keep_or("body", &mut data);
    keep_or("priority", &mut data);
    match input.get("button") {
        None => {}
        Some(Value::Null) => {
            data.insert("button".into(), Value::Null);
        }
        Some(given) => {
            data.insert("button".into(), button_of(given, "button")?);
        }
    }
    if let Some(asked) = input.get("audience") {
        data.insert("audience".into(), audience_of(&ctx, asked).await?);
    }
    if input.get("startAt").is_some() {
        data.insert("startAt".into(), iso(input.get("startAt"))?);
    }
    if input.get("endAt").is_some() {
        data.insert("endAt".into(), iso(input.get("endAt"))?);
    }
    keep_or("frequency", &mut data);
    let data = Value::Object(data);
    let end_changed = data.get("endAt") != found.get("endAt").or(Some(&Value::Null));
    refuse_schedule(&data, now, end_changed)?;
    let saved = save(&ctx, &found, data).await?;
    let shown = shown_as(&ctx, &saved, now).await?;
    Ok(if saved.version == found.version { kept(&ctx, shown) } else { shown })
}

async fn publish_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_account(&ctx)?;
    let now = ctx.now();
    let found = live_announcement(&ctx, text(&input, "id").unwrap_or(""), true).await?;
    refuse_beyond_reach(&ctx, found.get("audience").unwrap_or(&Value::Null)).await?;
    if found.text("status") == Some("published") {
        let shown = shown_as(&ctx, &found, now).await?;
        return Ok(kept(&ctx, shown));
    }
    let mut data = found.data_map();
    data.insert("status".into(), json!("published"));
    data.insert("publishedAt".into(), json!(iso_ms(now)));
    let data = Value::Object(data);
    refuse_schedule(&data, now, true)?;
    let saved = save(&ctx, &found, data).await?;
    shown_as(&ctx, &saved, now).await
}

async fn unpublish_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_account(&ctx)?;
    let now = ctx.now();
    let found = live_announcement(&ctx, text(&input, "id").unwrap_or(""), true).await?;
    refuse_beyond_reach(&ctx, found.get("audience").unwrap_or(&Value::Null)).await?;
    if found.text("status") == Some("draft") {
        let shown = shown_as(&ctx, &found, now).await?;
        return Ok(kept(&ctx, shown));
    }
    let mut data = found.data_map();
    data.insert("status".into(), json!("draft"));
    let saved = save(&ctx, &found, Value::Object(data)).await?;
    shown_as(&ctx, &saved, now).await
}

async fn delete_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_account(&ctx)?;
    let found = live_announcement(&ctx, text(&input, "id").unwrap_or(""), true).await?;
    refuse_beyond_reach(&ctx, found.get("audience").unwrap_or(&Value::Null)).await?;
    let saved = save_as(&ctx, &found, found.data.clone(), Some(true)).await?;
    shown_as(&ctx, &saved, ctx.now()).await
}

async fn feed_handler(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    let now = ctx.now();
    let showing = showing_to(&ctx, now).await?;
    let found = dismissals_of(&ctx, &me, false).await?;
    let dismissed = found.as_ref().and_then(|f| f.get("dismissed")).cloned().unwrap_or_else(|| json!({}));
    let mut banners: Vec<&PlatformObject> = showing
        .iter()
        .filter(|a| !hidden(a.text("frequency").unwrap_or(""), dismissed.get(&a.id).and_then(Value::as_str), now))
        .collect();
    banners.sort_by(|a, b| {
        priority_order(a.text("priority")).cmp(&priority_order(b.text("priority"))).then_with(|| b.created_at.cmp(&a.created_at))
    });
    let announcements: Vec<Value> = banners
        .iter()
        .map(|a| {
            let field = |key: &str| a.get(key).cloned().unwrap_or(Value::Null);
            json!({ "id": a.id, "body": field("body"), "priority": field("priority"), "button": field("button"), "frequency": field("frequency") })
        })
        .collect();
    Ok(json!({ "announcements": announcements }))
}

async fn dismiss_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let me = require_user(&ctx.tenant)?;
    let now = ctx.now();
    let id = text(&input, "id").unwrap_or("").to_owned();
    let showing = showing_to(&ctx, now).await?;
    let Some(announcement) = showing.iter().find(|a| a.id == id) else { return Err(not_found().into()) };
    let frequency = announcement.text("frequency").unwrap_or("").to_owned();
    if frequency == "always" {
        return Ok(kept(&ctx, json!({ "id": id, "again": "next-page", "againAt": null })));
    }
    lock_key(db_of(&ctx)?, &[ANNOUNCEMENT_DISMISSALS, &ctx.tenant.account_id, &me]).await?;
    let found = dismissals_of(&ctx, &me, true).await?;
    let was = match found.as_ref().filter(|f| f.deleted_at.is_none()).and_then(|f| f.get("dismissed")) {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    let answer = |at: &str| {
        if frequency == "once" {
            json!({ "id": id, "again": "never", "againAt": null })
        } else {
            let again = date_parse(at).map(|ms| json!(iso_ms(ms + DAY_MS))).unwrap_or(Value::Null);
            json!({ "id": id, "again": "next-day", "againAt": again })
        }
    };
    if let Some(before) = was.get(&id).and_then(Value::as_str) {
        if hidden(&frequency, Some(before), now) {
            let out = answer(before);
            return Ok(kept(&ctx, out));
        }
    }
    let at = iso_ms(now);
    let mut dismissed = was;
    dismissed.insert(id.clone(), json!(at));
    match found {
        None => {
            let made = NewObject::new(ANNOUNCEMENT_DISMISSALS, json!({ "dismissed": dismissed })).with_id(dismissals_id(&ctx.tenant.account_id, &me)).account().of_user(me);
            create(&ctx, made).await?;
        }
        Some(found) => {
            save_as(&ctx, &found, json!({ "dismissed": dismissed }), Some(false)).await?;
        }
    }
    Ok(answer(&at))
}

pub fn tools() -> Vec<Tool> {
    let manage = Permission { module: "settings", action: RoleAction::ManageSettings };
    let view = Permission { module: "settings", action: RoleAction::View };
    vec![
        platform_tool(Tool {
            name: "announcements.list",
            for_agencies: true,
            title: "List announcements",
            description: "The Account's announcements, the banners it shows inside the app to its staff and its Sub-accounts' Users, newest first: each one's text, priority, button, audience, schedule, frequency, whether it is published, and where it stands now (draft, scheduled, live, ended). Filter by priority or text.",
            input: madops_base::kit::list_query::with_query(z::object([("priority", priority().optional()), ("search", z::string().trim().max(150).optional())]), "search"),
            output: z::object([("announcements", z::array(announcement()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            scope: ToolScope::Account,
            permission: view,
            examples: vec![json!({}), json!({ "priority": "critical" }), json!({ "search": "maintenance" })],
            handler: madops_base::kit::list_query::query_as("search", handler(list_handler)),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "announcements.get",
            for_agencies: true,
            title: "Read an announcement",
            description: "One of the Account's announcements by id: its text, priority, button, audience, schedule, frequency, status and where it stands now.",
            input: z::object([("id", id())]),
            output: announcement(),
            tables: vec![],
            action_class: ActionClass::Read,
            scope: ToolScope::Account,
            permission: view,
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(get_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "announcements.create",
            for_agencies: true,
            title: "Add an announcement",
            description: "Adds a banner shown at the top of the app: plain text of at most 150 characters, a priority (critical, warning or general), an optional button (text and a link: an address in the app starting with /, or an https address opened in a new tab), an audience (the Account's staff, Sub-account Users, or both; optionally only chosen Sub-accounts and Roles), a schedule (startAt, endAt: null for as soon as published, and never) and a frequency after someone dismisses it (once: never again; daily: again a day later; always: again on their next page). It stays a draft until published (publish: true, or announcements.publish).",
            input: z::object([
                ("body", body()),
                ("priority", priority().default(json!("general"))),
                ("button", button_in().nullable().default(Value::Null)),
                ("audience", audience_shape()),
                ("startAt", instant().nullable().default(Value::Null)),
                ("endAt", instant().nullable().default(Value::Null)),
                ("frequency", frequency().default(json!("once"))),
                ("publish", z::boolean().default(json!(false))),
            ]),
            output: announcement(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            scope: ToolScope::Account,
            permission: manage,
            examples: vec![
                json!({
                    "body": "Scheduled maintenance on Sunday from 02:00 to 03:00 UTC.",
                    "priority": "warning",
                    "button": { "text": "Read more", "link": "https://status.example.com" },
                    "audience": { "accountStaff": true, "subAccountUsers": true, "subAccountIds": null, "roles": null },
                    "frequency": "daily",
                    "publish": true,
                }),
                json!({ "body": "New: send invoices from Conversations.", "audience": { "accountStaff": false, "subAccountUsers": true, "subAccountIds": null, "roles": [{ "builtIn": "admin" }] } }),
            ],
            handler: handler(create_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "announcements.update",
            for_agencies: true,
            title: "Change an announcement",
            description: "Changes an announcement's text, priority, button (null: none), audience, schedule or frequency, published or not. A live one shows the change on its readers' next page; whoever the new audience leaves out stops seeing it. Those who dismissed it stay dismissed.",
            input: z::object([
                ("id", id()),
                ("body", body().optional()),
                ("priority", priority().optional()),
                ("button", button_in().nullable().optional()),
                ("audience", audience_shape().optional()),
                ("startAt", instant().nullable().optional()),
                ("endAt", instant().nullable().optional()),
                ("frequency", frequency().optional()),
            ]),
            output: announcement(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            scope: ToolScope::Account,
            permission: manage,
            examples: vec![
                json!({ "id": EXAMPLE_ID, "body": "Scheduled maintenance moved to Monday 02:00 UTC.", "priority": "critical" }),
                json!({ "id": EXAMPLE_ID, "button": null, "endAt": null }),
            ],
            handler: handler(update_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "announcements.publish",
            for_agencies: true,
            title: "Publish an announcement",
            description: "Publishes a draft announcement: it shows to its audience from its start (at once when it has none) until its end. Refused when its end has passed.",
            input: z::object([("id", id())]),
            output: announcement(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            scope: ToolScope::Account,
            permission: manage,
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(publish_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "announcements.unpublish",
            for_agencies: true,
            title: "Unpublish an announcement",
            description: "Makes a published announcement a draft again: it stops showing at once, and shows again when published.",
            input: z::object([("id", id())]),
            output: announcement(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            scope: ToolScope::Account,
            permission: manage,
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(unpublish_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "announcements.delete",
            for_agencies: true,
            title: "Delete an announcement",
            description: "Deletes an announcement: it stops showing at once. Undo brings it back as it was, published or not.",
            input: z::object([("id", id())]),
            output: announcement(),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            scope: ToolScope::Account,
            permission: manage,
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(delete_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "announcements.feed",
            title: "Read your announcements",
            description: "The announcements showing to you where you are now (the Account's view, or this Sub-account), most urgent first: each one's text, priority, button and frequency. Those you dismissed stay away as their frequency says (once: for good; daily: for a day; always: until your next page).",
            input: z::object([]),
            output: z::object([("announcements", z::array(banner()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            principals: PEOPLE.to_vec(),
            permission: view,
            caller_own: true,
            examples: vec![json!({})],
            handler: handler(feed_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "announcements.dismiss",
            title: "Dismiss an announcement",
            description: "Dismisses an announcement showing to you, for you alone: one shown once never shows to you again, a daily one shows again a day later, and one shown always shows again on your next page (nothing is kept for it). Only one showing to you where you are can be dismissed.",
            input: z::object([("id", id())]),
            output: z::object([("id", id()), ("again", z::enumeration(&["never", "next-day", "next-page"])), ("againAt", z::string().nullable())]),
            tables: vec!["platform_objects"],
            action_class: ActionClass::Reversible,
            principals: PEOPLE.to_vec(),
            permission: view,
            caller_own: true,
            account_shared: vec!["id"],
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(dismiss_handler),
            ..defaults()
        }),
    ]
}
