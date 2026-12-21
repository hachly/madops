// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, OutsideAgain, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, invalid, not_found, place_of, record_tool};
use madops_base::secrets::secrets;
use madops_base::shared::wall_clock;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::marketing::common::{SOCIAL_TOKEN, instant, networks_of, zone_here};
use crate::objects::{ObjectKind, Remove, Row, change_row, field, id_of, insert_row, iso_or_null, js_number_value, log_change, obj, principal_of, row_of, rows_of, text};
use crate::outside::{again, answer_of, outside};
use crate::providers::Net;

pub static COMPETITOR: ObjectKind = ObjectKind::new("social-competitor", "social_competitors", &["network", "handle", "name", "added_by", "deleted_at"], Remove::Trash);

const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const ENGAGEMENT_PARTS: [&str; 4] = ["likes", "comments", "shares", "clicks"];

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

fn shown(names: &[String], figures: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    for name in names {
        out.insert(name.clone(), figures.get(name).filter(|v| v.is_number()).cloned().unwrap_or(Value::Null));
    }
    if let Some(all) = figures.as_object() {
        for (name, value) in all {
            if !out.contains_key(name) && value.is_number() {
                out.insert(name.clone(), value.clone());
            }
        }
    }
    out
}

fn summed(sets: &[&Map<String, Value>], names: &[String]) -> Map<String, Value> {
    let mut all: Vec<String> = names.to_vec();
    for set in sets {
        for key in set.keys() {
            all.push(key.clone());
        }
    }
    let mut out = Map::new();
    for name in all {
        if out.contains_key(&name) {
            continue;
        }
        let values: Vec<f64> = sets.iter().filter_map(|s| s.get(&name).and_then(Value::as_f64)).collect();
        let total = if values.is_empty() { Value::Null } else { js_number_value(values.iter().sum()) };
        out.insert(name, total);
    }
    out
}

fn engagement_of(figures: &Value) -> Option<f64> {
    if let Some(e) = figures.get("engagement").and_then(Value::as_f64) {
        return Some(e);
    }
    let parts: Vec<f64> = ENGAGEMENT_PARTS.iter().filter_map(|p| figures.get(*p).and_then(Value::as_f64)).collect();
    if parts.is_empty() { None } else { Some(parts.iter().sum()) }
}

fn hour_of(at: i64, zone: &str) -> i64 {
    (at + wall_clock::offset_at(at, zone)).rem_euclid(86_400_000) / 3_600_000
}

async fn account_here(db: &Db, place: &Place, id: &str) -> Result<Row, Error> {
    let mut params = place_params(place);
    params.push(Param::from(id));
    match db.query("SELECT * FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?.first() {
        Some(row) => Ok(row_of(row)),
        None => Err(not_found().into()),
    }
}

async fn published_on(db: &Db, place: &Place, account_id: &str, from: &str, to: &str) -> Result<Vec<Row>, Error> {
    let mut params = place_params(place);
    params.extend([Param::from(account_id), Param::from(from), Param::from(to)]);
    Ok(rows_of(
        &db.query(
            "SELECT t.campaign_id, coalesce(t.published_at, c.published_at) AS published_at, t.url, t.figures, c.content
       FROM campaign_targets t JOIN campaigns c ON c.sub_account_id = t.sub_account_id AND c.account_id = t.account_id AND c.id = t.campaign_id
      WHERE t.sub_account_id = $1 AND t.account_id = $2 AND t.social_account_id = $3 AND t.status IN ('published', 'unknown') AND c.deleted_at IS NULL
        AND coalesce(t.published_at, c.published_at) >= $4 AND coalesce(t.published_at, c.published_at) < $5
      ORDER BY coalesce(t.published_at, c.published_at), t.id LIMIT 5000",
            &params,
        )
        .await?,
    ))
}

fn ms_of(value: &Value) -> i64 {
    value.as_str().and_then(madops_base::js::date_parse).unwrap_or(0)
}

fn figure_names(network: Option<&Net>) -> Vec<String> {
    network.and_then(|n| n.fact("figures").as_array().cloned()).unwrap_or_default().iter().map(text).collect()
}

async fn insights_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let (from, to) = (text(&input["from"]), text(&input["to"]));
    if madops_base::js::date_parse(&to) <= madops_base::js::date_parse(&from) {
        return Err(invalid("to", "The period ends before it starts.").into());
    }
    let account = account_here(db, &place, &text(&input["accountId"])).await?;
    let network = text(field(&account, "network"));
    let names = figure_names(nets.get(&network).await?.as_ref());
    let zone = zone_here(&ctx).await?;
    let tz = if wall_clock::is_time_zone(&zone) { zone } else { "UTC".to_owned() };
    let found = published_on(db, &place, &id_of(&account), &from, &to).await?;
    let posts: Vec<(String, Map<String, Value>, Value)> = found
        .iter()
        .map(|p| {
            let published_at = iso_or_null(field(p, "published_at")).unwrap_or_default();
            let figures = shown(&names, field(p, "figures"));
            let out = json!({
                "postId": text(field(p, "campaign_id")),
                "publishedAt": published_at,
                "url": field(p, "url").clone(),
                "text": field(p, "content").get("text").and_then(Value::as_str).unwrap_or_default(),
                "figures": figures,
            });
            (published_at, figures, out)
        })
        .collect();
    let mut by_day: Vec<(String, Vec<&Map<String, Value>>)> = Vec::new();
    for (published_at, figures, _) in &posts {
        let day = wall_clock::date_of(ms_of(&json!(published_at)), &tz).as_str().to_owned();
        match by_day.iter_mut().find(|(d, _)| *d == day) {
            Some((_, sets)) => sets.push(figures),
            None => by_day.push((day, vec![figures])),
        }
    }
    by_day.sort_by(|a, b| madops_base::collate::locale_compare(&a.0, &b.0));
    let all: Vec<&Map<String, Value>> = posts.iter().map(|p| &p.1).collect();
    Ok(json!({
        "accountId": id_of(&account),
        "network": network,
        "timeZone": tz,
        "available": names,
        "posts": posts.iter().map(|p| p.2.clone()).collect::<Vec<_>>(),
        "totals": summed(&all, &names),
        "days": by_day.iter().map(|(date, sets)| json!({ "date": date, "figures": summed(sets, &names) })).collect::<Vec<_>>(),
    }))
}

struct Slot {
    weekday: i64,
    hour: i64,
    total: f64,
    posts: i64,
}

async fn insights_best_time(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let account = account_here(db, &place, &text(&input["accountId"])).await?;
    let zone = zone_here(&ctx).await?;
    let tz = if wall_clock::is_time_zone(&zone) { zone } else { "UTC".to_owned() };
    let to = ctx.now();
    let days = input.get("days").and_then(Value::as_i64).unwrap_or(60);
    let from = to - days * 86_400_000;
    let found = published_on(db, &place, &id_of(&account), &madops_base::json::iso_ms(from), &madops_base::json::iso_ms(to)).await?;
    let mut slots: Vec<Slot> = Vec::new();
    let mut basis = 0;
    for p in &found {
        let Some(engagement) = engagement_of(field(p, "figures")) else { continue };
        basis += 1;
        let at = ms_of(field(p, "published_at"));
        let weekday = wall_clock::weekday_of(wall_clock::date_of(at, &tz).as_str()).unwrap_or(0);
        let hour = hour_of(at, &tz);
        match slots.iter_mut().find(|s| s.weekday == weekday && s.hour == hour) {
            Some(slot) => {
                slot.total += engagement;
                slot.posts += 1;
            }
            None => slots.push(Slot { weekday, hour, total: engagement, posts: 1 }),
        }
    }
    slots.sort_by(|a, b| {
        let (av, bv) = (a.total / a.posts as f64, b.total / b.posts as f64);
        bv.partial_cmp(&av).unwrap_or(std::cmp::Ordering::Equal).then(b.posts.cmp(&a.posts))
    });
    let best = slots.first().map(|top| {
        let name = WEEKDAYS.get(top.weekday as usize).copied().unwrap_or_default();
        json!({
            "weekday": top.weekday,
            "weekdayName": name,
            "hour": top.hour,
            "label": format!("{name} at {:02}:00", top.hour),
            "averageEngagement": js_number_value(((top.total / top.posts as f64) * 100.0 + 0.5).floor() / 100.0),
            "posts": top.posts,
        })
    });
    Ok(json!({ "timeZone": tz, "best": best, "basis": basis }))
}

async fn reader_token(db: &Db, place: &Place, network: &str) -> Result<Option<String>, Error> {
    let mut params = place_params(place);
    params.push(Param::from(network));
    let found = db
        .query("SELECT * FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND network = $3 AND status = 'connected' AND token_secret_id IS NOT NULL ORDER BY connected_at LIMIT 1", &params)
        .await?;
    match found.first().map(row_of) {
        Some(account) => secrets::get(db, &text(field(&account, "token_secret_id")), SOCIAL_TOKEN).await,
        None => Ok(None),
    }
}

fn strip_at(handle: &str) -> String {
    handle.strip_prefix('@').unwrap_or(handle).to_owned()
}

fn competitor_out(c: &Row, network: &str) -> Value {
    json!({
        "id": id_of(c),
        "network": network,
        "handle": text(field(c, "handle")),
        "name": text(field(c, "name")),
        "figures": null,
        "note": null,
        "addedAt": iso_or_null(field(c, "created_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
    })
}

async fn current_competitors(db: &Db, place: &Place, network: &str) -> Result<Vec<Row>, Error> {
    let mut params = place_params(place);
    params.push(Param::from(network));
    Ok(rows_of(&db.query("SELECT * FROM social_competitors WHERE sub_account_id = $1 AND account_id = $2 AND network = $3 AND deleted_at IS NULL FOR UPDATE", &params).await?))
}

async fn competitors_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let asked = text(&input["network"]);
    if let Some(closed) = nets.unavailable(&asked).await? {
        return Err(invalid("network", closed).into());
    }
    let Some(network) = nets.get(&asked).await? else { return Err(invalid("network", format!("{asked} is not a network here.")).into()) };
    let handles: Vec<String> = input["handles"].as_array().map(|h| h.iter().map(text).collect()).unwrap_or_default();
    let mut wanted: Vec<(String, String)> = Vec::new();
    for h in &handles {
        let stripped = strip_at(h);
        let key = stripped.to_lowercase();
        match wanted.iter_mut().find(|(k, _)| *k == key) {
            Some(entry) => entry.1 = stripped,
            None => wanted.push((key, stripped)),
        }
    }
    let wanted: Vec<String> = wanted.into_iter().map(|(_, h)| h).collect();
    if !wanted.is_empty() && (network.fact("competitors").as_bool() != Some(true) || !network.has("publicAccount")) {
        return Err(invalid("network", format!("{}'s terms do not let an app read other accounts' figures, so no account on it can be compared with.", network.label())).into());
    }
    let name = network.name();
    let mut current = current_competitors(db_of(&ctx)?, &place, &name).await?;
    let has = |current: &[Row], handle: &str| current.iter().any(|c| text(field(c, "handle")).to_lowercase() == handle.to_lowercase());
    let adding: Vec<String> = wanted.iter().filter(|h| !has(&current, h)).cloned().collect();
    let mut names = Map::new();
    if !adding.is_empty() {
        let Some(token) = reader_token(db_of(&ctx)?, &place, &name).await? else {
            return Err(invalid("network", format!("Connect a {} account first: public accounts are read through it.", network.label())).into());
        };
        let (reader, asking, given) = (network.clone(), adding.clone(), handles.clone());
        let got = outside(&ctx, again(OutsideAgain::Reads), move || async move {
            let mut names = Map::new();
            for handle in &asking {
                let found = reader.call("publicAccount", vec![json!(token), json!(handle)]).await.map_err(Error::from)?;
                if found.get("ok").and_then(Value::as_bool) != Some(true) {
                    let at = given.iter().position(|h| strip_at(h).to_lowercase() == handle.to_lowercase()).unwrap_or(0);
                    let reason = found.get("reason").and_then(Value::as_str).map_or_else(|| format!("{} could not read @{handle}.", reader.label()), str::to_owned);
                    return Err(invalid(format!("handles.{at}"), reason).into());
                }
                names.insert(handle.clone(), found.get("name").cloned().unwrap_or(Value::Null));
            }
            Ok(Value::Object(names))
        })
        .await?;
        names = got.as_object().cloned().unwrap_or_default();
        current = current_competitors(db_of(&ctx)?, &place, &name).await?;
    }
    let db = db_of(&ctx)?;
    for c in &current {
        if !wanted.iter().any(|h| h.to_lowercase() == text(field(c, "handle")).to_lowercase()) {
            change_row(&ctx, db, &place, &COMPETITOR, c, &obj(vec![("deleted_at", json!(madops_base::json::iso_ms(ctx.now())))]), false).await?;
        }
    }
    for handle in &adding {
        if has(&current, handle) {
            continue;
        }
        let row = insert_row(
            db,
            &place,
            &COMPETITOR,
            &obj(vec![
                ("id", json!(madops_base::ids::new_id())),
                ("network", json!(name)),
                ("handle", json!(handle)),
                ("name", names.get(handle).filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!(""))),
                ("added_by", json!(principal_of(&ctx))),
            ]),
        )
        .await?;
        log_change(&ctx, &COMPETITOR, None, &row);
    }
    let mut params = place_params(&place);
    params.push(Param::from(name.as_str()));
    let now = rows_of(&db.query("SELECT * FROM social_competitors WHERE sub_account_id = $1 AND account_id = $2 AND network = $3 AND deleted_at IS NULL ORDER BY created_at, id", &params).await?);
    let out = json!({ "competitors": now.iter().map(|c| competitor_out(c, &name)).collect::<Vec<_>>() });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn competitors_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nets = networks_of(&ctx);
    let mut params = place_params(&place);
    params.push(input.get("network").and_then(Value::as_str).map_or(Param::Null, Param::from));
    let found = rows_of(
        &db.query("SELECT * FROM social_competitors WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND ($3::text IS NULL OR network = $3) ORDER BY network, created_at, id", &params)
            .await?,
    );
    let mut tokens: Vec<(String, Option<String>)> = Vec::new();
    for c in &found {
        let name = text(field(c, "network"));
        if !tokens.iter().any(|(n, _)| *n == name) {
            let token = reader_token(db, &place, &name).await?;
            tokens.push((name, token));
        }
    }
    let mut asks: Vec<(String, Option<(Net, String, String)>)> = Vec::new();
    let mut labels: Vec<Option<String>> = Vec::new();
    for c in &found {
        let name = text(field(c, "network"));
        let network = nets.get(&name).await?;
        labels.push(network.as_ref().map(Net::label));
        let token = tokens.iter().find(|(n, _)| *n == name).and_then(|(_, t)| t.clone());
        let ask = match (network, token) {
            (Some(network), Some(token)) if network.has("publicAccount") && network.fact("competitors").as_bool() == Some(true) => Some((network, token, text(field(c, "handle")))),
            _ => None,
        };
        asks.push((id_of(c), ask));
    }
    let reads = outside(&ctx, again(OutsideAgain::Reads), move || async move {
        let mut got = Map::new();
        for (id, ask) in asks {
            let read = match ask {
                None => Value::Null,
                Some((network, token, handle)) => answer_of(network.call("publicAccount", vec![json!(token), json!(handle)])).await.value(),
            };
            got.insert(id, read);
        }
        Ok(Value::Object(got))
    })
    .await?;
    let mut out = Vec::new();
    for (c, label) in found.iter().zip(labels) {
        let name = text(field(c, "network"));
        let read = reads.get(id_of(c)).cloned().unwrap_or(Value::Null);
        let ok = read.get("ok").and_then(Value::as_bool) == Some(true);
        out.push(json!({
            "id": id_of(c),
            "network": name,
            "handle": text(field(c, "handle")),
            "name": if ok { read.get("name").cloned().unwrap_or(Value::Null) } else { json!(text(field(c, "name"))) },
            "figures": if ok { Value::Object(shown(&[], read.get("figures").unwrap_or(&Value::Null))) } else { Value::Null },
            "note": if read.is_null() { json!(format!("Connect a {} account to read it.", label.unwrap_or(name.clone()))) } else if ok { Value::Null } else { read.get("reason").cloned().unwrap_or(Value::Null) },
            "addedAt": iso_or_null(field(c, "created_at")).unwrap_or_else(|| madops_base::json::iso_ms(0)),
        }));
    }
    Ok(json!({ "competitors": out }))
}

pub fn insight_tools() -> Vec<Tool> {
    vec![
        // social.insights.get
        record_tool(Tool {
            name: "social.insights.get",
            title: "See a social account's figures",
            description: "A social account's figures between two times, as its network gives them: each published post's (impressions, reach, engagement, comments, link clicks...), their totals and each day's, days in the Sub-account's time zone. A figure the network does not give shows as null (not available), never as zero.",
            input: z::object([("accountId", ID.clone()), ("from", instant()), ("to", instant())]),
            output: z::object([("accountId", ID.clone()), ("network", z::string()), ("timeZone", z::string()), ("available", z::array(z::string()).describe("The figures the network gives.")), ("posts", z::array(z::object([("postId", ID.clone()), ("publishedAt", instant()), ("url", z::string().nullable()), ("text", z::string()), ("figures", z::record(z::string(), z::number().nullable()).describe("Each figure the network gives; null where it gives none (not available, never zero)."))]))), ("totals", z::record(z::string(), z::number().nullable()).describe("Each figure the network gives; null where it gives none (not available, never zero).")), ("days", z::array(z::object([("date", z::string()), ("figures", z::record(z::string(), z::number().nullable()).describe("Each figure the network gives; null where it gives none (not available, never zero)."))])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Figures of a Sub-account's own accounts.") },
            examples: vec![json!({ "accountId": EXAMPLE_ID, "from": "2027-01-11T00:00:00.000Z", "to": "2027-01-18T00:00:00.000Z" })],
            includes: vec!["settings.get"],
            handler: handler(insights_get),
            ..Tool::default()
        }),
        // social.insights.best-time
        record_tool(Tool {
            name: "social.insights.best-time",
            title: "Suggest the best time to post",
            description: "The weekday and hour, in the Sub-account's time zone, when a social account's own posts drew the most engagement on average over the last days (60 by default), with how many posts it rests on. None when the account has no posts with engagement in that time.",
            input: z::object([("accountId", ID.clone()), ("days", z::coerce_number().int().gte(7).lte(365).optional())]),
            output: z::object([("timeZone", z::string()), ("best", z::object([("weekday", z::number().int()), ("weekdayName", z::string()), ("hour", z::number().int()), ("label", z::string()), ("averageEngagement", z::number()), ("posts", z::number().int())]).nullable()), ("basis", z::number().int().describe("The posts with engagement it rests on."))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Figures of a Sub-account's own accounts.") },
            examples: vec![json!({ "accountId": EXAMPLE_ID })],
            includes: vec!["settings.get"],
            handler: handler(insights_best_time),
            ..Tool::default()
        }),
        // social.insights.competitors.update
        record_tool(Tool {
            name: "social.insights.competitors.update",
            title: "Choose public accounts to compare with",
            description: "Sets the public accounts on a network to compare the Sub-account's own with (handles; an empty list removes them all). Only where the network's terms let an app read other accounts; elsewhere it is refused, naming the network's rule. Each handle is looked up on the network first. Logged and undone like any change.",
            input: z::object([("network", z::string().min(1).max(63)), ("handles", z::array(z::string().trim().regex("^@?[A-Za-z0-9._-]{1,100}$", Some("A public handle, such as @acmecoffee."))).max(20))]),
            output: z::object([("competitors", z::array(z::object([("id", ID.clone()), ("network", z::string()), ("handle", z::string()), ("name", z::string()), ("figures", z::record(z::string(), z::number().nullable()).describe("Each figure the network gives; null where it gives none (not available, never zero).").nullable()), ("note", z::string().nullable()), ("addedAt", instant())])))]),
            tables: vec!["social_competitors"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: "marketing", action: RoleAction::Edit },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Figures of a Sub-account's own accounts.") },
            examples: vec![json!({ "network": "fake-social", "handles": ["@rivalcoffee"] }), json!({ "network": "fake-social", "handles": [] })],
            handler: handler(competitors_update),
            ..Tool::default()
        }),
        // social.insights.competitors.list
        record_tool(Tool {
            name: "social.insights.competitors.list",
            title: "Compare with public accounts",
            description: "The public accounts chosen to compare with, each with its figures as its network shows them now (followers...); one the network cannot read now says why.",
            input: z::object([("network", z::string().max(63).optional())]),
            output: z::object([("competitors", z::array(z::object([("id", ID.clone()), ("network", z::string()), ("handle", z::string()), ("name", z::string()), ("figures", z::record(z::string(), z::number().nullable()).describe("Each figure the network gives; null where it gives none (not available, never zero).").nullable()), ("note", z::string().nullable()), ("addedAt", instant())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "marketing", action: RoleAction::View },
            copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Figures of a Sub-account's own accounts.") },
            examples: vec![json!({  })],
            handler: handler(competitors_list),
            ..Tool::default()
        }),
    ]
}
