// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::db::{Db, Row};
use madops_base::error::{Error, ToolError};
use madops_base::front::start::url_host;
use madops_base::identity::crypto::random_b64url;
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::kit::{NewPublicToken, add_public_token, remove_public_token};
use madops_base::params;
use madops_base::record::{Place, VisibleOptions, changed, db_of, invalid, not_found, one, place_of, visible_record};
use madops_base::seams::declared::brands::require_brands;
use madops_base::shared::js::to_lower;
use madops_base::shared::links::{LinkPlace, link_origin};
use serde_json::{Value, json};

use crate::provider::{lookup, provider, usage};
use crate::store::{self, KIND, visible};

pub const AUDIT: &str = "prospects.audit";
pub const AREAS: &[&str] = &["website", "reviews", "listings", "social", "ads", "ai-answers"];
pub const PATH: &str = "/audit/";
pub const PAGE: &str = "prospects.audits.page";
const SELECT: &str =
    "SELECT id, prospect_id, business_name, website, score, sections, share_token, share_host, created_at, version::text AS version FROM prospect_audits";

async fn load(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Row>, Error> {
    let lock = if lock { " FOR UPDATE" } else { "" };
    one(
        db,
        &format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3{lock}"),
        params![&place.sub_account_id, &place.account_id, id],
    )
    .await
}

enum Access {
    Read,
    Share,
    Revoke,
}

async fn visible_audit(ctx: &Ctx, id: &str, access: Access) -> Result<Row, Error> {
    let place = place_of(&ctx.tenant)?;
    let row = load(db_of(ctx)?, &place, id, !matches!(access, Access::Read)).await?.ok_or_else(not_found)?;
    let options = VisibleOptions {
        trash: matches!(access, Access::Revoke),
        ..Default::default()
    };
    if visible_record(ctx, &place, &row.string("prospect_id"), options).await?.kind != KIND {
        return Err(not_found().into());
    }
    Ok(row)
}

fn url(host: &str, token: &str) -> String {
    format!("https://{host}{PATH}{token}")
}

fn output(row: &Row) -> Value {
    let link = row.str("share_token").zip(row.str("share_host")).map(|(token, host)| url(&host, &token));
    json!({
        "id":row.value("id"),"prospectId":row.value("prospect_id"),"businessName":row.value("business_name"),
        "website":row.value("website"),"score":row.value("score"),"sections":row.value("sections"),
        "shareUrl":link,"createdAt":row.value("created_at")
    })
}

fn log(ctx: &Ctx, row: &Row, before: Option<bool>, after: bool) {
    let value = |shared: bool| {
        json!({
            "prospectId":row.value("prospect_id"),"businessName":row.value("business_name"),"score":row.value("score"),"shared":shared
        })
    };
    let version = row.i64("version").unwrap_or_default();
    let previous = before.map(value);
    let next = if before.is_none() { 1 } else { version + 1 };
    changed(
        ctx,
        "prospect-audit",
        &row.string("id"),
        previous.as_ref().map(|v| (v, version)),
        (&value(after), next),
    );
}

fn sections(areas: &[Value]) -> (Vec<Value>, i64) {
    let mut sum = 0;
    let sections = AREAS
        .iter()
        .map(|&area| {
            let found = areas.iter().find(|a| a["area"] == area).unwrap_or(&Value::Null);
            let score = found["score"].as_f64().unwrap_or_default().round().clamp(0., 100.) as i64;
            sum += score;
            let entries = |key: &str| if found[key].is_null() { json!([]) } else { found[key].clone() };
            json!({"area":area,"score":score,"findings":entries("findings"),"fixes":entries("fixes")})
        })
        .collect();
    (sections, (sum as f64 / AREAS.len() as f64).round() as i64)
}

pub async fn run(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = input["prospectId"].as_str().unwrap_or_default();
    let prospect = visible(&ctx, id).await?;
    let data = provider(&ctx).await?;
    let reference = if prospect["source"]["provider"] == data.name {
        &prospect["source"]["ref"]
    } else {
        &Value::Null
    };
    let business = json!({"name":prospect["name"],"website":prospect["website"],"city":prospect["city"],"ref":reference});
    let answer = lookup(&ctx, "audit", business, "prospectId").await?;
    if answer["found"] != true {
        let name = prospect["name"].as_str().unwrap_or_default();
        let location = ["website", "city"]
            .iter()
            .filter_map(|key| prospect[key].as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let suffix = if location.is_empty() { String::new() } else { format!(" ({location})") };
        return Err(ToolError::not_found(format!("The data provider found no business named {name}{suffix}; nothing was charged.")).into());
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (sections, score) = sections(
        answer["areas"]
            .as_array()
            .ok_or_else(|| Error::other("The provider returned no audit areas."))?,
    );
    let audit = new_id();
    let website = if answer["website"].is_null() {
        &prospect["website"]
    } else {
        &answer["website"]
    };
    let provider = provider(&ctx).await?;
    db.query(
        "INSERT INTO prospect_audits (sub_account_id, account_id, id, prospect_id, business_name, website, score, sections, provider, created_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        params![
            &place.sub_account_id,
            &place.account_id,
            &audit,
            id,
            &answer["name"],
            website,
            score,
            madops_base::db::Param::json(&Value::Array(sections)),
            provider.name,
            iso_ms(ctx.now())
        ],
    )
    .await?;
    let row = load(db, &place, &audit, false)
        .await?
        .ok_or_else(|| Error::other(format!("audit {audit} vanished as it was made")))?;
    log(&ctx, &row, None, false);
    store::event(&ctx, "prospects.audit.run", KIND, id, json!({"auditId":audit,"prospectId":id,"score":score}));
    usage(&ctx, format!("prospecting:audit:{audit}"), AUDIT)?;
    Ok(output(&row))
}

pub async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(output(&visible_audit(&ctx, input["id"].as_str().unwrap_or_default(), Access::Read).await?))
}

pub async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let id = input["prospectId"].as_str().unwrap_or_default();
    visible(&ctx, id).await?;
    let place = place_of(&ctx.tenant)?;
    let rows = db_of(&ctx)?
        .query(
            &format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND prospect_id = $3 ORDER BY created_at DESC, id DESC LIMIT 100"),
            params![&place.sub_account_id, &place.account_id, id],
        )
        .await?;
    Ok(json!({"audits":rows.iter().map(output).collect::<Vec<_>>()}))
}

async fn share_host(ctx: &Ctx, place: &Place, domain: Option<&str>) -> Result<String, Error> {
    let links = require_brands(&ctx.services.seams())?.link_host(true);
    let location = LinkPlace {
        account_id: place.account_id.clone(),
        sub_account_id: Some(place.sub_account_id.clone()),
        brand_id: None,
    };
    let origin = link_origin(Some(links.as_ref()), &location, "https://localhost").await;
    let brand_host = url_host(&origin).ok_or_else(|| Error::other("Invalid URL"))?;
    let Some(domain) = domain.filter(|&s| s != brand_host) else {
        return Ok(brand_host);
    };
    let listed = ctx.tools().call("sites.domains.list", json!({})).await?;
    let verified = listed.data().and_then(|data| data["domains"].as_array()).is_some_and(|domains| {
        domains
            .iter()
            .any(|d| d["host"].as_str().is_some_and(|s| to_lower(s) == domain) && d["status"] == "verified")
    });
    if !verified {
        return Err(invalid(
            "domain",
            format!("{domain} is neither the Brand's link domain nor a custom domain connected to this Sub-account."),
        )
        .into());
    }
    Ok(domain.to_owned())
}

pub async fn share(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = visible_audit(&ctx, input["id"].as_str().unwrap_or_default(), Access::Share).await?;
    let host = share_host(&ctx, &place, input["domain"].as_str()).await?;
    let previous = row.str("share_token");
    if let Some(token) = &previous {
        if row.str("share_host").as_ref() == Some(&host) {
            return Ok(kept(&ctx, json!({"url":url(&host,token)})));
        }
        remove_public_token(db, AUDIT, token).await?;
    }
    let token = random_b64url(18);
    add_public_token(
        db,
        &NewPublicToken {
            kind: AUDIT.into(),
            value: Some(token.clone()),
            plain: true,
            ..Default::default()
        },
    )
    .await?;
    db.query("UPDATE prospect_audits SET share_token = $4, share_host = $5, shared_at = $6, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![&place.sub_account_id,&place.account_id,row.string("id"),&token,&host,iso_ms(ctx.now())]).await?;
    log(&ctx, &row, Some(previous.is_some()), true);
    Ok(json!({"url":url(&host,&token)}))
}

pub async fn revoke(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = visible_audit(&ctx, input["id"].as_str().unwrap_or_default(), Access::Revoke).await?;
    let Some(token) = row.str("share_token") else {
        return Ok(kept(&ctx, output(&row)));
    };
    remove_public_token(db, AUDIT, &token).await?;
    let id = row.string("id");
    db.query("UPDATE prospect_audits SET share_token = NULL, share_host = NULL, shared_at = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![&place.sub_account_id,&place.account_id,&id]).await?;
    log(&ctx, &row, Some(true), false);
    let fresh = load(db, &place, &id, false)
        .await?
        .ok_or_else(|| Error::other(format!("audit {id} vanished during the call")))?;
    Ok(output(&fresh))
}

pub async fn shared(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let row = one(
        db_of(&ctx)?,
        &format!(
            "{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND share_token = $3
             AND EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = $1 AND r.account_id = $2
                         AND r.id = prospect_audits.prospect_id AND r.kind = 'prospect' AND r.deleted_at IS NULL)"
        ),
        params![&place.sub_account_id, &place.account_id, &input["audit"]],
    )
    .await?
    .ok_or_else(not_found)?;
    let sender = require_brands(&ctx.services.seams())?
        .sender(&place.account_id, Some(&place.sub_account_id), None, false)
        .await?;
    Ok(json!({
        "businessName":row.value("business_name"),"website":row.value("website"),"score":row.value("score"),
        "sections":row.value("sections"),"brandName":sender.map(|s| s.name),"createdAt":row.value("created_at")
    }))
}
