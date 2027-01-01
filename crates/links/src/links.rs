// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use fancy_regex::Regex;
use madops_base::context::Ctx;
use madops_base::error::{Error, FieldProblem};
use madops_base::front::start::url_host;
use madops_base::identity::crypto::hmac_sha256;
use madops_base::indexmap::IndexSet;
use madops_base::js::{date_parse, node_base64};
use madops_base::json::{iso_ms, same_value};
use madops_base::kit::list_query::Page;
use madops_base::params;
use madops_base::record::{
    Place, changed, db_of, find_records, invalid, kept, may_do, not_found, one, parse_csv,
    place_of, require_right, unseen_ids,
};
use madops_base::seams::declared::payments::SentPaymentLinks;
use madops_base::shared::js::{slice, trim};
use madops_base::tool::RoleAction;
use madops_base::url::Url;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    ContactKey,
    destinations::{fallback, refuse, target, url_target},
    store::*,
};

async fn trigger_right(
    ctx: &Ctx,
    place: &Place,
    kind: &str,
    action: RoleAction,
) -> Result<(), Error> {
    if kind == "trigger" {
        require_right(ctx, place, "marketing", action, "a trigger link").await?;
    }
    Ok(())
}

pub fn colour(value: &str) -> bool {
    matches!(value.len(), 4 | 7)
        && value.starts_with('#')
        && value.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
}

fn style_of(given: &Value, base: &Value, problems: &mut Vec<FieldProblem>) -> Value {
    let mut style = base.clone();
    for key in ["foreground", "background"] {
        let value = given[key]
            .as_str()
            .or_else(|| base[key].as_str())
            .unwrap_or_default();
        if !colour(value) {
            problems.push(FieldProblem::new(
                format!("style.{key}"),
                format!("\"{value}\" is not a colour such as #1a2b3c."),
            ));
        }
        style[key] = json!(value.to_lowercase());
    }
    if problems.is_empty() && style["foreground"] == style["background"] {
        problems.push(FieldProblem::new(
            "style.background",
            "The code and its background are the same colour, so it cannot be scanned.",
        ));
    }
    if let Some(logo) = given.get("logo") {
        style["logo"] = logo.clone();
    }
    style
}

fn name_for(target: &str) -> String {
    let name = target
        .strip_prefix("https://")
        .or_else(|| target.strip_prefix("http://"))
        .unwrap_or(target);
    let name = name.strip_suffix('/').unwrap_or(name);
    if name.is_empty() {
        "Link".into()
    } else {
        slice(name, 0, Some(200))
    }
}

fn expiry(raw: &Value, ctx: &Ctx, problems: &mut Vec<FieldProblem>) -> Value {
    let Some(value) = raw.as_str() else {
        return Value::Null;
    };
    let Some(at) = date_parse(value) else {
        problems.push(FieldProblem::new("expiresAt", "Not a date and time."));
        return Value::Null;
    };
    if at <= ctx.now() {
        problems.push(FieldProblem::new(
            "expiresAt",
            "The expiry has passed already; choose a later one.",
        ));
    }
    json!(iso_ms(at))
}

pub async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let kind = input["kind"].as_str().unwrap_or("short");
    let place = place_of(&ctx.tenant)?;
    trigger_right(&ctx, &place, kind, RoleAction::Create).await?;
    let now = iso_ms(ctx.now());
    let mut problems = vec![];
    let style = style_of(&input["style"], &default_style(), &mut problems);
    let expires = expiry(&input["expiresAt"], &ctx, &mut problems);
    let fallback_url = fallback(&input["fallbackUrl"], &mut problems);
    let mut state =
        json!({"style":style,"expiresAt":expires,"fallbackUrl":fallback_url,"deletedAt":null});
    if let Some(csv) = input["csvBase64"].as_str() {
        if input.get("destination").is_some() {
            problems.push(FieldProblem::new(
                "destination",
                "Give either a destination or a CSV, not both.",
            ));
        }
        if !problems.is_empty() {
            return Err(refuse(problems));
        }
        let table = parse_csv(&node_base64(csv), false)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| invalid("csvBase64", "That file is not a CSV."))?;
        let column = |name: &str| {
            table[0]
                .iter()
                .position(|h| trim(h).eq_ignore_ascii_case(name))
        };
        let url_at = column("url").ok_or_else(|| {
            invalid(
                "csvBase64",
                "The CSV needs a \"url\" column (and optionally \"name\").",
            )
        })?;
        let name_at = column("name");
        let body: Vec<_> = table
            .iter()
            .skip(1)
            .filter(|cells| cells.iter().any(|c| !trim(c).is_empty()))
            .collect();
        if body.len() > 1000 {
            return Err(invalid(
                "csvBase64",
                "One CSV makes at most 1000 links; split the file.",
            )
            .into());
        }
        let mut made = Vec::new();
        let mut rejected = Vec::new();
        for (n, cells) in body.into_iter().enumerate() {
            let url = cells.get(url_at).map_or("", |v| trim(v));
            let target = match url_target(url, &format!("rows.{}", n + 1)) {
                Ok(t) => t,
                Err(problem) => {
                    rejected.push(json!({"row":n+1,"reason":problem.message}));
                    continue;
                }
            };
            let name = name_at
                .and_then(|i| cells.get(i))
                .map(|s| trim(s))
                .filter(|s| !s.is_empty())
                .map_or_else(|| name_for(&target), |s| slice(s, 0, Some(200)));
            state["name"] = json!(name);
            state["destination"] = json!({"url":url});
            state["target"] = json!(target);
            made.push(insert(&ctx, db_of(&ctx)?, &place, kind, &state, &now).await?);
        }
        if made.is_empty() {
            return Ok(kept(
                &ctx,
                json!({"link":null,"links":[],"rejected":rejected}),
            ));
        }
        let links: Vec<_> = made.iter().map(|row| output(row, ctx.now())).collect();
        return Ok(
            json!({"link":(links.len()==1).then(|| &links[0]),"links":links,"rejected":rejected}),
        );
    }
    let Some(dest) = input.get("destination") else {
        problems.push(FieldProblem::new(
            "destination",
            "Choose where the link leads (a web address or one of your pages), or give a CSV.",
        ));
        return Err(refuse(problems));
    };
    let target = match target(&ctx, dest).await? {
        Ok(t) => t,
        Err(problem) => {
            problems.push(problem);
            return Err(refuse(problems));
        }
    };
    if !problems.is_empty() {
        return Err(refuse(problems));
    }
    state["name"] = input
        .get("name")
        .cloned()
        .unwrap_or_else(|| json!(name_for(&target)));
    state["destination"] = dest.clone();
    state["target"] = json!(target);
    let row = insert(&ctx, db_of(&ctx)?, &place, kind, &state, &now).await?;
    let link = output(&row, ctx.now());
    Ok(json!({"link":link,"links":[link],"rejected":[]}))
}

pub async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = load(db, &place, input["id"].as_str().unwrap_or_default(), true)
        .await?
        .ok_or_else(not_found)?;
    if !row.value("deleted_at").is_null() && input["delete"] != false {
        if input["delete"] == true
            && ["name", "destination", "style", "expiresAt", "fallbackUrl"]
                .iter()
                .all(|k| input.get(k).is_none())
        {
            return Ok(kept(&ctx, output(&row, ctx.now())));
        }
        return Err(not_found().into());
    }
    let kind = row.string("kind");
    trigger_right(
        &ctx,
        &place,
        &kind,
        if input["delete"] == true {
            RoleAction::Delete
        } else {
            RoleAction::Edit
        },
    )
    .await?;
    let before = state(&row);
    let mut next = before.clone();
    let mut problems = vec![];
    next["style"] = style_of(&input["style"], &before["style"], &mut problems);
    if let Some(name) = input.get("name") {
        next["name"] = name.clone();
    }
    if let Some(dest) = input.get("destination") {
        if kind == "card" {
            problems.push(FieldProblem::new("destination","A business card's code always opens its card; change the card with links.cards.update."));
        } else {
            match target(&ctx, dest).await? {
                Ok(t) => {
                    next["destination"] = dest.clone();
                    next["target"] = json!(t);
                }
                Err(problem) => problems.push(problem),
            }
        }
    }
    if let Some(raw) = input.get("expiresAt") {
        next["expiresAt"] = expiry(raw, &ctx, &mut problems);
    }
    if let Some(raw) = input.get("fallbackUrl") {
        next["fallbackUrl"] = fallback(raw, &mut problems);
    }
    if !problems.is_empty() {
        return Err(refuse(problems));
    }
    let now = iso_ms(ctx.now());
    if let Some(delete) = input["delete"].as_bool() {
        next["deletedAt"] = json!(delete.then_some(&now));
    }
    if same_value(&next, &before) {
        return Ok(kept(&ctx, output(&row, ctx.now())));
    }
    let id = row.string("id");
    let saved = save(db, &place, &row, &next, &now, Some(&ctx)).await?;
    changed(
        &ctx,
        LINK_KIND,
        &id,
        Some((&before, version(&row))),
        (&next, saved),
    );
    let fresh = load(db, &place, &id, false)
        .await?
        .ok_or_else(|| Error::other(format!("link {id} vanished during the call")))?;
    Ok(output(&fresh, ctx.now()))
}

pub async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = load(
        db_of(&ctx)?,
        &place_of(&ctx.tenant)?,
        input["id"].as_str().unwrap_or_default(),
        false,
    )
    .await?
    .filter(|r| r.value("deleted_at").is_null())
    .ok_or_else(not_found)?;
    Ok(output(&row, ctx.now()))
}

pub async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let mut page = Page::of(&input, 50);
    if let Some(offset) = input["offset"].as_f64() {
        page.offset = offset as i64;
    }
    let mut found = db_of(&ctx)?.query(
        &format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND ($3::text IS NULL OR kind = $3)
            AND ($6::text IS NULL OR strpos(lower(name), lower($6)) > 0 OR strpos(lower(target), lower($6)) > 0) ORDER BY created_at DESC, id DESC LIMIT $4 OFFSET $5"),
        params![place.sub_account_id,place.account_id,&input["kind"],page.limit+1,page.offset,input["query"].as_str()]).await?;
    let cursor = page.cursor_after(&mut found);
    let links: Vec<_> = found.iter().map(|row| output(row, ctx.now())).collect();
    Ok(json!({
        "links": links,
        "hasMore": !cursor.is_null(),
        "cursor": cursor,
        "walletPassesAvailable": crate::passes::available(&ctx),
    }))
}

pub async fn resolve(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let raw = input["url"].as_str().unwrap_or_default();
    let url = Url::parse(raw).map_err(|_| not_found())?;
    let code = [CLICK_PATH, SCAN_PATH]
        .iter()
        .find_map(|prefix| url.path().strip_prefix(prefix))
        .and_then(|p| p.split('/').next())
        .filter(|s| valid_code(s))
        .ok_or_else(not_found)?;
    let place = place_of(&ctx.tenant)?;
    let row = one(db_of(&ctx)?,"SELECT id, code, host, kind, target, expires_at, fallback_url, deleted_at FROM links WHERE sub_account_id = $1 AND account_id = $2 AND code = $3",
        params![&place.sub_account_id,&place.account_id,code]).await?.ok_or_else(not_found)?;
    let host = url_host(raw).ok_or_else(not_found)?;
    if host != row.string("host") && host != host_now(&ctx.services.seams(), &place).await? {
        return Err(not_found().into());
    }
    let target = row
        .str(if status(&row, ctx.now()) == "active" {
            "target"
        } else {
            "fallback_url"
        })
        .ok_or_else(not_found)?;
    Ok(json!({"target":target,"kind":row.value("kind"),"subAccountId":place.sub_account_id}))
}

pub fn mac(key: &ContactKey, link: &str, contact: &str) -> [u8; 9] {
    let digest = hmac_sha256(&key.0, format!("{link}.{contact}").as_bytes());
    digest[..9].try_into().unwrap()
}

pub async fn personalize(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let text = input["text"].as_str().unwrap_or_default();
    let unchanged = json!({"text":text,"linkIds":[]});
    if !text.contains("/go/") && !text.contains("/links/") {
        return Ok(unchanged);
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact = input["contactId"].as_str().unwrap_or_default().to_owned();
    let ids = std::slice::from_ref(&contact);
    if !may_do(&ctx, &place, "contacts", RoleAction::View).await?
        || unseen_ids(&ctx, &place, ids).await?.contains(&contact)
        || !find_records(db, &place, ids, false)
            .await?
            .get(&contact)
            .is_some_and(|r| r.kind == "contact")
    {
        return Ok(unchanged);
    }
    let (mut text, used) = own_trigger_links(&ctx, &place, text, &contact).await?;
    if let Some(payments) = ctx.services.seams().find::<dyn SentPaymentLinks>() {
        text = payments
            .marked(&place.account_id, &place.sub_account_id, &text, &contact)
            .await?;
    }
    Ok(json!({"text":text,"linkIds":used}))
}

async fn own_trigger_links(
    ctx: &Ctx,
    place: &Place,
    text: &str,
    contact: &str,
) -> Result<(String, Vec<String>), Error> {
    static TRIGGER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"https://([A-Za-z0-9.:-]+)/go/([A-Za-z0-9]{6,16})(?![A-Za-z0-9/])").unwrap()
    });
    let unchanged = || (text.to_owned(), Vec::new());
    let Some(key) = ctx.services.seams().find::<ContactKey>() else {
        return Ok(unchanged());
    };
    let matches: Vec<_> = TRIGGER
        .captures_iter(text)
        .collect::<Result<_, _>>()
        .map_err(|e| Error::other(e.to_string()))?;
    if matches.is_empty() {
        return Ok(unchanged());
    }
    let db = db_of(ctx)?;
    let codes = matches
        .iter()
        .map(|m| m[2].to_owned())
        .collect::<IndexSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let links = db.query("SELECT id, code, host FROM links WHERE sub_account_id = $1 AND account_id = $2 AND code = ANY ($3::text[]) AND kind = 'trigger' AND deleted_at IS NULL",
        params![&place.sub_account_id,&place.account_id,codes]).await?;
    if links.is_empty() {
        return Ok(unchanged());
    }
    let current = host_now(&ctx.services.seams(), place).await?;
    let by_code: std::collections::HashMap<_, _> =
        links.iter().map(|l| (l.string("code"), l)).collect();
    let mut used = IndexSet::new();
    let mut result = String::new();
    let mut pos = 0;
    let uuid = Uuid::parse_str(contact).map_err(|e| Error::other(e.to_string()))?;
    for m in matches {
        let Some(link) = by_code.get(&m[2]) else {
            continue;
        };
        let host = m[1].to_ascii_lowercase();
        if host != link.string("host") && host != current {
            continue;
        }
        let id = link.string("id");
        let end = m.get(0).unwrap().end();
        result.push_str(&text[pos..end]);
        result.push('/');
        let mut bytes = uuid.as_bytes().to_vec();
        bytes.extend(mac(&key, &id, contact));
        result.push_str(&URL_SAFE_NO_PAD.encode(bytes));
        pos = end;
        used.insert(id);
    }
    result.push_str(&text[pos..]);
    Ok((result, used.into_iter().collect()))
}
