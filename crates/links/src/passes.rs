// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{Ctx, OutsideAgain, OutsideOptions};
use madops_base::db::Row;
use madops_base::error::{Error, ToolError};
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::record::{db_of, kept, not_found, one, place_of};
use madops_base::shared::js::{slice, trim};
use serde_json::{Value, json};

use crate::store::{LINK_KIND, SCAN_PATH, address, event, load};

const SELECT: &str =
    "SELECT id, link_id, platform, url, organization, logo_url, voided FROM link_wallet_passes";

#[async_trait]
trait WalletIssuer: Send + Sync {
    async fn issue(&self, content: Value) -> Result<Value, Error>;
    async fn update(&self, url: &str, content: Value) -> Result<(), Error>;
}

fn issuer(ctx: &Ctx) -> Option<Arc<dyn WalletIssuer>> {
    ctx.services.seams().find::<dyn WalletIssuer>()
}

pub fn available(ctx: &Ctx) -> bool {
    issuer(ctx).is_some()
}

fn require_issuer(ctx: &Ctx) -> Result<Arc<dyn WalletIssuer>, ToolError> {
    issuer(ctx).ok_or_else(|| {
        ToolError::invalid("Phone wallet passes are not set up on this install.").setup_problem()
    })
}

#[cfg(feature = "harness")]
pub fn connect(platform: &madops_base::Platform) {
    use madops_base::harness::{HarnessBridge, bridge};
    use madops_base::seams::networks::bridge::call;

    struct Wallets(Arc<dyn HarnessBridge>);
    #[async_trait]
    impl WalletIssuer for Wallets {
        async fn issue(&self, content: Value) -> Result<Value, Error> {
            call(&*self.0, "fakes/wallets/issue", vec![content])
                .await
                .map_err(|e| Error::other(e.message))
        }
        async fn update(&self, url: &str, content: Value) -> Result<(), Error> {
            call(&*self.0, "fakes/wallets/update", vec![json!(url), content])
                .await
                .map_err(|e| Error::other(e.message))?;
            Ok(())
        }
    }
    if let Some(b) = bridge(&platform.seams) {
        platform.seams.put::<dyn WalletIssuer>(Arc::new(Wallets(b)));
    }
}

fn initial_logo(name: &str) -> String {
    let letter = if trim(name).is_empty() {
        "?".to_owned()
    } else {
        slice(trim(name), 0, Some(1))
            .to_uppercase()
            .replace(['&', '<', '>', '"', '\''], "")
    };
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="160"><rect width="160" height="160" rx="32" fill="#1f2937"/><text x="80" y="108" font-size="88" font-family="Helvetica, Arial, sans-serif" text-anchor="middle" fill="#ffffff">{letter}</text></svg>"##
    )
}

fn content(
    serial: &str,
    platform: &str,
    link: &Row,
    organization: &str,
    logo_url: Option<&str>,
) -> Value {
    json!({"serial":serial,"platform":platform,"organization":organization,"description":link.value("name"),
        "logoSvg":logo_url.is_none().then(||initial_logo(organization)),"logoUrl":logo_url,
        "barcode":address(link,SCAN_PATH),"voided":!link.value("deleted_at").is_null()})
}

fn output(row: &Row, barcode: &str) -> Value {
    json!({"id":row.value("id"),"linkId":row.value("link_id"),"platform":row.value("platform"),"url":row.value("url"),
        "organization":row.value("organization"),"logoUrl":row.value("logo_url"),"barcode":barcode,"voided":row.value("voided")})
}

pub async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let issuer = require_issuer(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let link = load(
        db,
        &place,
        input["linkId"].as_str().unwrap_or_default(),
        false,
    )
    .await?
    .filter(|r| r.value("deleted_at").is_null())
    .ok_or_else(not_found)?;
    let link_id = link.string("id");
    let platform = input["platform"].as_str().unwrap_or_default();
    let barcode = address(&link, SCAN_PATH);
    let existing = one(db,&format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND link_id = $3 AND platform = $4"),
        params![&place.sub_account_id,&place.account_id,&link_id,platform]).await?;
    if let Some(pass) = existing
        .as_ref()
        .filter(|r| r.bool("voided") == Some(false))
    {
        return Ok(kept(&ctx, output(pass, &barcode)));
    }
    let business = ctx
        .tools()
        .call("clients.public-profile.get", json!({}))
        .await?
        .into_result()?;
    let picture = match business["logoFileId"].as_str() {
        Some(file) => Some(
            ctx.tools()
                .call("media.files.public-link", json!({"id":file}))
                .await?,
        ),
        None => None,
    };
    let organization = slice(
        business["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("Our business"),
        0,
        Some(200),
    );
    let logo = picture
        .as_ref()
        .and_then(|p| p.data())
        .and_then(|p| p["publicUrl"].as_str())
        .filter(|s| !s.is_empty());
    let id = existing
        .as_ref()
        .and_then(|r| r.str("id"))
        .unwrap_or_else(new_id);
    let pass = content(&id, platform, &link, &organization, logo);
    let old_url = existing.as_ref().and_then(|r| r.str("url"));
    let again = if existing.is_some() {
        Ok(OutsideAgain::ChecksFirst)
    } else {
        Err("the wallet makes a new pass each time it is asked, so the one made before would be left behind unrecorded".into())
    };
    let issued = ctx
        .services
        .outside(
            Box::new(move |_| {
                Box::pin(async move {
                    if let Some(url) = old_url {
                        issuer.update(&url, pass).await?;
                        Ok(json!({"url":url}))
                    } else {
                        issuer.issue(pass).await
                    }
                })
            }),
            Some(OutsideOptions {
                limit_seconds: None,
                again,
            }),
        )
        .await?;
    let now = iso_ms(ctx.now());
    let fresh = db_of(&ctx)?;
    if existing.is_some() {
        fresh.query("UPDATE link_wallet_passes SET voided = false, organization = $4, logo_url = $5, updated_at = $6 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![&place.sub_account_id,&place.account_id,&id,&organization,logo,&now]).await?;
    } else {
        fresh.query("INSERT INTO link_wallet_passes (sub_account_id, account_id, id, link_id, platform, url, organization, logo_url, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $9)",
            params![&place.sub_account_id,&place.account_id,&id,&link_id,platform,&issued["url"],&organization,logo,&now]).await?;
    }
    event(
        &ctx,
        "links.wallet-pass.issued",
        LINK_KIND,
        &link_id,
        json!({"passId":id,"linkId":link_id,"platform":platform}),
    );
    Ok(
        json!({"id":id,"linkId":link_id,"platform":platform,"url":issued["url"],"organization":organization,"logoUrl":logo,"barcode":barcode,"voided":false}),
    )
}

pub async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_issuer(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = one(
        db,
        &format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"),
        params![&place.sub_account_id, &place.account_id, &input["id"]],
    )
    .await?
    .ok_or_else(not_found)?;
    let link = load(db, &place, &row.string("link_id"), false)
        .await?
        .ok_or_else(not_found)?;
    Ok(output(&row, &address(&link, SCAN_PATH)))
}

pub async fn sync(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let skipped = || Ok(kept(&ctx, json!({"updated":0})));
    if input["recordKind"] != LINK_KIND || input["recordId"].is_null() {
        return skipped();
    }
    let Some(link) = load(
        db,
        &place,
        input["recordId"].as_str().unwrap_or_default(),
        false,
    )
    .await?
    else {
        return skipped();
    };
    let id = link.string("id");
    let voided = !link.value("deleted_at").is_null();
    let stale = db.query(&format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND link_id = $3 AND voided <> $4"),params![&place.sub_account_id,&place.account_id,&id,voided]).await?;
    if stale.is_empty() {
        return skipped();
    }
    let issuer = require_issuer(&ctx)?;
    let ids = stale.iter().map(|r| r.string("id")).collect::<Vec<_>>();
    let passes = stale
        .iter()
        .map(|r| {
            (
                r.string("url"),
                content(
                    &r.string("id"),
                    &r.string("platform"),
                    &link,
                    &r.string("organization"),
                    r.str("logo_url").as_deref(),
                ),
            )
        })
        .collect::<Vec<_>>();
    ctx.services
        .outside(
            Box::new(move |_| {
                Box::pin(async move {
                    for (url, pass) in passes {
                        issuer.update(&url, pass).await?;
                    }
                    Ok(Value::Null)
                })
            }),
            Some(OutsideOptions {
                limit_seconds: None,
                again: Ok(OutsideAgain::ChecksFirst),
            }),
        )
        .await?;
    db_of(&ctx)?.query("UPDATE link_wallet_passes SET voided = $4, updated_at = $5 WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
        params![place.sub_account_id,place.account_id,&ids,voided,iso_ms(ctx.now())]).await?;
    event(
        &ctx,
        "links.wallet-passes.pushed",
        LINK_KIND,
        &id,
        json!({"linkId":id,"voided":voided,"passIds":ids}),
    );
    Ok(json!({"updated":ids.len()}))
}
