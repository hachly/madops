// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::runtime::operations::operation_token;
use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::js::{date_parse, node_base64};
use madops_base::front::start::host_of;
use madops_base::json::{JsonObject, iso_ms, stringify};
use madops_base::kit::{NewPublicToken, add_public_token};
use madops_base::record::access::user_in_sub_account;
use madops_base::record::attachments::{CreatedBy, OwnedFile, add_owned_file};
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, phone_country};
use madops_base::seams::declared::{Done, OrRefused};
use madops_base::seams::declared::phone::{Ability, BuyOptions, NumberQuery, NumberType, OfferedNumber, OpenedAccount};
use madops_base::seams::declared::records::FilePlace;
use madops_base::shared::js::to_lower;
use madops_base::shared::phone::display_phone;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CostEstimate, GuidePrice, Permission, PublicToken, ReserveRequest, RoleAction, Spends, TakesAway, Tool, ToolScope, UndoRule, VisitorEntry, handler};
use madops_base::visit_source::source_of;
use madops_base::z;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::calls::SOURCE;
use crate::common::{Deps, Here, SETTINGS, ask_of, charge, configuration, event, guide_with, guided_at, here, invalid, js_number_value, kept_price, month_of, not_found, now_iso, phone_tool, playable_type, priced_by, release_held};
use crate::numbers::{AGENT_GET, CONNECT_NUMBER, DISCONNECT_NUMBER, NUMBER, add_number, check_answering, check_target, default_recording, default_routing, kind_of, number_of, numbers_of, release_at_carrier, release_number, steps_of, with_first};
use crate::places::search_problem;
use crate::prices::month_item;
use crate::schemas;
use crate::store::{InsertOptions, LoadOptions, Matching, Obj, SaveOptions, Where, by_key, insert, keep_answering, list, list_where, load, newest_page, outside_carrier, same, save};
use crate::tools::numbers::{carrier_account_of, keep_apart, keep_carrier_account};
use madops_base::json::str_in as s;
use madops_base::json::string_of as text;
use crate::common::kept_ok as kept;

const REPORTING_SETTINGS: Permission = Permission { module: "reporting", action: RoleAction::ManageSettings };
const PHONE_VIEW: Permission = Permission { module: "phone", action: RoleAction::View };
const REPORTING_VIEW: Permission = Permission { module: "reporting", action: RoleAction::View };

pub const POOL_TOKEN: &str = "phone.pool";
pub const POOL_HOLD_MS: i64 = 30 * 60_000;

pub async fn menu_recording(deps: &Deps, ctx: &Ctx, ivr_id: &str, audio: Option<&Value>) -> Result<Option<String>, Error> {
    let (Some(audio), Some(files), Some(links)) = (audio.filter(|a| !a.is_null()), deps.file_put(), deps.links()) else { return Ok(None) };
    let Here { db, place, .. } = here(ctx)?;
    let bytes = node_base64(audio.get("contentBase64").and_then(Value::as_str).unwrap_or(""));
    let stated = || match to_lower(audio.get("contentType").and_then(Value::as_str).unwrap_or("")).as_str() {
        "audio/mpeg" | "audio/mp3" => Some("audio/mpeg"),
        "audio/wav" | "audio/x-wav" | "audio/wave" => Some("audio/wav"),
        _ => None,
    };
    let Some(content_type) = playable_type(&bytes).or_else(stated).filter(|_| !bytes.is_empty()) else { return Ok(None) };
    let mp3 = content_type == "audio/mpeg";
    let digest = Sha256::digest(&bytes);
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    let name = format!("greeting-{hex}.{}", if mp3 { "mp3" } else { "wav" });
    let find = || async {
        let rows = db
            .query(
                "SELECT id FROM owned_files WHERE account_id=$1 AND sub_account_id=$2 AND owner_kind='phone-menu-greeting' AND owner_id=$3 AND name=$4 AND deleted_at IS NULL",
                madops_base::params![place.account_id.as_str(), place.sub_account_id.as_str(), ivr_id, name.as_str()],
            )
            .await?;
        Ok::<Option<String>, Error>(rows.first().and_then(|r| r.str("id")))
    };
    let mut file = find().await?;
    if file.is_none() {
        let lock = [place.account_id.as_str(), place.sub_account_id.as_str(), ivr_id, name.as_str()].join("/");
        db.query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))", madops_base::params![lock.as_str()]).await?;
        file = match find().await? {
            Some(found) => Some(found),
            None => {
                let principal = &ctx.tenant.principal;
                let stored = add_owned_file(
                    db,
                    &place,
                    files.as_ref(),
                    OwnedFile {
                        owner_kind: "phone-menu-greeting",
                        owner_id: ivr_id,
                        name: &name,
                        content_type,
                        content: &bytes,
                        created_by: CreatedBy { kind: principal.kind.as_str().to_owned(), id: principal.id.clone() },
                    },
                )
                .await?;
                Some(stored.id)
            }
        };
    }
    let file_id = file.unwrap_or_default();
    Ok(Some(links.public_url(&FilePlace { account_id: place.account_id.clone(), sub_account_id: place.sub_account_id.clone() }, &file_id).await?))
}

fn default_menu() -> JsonObject {
    let Value::Object(menu) = json!({ "greeting": {}, "options": [], "holdMusic": true, "retries": 2, "noInput": { "kind": "voicemail" }, "hours": null, "outsideHours": null }) else { unreachable!() };
    menu
}

fn is_live(ivr: &Obj) -> bool {
    ivr.get("live").is_some()
}

async fn answering_menu(db: &Db, where_: &Where, number: Option<&Obj>) -> Result<Option<Obj>, Error> {
    for step in number.and_then(|n| n.data.get("routing")).and_then(|r| r.get("ring")).map(steps_of).unwrap_or_default() {
        if let Some(id) = step.get("ivrId").and_then(Value::as_str)
            && let Some(ivr) = load(db, where_, "ivr", id, LoadOptions::default()).await?.filter(is_live)
        {
            return Ok(Some(ivr));
        }
    }
    Ok(None)
}

fn leads_to(menus: &[Obj], from: &Obj, to: &str) -> bool {
    let mut opened = vec![from];
    let mut at = 0;
    while let Some(menu) = opened.get(at).copied() {
        let targets = ["draft", "live"].map(|key| stringify(menu.data.get(key).unwrap_or(&Value::Null))).concat();
        if targets.contains(to) {
            return true;
        }
        let next: Vec<&Obj> = menus.iter().filter(|m| targets.contains(&m.id) && !opened.iter().any(|o| o.id == m.id)).collect();
        opened.extend(next);
        at += 1;
    }
    false
}

async fn go_live(ctx: &Ctx, db: &Db, where_: &Where, ivr: &Obj, data: JsonObject) -> Result<Value, Error> {
    let changed = !same(&Value::Object(data.clone()), &Value::Object(ivr.data.clone()));
    if changed {
        keep_answering(db, s(&data, "numberId").unwrap_or("")).await?;
    }
    let number = load(db, where_, NUMBER, s(&data, "numberId").unwrap_or(""), LoadOptions { lock: true, trash: false }).await?;
    let routing = number.as_ref().and_then(|n| n.get("routing"));
    let routed = ["unanswered", "outsideHours"].iter().any(|key| routing.and_then(|r| r.get(*key)).is_some_and(|target| stringify(target).contains(&ivr.id)));
    let now = answering_menu(db, where_, number.as_ref()).await?;
    let answers = match &now {
        None => !routed,
        Some(now) if now.id == ivr.id => true,
        Some(now) => {
            let menus = list(db, where_, "ivr", false).await?;
            let next = Obj { data: data.clone(), ..ivr.clone() };
            !(routed || leads_to(&menus, now, &ivr.id)) || (leads_to(&menus, &next, &now.id) && ivr.created_at < now.created_at)
        }
    };
    let saved = if changed { save(ctx, db, ivr, &data, SaveOptions::default()).await? } else { ivr.clone() };
    let mut moved = false;
    if answers
        && let Some(number) = &number
        && answering_menu(db, where_, Some(number)).await?.is_none_or(|now| now.id != ivr.id)
    {
        let ring = number.data.get("routing").and_then(|r| r.get("ring")).cloned().unwrap_or(Value::Null);
        let mut first = steps_of(&ring);
        first.pop();
        first.retain(|step| kind_of(step) != "menu");
        first.insert(first.iter().take_while(|step| kind_of(step) == "agent").count(), json!({ "kind": "menu", "ivrId": ivr.id }));
        moved = save_ring(ctx, db, number, &with_first(&ring, first)).await?;
    }
    if !changed && !moved {
        return kept(ctx, ivr_out(db, where_, ivr).await?);
    }
    ivr_out(db, where_, &saved).await
}

async fn save_ring(ctx: &Ctx, db: &Db, number: &Obj, ring: &Value) -> Result<bool, Error> {
    let mut routing = object(number.data.get("routing"));
    if routing.get("ring") == Some(ring) {
        return Ok(false);
    }
    routing.insert("ring".into(), ring.clone());
    let mut data = number.data.clone();
    data.insert("routing".into(), Value::Object(routing));
    save(ctx, db, number, &data, SaveOptions::default()).await?;
    Ok(true)
}

async fn ivr_out(db: &Db, where_: &Where, ivr: &Obj) -> Result<Value, Error> {
    let answers = is_live(ivr) && {
        let number = load(db, where_, NUMBER, s(&ivr.data, "numberId").unwrap_or(""), LoadOptions::default()).await?;
        answering_menu(db, where_, number.as_ref()).await?.is_some_and(|now| now.id == ivr.id)
    };
    let versions: Vec<Value> = ivr
        .data
        .get("versions")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|v| json!({ "version": v.get("version").cloned().unwrap_or(Value::Null), "publishedAt": v.get("publishedAt").cloned().unwrap_or(Value::Null) })).collect())
        .unwrap_or_default();
    Ok(json!({
        "id": ivr.id,
        "numberId": ivr.data.get("numberId").cloned().unwrap_or(Value::Null),
        "name": ivr.data.get("name").cloned().unwrap_or(Value::Null),
        "answers": answers,
        "draft": ivr.data.get("draft").cloned().unwrap_or(Value::Null),
        "live": ivr.data.get("live").cloned().unwrap_or(Value::Null),
        "liveVersion": ivr.data.get("liveVersion").cloned().unwrap_or(Value::Null),
        "versions": versions,
    }))
}

pub struct PoolSource {
    pub pool_id: String,
    pub source: Option<String>,
    pub page: Option<String>,
    pub uncertain: bool,
}

fn number_ids(pool: &Obj) -> Vec<String> {
    pool.data.get("numberIds").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

pub async fn pool_source_of(db: &Db, where_: &Where, number_id: &str) -> Result<Option<PoolSource>, Error> {
    let Some(pool) = list(db, where_, "pool", false).await?.into_iter().find(|p| number_ids(p).iter().any(|n| n == number_id)) else { return Ok(None) };
    let shown = pool.data.get("shown").and_then(|s| s.get(number_id)).filter(|v| !v.is_null()).cloned();
    let pool_id = pool.id.clone();
    Ok(Some(match shown {
        None => PoolSource { pool_id, source: None, page: None, uncertain: true },
        Some(shown) => PoolSource {
            pool_id,
            source: shown.get("source").and_then(Value::as_str).map(str::to_owned),
            page: shown.get("page").and_then(Value::as_str).map(str::to_owned),
            uncertain: shown.get("uncertain").and_then(Value::as_bool) == Some(true),
        },
    }))
}

async fn check_menu(db: &Db, place: &Place, where_: &Where, menu: &JsonObject) -> Result<JsonObject, Error> {
    if let Some(audio) = menu.get("greeting").and_then(|g| g.get("audio")).filter(|a| !a.is_null())
        && playable_type(&node_base64(audio.get("contentBase64").and_then(Value::as_str).unwrap_or(""))).is_none()
    {
        return Err(invalid("menu.greeting.audio", "Give the menu a nonempty MP3 or WAV recording.").into());
    }
    let mut options: Vec<Value> = Vec::new();
    let mut keys: Vec<String> = Vec::new();
    for (i, option) in menu.get("options").and_then(Value::as_array).cloned().unwrap_or_default().iter().enumerate() {
        let key = option.get("key").and_then(Value::as_str).unwrap_or("").to_owned();
        if keys.contains(&key) {
            return Err(invalid(&format!("menu.options.{i}.key"), format!("Option {key} is set twice.")).into());
        }
        keys.push(key.clone());
        let target = option.get("target").cloned().unwrap_or(Value::Null);
        match target.get("kind").and_then(Value::as_str) {
            Some("user") => {
                let user = user_in_sub_account(db, place, target.get("userId").and_then(Value::as_str).unwrap_or("")).await?;
                if !user.ok {
                    return Err(invalid(&format!("menu.options.{i}"), format!("Option {key} goes to {}, who no longer works in this Sub-account. Point it elsewhere before publishing.", user.name)).into());
                }
            }
            Some("users") => {
                for user_id in target.get("userIds").and_then(Value::as_array).cloned().unwrap_or_default() {
                    let user = user_in_sub_account(db, place, user_id.as_str().unwrap_or("")).await?;
                    if !user.ok {
                        return Err(invalid(&format!("menu.options.{i}"), format!("Option {key} rings {}, who no longer works in this Sub-account. Point it elsewhere before publishing.", user.name)).into());
                    }
                }
            }
            _ => {}
        }
        match check_target(db, place, where_, &target, &format!("menu.options.{i}.target")).await {
            Ok(checked) => options.push(json!({ "key": key, "target": checked })),
            Err(error) => {
                return Err(match error.as_tool() {
                    Some(tool) => invalid(&format!("menu.options.{i}"), format!("Option {key}: {}", tool.message)).into(),
                    None => error,
                });
            }
        }
    }
    let no_input = check_target(db, place, where_, menu.get("noInput").unwrap_or(&Value::Null), "menu.noInput").await?;
    let outside_hours = match menu.get("outsideHours").filter(|v| !v.is_null()) {
        Some(target) => check_target(db, place, where_, target, "menu.outsideHours").await?,
        None => Value::Null,
    };
    let mut out = menu.clone();
    out.insert("options".into(), Value::Array(options));
    out.insert("noInput".into(), no_input);
    out.insert("outsideHours".into(), outside_hours);
    Ok(out)
}

async fn ivr_of(db: &Db, where_: &Where, id: &str) -> Result<Obj, Error> {
    load(db, where_, "ivr", id, LoadOptions { lock: true, trash: false }).await?.ok_or_else(|| not_found().into())
}

fn merged(base: &JsonObject, given: Option<&Value>) -> JsonObject {
    let mut out = base.clone();
    if let Some(Value::Object(given)) = given {
        for (k, v) in given {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

fn object(value: Option<&Value>) -> JsonObject {
    value.and_then(Value::as_object).cloned().unwrap_or_default()
}

async fn ivr_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let number = number_of(db, &where_, &text(&input, "numberId").unwrap_or_default(), false, false).await?;
    let voice = number.data.get("abilities").and_then(Value::as_array).is_some_and(|a| a.iter().any(|x| x.as_str() == Some("voice")));
    if !voice {
        return Err(invalid("numberId", format!("{} has no voice, so it takes no calls.", s(&number.data, "name").unwrap_or(""))).into());
    }
    let mut data = JsonObject::new();
    data.insert("numberId".into(), json!(number.id));
    data.insert("name".into(), input.get("name").cloned().unwrap_or(Value::Null));
    data.insert("draft".into(), Value::Object(merged(&default_menu(), input.get("menu"))));
    data.insert("live".into(), Value::Null);
    data.insert("liveVersion".into(), Value::Null);
    data.insert("versions".into(), json!([]));
    let made = insert(&ctx, db, &where_, "ivr", &data, InsertOptions::default()).await?;
    ivr_out(db, &where_, &made).await
}

async fn ivr_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let ivr = ivr_of(db, &where_, &text(&input, "id").unwrap_or_default()).await?;
    let current = object(ivr.data.get("draft"));
    let draft = merged(&current, input.get("menu"));
    if same(&Value::Object(draft.clone()), &Value::Object(current)) {
        return kept(&ctx, ivr_out(db, &where_, &ivr).await?);
    }
    let mut data = ivr.data.clone();
    data.insert("draft".into(), Value::Object(draft));
    ivr_out(db, &where_, &save(&ctx, db, &ivr, &data, SaveOptions::default()).await?).await
}

async fn ivr_publish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, place, where_ } = here(&ctx)?;
    let ivr = ivr_of(db, &where_, &text(&input, "id").unwrap_or_default()).await?;
    let menu = check_menu(db, &place, &where_, &object(ivr.data.get("draft"))).await?;
    let mut data = ivr.data.clone();
    data.insert("draft".into(), Value::Object(menu.clone()));
    if ivr.get("live").is_none_or(|live| !same(&Value::Object(menu.clone()), live)) {
        menu_recording(&deps, &ctx, &ivr.id, menu.get("greeting").and_then(|g| g.get("audio"))).await?;
        let mut versions = ivr.data.get("versions").and_then(Value::as_array).cloned().unwrap_or_default();
        let version = versions.last().and_then(|v| v.get("version")).and_then(Value::as_i64).unwrap_or(0) + 1;
        versions.push(json!({ "version": version, "publishedAt": now_iso(&deps), "menu": menu }));
        data.insert("live".into(), Value::Object(menu));
        data.insert("liveVersion".into(), json!(version));
        data.insert("versions".into(), Value::Array(versions));
        event(&ctx, "phone.ivr.published", json!({ "ivrId": ivr.id, "numberId": ivr.data.get("numberId").cloned().unwrap_or(Value::Null), "version": version }), Some(&ivr.id));
    }
    go_live(&ctx, db, &where_, &ivr, data).await
}

async fn ivr_unpublish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let ivr = ivr_of(db, &where_, &text(&input, "id").unwrap_or_default()).await?;
    if !is_live(&ivr) {
        return kept(&ctx, ivr_out(db, &where_, &ivr).await?);
    }
    let mut data = ivr.data.clone();
    data.insert("live".into(), Value::Null);
    data.insert("liveVersion".into(), Value::Null);
    ivr_out(db, &where_, &save(&ctx, db, &ivr, &data, SaveOptions::default()).await?).await
}

async fn ivr_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let ivr = ivr_of(db, &where_, &text(&input, "id").unwrap_or_default()).await?;
    let out = json!({ "id": ivr.id, "name": ivr.data.get("name") });
    save(&ctx, db, &ivr, &ivr.data, SaveOptions { deleted_at: Some(Some(now_iso(&deps))), ..SaveOptions::default() }).await?;
    Ok(out)
}

async fn ivr_restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, place, where_ } = here(&ctx)?;
    let ivr = ivr_of(db, &where_, &text(&input, "id").unwrap_or_default()).await?;
    let wanted = input.get("version").cloned().unwrap_or(Value::Null);
    let versions = ivr.data.get("versions").and_then(Value::as_array).cloned().unwrap_or_default();
    let Some(found) = versions.into_iter().find(|v| v.get("version").and_then(Value::as_f64) == wanted.as_f64()) else {
        return Err(invalid("version", format!("This menu has no version {}.", madops_base::json::js_number(wanted.as_f64().unwrap_or(f64::NAN)))).into());
    };
    let found_menu = found.get("menu").cloned().unwrap_or(Value::Null);
    let menu = check_menu(db, &place, &where_, &object(Some(&found_menu))).await?;
    menu_recording(&deps, &ctx, &ivr.id, menu.get("greeting").and_then(|g| g.get("audio"))).await?;
    let mut data = ivr.data.clone();
    data.insert("live".into(), Value::Object(menu.clone()));
    data.insert("liveVersion".into(), found.get("version").cloned().unwrap_or(Value::Null));
    data.insert("draft".into(), Value::Object(menu));
    go_live(&ctx, db, &where_, &ivr, data).await
}

async fn ivr_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let matching = text(&input, "numberId").map(|value| Matching { field: "numberId".into(), value });
    let page = newest_page(db, &where_, "ivr", &input, matching.as_ref()).await?;
    let mut menus = Vec::new();
    for ivr in &page.items {
        menus.push(ivr_out(db, &where_, ivr).await?);
    }
    Ok(json!({ "menus": menus, "cursor": page.cursor }))
}

fn pool_out(deps: &Deps, pool: &Obj) -> Value {
    let origin = deps.script_origin();
    json!({
        "id": pool.id,
        "name": pool.data.get("name").cloned().unwrap_or(Value::Null),
        "numberIds": pool.data.get("numberIds").cloned().unwrap_or(Value::Null),
        "ring": pool.data.get("ring").cloned().unwrap_or(Value::Null),
        "allowedHosts": pool.get("allowedHosts").cloned().unwrap_or_else(|| json!([])),
        "script": format!("<script async src=\"{origin}/phone/pools/{}.js\" data-pool=\"{}\"></script>", pool.id, pool.id),
    })
}

#[derive(Serialize, Deserialize)]
struct Sold {
    offer: OfferedNumber,
    reference: String,
}

#[derive(Serialize, Deserialize)]
struct PoolBuy {
    opened: Option<OpenedAccount>,
    sold: Vec<Sold>,
    refused: Option<String>,
}

fn in_area(area_code: &Option<String>) -> String {
    match area_code {
        None => String::new(),
        Some(code) => format!(" in area code {code}"),
    }
}

async fn buy_for(ctx: &Ctx, deps: &Deps, where_: &Where, pool_name: &str, count: i64, area_code: Option<String>, ring: &Value) -> Result<Vec<String>, Error> {
    let Here { db, .. } = here(ctx)?;
    let Some(sub_account_id) = where_.sub_account_id.clone() else { return Err(Error::other("a pool buys numbers for a Sub-account")) };
    let known = carrier_account_of(db, where_, deps).await?;
    let mut held: Vec<String> = Vec::new();
    for n in numbers_of(db, where_, None).await? {
        let number = s(&n.data, "number").unwrap_or("").to_owned();
        if !held.contains(&number) {
            held.push(number);
        }
    }
    let carrier = deps.carrier.clone();
    let ask = ask_of(ctx);
    let apart = (ctx.clone(), deps.clone());
    let asked: PoolBuy = outside_carrier(ctx, move || async move {
        let found = carrier
            .search(&NumberQuery { country: "US".into(), area_code: area_code.clone(), locality: None, contains: None, number_type: None, abilities: Some(vec![Ability::Voice]), limit: (count + held.len() as i64 + 10) as f64 })
            .await?;
        let found = match found {
            OrRefused::Given(found) => found,
            OrRefused::Refused(refused) => {
                return Ok(PoolBuy { opened: None, sold: Vec::new(), refused: Some(format!("The carrier could not search for numbers{}: {}", in_area(&area_code), refused.reason)) });
            }
        };
        let offered: Vec<OfferedNumber> = found.into_iter().filter(|n| !held.contains(&n.number)).collect();
        if (offered.len() as i64) < count {
            return Ok(PoolBuy { opened: None, sold: Vec::new(), refused: Some(format!("The carrier offers only {} numbers{} right now.", offered.len(), in_area(&area_code))) });
        }
        let opened = match &known {
            None => Some(carrier.open_account(&sub_account_id, None).await?),
            Some(_) => None,
        };
        let account = match &opened {
            Some(opened) => keep_apart(&apart.0, &apart.1, &sub_account_id, opened).await?,
            None => known.unwrap_or_default(),
        };
        let mut sold: Vec<Sold> = Vec::new();
        let mut refused: Option<String> = None;
        for offer in offered {
            if sold.len() as i64 == count {
                break;
            }
            match carrier.buy(&offer.number, &BuyOptions { account: account.clone(), bundle_ref: None, ask: ask.clone() }).await? {
                Done::Ok(got) => sold.push(Sold { offer, reference: got.reference }),
                Done::Not(not) => refused = Some(not.reason),
            }
        }
        if (sold.len() as i64) < count {
            let why = match &refused {
                None => String::new(),
                Some(refused) => format!(": {refused}"),
            };
            return Ok(PoolBuy { opened, sold: Vec::new(), refused: Some(format!("The carrier could sell only {} of the {count} numbers{} right now{why}.", sold.len(), in_area(&area_code))) });
        }
        Ok(PoolBuy { opened, sold, refused: None })
    })
    .await?;
    if let Some(opened) = &asked.opened {
        keep_carrier_account(ctx, db, where_, deps, opened, None).await?;
    }
    if let Some(refused) = asked.refused {
        return Err(invalid("size", refused).into());
    }
    let mut ids: Vec<String> = Vec::new();
    let mut months: Vec<(String, i64)> = Vec::new();
    let priced = priced_by(deps);
    for Sold { offer, reference } in asked.sold {
        let offer_type = offer.number_type.as_str();
        let mut data = JsonObject::new();
        data.insert("number".into(), json!(offer.number));
        data.insert("name".into(), json!(format!("{pool_name} {}", ids.len() + 1)));
        data.insert("country".into(), json!(offer.country));
        data.insert("type".into(), json!(offer_type));
        data.insert("abilities".into(), json!(offer.abilities));
        data.insert("source".into(), json!("bought"));
        data.insert("ownProviderId".into(), Value::Null);
        data.insert("status".into(), json!("active"));
        data.insert("releasedAt".into(), Value::Null);
        data.insert("monthlyPriceMicros".into(), js_number_value(kept_price(deps, &ctx.tenant.account_id, offer_type, &offer.country, offer.monthly_price_micros).await));
        data.insert("emergencyAddress".into(), Value::Null);
        let mut routing = object(Some(&default_routing(None)));
        routing.insert("ring".into(), ring.clone());
        data.insert("routing".into(), Value::Object(routing));
        data.insert("recording".into(), default_recording());
        data.insert("campaignId".into(), Value::Null);
        data.insert("displayName".into(), Value::Null);
        data.insert("userIds".into(), json!([]));
        data.insert("default".into(), json!(false));
        data.insert("region".into(), json!(offer.region));
        data.insert("bundleId".into(), Value::Null);
        data.insert("carrierRef".into(), json!(reference));
        data.insert("tollFree".into(), Value::Null);
        data.insert("lastRang".into(), Value::Null);
        data.insert("monthsFrom".into(), json!(now_iso(deps)));
        let made = add_number(ctx, db, where_, &data, deps).await?;
        let item = month_item(offer.number_type, Some(&offer.country), Some(&priced));
        match months.iter_mut().find(|(i, _)| *i == item) {
            Some((_, n)) => *n += 1,
            None => months.push((item, 1)),
        }
        event(ctx, "phone.number.bought", json!({ "numberId": made.id, "number": offer.number }), Some(&made.id));
        ids.push(made.id);
    }
    let charged = ctx.operation_id.as_deref().map_or_else(new_id, |id| operation_token(&ctx.tenant, id));
    for (item, quantity) in months {
        let mut usage = JsonObject::new();
        usage.insert("item".into(), json!(item));
        usage.insert("quantity".into(), json!(quantity));
        charge(ctx, &format!("pool-months:{charged}:{item}:{}", month_of(deps)), usage, None)?;
    }
    release_held(ctx, &format!("pool-months:{charged}:unbought"))?;
    Ok(ids)
}

fn pool_price(size: f64, price: Option<&GuidePrice>) -> i64 {
    if size == 0.0 {
        return 0;
    }
    let guide = guide_with(price);
    guided_at(guide.as_ref(), &month_item(NumberType::Local, None, None), size).unwrap_or((size * 1_150_000.0) as i64)
}

fn pool_create_estimate(input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    let size = input.get("size").and_then(Value::as_f64).unwrap_or(0.0);
    CostEstimate { amount_micros: pool_price(size, price), currency: "USD".into(), description: format!("The first month of {} pool numbers", madops_base::json::js_number(size)) }
}

fn pool_update_estimate(input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    let size = input.get("size").and_then(Value::as_f64).unwrap_or(0.0);
    CostEstimate { amount_micros: pool_price(size, price), currency: "USD".into(), description: "The first month of any added pool numbers".into() }
}

fn pool_reserve(input: &Value) -> Option<ReserveRequest> {
    let size = input.get("size").and_then(Value::as_f64)?;
    Some(ReserveRequest { item: month_item(NumberType::Local, None, None), units: size, sub_account_id: None, hold_days: None })
}

fn hosts_of(listed: &Value) -> Result<Value, Error> {
    let mut hosts: Vec<String> = Vec::new();
    for (i, text) in listed.as_array().into_iter().flatten().enumerate() {
        let text = text.as_str().unwrap_or("");
        let Some(host) = host_of(text).filter(|h| h.contains('.')) else { return Err(invalid(&format!("allowedHosts.{i}"), format!("{text} is not a host name, such as www.example.com.")).into()) };
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    Ok(json!(hosts))
}

async fn in_service(db: &Db, where_: &Where, ids: &[String], lock: bool) -> Result<Vec<Obj>, Error> {
    let mut found = Vec::new();
    for id in ids {
        if let Some(number) = load(db, where_, NUMBER, id, LoadOptions { lock, trash: false }).await?
            && number.str("status") == Some("active")
        {
            found.push(number);
        }
    }
    Ok(found)
}

async fn pool_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let area_code = text(&input, "areaCode");
    if let Some(area_code) = &area_code
        && let Some(problem) = search_problem("US", Some("local"), Some(area_code.as_str()), None, None)
    {
        return Err(invalid(&problem.field, problem.message).into());
    }
    let Here { db, place, where_ } = here(&ctx)?;
    let ring = check_answering(&ctx, db, &place, &where_, input.get("ring").unwrap_or(&Value::Null), "ring").await?;
    let hosts = hosts_of(input.get("allowedHosts").unwrap_or(&Value::Null))?;
    let name = text(&input, "name").unwrap_or_default();
    let size = input.get("size").and_then(Value::as_i64).unwrap_or(0);
    let number_ids = buy_for(&ctx, &deps, &where_, &name, size, area_code.clone(), &ring).await?;
    let mut data = JsonObject::new();
    data.insert("name".into(), json!(name));
    data.insert("numberIds".into(), json!(number_ids));
    data.insert("ring".into(), ring);
    data.insert("allowedHosts".into(), hosts);
    data.insert("areaCode".into(), json!(area_code));
    data.insert("shown".into(), json!({}));
    let made = insert(&ctx, db, &where_, "pool", &data, InsertOptions::default()).await?;
    add_public_token(db, &NewPublicToken { kind: POOL_TOKEN.into(), value: Some(made.id.clone()), expires_at: None, plain: true }).await?;
    Ok(pool_out(&deps, &made))
}

async fn pool_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, place, where_ } = here(&ctx)?;
    let id = text(&input, "id").unwrap_or_default();
    let Some(first) = load(db, &where_, "pool", &id, LoadOptions { lock: true, trash: false }).await? else { return Err(not_found().into()) };
    let ring = match input.get("ring") {
        None => None,
        Some(ring) => Some(check_answering(&ctx, db, &place, &where_, ring, "ring").await?),
    };
    let hosts = input.get("allowedHosts").map(hosts_of).transpose()?;
    let first_ids = number_ids(&first);
    let size = input.get("size").and_then(Value::as_i64);
    let name_given = text(&input, "name");
    let mut added: Vec<String> = Vec::new();
    let mut dropped: Vec<String> = Vec::new();
    if let Some(size) = size
        && size > first_ids.len() as i64
    {
        let trimmed = name_given.as_deref().map(|n| madops_base::shared::js::trim(n).to_owned()).filter(|n| !n.is_empty());
        let pool_name = trimmed.unwrap_or_else(|| s(&first.data, "name").unwrap_or("").to_owned());
        let area_code = s(&first.data, "areaCode").map(str::to_owned);
        let ring = ring.as_ref().or(first.data.get("ring")).cloned().unwrap_or(Value::Null);
        added = buy_for(&ctx, &deps, &where_, &pool_name, size - first_ids.len() as i64, area_code, &ring).await?;
    } else if let Some(size) = size
        && size < first_ids.len() as i64
    {
        dropped = first_ids[size.max(0) as usize..].to_vec();
        release_at_carrier(&ctx, &deps, &in_service(db, &where_, &dropped, false).await?).await?;
    }
    let Some(pool) = load(db, &where_, "pool", &id, LoadOptions { lock: true, trash: false }).await? else { return Err(not_found().into()) };
    let mut next = pool.data.clone();
    if let Some(name) = &name_given {
        let trimmed = madops_base::shared::js::trim(name);
        if !trimmed.is_empty() {
            next.insert("name".into(), json!(trimmed));
        }
    }
    if let Some(ring) = ring {
        let was = pool.data.get("ring").cloned().unwrap_or(Value::Null);
        if ring != was {
            for number in in_service(db, &where_, &number_ids(&pool), true).await? {
                let mine = number.data.get("routing").and_then(|r| r.get("ring")).cloned().unwrap_or(Value::Null);
                if mine == was {
                    save_ring(&ctx, db, &number, &ring).await?;
                } else if with_first(&mine, Vec::new()) == with_first(&was, Vec::new()) {
                    let mut first = steps_of(&mine);
                    first.pop();
                    save_ring(&ctx, db, &number, &with_first(&ring, first)).await?;
                }
            }
        }
        next.insert("ring".into(), ring);
    }
    if let Some(hosts) = hosts {
        next.insert("allowedHosts".into(), hosts);
    }
    let pool_ids = number_ids(&pool);
    if !added.is_empty() {
        next.insert("numberIds".into(), json!(pool_ids.iter().chain(added.iter()).collect::<Vec<_>>()));
    }
    if !dropped.is_empty() {
        next.insert("numberIds".into(), json!(pool_ids.iter().filter(|id| !dropped.contains(id)).collect::<Vec<_>>()));
        for number in in_service(db, &where_, &dropped, true).await? {
            release_number(&ctx, db, &number, &deps, false).await?;
        }
    }
    if same(&Value::Object(next.clone()), &Value::Object(pool.data.clone())) {
        return kept(&ctx, pool_out(&deps, &pool));
    }
    release_held(&ctx, &format!("pool-months:{}:unbought", ctx.operation_id.as_deref().map_or_else(new_id, |id| operation_token(&ctx.tenant, id))))?;
    Ok(pool_out(&deps, &save(&ctx, db, &pool, &next, SaveOptions::default()).await?))
}

async fn pool_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let id = text(&input, "id").unwrap_or_default();
    let Some(pool) = load(db, &where_, "pool", &id, LoadOptions { lock: true, trash: false }).await? else { return Err(not_found().into()) };
    release_at_carrier(&ctx, &deps, &in_service(db, &where_, &number_ids(&pool), false).await?).await?;
    let Some(pool) = load(db, &where_, "pool", &id, LoadOptions { lock: true, trash: false }).await? else { return Err(not_found().into()) };
    for number in in_service(db, &where_, &number_ids(&pool), true).await? {
        release_number(&ctx, db, &number, &deps, false).await?;
    }
    save(&ctx, db, &pool, &pool.data, SaveOptions { deleted_at: Some(Some(now_iso(&deps))), ..SaveOptions::default() }).await?;
    Ok(json!({ "id": pool.id, "name": pool.data.get("name") }))
}

async fn pool_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let Some(pool) = load(db, &where_, "pool", &text(&input, "id").unwrap_or_default(), LoadOptions::default()).await? else { return Err(not_found().into()) };
    Ok(pool_out(&deps, &pool))
}

async fn pool_show(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, place, where_ } = here(&ctx)?;
    let Some(pool) = load(db, &where_, "pool", &text(&input, "poolId").unwrap_or_default(), LoadOptions { lock: true, trash: false }).await? else { return Err(not_found().into()) };
    let live = in_service(db, &where_, &number_ids(&pool), false).await?;
    if live.is_empty() {
        return Err(invalid("poolId", "This pool has no numbers in service.").into());
    }
    let now = ctx.now();
    let visitor = text(&input, "visitor").map(|v| Sha256::digest(v.as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>());
    let shown = object(pool.data.get("shown"));
    let shown_at = |id: &str| -> f64 {
        match shown.get(id).and_then(|e| e.get("at")) {
            None => f64::NEG_INFINITY,
            Some(at) => at.as_str().and_then(date_parse).map(|ms| ms as f64).unwrap_or(f64::NAN),
        }
    };
    let held = |id: &str| (now as f64) - shown_at(id) < POOL_HOLD_MS as f64;
    let mut by_age = live.clone();
    by_age.sort_by(|a, b| {
        let diff = shown_at(&a.id) - shown_at(&b.id);
        if diff.is_nan() || diff == 0.0 { std::cmp::Ordering::Equal } else if diff < 0.0 { std::cmp::Ordering::Less } else { std::cmp::Ordering::Greater }
    });
    let theirs = match &visitor {
        None => None,
        Some(visitor) => by_age.iter().find(|n| held(&n.id) && shown.get(&n.id).and_then(|e| e.get("visitor")).and_then(Value::as_str) == Some(visitor.as_str())).cloned(),
    };
    let free = by_age.iter().find(|n| !held(&n.id)).cloned();
    let Some(picked) = theirs.clone().or_else(|| free.clone()).or_else(|| by_age.first().cloned()) else {
        return Err(invalid("poolId", "This pool has no numbers in service.").into());
    };
    let uncertain = if theirs.is_some() { shown.get(&picked.id).and_then(|e| e.get("uncertain")).and_then(Value::as_bool) == Some(true) } else { free.is_none() };
    let page = input.get("page").and_then(Value::as_str);
    let source = text(&input, "source").or_else(|| page.map(|page| source_of(page, input.get("referrer").and_then(Value::as_str)).source).filter(|s| s != "direct"));
    let entry = json!({ "at": iso_ms(now), "source": source, "page": input.get("page").cloned().unwrap_or(Value::Null), "visitor": visitor, "uncertain": uncertain });
    let mut next_shown = shown.clone();
    next_shown.insert(picked.id.clone(), entry);
    let mut data = pool.data.clone();
    data.insert("shown".into(), Value::Object(next_shown));
    save(&ctx, db, &pool, &data, SaveOptions::default()).await?;
    let number = picked.str("number").unwrap_or("");
    Ok(json!({ "numberId": picked.id, "number": number, "shown": display_phone(number, Some(&phone_country(db, &place).await?)), "uncertain": uncertain }))
}

fn source_out(source: &Obj) -> Value {
    json!({ "id": source.id, "name": source.data.get("name").cloned().unwrap_or(Value::Null), "numberId": source.data.get("numberId").cloned().unwrap_or(Value::Null), "createdAt": source.created_at })
}

async fn check_source_number(db: &Db, where_: &Where, number_id: &str, except: Option<&str>) -> Result<(), Error> {
    number_of(db, where_, number_id, false, false).await?;
    if list(db, where_, "pool", false).await?.iter().any(|p| number_ids(p).iter().any(|n| n == number_id)) {
        return Err(invalid("numberId", "That number is in a number pool, which shows it to visitors by source; give the source a number of its own.").into());
    }
    if let Some(serving) = list(db, where_, SOURCE, false).await?.into_iter().find(|s| s.str("numberId") == Some(number_id) && Some(s.id.as_str()) != except) {
        return Err(invalid("numberId", format!("That number already serves the source \"{}\".", serving.str("name").unwrap_or(""))).into());
    }
    Ok(())
}

async fn source_assign(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let source = text(&input, "source").unwrap_or_default();
    let number_id = text(&input, "numberId").unwrap_or_default();
    let key = to_lower(&source);
    let existing = by_key(db, &where_, SOURCE, &key, true).await?;
    if let Some(existing) = &existing
        && existing.str("numberId") == Some(number_id.as_str())
    {
        return kept(&ctx, source_out(existing));
    }
    check_source_number(db, &where_, &number_id, existing.as_ref().map(|e| e.id.as_str())).await?;
    if let Some(existing) = existing {
        let mut data = existing.data.clone();
        data.insert("numberId".into(), json!(number_id));
        return Ok(source_out(&save(&ctx, db, &existing, &data, SaveOptions::default()).await?));
    }
    let mut data = JsonObject::new();
    data.insert("name".into(), json!(source));
    data.insert("numberId".into(), json!(number_id));
    Ok(source_out(&insert(&ctx, db, &where_, SOURCE, &data, InsertOptions { key: Some(key), ..InsertOptions::default() }).await?))
}

async fn source_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let Some(found) = load(db, &where_, SOURCE, &text(&input, "id").unwrap_or_default(), LoadOptions { lock: true, trash: false }).await? else { return Err(not_found().into()) };
    let mut next = found.data.clone();
    if let Some(name) = input.get("name") {
        next.insert("name".into(), name.clone());
    }
    if let Some(number_id) = input.get("numberId") {
        if let Some(wanted) = number_id.as_str()
            && Some(wanted) != found.str("numberId")
        {
            check_source_number(db, &where_, wanted, Some(&found.id)).await?;
        }
        next.insert("numberId".into(), number_id.clone());
    }
    if same(&Value::Object(next.clone()), &Value::Object(found.data.clone())) {
        return kept(&ctx, source_out(&found));
    }
    let name = s(&next, "name").unwrap_or("").to_owned();
    let taken_name = name.clone();
    Ok(source_out(
        &save(
            &ctx,
            db,
            &found,
            &next,
            SaveOptions { key: Some(Some(to_lower(&name))), taken: Some(Box::new(move || invalid("name", format!("There is already a source named \"{taken_name}\".")))), ..SaveOptions::default() },
        )
        .await?,
    ))
}

async fn source_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let page = newest_page(db, &where_, SOURCE, &input, None).await?;
    Ok(json!({ "sources": page.items.iter().map(source_out).collect::<Vec<_>>(), "cursor": page.cursor }))
}

async fn ivr_options_check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Here { db, where_, .. } = here(&ctx)?;
    let option = text(&input, "option").unwrap_or_default();
    let mut problems: Vec<Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for id in input.get("numberIds").and_then(Value::as_array).cloned().unwrap_or_default() {
        let Some(id) = id.as_str().map(str::to_owned) else { continue };
        if seen.contains(&id) {
            continue;
        }
        seen.push(id.clone());
        let Some(number) = load(db, &where_, NUMBER, &id, LoadOptions::default()).await? else { continue };
        let live: Vec<Value> = list_where(db, &where_, "ivr", "numberId", &id).await?.into_iter().filter_map(|ivr| ivr.data.get("live").filter(|l| !l.is_null()).cloned()).collect();
        let has = live.iter().any(|menu| menu.get("options").and_then(Value::as_array).is_some_and(|o| o.iter().any(|o| o.get("key").and_then(Value::as_str) == Some(option.as_str()))));
        if !live.is_empty() && !has {
            problems.push(json!({ "path": "option", "message": format!("The phone menu on {} has no option {option}; a workflow cannot add options to a menu, so add it to the menu or choose one it has.", s(&number.data, "name").unwrap_or("")) }));
        }
    }
    Ok(json!({ "problems": problems }))
}

async fn pool_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = Deps::of(&ctx).await?;
    let Here { db, where_, .. } = here(&ctx)?;
    let page = newest_page(db, &where_, "pool", &input, None).await?;
    Ok(json!({ "pools": page.items.iter().map(|p| pool_out(&deps, p)).collect::<Vec<_>>(), "cursor": page.cursor }))
}

fn list_page_with(extra: Vec<(&'static str, z::Schema)>) -> z::Schema {
    let mut shape = schemas::list_page();
    shape.extend(extra);
    z::object(shape)
}

fn allowed_hosts() -> z::Schema {
    z::array(z::string().max(300)).max(50)
}

pub fn tools() -> Vec<Tool> {
    let mut visitor_principals = PRINCIPALS.to_vec();
    visitor_principals.push(PrincipalKind::Visitor);
    vec![
        phone_tool(Tool {
            name: "ivr.create",
            title: "Draft a phone menu",
            description: "Drafts a phone menu for a number: a greeting (text read aloud or a recording), key presses that lead to Users, round-robin groups, voicemail, an outside number or another menu, hold music, retries and what happens on no input, and working hours. It answers the number's calls once published.",
            input: z::object([("numberId", schemas::id()), ("name", z::string().trim().min(1)), ("menu", schemas::menu(madops_base::shared::wall_clock::time_zone()).partial().optional())]),
            output: schemas::ivr(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            copy: configuration(),
            examples: vec![json!({ "numberId": EXAMPLE_ID, "name": "Main menu", "menu": { "greeting": { "text": "Press 1 for sales." }, "options": [] } })],
            handler: handler(ivr_create),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "ivr.update",
            title: "Change a phone menu draft",
            description: "Changes the draft of a phone menu. Calls keep following the live version until the draft is published.",
            input: z::object([("id", schemas::id()), ("menu", schemas::menu(madops_base::shared::wall_clock::time_zone()).partial())]),
            output: schemas::ivr(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID, "menu": { "holdMusic": false } }), json!({ "id": EXAMPLE_ID, "menu": { "retries": 1 } })],
            handler: handler(ivr_update),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "ivr.publish",
            title: "Publish a phone menu",
            description: "Makes the draft the live menu as a new version; the number's \"Calls go to\" (routing.ring on phone-numbers.update) names it at once, in place of the menu or people there, who take the calls again once it is unpublished. A menu that the one answering leads to, or that the number opens when nobody answers or outside working hours, is only made live. An option whose target no longer exists, such as a User who has left, is refused by name, and the live version stays. A draft that is already live is kept as it is.",
            input: z::object([("id", schemas::id())]),
            output: schemas::ivr(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects", "owned_files"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(ivr_publish),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "ivr.unpublish",
            title: "Unpublish a phone menu",
            description: "Takes a phone menu out of use: the number's calls go where its routing sends them, and options that open this menu go to voicemail. Its draft and versions stay, to publish again.",
            input: z::object([("id", schemas::id())]),
            output: schemas::ivr(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(ivr_unpublish),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "ivr.delete",
            title: "Delete a phone menu",
            description: "Deletes a phone menu, live or not: the number's calls go where its routing sends them, and options that open this menu go to voicemail.",
            input: z::object([("id", schemas::id())]),
            output: z::object([("id", schemas::id()), ("name", z::string())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            takes_away: TakesAway::Yes,
            permission: SETTINGS,
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(ivr_delete),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "ivr.versions.restore",
            title: "Restore an earlier phone menu",
            description: "Makes an earlier published version live again, and the draft; calls follow it at once. It is checked as publishing checks a menu: an option whose target no longer exists, such as a User who has left, is refused by name, and the live version stays.",
            input: z::object([("id", schemas::id()), ("version", z::number().int().positive())]),
            output: schemas::ivr(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects", "owned_files"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID, "version": 1 })],
            handler: handler(ivr_restore),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "ivr.list",
            title: "List phone menus",
            description: "The Sub-account's phone menus, newest first, or one number's (numberId): each with its draft, the live menu calls follow and its published versions. At most 200 a page.",
            input: list_page_with(vec![("numberId", schemas::id().optional())]),
            output: z::object([("menus", z::array(schemas::ivr())), ("cursor", z::string().nullable())]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: PHONE_VIEW,
            examples: vec![json!({}), json!({ "numberId": EXAMPLE_ID })],
            handler: handler(ivr_list),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "ivr.options.check",
            title: "Check a phone menu option",
            description: "Says what is wrong with sending calls on to a phone menu option from these numbers' live menus, as they are set up now (a workflow's phone-menu step): an option a live menu does not have, since workflows cannot add options to a menu. Nothing changes.",
            input: z::object([("numberIds", z::array(schemas::id()).max(50)), ("option", z::string().trim().min(1).max(10))]),
            output: z::object([("problems", z::array(z::object([("path", z::string()), ("message", z::string())])))]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: PHONE_VIEW,
            examples: vec![json!({ "numberIds": [EXAMPLE_ID], "option": "2" })],
            handler: handler(ivr_options_check),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "number-pools.create",
            title: "Create a number pool",
            description: "Buys a pool of numbers for call tracking. A small script on the Sub-account's pages shows each visitor a pool number by their source, on the websites it lists (allowedHosts) and nowhere else; a call to it is tied to that source and page. Each number's first month is charged to the Wallet.",
            input: z::object([("name", z::string().trim().min(1)), ("size", z::number().int().min(1).max(50)), ("areaCode", z::string().trim().optional()), ("ring", schemas::answering()), ("allowedHosts", allowed_hosts().optional())]),
            output: schemas::pool(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            includes: vec![CONNECT_NUMBER, AGENT_GET],
            spends: Some(Spends { estimate: Arc::new(pool_create_estimate), reserve: Some(Arc::new(pool_reserve)), when_refused: None, named: None }),
            examples: vec![json!({ "name": "Ads pool", "size": 2, "ring": { "kind": "voicemail" } })],
            handler: handler(pool_create),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "number-pools.update",
            title: "Change a number pool",
            description: "Renames a pool, changes who its calls go to (written to each of its numbers, except one sent elsewhere on its own) or the websites its script works on (allowedHosts, the whole list each time), or grows or shrinks it: added numbers are bought, removed ones are released to the trash.",
            input: z::object([("id", schemas::id()), ("name", z::string().optional()), ("size", z::number().int().min(1).max(50).optional()), ("ring", schemas::answering().optional()), ("allowedHosts", allowed_hosts().optional())]),
            output: schemas::pool(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: SETTINGS,
            includes: vec![CONNECT_NUMBER, DISCONNECT_NUMBER, AGENT_GET],
            spends: Some(Spends { estimate: Arc::new(pool_update_estimate), reserve: Some(Arc::new(pool_reserve)), when_refused: None, named: None }),
            examples: vec![json!({ "id": EXAMPLE_ID, "name": "Search pool" }), json!({ "id": EXAMPLE_ID, "ring": { "kind": "voicemail" } })],
            handler: handler(pool_update),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "number-pools.delete",
            title: "Delete a number pool",
            description: "Deletes a pool and releases its numbers to the trash: they stop taking calls, and its script shows no number any more.",
            input: z::object([("id", schemas::id())]),
            output: z::object([("id", schemas::id()), ("name", z::string())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            takes_away: TakesAway::Yes,
            permission: SETTINGS,
            includes: vec![DISCONNECT_NUMBER],
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(pool_delete),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "number-pools.get",
            title: "Read a number pool",
            description: "A pool, its numbers, who its calls ring, the websites it works on, and the script for the Sub-account's pages.",
            input: z::object([("id", schemas::id())]),
            output: schemas::pool(),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: PHONE_VIEW,
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(pool_get),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "number-pools.list",
            title: "List number pools",
            description: "The Sub-account's number pools, newest first, each with its numbers, who its calls ring and the script for its pages. At most 200 a page.",
            input: z::object(schemas::list_page()),
            output: z::object([("pools", z::array(schemas::pool())), ("cursor", z::string().nullable())]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: PHONE_VIEW,
            examples: vec![json!({})],
            handler: handler(pool_list),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "number-pools.show",
            title: "Show a visitor a pool number",
            description: "What the pool's script on the Sub-account's pages calls for each visitor: picks the number to show them (shown: as people read it) and records the source (an ad, a search, a link's utm_source) and the page it was shown for, so a call to it is tied to them. A visitor keeps their number for 30 minutes; another visitor meanwhile gets a number nobody holds. When every number is held, the least recently shown one is shown again and a call to it is marked uncertain.",
            input: z::object([
                ("poolId", schemas::id()),
                ("source", z::string().trim().max(500).optional()),
                ("page", z::string().trim().max(2_000).optional()),
                ("referrer", z::string().trim().max(2_000).optional().describe("The page the visitor came from. With page, it gives the source when source is left out.")),
                ("visitor", z::string().min(8).max(200).optional()),
            ]),
            output: z::object([("numberId", schemas::id()), ("number", z::string()), ("shown", z::string()), ("uncertain", z::boolean())]),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A number shown to a visitor cannot be unshown; the next visitor is shown another."),
            permission: Permission { module: "phone", action: RoleAction::Create },
            principals: visitor_principals,
            visitor: Some(VisitorEntry {
                turnstile: false,
                token: Arc::new(|input: &Value| Some(PublicToken { kind: POOL_TOKEN.to_owned(), value: input.get("poolId").and_then(Value::as_str).unwrap_or("").to_owned() })),
                host: false,
                portal_host: false,
                form_on: None,
                may_call: Vec::new(),
                own_object: false,
                proves: None,
                allowed_hosts: Some(Arc::new(|input: Value, ctx: Ctx| {
                    Box::pin(async move {
                        let Here { db, where_, .. } = here(&ctx)?;
                        let pool = load(db, &where_, "pool", &text(&input, "poolId").unwrap_or_default(), LoadOptions::default()).await?;
                        let listed = pool.as_ref().and_then(|p| p.get("allowedHosts")).and_then(Value::as_array).cloned().unwrap_or_default();
                        Ok(listed.iter().filter_map(Value::as_str).map(|h| h.strip_prefix("www.").unwrap_or(h)).flat_map(|h| [h.to_owned(), format!("www.{h}")]).collect())
                    })
                })),
            }),
            examples: vec![json!({ "poolId": EXAMPLE_ID, "source": "ads", "page": "https://example.com/pricing" })],
            handler: handler(pool_show),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "call-tracking.sources.assign",
            title: "Give a tracking source its own number",
            description: "Gives one of the Sub-account's numbers to a named call tracking source (a new one, or an existing one by name), so calls to it count under that source in Reporting.",
            input: z::object([("numberId", schemas::id()), ("source", z::string().trim().min(1))]),
            output: schemas::tracking_source(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: REPORTING_SETTINGS,
            copy: configuration(),
            examples: vec![json!({ "numberId": EXAMPLE_ID, "source": "Billboard" })],
            handler: handler(source_assign),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "call-tracking.sources.update",
            title: "Change a tracking source",
            description: "Renames a source (its past calls stay under it) or changes or removes its number.",
            input: z::object([("id", schemas::id()), ("name", z::string().trim().min(1).optional()), ("numberId", schemas::id().nullable().optional())]),
            output: schemas::tracking_source(),
            scope: ToolScope::SubAccount,
            tables: vec!["phone.objects"],
            action_class: ActionClass::Reversible,
            permission: REPORTING_SETTINGS,
            copy: configuration(),
            examples: vec![json!({ "id": EXAMPLE_ID, "name": "Radio" }), json!({ "id": EXAMPLE_ID, "numberId": null })],
            handler: handler(source_update),
            ..Tool::default()
        }),
        phone_tool(Tool {
            name: "call-tracking.sources.list",
            title: "List tracking sources",
            description: "The Sub-account's call tracking sources, newest first, each with the number that serves it (none once taken off). At most 200 a page.",
            input: z::object(schemas::list_page()),
            output: z::object([("sources", z::array(schemas::tracking_source())), ("cursor", z::string().nullable())]),
            scope: ToolScope::SubAccount,
            tables: vec![],
            action_class: ActionClass::Read,
            permission: REPORTING_VIEW,
            examples: vec![json!({})],
            handler: handler(source_list),
            ..Tool::default()
        }),
    ]
}
